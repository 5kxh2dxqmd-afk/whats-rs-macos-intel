//! Runs the bridge as a child process and keeps it running. Owns all writes to
//! the store. The interface sends `Command`s and receives `Update`s.
use crate::protocol::{self, Event, Hello, Line, Link};
use crate::store::{Changes, Flag, Store, Waiting};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command as Process};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::{Instant, sleep_until};

#[derive(Debug, Clone)]
pub enum Command {
    Send { chat: String, text: String, quote: Option<String> },
    SendFile { chat: String, path: PathBuf },
    Retry { chat: String, id: String },
    Read { chat: String },
    React { chat: String, id: String, emoji: String },
    Forward { chat: String, id: String, to: String },
    Star { chat: String, id: String, starred: bool },
    Pin { chat: String, id: String, pinned: bool },
    Remove { chat: String, id: String, everyone: bool },
    Typing { chat: String, active: bool },
    Download { chat: String, id: String },
    ProfilePhoto { chat: String },
    /// Asks for the large version of a profile photo.
    FullPhoto { chat: String },
    Flag { chat: String, flag: Flag },
    Disappearing { chat: String, seconds: i64 },
    Block { chat: String, blocked: bool },
    Clear { chat: String },
    DeleteChat { chat: String },
    Leave { chat: String },
    CallLink { chat: String, video: bool },
    /// Asks for our own profile and privacy choices; the next ones change them.
    Account,
    Privacy { name: &'static str, value: String },
    Timer { seconds: i64 },
    Profile { name: Option<String>, about: Option<String>, username: Option<String> },
    /// A square JPEG, or `None` to remove the photo.
    OwnPhoto { path: Option<PathBuf> },
    Group { name: String, people: Vec<String> },
    Pair { phone: String },
    Connect,
    Logout,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum Update {
    Link { state: Link, qr: Option<String> },
    Changed { chats: bool, in_chats: Vec<String>, merged: Vec<(String, String)> },
    Notify { chat: String, id: String },
    History(f64),
    Typing { chat: String, active: bool },
    PairCode(Result<String, String>),
    DownloadFailed { id: String },
    /// A new call link that was asked for in this chat.
    CallLink { chat: String, url: String },
    /// The bridge answered a profile photo lookup. `path` is `None` when the
    /// chat has no photo; the interface remembers that so it is not asked again.
    ProfilePhoto { chat: String, path: Option<String> },
    /// A lookup could not be answered (offline, bridge restart, timeout). Unlike
    /// `ProfilePhoto { path: None }` this is retryable once the bridge is back.
    ProfilePhotoFailed { chat: String },
    FullPhoto { chat: String, path: String },
    Account(Account),
    GroupMade { chat: String },
    Problem(String),
    Versions { baileys: String },
    Wiped,
}

/// Our own profile and privacy choices.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct Account {
    pub name: String,
    pub username: Option<String>,
    pub about: String,
    /// Seconds that messages in new chats last, 0 for ever.
    pub timer: i64,
    pub privacy: std::collections::HashMap<String, String>,
}

#[derive(Clone)]
pub struct Config {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub data: PathBuf,
    /// How long the bridge may ignore us before it is considered stuck.
    pub patience: Duration,
    pub first_backoff: Duration,
}

impl Config {
    /// The installed layout first, then the source tree.
    pub fn locate(data: PathBuf) -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let here = exe.parent().unwrap_or(Path::new("."));
        let node = if cfg!(windows) { "node.exe" } else { "node" };
        let bundled = here.join("runtime").join(node);
        let given = |k| std::env::var_os(k).map(PathBuf::from);
        let program = if bundled.exists() { bundled } else { PathBuf::from(node) };
        let installed = here.join("bridge").join("bridge.mjs");
        let script = if installed.exists() { installed } else { PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/dist/bridge.mjs")) };
        let script = given("DAK_BRIDGE").unwrap_or(script);
        // Smallest footprint measured; see docs/PERFORMANCE.md.
        let args = ["--max-semi-space-size=1", "--optimize-for-size", "--max-old-space-size=256", "--no-warnings"].map(String::from).into_iter().chain([script.to_string_lossy().into_owned(), data.to_string_lossy().into_owned()]).collect();
        Self { program, args, data, patience: Duration::from_secs(30), first_backoff: Duration::from_secs(1) }
    }
}

enum Asked {
    Hello,
    Ping,
    Pair,
    Send { chat: String, id: String },
    Read { chat: String, ids: Vec<String> },
    Download { chat: String, id: String },
    Photo { chat: String },
    FullPhoto { chat: String },
    CallLink { chat: String },
    Account,
    /// A change to the account, which is read again either way.
    Change(&'static str),
    Group,
    Action(&'static str),
    /// Puts the chat back as it was if WhatsApp refuses.
    Flag { chat: String, was: Flag },
    Quiet,
}

struct Bridge {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
    out: UnboundedSender<String>,
    born: Instant,
}

struct Engine {
    config: Config,
    store: Store,
    ui: UnboundedSender<Update>,
    bridge: Option<Bridge>,
    asked: HashMap<u64, (Asked, Instant)>,
    next: u64,
    link: Link,
    busy: HashSet<String>,
    reading: HashSet<String>,
    changes: Changes,
    flush_at: Option<Instant>,
    start_at: Option<Instant>,
    backoff: Duration,
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// The id is chosen here and reused on every retry, so WhatsApp drops duplicates.
fn message_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("3EB0{:016X}{:02X}", random() ^ now() as u64, random() as u8)
}

/// Problems that pass on their own once the connection is back.
fn temporary(e: &str) -> bool {
    ["offline", "Connection", "Timed Out", "timed out"].iter().any(|t| e.contains(t))
}

/// The bridge's `profilePhoto` result is `{ "path": string | null }`.
fn photo_path(v: &Value) -> Option<String> {
    let path = v.get("path")?.as_str()?.trim();
    (!path.is_empty()).then(|| path.to_owned())
}

/// Moves in-flight photo lookups across a chat alias and keeps one per chat.
fn retarget_photo_asks(asked: &mut HashMap<u64, (Asked, Instant)>, merged: &[(String, String)]) {
    for (from, to) in merged {
        for (question, _) in asked.values_mut() {
            if let Asked::Photo { chat } = question && chat == from {
                *chat = to.clone();
            }
        }
    }
    let mut seen = HashSet::new();
    asked.retain(|_, (question, _)| match question {
        Asked::Photo { chat } => seen.insert(chat.clone()),
        _ => true,
    });
}

/// Blocks until `Shutdown`, or until the interface is gone.
pub fn run(config: Config, store: Store, ui: UnboundedSender<Update>, commands: UnboundedReceiver<Command>) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
    let backoff = config.first_backoff;
    let engine = Engine {
        config, store, ui, bridge: None, asked: HashMap::new(), next: 1, link: Link::Connecting, busy: HashSet::new(), reading: HashSet::new(),
        changes: Changes::default(), flush_at: None, start_at: Some(Instant::now()), backoff,
    };
    runtime.block_on(engine.main(commands));
}

async fn at(when: Option<Instant>) {
    match when {
        Some(t) => sleep_until(t).await,
        None => std::future::pending().await,
    }
}

async fn line(bridge: &mut Option<Bridge>) -> std::io::Result<Option<String>> {
    match bridge {
        Some(b) => b.lines.next_line().await,
        None => std::future::pending().await,
    }
}

impl Engine {
    async fn main(mut self, mut commands: UnboundedReceiver<Command>) {
        let mut ping = tokio::time::interval(self.config.patience * 2);
        ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let deadline = self.asked.values().map(|(_, t)| *t).min();
            tokio::select! {
                got = line(&mut self.bridge) => match got {
                    Ok(Some(l)) => self.line(&l),
                    _ => self.lost("stopped").await,
                },
                command = commands.recv() => match command {
                    None | Some(Command::Shutdown) => return self.shutdown().await,
                    Some(c) => self.command(c),
                },
                _ = at(self.start_at) => { self.start_at = None; self.spawn(); }
                _ = at(self.flush_at) => self.flush(),
                _ = at(deadline) => if self.expire() { self.lost("stopped responding").await },
                _ = ping.tick() => if self.bridge.is_some() { self.ask("ack", json!({ "seq": 0 }), Asked::Ping, self.config.patience) },
            }
        }
    }

    fn tell(&self, u: Update) {
        let _ = self.ui.send(u);
    }

    /// The store failing means a full or broken disk. Say so and stop taking events, so none are lost.
    fn stored<T>(&self, r: crate::store::Result<T>) -> Option<T> {
        r.map_err(|e| self.tell(Update::Problem(format!("Dak could not save to disk: {e}")))).ok()
    }

    // --- process --------------------------------------------------------------

    fn spawn(&mut self) {
        let log = self.log().map_or(Stdio::null(), Stdio::from);
        let mut p = Process::new(&self.config.program);
        p.args(&self.config.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(log).kill_on_drop(true);
        #[cfg(windows)]
        p.creation_flags(0x0800_0000); // no console window
        let mut child = match p.spawn() {
            Ok(c) => c,
            Err(e) => {
                self.tell(Update::Problem(format!("Dak could not start its connection service: {e}")));
                return self.again();
            }
        };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return self.again() };
        // A separate writer: if both sides waited on a full pipe, neither would move.
        let (out, mut lines) = unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(l) = lines.recv().await {
                if stdin.write_all(l.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        self.bridge = Some(Bridge { child, lines: BufReader::new(stdout).lines(), out, born: Instant::now() });
        self.ask("hello", json!({ "protocol": protocol::VERSION }), Asked::Hello, self.config.patience);
    }

    fn log(&self) -> Option<File> {
        let path = self.config.data.join("bridge.log");
        let big = std::fs::metadata(&path).is_ok_and(|m| m.len() > 1_000_000);
        OpenOptions::new().create(true).write(true).append(!big).truncate(big).open(path).ok()
    }

    fn again(&mut self) {
        self.start_at = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(Duration::from_secs(30));
    }

    async fn lost(&mut self, _why: &str) {
        if let Some(mut b) = self.bridge.take() {
            let _ = b.child.kill().await;
            if b.born.elapsed() > Duration::from_secs(60) {
                self.backoff = self.config.first_backoff;
            }
        }
        // Put the interface offline first so a failed photo lookup cannot
        // immediately start a replacement request while the bridge is down.
        self.set_link(Link::Offline, None);
        for (_, (asked, _)) in std::mem::take(&mut self.asked) {
            self.failed(asked, "offline");
        }
        self.again();
    }

    async fn shutdown(mut self) {
        self.flush();
        self.ask("shutdown", json!({}), Asked::Quiet, self.config.patience);
        if let Some(mut b) = self.bridge.take()
            && tokio::time::timeout(Duration::from_secs(4), b.child.wait()).await.is_err()
        {
            let _ = b.child.kill().await;
        }
    }

    // --- questions and answers ------------------------------------------------

    fn ask(&mut self, method: &str, params: Value, asked: Asked, wait: Duration) {
        let id = self.next;
        self.next += 1;
        let line = json!({ "id": id, "method": method, "params": params }).to_string() + "\n";
        match &self.bridge {
            Some(b) if b.out.send(line).is_ok() => {
                self.asked.insert(id, (asked, Instant::now() + wait));
            }
            _ => self.failed(asked, "offline"),
        }
    }

    /// True when the bridge itself seems stuck, rather than one slow request.
    fn expire(&mut self) -> bool {
        let t = Instant::now();
        let late: Vec<u64> = self.asked.iter().filter(|(_, (_, d))| *d <= t).map(|(id, _)| *id).collect();
        let mut stuck = false;
        for id in late {
            if let Some((asked, _)) = self.asked.remove(&id) {
                stuck |= matches!(asked, Asked::Hello | Asked::Ping);
                self.failed(asked, "timed out");
            }
        }
        stuck
    }

    fn line(&mut self, line: &str) {
        match protocol::parse(line) {
            Ok(Line::Reply { id, result }) => {
                if let Some((asked, _)) = self.asked.remove(&id) {
                    match result {
                        Ok(v) => self.answered(asked, v),
                        Err(e) => self.failed(asked, &e),
                    }
                }
            }
            Ok(Line::Event { seq: Some(seq), event }) => {
                let applied = self.store.apply(seq, &event, now());
                if let Some(changes) = self.stored(applied) {
                    self.ask("ack", json!({ "seq": seq }), Asked::Quiet, self.config.patience * 4);
                    // A merge renames a chat while photo lookups may be in
                    // flight: retarget them and publish the alias before any
                    // later answer can arrive under the new id.
                    let merged = !changes.merged.is_empty();
                    if merged {
                        self.retarget_photos(&changes.merged);
                    }
                    self.changes.absorb(changes);
                    if merged {
                        self.flush();
                    } else {
                        // Gather a burst into one redraw.
                        self.flush_at.get_or_insert(Instant::now() + Duration::from_millis(40));
                    }
                }
            }
            Ok(Line::Event { seq: None, event }) => self.live(event),
            Err(_) => {} // Not ours; a library may print to stdout.
        }
    }

    fn live(&mut self, event: Event) {
        match event {
            Event::Connection { state, qr, user } => {
                if let Some(u) = user {
                    let _ = self.store.set_meta("me", &u.id);
                    if let Some(n) = u.name {
                        let _ = self.store.set_meta("me_name", &n);
                    }
                    if let Some(n) = u.username {
                        let _ = self.store.set_meta("me_username", &n);
                    }
                    // Our own chat's title depends on these.
                    self.changes.chats = true;
                    self.flush_at.get_or_insert(Instant::now());
                }
                if state == Link::Unlinked {
                    // Answers still owed to the old session must not arrive
                    // after the account's avatars have been cleared.
                    self.cancel_photos();
                    self.changes = Changes::default();
                    let wiped = self.store.wipe();
                    self.stored(wiped);
                    self.busy.clear();
                    self.tell(Update::Wiped);
                    self.set_link(Link::Unlinked, None);
                    return self.ask("connect", json!({}), Asked::Quiet, self.config.patience);
                }
                self.set_link(state, qr);
                if state == Link::Open {
                    self.pump();
                    self.send_receipts();
                }
            }
            Event::History { progress } => self.tell(Update::History(progress)),
            Event::Typing { chat, active } => self.tell(Update::Typing { chat, active }),
            _ => {}
        }
    }

    fn set_link(&mut self, state: Link, qr: Option<String>) {
        self.link = state;
        self.tell(Update::Link { state, qr });
    }

    fn answered(&mut self, asked: Asked, v: Value) {
        match asked {
            Asked::Hello => match serde_json::from_value::<Hello>(v) {
                Ok(h) => {
                    let bound = self.store.bind_bridge(&h.store);
                    self.stored(bound);
                    self.tell(Update::Versions { baileys: h.baileys });
                    self.ask("connect", json!({}), Asked::Quiet, self.config.patience);
                }
                Err(e) => self.tell(Update::Problem(format!("The connection service gave an unexpected answer: {e}"))),
            },
            Asked::Send { chat, id } => {
                self.busy.remove(&chat);
                let saved = self.store.set_status(&chat, &id, 2);
                self.stored(saved);
                self.touch(&chat);
                self.pump();
            }
            Asked::Read { chat, ids } => {
                self.reading.remove(&chat);
                let saved = self.store.receipts_sent(&chat, &ids);
                self.stored(saved);
            }
            Asked::Download { chat, id } => {
                if let Some(path) = v["path"].as_str() {
                    let saved = self.store.set_path(&chat, &id, path);
                    self.stored(saved);
                    self.touch(&chat);
                }
            }
            Asked::Pair => self.tell(Update::PairCode(Ok(v["code"].as_str().unwrap_or_default().to_owned()))),
            Asked::Photo { chat } => self.tell(Update::ProfilePhoto { chat, path: photo_path(&v) }),
            Asked::FullPhoto { chat } => if let Some(path) = photo_path(&v) { self.tell(Update::FullPhoto { chat, path }) },
            Asked::CallLink { chat } => self.tell(Update::CallLink { chat, url: v["url"].as_str().unwrap_or_default().to_owned() }),
            Asked::Account => match serde_json::from_value(v) {
                Ok(account) => self.tell(Update::Account(account)),
                Err(_) => self.failed(Asked::Account, "unreadable"),
            },
            Asked::Change(_) => self.command(Command::Account),
            Asked::Group => self.tell(Update::GroupMade { chat: v["chat"].as_str().unwrap_or_default().to_owned() }),
            Asked::Ping | Asked::Action(_) | Asked::Flag { .. } | Asked::Quiet => {}
        }
    }

    fn failed(&mut self, asked: Asked, e: &str) {
        match asked {
            // Stays queued when the connection was the problem; `pump` sends it again.
            Asked::Send { chat, id } => {
                self.busy.remove(&chat);
                if !temporary(e) {
                    let saved = self.store.set_status(&chat, &id, 0);
                    self.stored(saved);
                    self.touch(&chat);
                    self.pump();
                }
            }
            Asked::Read { chat, .. } => {
                self.reading.remove(&chat);
            }
            Asked::Download { id, .. } => self.tell(Update::DownloadFailed { id }),
            Asked::Photo { chat } => self.tell(Update::ProfilePhotoFailed { chat }),
            Asked::Pair => self.tell(Update::PairCode(Err(e.to_owned()))),
            Asked::CallLink { .. } => self.failed(Asked::Action("create a call link"), e),
            Asked::Account => self.failed(Asked::Action("read your settings"), e),
            // The small one stays in view.
            Asked::FullPhoto { .. } => {}
            Asked::Change(what) => {
                if e.to_lowercase().contains("username") {
                    self.tell(Update::Problem("That username cannot be used. Choose another one, with 3 to 35 letters, numbers, dots or underscores.".into()));
                } else {
                    self.failed(Asked::Action(what), e);
                }
                self.command(Command::Account);
            }
            Asked::Group => self.failed(Asked::Action("create the group"), e),
            // The bridge's log has the reason, which would mean little here.
            Asked::Action(what) => self.tell(Update::Problem(format!("Could not {what}. {}", if temporary(e) { "Check your connection and try again." } else { "Try again in a moment." }))),
            Asked::Flag { chat, was } => {
                let saved = self.store.set_flag(&chat, was);
                self.stored(saved);
                self.touch(&chat);
                self.failed(Asked::Action("change the chat"), e);
            }
            Asked::Hello if !temporary(e) => self.tell(Update::Problem(format!("The app and its connection service do not match: {e}. Reinstall Dak."))),
            Asked::Hello | Asked::Ping | Asked::Quiet => {}
        }
    }

    fn touch(&mut self, chat: &str) {
        self.changes.absorb(Changes { chats: true, in_chats: vec![chat.to_owned()], ..Changes::default() });
        self.flush_at.get_or_insert(Instant::now());
    }

    fn flush(&mut self) {
        self.flush_at = None;
        let c = std::mem::take(&mut self.changes);
        if c == Changes::default() {
            return;
        }
        self.tell(Update::Changed { chats: c.chats, in_chats: c.in_chats, merged: c.merged });
        for (chat, id) in c.notify {
            self.tell(Update::Notify { chat, id });
        }
    }

    // --- outgoing -------------------------------------------------------------

    /// Sends what is waiting, one at a time per chat to keep the order.
    fn pump(&mut self) {
        if self.link != Link::Open {
            return;
        }
        let waiting = self.store.waiting();
        for w in self.stored(waiting).unwrap_or_default() {
            if !self.busy.insert(w.chat.clone()) {
                continue;
            }
            let asked = Asked::Send { chat: w.chat.clone(), id: w.id.clone() };
            match w.path {
                Some(path) => self.ask("sendFile", json!({ "chat": w.chat, "id": w.id, "path": path, "caption": w.text, "fresh": w.fresh }), asked, Duration::from_secs(900)),
                None => {
                    let mut p = json!({ "chat": w.chat, "id": w.id, "text": w.text, "fresh": w.fresh });
                    if let Some(q) = w.quote {
                        p["quote"] = q.into();
                    }
                    self.ask("send", p, asked, Duration::from_secs(90));
                }
            }
        }
    }

    fn send_receipts(&mut self) {
        if self.link != Link::Open {
            return;
        }
        let owed = self.store.receipts();
        for (chat, ids) in self.stored(owed).unwrap_or_default() {
            if self.reading.insert(chat.clone()) {
                self.ask("read", json!({ "chat": chat, "ids": ids }), Asked::Read { chat: chat.clone(), ids }, Duration::from_secs(60));
            }
        }
    }

    fn command(&mut self, c: Command) {
        let minute = Duration::from_secs(60);
        match c {
            Command::Send { chat, text, quote } => self.queue(Waiting { chat, id: message_id(), text, quote, path: None, fresh: false }, "text"),
            Command::SendFile { chat, path } => {
                let kind = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
                    Some("jpg" | "jpeg" | "png") => "image",
                    Some("mp4") => "video",
                    _ => "document",
                };
                self.queue(Waiting { chat, id: message_id(), text: String::new(), quote: None, path: Some(path.to_string_lossy().into_owned()), fresh: false }, kind);
            }
            Command::Retry { chat, id } => {
                let saved = self.store.set_status(&chat, &id, 1);
                self.stored(saved);
                self.touch(&chat);
                self.pump();
            }
            Command::Read { chat } => {
                let marked = self.store.mark_read(&chat);
                if self.stored(marked) == Some(true) {
                    self.touch(&chat);
                    self.send_receipts();
                }
            }
            Command::React { chat, id, emoji } => {
                self.ask("react", json!({ "chat": chat, "id": id, "emoji": emoji }), Asked::Action("add the reaction"), minute);
            }
            Command::Forward { chat, id, to } => self.ask("forward", json!({ "chat": chat, "id": id, "to": to }), Asked::Action("forward the message"), minute),
            Command::Star { chat, id, starred } => self.ask("star", json!({ "chat": chat, "id": id, "starred": starred }), Asked::Action("change the star"), minute),
            Command::Pin { chat, id, pinned } => self.ask("pin", json!({ "chat": chat, "id": id, "pinned": pinned }), Asked::Action("change the pin"), minute),
            Command::Remove { chat, id, everyone } => self.ask("remove", json!({ "chat": chat, "id": id, "everyone": everyone }), Asked::Action("delete the message"), minute),
            Command::Typing { chat, active } => {
                if self.link == Link::Open {
                    self.ask("typing", json!({ "chat": chat, "active": active }), Asked::Quiet, minute);
                }
            }
            Command::Download { chat, id } => {
                let dir = self.config.data.join("media");
                self.ask("download", json!({ "chat": chat, "id": id, "dir": dir }), Asked::Download { chat, id }, Duration::from_secs(900));
            }
            Command::ProfilePhoto { chat } => {
                if self.link != Link::Open {
                    self.tell(Update::ProfilePhotoFailed { chat });
                    return;
                }
                if self.asked.values().any(|(asked, _)| matches!(asked, Asked::Photo { chat: c } if c == &chat)) {
                    return;
                }
                self.ask("profilePhoto", json!({ "chat": chat }), Asked::Photo { chat }, Duration::from_secs(60));
            }
            Command::FullPhoto { chat } => if self.link == Link::Open { self.ask("fullPhoto", json!({ "chat": chat }), Asked::FullPhoto { chat }, minute) },
            Command::Flag { chat, flag } => {
                if self.link != Link::Open {
                    return self.failed(Asked::Action("change the chat"), "offline");
                }
                let was = self.store.flag(&chat, flag);
                let Some(was) = self.stored(was) else { return };
                let saved = self.store.set_flag(&chat, flag);
                self.stored(saved);
                self.touch(&chat);
                let mut p = json!({ "chat": chat });
                match flag {
                    Flag::Pinned(v) => p["pinned"] = v.into(),
                    Flag::Archived(v) => p["archived"] = v.into(),
                    Flag::MutedUntil(v) => p["mutedUntil"] = v.into(),
                }
                self.ask("modify", p, Asked::Flag { chat, was }, minute);
            }
            Command::Disappearing { chat, seconds } => self.ask("disappearing", json!({ "chat": chat, "seconds": seconds }), Asked::Action("change disappearing messages"), minute),
            Command::Block { chat, blocked } => self.ask("block", json!({ "chat": chat, "blocked": blocked }), Asked::Action(if blocked { "block this contact" } else { "unblock this contact" }), minute),
            Command::Clear { chat } => self.ask("clear", json!({ "chat": chat }), Asked::Action("clear the chat"), minute),
            Command::DeleteChat { chat } => self.ask("deleteChat", json!({ "chat": chat }), Asked::Action("delete the chat"), minute),
            Command::Leave { chat } => self.ask("leave", json!({ "chat": chat }), Asked::Action("exit the group"), minute),
            Command::CallLink { chat, video } => self.ask("callLink", json!({ "video": video }), Asked::CallLink { chat }, minute),
            Command::Account => if self.link == Link::Open { self.ask("account", json!({}), Asked::Account, minute) },
            Command::Privacy { name, value } => self.ask("setPrivacy", json!({ "name": name, "value": value }), Asked::Change("change this setting"), minute),
            Command::Timer { seconds } => self.ask("setTimer", json!({ "seconds": seconds }), Asked::Change("change the message timer"), minute),
            Command::Profile { name, about, username } => {
                let mut p = json!({});
                for (k, v) in [("name", name), ("about", about), ("username", username)] {
                    if let Some(v) = v { p[k] = v.into(); }
                }
                self.ask("setProfile", p, Asked::Change("change your profile"), minute);
            }
            Command::OwnPhoto { path } => self.ask("setPhoto", json!({ "path": path }), Asked::Change("change your photo"), minute),
            Command::Group { name, people } => self.ask("createGroup", json!({ "name": name, "people": people }), Asked::Group, minute),
            Command::Pair { phone } => self.ask("pair", json!({ "phone": phone }), Asked::Pair, minute),
            Command::Connect => self.ask("connect", json!({}), Asked::Action("connect"), minute),
            Command::Logout => {
                self.ask("logout", json!({}), Asked::Action("log out"), minute);
            }
            Command::Shutdown => {}
        }
    }

    fn cancel_photos(&mut self) {
        // The interface clears its own state on Wiped; dropping the questions
        // here makes sure late answers for the old account are ignored.
        self.asked.retain(|_, (asked, _)| !matches!(asked, Asked::Photo { .. }));
    }

    fn retarget_photos(&mut self, merged: &[(String, String)]) {
        retarget_photo_asks(&mut self.asked, merged);
    }

    fn queue(&mut self, w: Waiting, kind: &str) {
        let queued = self.store.queue(&w, kind, now());
        self.stored(queued);
        self.touch(&w.chat);
        self.pump();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_photo_results_accept_a_path_or_no_photo() {
        assert_eq!(photo_path(&json!({ "path": "C:/data/profile/a.jpg" })).as_deref(), Some("C:/data/profile/a.jpg"));
        assert_eq!(photo_path(&json!({ "path": "  /tmp/a.png  " })).as_deref(), Some("/tmp/a.png"));
        assert_eq!(photo_path(&json!({ "path": null })), None);
        assert_eq!(photo_path(&json!({ "path": "   " })), None);
        assert_eq!(photo_path(&json!({})), None);
        assert_eq!(photo_path(&Value::Null), None);
    }

    fn photo_ask(chat: &str) -> (Asked, Instant) {
        (Asked::Photo { chat: chat.into() }, Instant::now() + Duration::from_secs(30))
    }

    #[test]
    fn aliases_retarget_in_flight_photo_lookups_without_duplicates() {
        let mut asked = HashMap::new();
        asked.insert(1, photo_ask("9@lid"));
        asked.insert(2, photo_ask("10@s.whatsapp.net"));
        asked.insert(3, (Asked::Ping, Instant::now()));
        retarget_photo_asks(&mut asked, &[("9@lid".into(), "10@s.whatsapp.net".into())]);
        let photos: Vec<String> = asked.values().filter_map(|(a, _)| match a {
            Asked::Photo { chat } => Some(chat.clone()),
            _ => None,
        }).collect();
        assert_eq!(photos, ["10@s.whatsapp.net"], "one canonical lookup, unrelated asks untouched");
        assert_eq!(asked.len(), 2);
        assert!(asked.values().any(|(a, _)| matches!(a, Asked::Ping)));
    }
}
