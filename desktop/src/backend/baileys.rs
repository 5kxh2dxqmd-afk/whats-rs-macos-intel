//! Supervises one bridge process per desktop account.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::Sender;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout, Command as Process};
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::time::{Instant, interval, timeout};

use super::{Command, Event, LinkStatus, Refusal, Unsent, Waker, baileys_mapping};
use crate::archive::Archive;
use crate::i18n::{Locale, gettext};
use crate::model::{Chat, ChatKind, Delivery, ReplyTarget};
use crate::paths::AccountDirs;

const PROTOCOL: u64 = 1;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
const STOP_TIMEOUT: Duration = Duration::from_secs(4);
const PAGE_SIZE: usize = 100;
const STORE_KEY: &str = "baileys_store";
const SEQUENCE_KEY: &str = "baileys_sequence";
const ACCOUNT_KEY: &str = "baileys_account";

fn timestamp() -> Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

struct Config {
    node: PathBuf,
    script: PathBuf,
    data: PathBuf,
}

impl Config {
    fn locate(data: PathBuf) -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let here = exe.parent().unwrap_or(Path::new("."));
        let node = if cfg!(windows) { "node.exe" } else { "node" };
        let installed_node = here.join("runtime").join(node);
        let installed_script = here.join("bridge").join("bridge.mjs");
        let node = std::env::var_os("DAK_NODE")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if installed_node.is_file() {
                    installed_node
                } else {
                    PathBuf::from(node)
                }
            });
        let script = std::env::var_os("DAK_BRIDGE")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                if installed_script.is_file() {
                    installed_script
                } else {
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../bridge/dist/bridge.mjs")
                }
            });
        Self { node, script, data }
    }
}

struct Bridge {
    child: Child,
    lines: Lines<BufReader<ChildStdout>>,
    writer: mpsc::UnboundedSender<String>,
    writer_task: tokio::task::JoinHandle<()>,
    next: u64,
    pending: HashMap<u64, (Request, Instant)>,
}

enum Request {
    Hello,
    Connect,
    Ack,
    Pair(String),
    Send(Value),
    Logout { remove: bool },
    Quiet,
}

impl Bridge {
    fn spawn(config: &Config) -> io::Result<Self> {
        let mut process = Process::new(&config.node);
        process
            .arg("--no-warnings")
            .arg(&config.script)
            .arg(&config.data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Bridge diagnostics may include protocol payloads and identifiers.
            .stderr(Stdio::null())
            .kill_on_drop(true);
        #[cfg(windows)]
        process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = process.spawn()?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        // Reading must continue while a write is waiting for pipe capacity.
        let (writer, mut requests) = mpsc::unbounded_channel::<String>();
        let writer_task = tokio::spawn(async move {
            while let Some(line) = requests.recv().await {
                if stdin.write_all(line.as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            lines: BufReader::new(stdout).lines(),
            writer,
            writer_task,
            next: 1,
            pending: HashMap::new(),
        })
    }

    fn ask(&mut self, method: &str, params: Value, request: Request) {
        let id = self.next;
        self.next += 1;
        self.pending
            .insert(id, (request, Instant::now() + REQUEST_TIMEOUT));
        let _ = self.writer.send(format!(
            "{}\n",
            json!({ "id": id, "method": method, "params": params })
        ));
    }

    async fn stop(mut self) {
        self.ask("shutdown", json!({}), Request::Quiet);
        drop(self.writer); // Close stdin after the writer flushes queued requests.
        let stopped = timeout(STOP_TIMEOUT, async {
            // Keep draining stdout while the child flushes and closes.
            tokio::select! {
                status = self.child.wait() => status.map(|_| ()),
                result = async {
                    while self.lines.next_line().await?.is_some() {}
                    Ok(())
                } => result,
            }?;
            self.child.wait().await.map(|_| ())
        })
        .await;
        if !matches!(stopped, Ok(Ok(()))) {
            let _ = self.child.kill().await;
        }
        self.writer_task.abort();
    }
}

enum Action {
    Continue,
    Retry,
    Restart,
    Wait,
    Stop,
    Remove,
}

struct Ui {
    events: Sender<Event>,
    waker: Waker,
}

impl Ui {
    fn emit(&self, event: Event) {
        if self.events.send(event).is_ok() {
            self.waker.wake();
        }
    }

    fn link(&self, state: LinkStatus) {
        self.emit(Event::Link(state));
    }

    fn unavailable(&self, locale: Locale) {
        self.emit(Event::Error(
            gettext(
                locale,
                "This action is not available in this version of ZapFast.",
            )
            .into_owned(),
        ));
    }
}

pub(super) async fn run(
    dirs: AccountDirs,
    mut locale: Locale,
    events: Sender<Event>,
    mut commands: UnboundedReceiver<Command>,
    waker: Waker,
) {
    let ui = Ui { events, waker };
    let bridge_dirs = AccountDirs {
        state: dirs.state.join("baileys"),
        ..dirs
    };
    let config = Config::locate(bridge_dirs.state.clone());
    loop {
        let opened = bridge_dirs
            .ensure()
            .map_err(anyhow::Error::from)
            .and_then(|()| Archive::open(&bridge_dirs.archive_db()));
        match opened {
            Ok(archive) => {
                let mut worker = Worker::new(&ui, archive, locale);
                let result = worker.run(&config, &mut commands).await;
                locale = worker.locale;
                match result {
                    Ok(Action::Remove) => {
                        drop(worker);
                        // The UI removes the rest of the account's folders.
                        let path = bridge_dirs.archive_db();
                        let key = crate::archive::archive_key_identity(&path).ok();
                        if std::fs::remove_dir_all(&bridge_dirs.state).is_ok()
                            && let Some(key) = key
                        {
                            let _ = crate::archive::forget_archive_key(&key);
                        }
                        ui.emit(Event::AccountRemoved);
                        return;
                    }
                    Ok(_) => return,
                    Err(_) => ui.link(LinkStatus::Failed(
                        "Could not save the Baileys message archive. Retry to recover.".into(),
                    )),
                }
            }
            Err(error) => ui.link(super::worker::archive_status(locale, &error)),
        }
        // Dropping a failed archive also rolls back any uncommitted bridge event.
        loop {
            match commands.recv().await {
                Some(Command::Reconnect | Command::Relink) => break,
                Some(Command::StartOverArchive) => {
                    // Preserve the database and all SQLite sidecars together,
                    // and force a fresh link so the phone can sync again.
                    let recovery = bridge_dirs
                        .state
                        .with_file_name(format!("baileys-recovery-{}", timestamp().as_nanos()));
                    match std::fs::rename(&bridge_dirs.state, recovery) {
                        Ok(()) => {
                            ui.link(LinkStatus::LoggedOut);
                            break;
                        }
                        Err(_) => ui.link(LinkStatus::Failed(
                            "Could not set the Baileys archive aside.".into(),
                        )),
                    }
                }
                Some(Command::SetLocale(value)) => locale = value,
                Some(Command::RemoveAccount) => {
                    ui.emit(Event::AccountRemoved);
                    return;
                }
                None | Some(Command::Shutdown) => return,
                Some(command) => {
                    let _ = reject_command(&ui, locale, None, command);
                }
            }
        }
    }
}

struct Worker<'a> {
    ui: &'a Ui,
    archive: Archive,
    locale: Locale,
    mapping: baileys_mapping::Mapping,
    link: LinkStatus,
    me: Option<String>,
    online: bool,
    watched_chat: Option<String>,
    sequence: u64,
}

impl<'a> Worker<'a> {
    fn new(ui: &'a Ui, archive: Archive, locale: Locale) -> Self {
        Self {
            ui,
            archive,
            locale,
            mapping: baileys_mapping::Mapping::default(),
            link: LinkStatus::Starting,
            me: None,
            online: false,
            watched_chat: None,
            sequence: 0,
        }
    }

    fn link(&mut self, link: LinkStatus) {
        if self.link != link {
            if matches!(
                link,
                LinkStatus::Disconnected { .. } | LinkStatus::LoggedOut
            ) {
                self.ui.emit(Event::Syncing(false));
            }
            self.ui.link(link.clone());
            self.link = link;
        }
    }

    async fn run(
        &mut self,
        config: &Config,
        commands: &mut UnboundedReceiver<Command>,
    ) -> crate::archive::Result<Action> {
        self.ui.emit(Event::Chats(self.archive.chats()?));
        self.ui.emit(Event::Contacts(self.archive.contacts()?));
        self.ui.emit(Event::Drafts(self.archive.drafts()?));
        let mut backoff = Duration::from_secs(1);
        loop {
            self.link(LinkStatus::Connecting);
            let (action, uptime) = if !config.script.is_file() {
                self.link(LinkStatus::Failed(
                    "Baileys bridge is missing. Build bridge/dist/bridge.mjs or set DAK_BRIDGE."
                        .into(),
                ));
                (Action::Wait, Duration::ZERO)
            } else if let Ok(mut bridge) = Bridge::spawn(config) {
                let started = Instant::now();
                let action = self.serve(&mut bridge, commands).await;
                let remove_pending = bridge
                    .pending
                    .values()
                    .any(|(request, _)| matches!(request, Request::Logout { remove: true }));
                let sends = match &action {
                    Ok(Action::Restart | Action::Retry | Action::Stop) if !remove_pending => {
                        self.finish_interrupted_sends(&mut bridge)
                    }
                    _ => Ok(()),
                };
                bridge.stop().await;
                sends?;
                (
                    if remove_pending {
                        Action::Remove
                    } else {
                        action?
                    },
                    started.elapsed(),
                )
            } else {
                self.link(LinkStatus::Failed("Could not start the Baileys bridge. Check that Node is installed or set DAK_NODE.".into()));
                (Action::Wait, Duration::ZERO)
            };

            let delay = match action {
                Action::Stop | Action::Remove => return Ok(action),
                Action::Restart => {
                    self.clear_watched_typing();
                    backoff = Duration::from_secs(1);
                    continue;
                }
                Action::Retry => {
                    self.clear_watched_typing();
                    self.link(LinkStatus::Disconnected {
                        reason: "Baileys bridge stopped responding.".into(),
                    });
                    if uptime >= Duration::from_secs(60) {
                        backoff = Duration::from_secs(1);
                    }
                    let delay = backoff;
                    backoff = (backoff * 2).min(Duration::from_secs(30));
                    Some(delay)
                }
                Action::Wait => None,
                Action::Continue => unreachable!(),
            };

            let restart_at = delay.map(|delay| Instant::now() + delay);
            loop {
                tokio::select! {
                    _ = async {
                        match restart_at {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => break,
                    command = commands.recv() => match command {
                        None | Some(Command::Shutdown) => return Ok(Action::Stop),
                        Some(Command::RemoveAccount) => return Ok(Action::Remove),
                        Some(Command::Reconnect | Command::Relink | Command::Resumed) => break,
                        Some(Command::Unlink) => {
                            self.ui.emit(Event::Error(gettext(
                                self.locale,
                                "The bridge is unavailable. Reconnect before unlinking.",
                            ).into_owned()));
                        }
                        Some(command) => { self.command(command, None)?; }
                    }
                }
            }
        }
    }

    async fn serve(
        &mut self,
        bridge: &mut Bridge,
        commands: &mut UnboundedReceiver<Command>,
    ) -> crate::archive::Result<Action> {
        bridge.ask("hello", json!({ "protocol": PROTOCOL }), Request::Hello);
        // Node schedules outbox replay before replying to hello.
        let mut before_hello = Some(Vec::new());
        let mut tick = interval(Duration::from_secs(1));
        let mut heartbeat = Instant::now() + Duration::from_secs(20);
        loop {
            let action = tokio::select! {
                line = bridge.lines.next_line() => {
                    let Ok(Some(line)) = line else { return Ok(Action::Retry) };
                    let Ok(value) = serde_json::from_str::<Value>(&line) else { return Ok(Action::Retry) };
                    if let Some(id) = value["id"].as_u64() {
                        match bridge.pending.remove(&id).map(|(request, _)| request) {
                            Some(Request::Hello) => {
                                let Some(store) = hello_store(&value) else {
                                    self.link(LinkStatus::Failed("The Baileys bridge protocol is incompatible.".into()));
                                    return Ok(Action::Wait);
                                };
                                self.sequence = self.resume_sequence(store)?;
                                for event in before_hello.take().unwrap_or_default() {
                                    self.event(bridge, event)?;
                                }
                                bridge.ask("connect", json!({}), Request::Connect);
                                Action::Continue
                            }
                            Some(request) => self.response(request, &value)?,
                            None => Action::Continue,
                        }
                    } else if let Some(deferred) = &mut before_hello {
                        if deferred.len() >= 100 {
                            return Ok(Action::Retry);
                        }
                        deferred.push(value);
                        Action::Continue
                    } else {
                        self.event(bridge, value)?;
                        Action::Continue
                    }
                }
                command = commands.recv() => match command {
                    None | Some(Command::Shutdown) => Action::Stop,
                    Some(Command::Unlink) if before_hello.is_some() => {
                        self.ui.emit(Event::Error(gettext(
                            self.locale,
                            "Wait for WhatsApp to connect before unlinking.",
                        ).into_owned()));
                        Action::Continue
                    }
                    Some(command) => self.command(command, before_hello.is_none().then_some(&mut *bridge))?,
                },
                _ = tick.tick() => {
                    let now = Instant::now();
                    if bridge.writer_task.is_finished() || bridge.pending.values().any(|(_, deadline)| *deadline <= now) {
                        Action::Retry
                    } else {
                        if before_hello.is_none() && now >= heartbeat {
                            bridge.ask("ack", json!({ "seq": 0 }), Request::Ack);
                            heartbeat = now + Duration::from_secs(20);
                        }
                        Action::Continue
                    }
                }
            };
            if !matches!(action, Action::Continue) {
                return Ok(action);
            }
        }
    }

    fn resume_sequence(&mut self, store: &str) -> crate::archive::Result<u64> {
        let previous = self.archive.meta(STORE_KEY)?;
        let sequence = if previous.as_deref() == Some(store) {
            self.archive
                .meta(SEQUENCE_KEY)?
                .and_then(|s| s.parse().ok())
                .unwrap_or(0)
        } else {
            self.mapping = baileys_mapping::Mapping::default();
            // An outbox replacement resets numbering. The WhatsApp session
            // belongs to the account directory and may still be intact.
            self.archive.set_meta(SEQUENCE_KEY, "0")?;
            self.archive.set_meta(STORE_KEY, store)?;
            0
        };
        Ok(sequence)
    }

    fn event(&mut self, bridge: &mut Bridge, value: Value) -> crate::archive::Result<()> {
        let sequence = value["seq"].as_u64();
        if let Some(seq) = sequence {
            if seq > self.sequence {
                self.archive.begin_batch()?;
                let events = persist(&self.archive, &value)?;
                self.archive.set_meta(SEQUENCE_KEY, &seq.to_string())?;
                self.archive.end_batch()?;
                self.sequence = seq;
                for event in events {
                    self.ui.emit(event);
                }
            }
            bridge.ask("ack", json!({ "seq": seq }), Request::Ack);
            return Ok(());
        }
        match value["event"].as_str() {
            Some("connection") => match value["state"].as_str() {
                Some("connecting") => self.link(LinkStatus::Connecting),
                Some("pairing") => {
                    let pair_code = match &self.link {
                        LinkStatus::Unlinked { pair_code, .. } => pair_code.clone(),
                        _ => None,
                    };
                    let pairing_phone = match &self.link {
                        LinkStatus::Unlinked { pairing_phone, .. } => pairing_phone.clone(),
                        _ => None,
                    };
                    self.link(LinkStatus::Unlinked {
                        qr: string(&value["qr"]),
                        pair_code,
                        pairing_phone,
                    });
                }
                Some("open") => {
                    if let Some(id) = string(&value["user"]["id"]) {
                        self.set_account(&id)?;
                        self.me = Some(id.clone());
                        self.ui.emit(Event::Me {
                            id,
                            lid: None,
                            name: string(&value["user"]["name"]),
                            about: None,
                        });
                    }
                    self.link(LinkStatus::Connected);
                    bridge.ask("presence", json!({ "online": self.online }), Request::Quiet);
                    if let Some(chat) = &self.watched_chat {
                        bridge.ask("watch", json!({ "chats": [chat] }), Request::Quiet);
                    }
                }
                Some("offline" | "replaced") => {
                    self.clear_watched_typing();
                    let reason = if value["state"] == "replaced" {
                        "WhatsApp replaced this connection."
                    } else {
                        "WhatsApp connection lost."
                    };
                    self.link(LinkStatus::Disconnected {
                        reason: reason.into(),
                    });
                }
                Some("unlinked") => {
                    bridge.pending.retain(|_, (request, _)| {
                        !matches!(request, Request::Send(_) | Request::Pair(_))
                    });
                    self.logged_out()?;
                }
                _ => {}
            },
            Some("presence")
                if self.watched_chat.is_none()
                    || value["chat"].as_str() != self.watched_chat.as_deref() => {}
            Some("presence" | "history") => {
                for event in self.mapping.events(&value) {
                    self.ui.emit(event);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn set_account(&mut self, id: &str) -> crate::archive::Result<()> {
        let stored = self.archive.meta(ACCOUNT_KEY)?;
        if stored.as_deref().is_some_and(|stored| stored != id) {
            let store = self.archive.meta(STORE_KEY)?;
            self.logged_out()?;
            if let Some(store) = store {
                self.archive.set_meta(STORE_KEY, &store)?;
            }
            self.archive
                .set_meta(SEQUENCE_KEY, &self.sequence.to_string())?;
        }
        self.archive.set_meta(ACCOUNT_KEY, id)?;
        Ok(())
    }

    fn logged_out(&mut self) -> crate::archive::Result<()> {
        self.me = None;
        self.clear_watched_typing();
        self.watched_chat = None;
        self.mapping = baileys_mapping::Mapping::default();
        self.archive.begin_batch()?;
        self.archive.clear()?;
        // The running bridge retains the store id and its sequence counter
        // when logout empties its outbox.
        self.archive.end_batch()?;
        self.link(LinkStatus::LoggedOut);
        Ok(())
    }

    fn response(&mut self, request: Request, value: &Value) -> crate::archive::Result<Action> {
        let ok = value.get("ok");
        match request {
            Request::Ack | Request::Connect if ok.is_none() => return Ok(Action::Retry),
            Request::Pair(phone) if !self.link.is_connected() => {
                if let Some(code) = ok.and_then(|value| string(&value["code"])) {
                    let qr = match &self.link {
                        LinkStatus::Unlinked { qr, .. } => qr.clone(),
                        _ => None,
                    };
                    self.link(LinkStatus::Unlinked {
                        qr,
                        pair_code: Some(code),
                        pairing_phone: Some(phone),
                    });
                } else {
                    self.ui.emit(Event::Error(
                        gettext(
                            self.locale,
                            "Could not request a pairing code from WhatsApp.",
                        )
                        .into_owned(),
                    ));
                }
            }
            Request::Send(mut message) if !matches!(self.link, LinkStatus::LoggedOut) => {
                if let Some(timestamp) = ok
                    .and_then(|value| value["ts"].as_i64())
                    .filter(|ts| *ts > 0)
                {
                    message["ts"] = json!(timestamp);
                }
                self.finish_send(message, ok.is_some())?;
            }
            Request::Logout { remove: true } => return Ok(Action::Remove),
            Request::Logout { remove: false } => {
                if ok.is_some() && !matches!(self.link, LinkStatus::LoggedOut) {
                    self.logged_out()?;
                } else if ok.is_none() {
                    self.ui.emit(Event::Error(
                        gettext(self.locale, "Could not unlink this device from WhatsApp.")
                            .into_owned(),
                    ));
                }
            }
            _ => {}
        }
        Ok(Action::Continue)
    }

    fn finish_interrupted_sends(&mut self, bridge: &mut Bridge) -> crate::archive::Result<()> {
        if !matches!(self.link, LinkStatus::LoggedOut) {
            for (_, (request, _)) in bridge.pending.drain() {
                if let Request::Send(message) = request {
                    self.finish_send(message, false)?;
                }
            }
        }
        Ok(())
    }

    fn finish_send(&mut self, mut message: Value, confirmed: bool) -> crate::archive::Result<()> {
        let chat = message["chat"].as_str().unwrap_or_default();
        let id = message["id"].as_str().unwrap_or_default();
        if let Some(existing) = self.archive.message(chat, id)? {
            // A richer bridge echo or receipt may precede the RPC response.
            if confirmed || existing.status == Delivery::Pending {
                if confirmed && let Some(timestamp) = message["ts"].as_i64() {
                    self.archive.restamp_sent(chat, id, timestamp)?;
                }
                self.archive.set_status(
                    chat,
                    id,
                    if confirmed {
                        Delivery::Sent
                    } else {
                        Delivery::Failed
                    },
                    now(),
                )?;
                if let Some(row) = self.archive.message(chat, id)? {
                    self.ui.emit(Event::MessageUpdated(Box::new(row)));
                }
                self.emit_chat(chat)?;
            }
        } else {
            message["status"] = json!(if confirmed { 2 } else { 0 });
            for event in persist(
                &self.archive,
                &json!({
                    "event": "messages", "messages": [message], "origin": "live",
                }),
            )? {
                self.ui.emit(event);
            }
        }
        if !confirmed {
            self.ui.emit(Event::Error(
                gettext(self.locale, "WhatsApp did not confirm the message.").into_owned(),
            ));
        }
        Ok(())
    }

    fn command(
        &mut self,
        command: Command,
        bridge: Option<&mut Bridge>,
    ) -> crate::archive::Result<Action> {
        match command {
            Command::Shutdown => return Ok(Action::Stop),
            Command::SetLocale(locale) => self.locale = locale,
            Command::Reconnect | Command::Relink | Command::Resumed => {
                if matches!(self.link, LinkStatus::LoggedOut)
                    && let Some(bridge) = bridge
                {
                    self.link(LinkStatus::Connecting);
                    bridge.ask("connect", json!({}), Request::Connect);
                } else {
                    return Ok(Action::Restart);
                }
            }
            Command::PairWithPhone(phone) => {
                if let Some(bridge) =
                    bridge.filter(|_| matches!(self.link, LinkStatus::Unlinked { .. }))
                {
                    bridge.ask("pair", json!({ "phone": phone }), Request::Pair(phone));
                } else {
                    self.ui.emit(Event::Error(
                        gettext(
                            self.locale,
                            "Wait for the WhatsApp linking screen before requesting a pairing code.",
                        )
                        .into_owned(),
                    ));
                }
            }
            Command::Unlink | Command::RemoveAccount => {
                let remove = matches!(command, Command::RemoveAccount);
                if let Some(bridge) = bridge {
                    bridge.ask("logout", json!({}), Request::Logout { remove });
                } else if remove {
                    return Ok(Action::Remove);
                } else {
                    self.ui.emit(Event::Error(
                        gettext(
                            self.locale,
                            "The bridge is unavailable. Reconnect before unlinking.",
                        )
                        .into_owned(),
                    ));
                }
            }
            Command::SendText {
                chat,
                text,
                quoting,
                mentions,
                ..
            } => {
                if let Some(bridge) = bridge.filter(|_| self.link.is_connected()) {
                    // Bridge v1 only accepts a quoted message from the destination chat.
                    let quoted = if let Some(quote) = &quoting {
                        self.archive.message(&chat, &quote.id)?
                    } else {
                        None
                    };
                    if quoting.as_ref().is_some_and(|quote| {
                        quote.source_chat(&chat) != chat
                            || quoted.as_ref().is_none_or(|row| {
                                matches!(row.content, crate::model::Content::Revoked)
                            })
                    }) {
                        self.refuse_text(chat, text, quoting, Refusal::QuoteUnavailable);
                        return Ok(Action::Continue);
                    }
                    let id = message_id();
                    let fresh = self.archive.messages(&chat, None, 1)?.is_empty();
                    let quote = quoting.as_ref().map(|quote| &quote.id);
                    let fallback = json!({
                        "chat": chat, "id": id, "text": text, "ts": now(), "kind": "text",
                        "fromMe": true, "sender": self.me,
                        "quote": quoted.map(|row| json!({ "id": row.id, "sender": row.sender,
                            "text": row.content.summary() })),
                        "mentions": mentions.iter().filter_map(|id| id.split_once('@').map(|(user, _)| json!({ "id": id, "user": user }))).collect::<Vec<_>>(),
                    });
                    bridge.ask("send", json!({ "chat": chat, "id": id, "text": text, "quote": quote, "mentions": mentions, "fresh": fresh }), Request::Send(fallback));
                } else {
                    self.refuse_text(chat, text, quoting, Refusal::Offline);
                }
            }
            Command::LoadChat { chat, before } => {
                if before.is_none() && self.watched_chat.as_deref() != Some(chat.as_str()) {
                    self.clear_watched_typing();
                    self.watched_chat = Some(chat.clone());
                    if let Some(bridge) = bridge.filter(|_| self.link.is_connected()) {
                        bridge.ask("watch", json!({ "chats": [chat] }), Request::Quiet);
                    }
                }
                let mut messages = self.archive.messages(
                    &chat,
                    before.as_ref().map(|(time, id)| (*time, id.as_str())),
                    PAGE_SIZE + 1,
                )?;
                let complete = messages.len() <= PAGE_SIZE;
                if !complete {
                    messages.remove(0);
                }
                self.ui.emit(Event::Messages {
                    chat,
                    messages,
                    older: before.is_some(),
                    complete,
                });
            }
            Command::EnsureChat { chat, name } => {
                self.archive.ensure_chat(&chat, &name)?;
                self.emit_chat(&chat)?;
            }
            Command::SaveDraft { chat, text } => self.archive.set_draft(&chat, &text, now())?,
            Command::MarkRead { chat, receipts } => {
                let current = self.archive.chat(&chat)?;
                if let Some(current) =
                    current.filter(|current| current.unread > 0 || current.marked_unread)
                {
                    if let Some(bridge) = bridge.filter(|_| receipts && self.link.is_connected()) {
                        let ids: Vec<_> = self
                            .archive
                            .unread_incoming(&chat, current.unread.min(1000))?
                            .into_iter()
                            .map(|(id, _)| id)
                            .collect();
                        if !ids.is_empty() {
                            bridge.ask("read", json!({ "chat": chat, "ids": ids }), Request::Quiet);
                        }
                    }
                    self.archive.mark_read(&chat)?;
                    self.emit_chat(&chat)?;
                }
            }
            Command::Composing { chat, composing } => {
                if let Some(bridge) = bridge.filter(|_| self.link.is_connected()) {
                    bridge.ask(
                        "typing",
                        json!({ "chat": chat, "active": composing }),
                        Request::Quiet,
                    );
                }
            }
            Command::WatchReceipts(Some((chat, message))) => {
                let recipients = self.archive.receipts(&chat, &message)?;
                self.ui.emit(Event::Receipts(crate::model::MessageReceipts {
                    chat,
                    message,
                    recipients,
                }));
            }
            Command::SetOnline(online) => {
                self.online = online;
                if let Some(bridge) = bridge.filter(|_| self.link.is_connected()) {
                    bridge.ask("presence", json!({ "online": online }), Request::Quiet);
                }
            }
            command => reject_command(self.ui, self.locale, Some(&self.archive), command)?,
        }
        Ok(Action::Continue)
    }

    fn emit_chat(&self, chat: &str) -> crate::archive::Result<()> {
        if let Some(row) = self.archive.chat(chat)? {
            self.ui.emit(Event::ChatUpdated(Box::new(row)));
        }
        Ok(())
    }

    fn clear_watched_typing(&mut self) {
        if let Some(chat) = &self.watched_chat {
            let clear =
                json!({ "event": "presence", "chat": chat, "online": false, "typing": false });
            for event in self.mapping.events(&clear) {
                if matches!(event, Event::Typing { activity: None, .. }) {
                    self.ui.emit(event);
                }
            }
        }
    }

    fn refuse_text(
        &self,
        chat: String,
        text: String,
        quoting: Option<ReplyTarget>,
        reason: Refusal,
    ) {
        self.ui.emit(Event::SendRefused {
            chat,
            quoting,
            unsent: Unsent::Text(text),
            reason,
        });
    }
}

/// Complete requests using the same events as the UI's normal failure paths.
/// The archive is optional because commands can also arrive while it is locked.
fn reject_command(
    ui: &Ui,
    locale: Locale,
    archive: Option<&Archive>,
    command: Command,
) -> crate::archive::Result<()> {
    use Command::*;

    let unavailable = || {
        gettext(
            locale,
            "This action is not available in this version of ZapFast.",
        )
        .into_owned()
    };
    let refuse_send = |chat, quoting, unsent| {
        ui.emit(Event::SendRefused {
            chat,
            quoting,
            unsent,
            reason: Refusal::Unavailable,
        });
    };

    match command {
        SendFiles {
            chat,
            paths,
            documents,
            view_once,
            caption,
            quoting,
            ..
        } => {
            refuse_send(
                chat,
                quoting,
                Unsent::Files {
                    paths,
                    documents,
                    view_once,
                    caption,
                },
            );
        }
        SendImage {
            chat,
            width,
            height,
            rgba,
            view_once,
            caption,
            quoting,
            ..
        } => {
            refuse_send(
                chat,
                quoting,
                Unsent::Image {
                    width,
                    height,
                    rgba,
                    view_once,
                    caption,
                },
            );
        }
        SendVoice {
            chat,
            samples,
            quoting,
        } => refuse_send(chat, quoting, Unsent::Voice(samples)),
        SendLocation {
            chat,
            latitude,
            longitude,
            quoting,
        } => {
            refuse_send(
                chat,
                quoting,
                Unsent::Location {
                    latitude,
                    longitude,
                },
            );
        }
        SendSticker { chat, quoting, .. } if quoting.is_some() => {
            refuse_send(chat, quoting, Unsent::Sticker);
        }
        SendGif { chat, quoting, .. } if quoting.is_some() => {
            refuse_send(chat, quoting, Unsent::Gif);
        }
        // Text is supported, but reaches here if opening the archive failed.
        SendText {
            chat,
            text,
            quoting,
            ..
        } => ui.emit(Event::SendRefused {
            chat,
            quoting,
            unsent: Unsent::Text(text),
            reason: Refusal::Offline,
        }),
        EditText { chat, id, text, .. } => {
            ui.emit(Event::EditRefused { chat, id, text });
            ui.unavailable(locale);
        }
        CreatePoll { chat, .. } => ui.emit(Event::PollCreated {
            chat,
            error: Some(unavailable()),
        }),
        VotePoll { chat, message, .. } => {
            ui.emit(Event::PollVoted {
                chat,
                message,
                error: Some(unavailable()),
            });
        }
        ReplyInteractive { chat, message, .. } => {
            ui.emit(Event::InteractiveReplyState {
                chat,
                message,
                pending: false,
            });
            ui.unavailable(locale);
        }
        SendStatusText { attempt, .. } | SendStatusImage { attempt, .. } => {
            ui.emit(Event::StatusFailed {
                attempt,
                error: unavailable(),
            });
        }
        StartCall {
            chat,
            video,
            generation,
            ..
        } => {
            ui.emit(Event::Call(Box::new(
                crate::calls::CallUpdate::placing(generation, chat, video).not_placed(),
            )));
            ui.unavailable(locale);
        }
        JoinCallLink {
            video, generation, ..
        } => {
            ui.emit(Event::Call(Box::new(
                crate::calls::CallUpdate::placing(generation, String::new(), video).not_placed(),
            )));
            ui.unavailable(locale);
        }
        ClearCallLog { .. } => ui.emit(Event::CallLogClearFailed),
        SetAccountPrivacy { kind, .. } => {
            ui.emit(Event::AccountPrivacyFailed { kind });
            ui.unavailable(locale);
        }
        SetMuted(chat, _)
        | SetLocked(chat, _)
        | SetPinned(chat, _)
        | SetFavorite(chat, _)
        | MarkUnread(chat)
        | LeaveGroup { chat, .. }
        | SetChatSound { chat, .. }
        | SetChatVoiceSpeed { chat, .. } => {
            if let Some(archive) = archive
                && let Some(row) = archive.chat(&chat)?
            {
                ui.emit(Event::ChatUpdated(Box::new(row)));
            }
            ui.unavailable(locale);
        }
        SetDisappearingTimer { chat, .. } => {
            ui.emit(Event::TimerSaving {
                chat,
                saving: false,
            });
            ui.unavailable(locale);
        }
        SetGroupName { chat, .. }
        | SetGroupDescription { chat, .. }
        | SetGroupPicture { chat, .. } => {
            ui.emit(Event::GroupSaving {
                chat,
                saving: false,
            });
            ui.unavailable(locale);
        }
        CreateGroup { request, .. } => {
            ui.emit(Event::GroupCreated {
                request,
                result: Err(crate::new_group::CreateFailure::Failed),
            });
            ui.unavailable(locale);
        }
        GroupInviteLink { chat, reset } => {
            ui.emit(Event::GroupInviteLink {
                chat,
                reset,
                result: Err(crate::group_admin::Failure::Failed),
            });
            ui.unavailable(locale);
        }
        AddGroupMembers { chat, .. } => {
            ui.emit(Event::GroupMembersAdded {
                chat,
                result: Err(crate::group_admin::Failure::Failed),
            });
            ui.unavailable(locale);
        }
        JoinCommunitySubgroup {
            community,
            subgroup,
        } => {
            ui.emit(Event::SubgroupJoined {
                community,
                subgroup,
                error: Some(unavailable()),
            });
        }
        NewContact { request, .. } => ui.emit(Event::ContactFailed {
            request,
            error: unavailable(),
        }),
        PreviewInvite(target) => ui.emit(Event::InvitePreview {
            target,
            result: Err(unavailable()),
        }),
        JoinInvite(target) => ui.emit(Event::InviteJoined {
            target,
            result: Err(unavailable()),
        }),
        ExportChat { request, .. } => {
            ui.emit(Event::ChatExportFinished {
                request,
                result: Err(unavailable()),
            });
        }
        LoadUntil { chat, .. } => {
            ui.emit(Event::HistoryUnavailable {
                chat,
                error: unavailable(),
            });
        }
        ReloadHistory { chat, .. } => {
            ui.emit(Event::OlderFetched {
                chat,
                more: false,
                silent: false,
            });
            ui.unavailable(locale);
        }
        Download {
            card,
            chat,
            message,
            manual,
        } => {
            ui.emit(Event::Media {
                card,
                chat,
                message,
                result: Err(unavailable()),
            });
            if manual {
                ui.unavailable(locale);
            }
        }
        DownloadMotion { chat, message } => {
            ui.emit(Event::Motion {
                chat,
                message,
                result: Err(unavailable()),
            });
        }
        AttachmentMissing {
            chat,
            message,
            card,
            ..
        } => {
            ui.emit(Event::Media {
                card,
                chat,
                message,
                result: Err(unavailable()),
            });
            ui.unavailable(locale);
        }
        InspectPicture { target, .. } => {
            ui.emit(Event::PictureInspected {
                target,
                result: Err(unavailable()),
            });
        }
        SamplePicture { target, .. } => {
            ui.emit(Event::PictureSampled {
                target,
                result: Err(unavailable()),
            });
        }
        ApplyPictureEdit { target, .. } => {
            ui.emit(Event::PictureEdited {
                target,
                result: Err(unavailable()),
            });
        }
        PreparePicturePreview { target, .. } => {
            ui.emit(Event::PicturePreviewReady {
                target,
                image: None,
            });
        }
        ViewStickerPack { .. } => ui.emit(Event::StickerPackPreview(Err(unavailable()))),
        SearchGifs {
            query,
            offset,
            request,
            ..
        } => ui.emit(Event::Gifs {
            query,
            offset,
            request,
            results: Err(crate::model::GifError {
                message: unavailable(),
                bad_key: false,
            }),
        }),
        ListChatShared { request, .. } => {
            ui.emit(Event::ChatShared {
                request,
                result: Err(unavailable()),
            });
        }
        CheckForUpdates => ui.emit(Event::UpdateChecked(Err(unavailable()))),
        InspectUpdate => ui.emit(Event::UpdateSupport(Err(unavailable()))),
        DownloadUpdate { .. } => ui.emit(Event::UpdateDownloaded(Err(unavailable()))),
        InstallUpdate { .. } => ui.emit(Event::UpdateInstalling(Err(unavailable()))),
        ClearMediaCache { token } => ui.emit(Event::StorageClearFailed {
            token,
            error: unavailable(),
        }),
        FetchLinkPreview { url } => ui.emit(Event::LinkPreview { url, preview: None }),
        FetchAccountPrivacy => ui.emit(Event::AccountPrivacy {
            values: Vec::new(),
            failed: true,
        }),
        FetchAvatar { id, full, .. } => {
            ui.emit(Event::Avatar {
                id,
                full,
                path: None,
                changed: false,
            });
        }
        SearchMessages { query } => {
            ui.emit(Event::SearchHits {
                query,
                messages: Vec::new(),
            });
        }
        SearchChatMessages { request, .. } => ui.emit(Event::ChatSearchFailed(request)),
        RecentStickers => ui.emit(Event::Stickers {
            favorites: Vec::new(),
            packs: Vec::new(),
            recent: Vec::new(),
            received: Vec::new(),
            emojis: HashMap::new(),
        }),
        RefreshCommunities => {
            let communities = archive
                .map(Archive::communities)
                .transpose()?
                .unwrap_or_default();
            ui.emit(Event::Communities(communities));
        }
        FetchOlder { chat, explicit } => {
            ui.emit(Event::OlderFetched {
                chat,
                more: false,
                silent: false,
            });
            if explicit {
                ui.unavailable(locale);
            }
        }

        // User actions with no pending result or recoverable payload.
        SendContact { .. }
        | SendSticker { .. }
        | SendGif { .. }
        | SendStickerPack { .. }
        | Forward { .. }
        | React { .. }
        | Revoke { .. }
        | DeleteLocal { .. }
        | SetArchived(..)
        | DeleteChat(_)
        | ClearChat(_)
        | SetStar { .. }
        | SetMessagePinned { .. }
        | SetBlocked { .. }
        | CreateLabel { .. }
        | UpdateLabel { .. }
        | DeleteLabel(_)
        | SetChatLabels { .. }
        | PickFiles { .. }
        | PickStatusImage { .. }
        | AnswerCall
        | DeclineCall
        | HangupCall
        | SetCallMuted(_)
        | SetCallSpeakerMuted(_)
        | SetCallCamera(_)
        | SetCallMicrophone(_)
        | SetCallSpeaker(_)
        | SetCallCameraDevice(_)
        | SaveSticker { .. }
        | RemoveRecentSticker { .. }
        | ForgetSticker { .. }
        | ImportStickerUrl { .. }
        | PickStickerArchive
        | PickNotificationSound { .. }
        | PickChatSound(_)
        | PickDownloadFolder
        | PickWallpaperImage
        | RemoveWallpaperImage
        | SetProfile { .. }
        | PickProfilePicture
        | SetProfilePicture(_)
        | PickGroupPicture(_)
        | PickNewGroupPicture
        | SetGroupPermission { .. }
        | ChangeGroupMember { .. }
        | SaveAttachmentAs { .. }
        | OpenLog(_)
        | ShowFileInFolder { .. }
        | SaveAttachments { .. }
        | PrepareClipboardImage(_)
        | DeleteStickerPack { .. }
        | AddStickerPack { .. }
        | PickStickerPicture
        | MakeSticker { .. }
        | CreateStickerPack { .. }
        | SetStickerPack { .. }
        | SaveContact { .. }
        | SetProxy(_)
        | PairWithPhone(_)
        | Unlink
        | StartOverArchive => ui.unavailable(locale),

        // Passive UI queries and settings replay can run on every chat or
        // account switch. They must not generate a stream of error toasts.
        FetchBlocklist
        | ForwardLimit { .. }
        | RefreshPoll { .. }
        | LoadPins(_)
        | LoadChatMedia { .. }
        | LoadStarred
        | RefreshCallDevices
        | LoadCallLog
        | LoadStatuses
        | FetchStatusMedia { .. }
        | FetchGifAnimation { .. }
        | LoadStorageStats { .. }
        | SetChatExportAllowed(_)
        | CancelChatExport
        | SetHistoryPrefetch { .. }
        | SetDownloadFolder(_)
        | SetPreferredDevices(_)
        | SetKeepChatsArchived(_)
        | AdoptSound { .. }
        | AdoptChatSounds
        | MarkStatusViewed { .. }
        | MarkPlayed { .. }
        | WatchReceipts(_)
        | Composing { .. }
        | SaveDraft { .. }
        | MarkRead { .. }
        | LoadChat { .. }
        | EnsureChat { .. }
        | RemoveAccount
        | Reconnect
        | Relink
        | Resumed
        | SetLocale(_)
        | SetOnline(_)
        | Shutdown => {}

        // Completion messages belong to the legacy worker's own jobs.
        BlocklistFetched { .. }
        | BlockedSet { .. }
        | PollHistoryFailed { .. }
        | PollCreated { .. }
        | PollVoted { .. }
        | PollDecoded { .. }
        | ChatExportTarget { .. }
        | ChatExportProgress { .. }
        | ChatExportFinished { .. }
        | ReadSyncFinished { .. }
        | UnreadSyncFinished { .. }
        | Starred { .. }
        | OlderSent { .. }
        | OlderFailed { .. }
        | GroupInfoFailed { .. }
        | EditSent { .. }
        | EditSettled { .. }
        | RevokeAccepted { .. }
        | RevokeFailed { .. }
        | MessageDeletedForMe { .. }
        | StatusPosted { .. }
        | StatusDownloaded { .. }
        | StatusFailed { .. }
        | FavoritePushed { .. }
        | FavoritesPushed
        | FavoritesRecovered { .. }
        | FirstNamesRecovered { .. }
        | BotNames { .. }
        | StarsRecovered { .. }
        | WasaRootsRecovered { .. }
        | FavoriteFetched { .. }
        | ChatSoundsAdopted(_)
        | TimerSet { .. }
        | GroupCreated { .. }
        | GroupManaged { .. }
        | GroupEdited { .. }
        | ProfileSaved { .. }
        | StickerPackImported { .. }
        | StickerPackViewed { .. }
        | StickerPicturePicked { .. }
        | StickerMade { .. }
        | PicturePreviewReady { .. }
        | PictureInspected { .. }
        | PictureSampled { .. }
        | PictureEdited { .. }
        | ContactSaved { .. }
        | ContactChecked { .. }
        | Archived { .. }
        | ChatDeleted { .. }
        | ChatCleared { .. }
        | MessagePinned { .. }
        | FavoritesSent { .. }
        | Sent { .. }
        | Downloaded { .. }
        | MotionDownloaded { .. }
        | StickerFetched { .. }
        | AvatarFetched { .. }
        | AvatarFailed { .. }
        | MeInfo { .. }
        | GifResults { .. }
        | GifAnimated { .. }
        | StorageMeasured { .. }
        | Picked { .. }
        | Outbound { .. }
        | StickerFiled { .. }
        | StickerUploadFailed { .. }
        | LearnNumbers(_)
        | GroupRecipients { .. }
        | ResolveMessageSecret { .. }
        | ReactionSent { .. }
        | GroupInfo { .. }
        | GroupCommunityMeta { .. }
        | CommunitiesLoaded { .. }
        | CommunitiesRefreshFailed { .. }
        | JoinSubgroupResult { .. }
        | PairCode { .. }
        | ReceiptsPrivacy { .. }
        | AccountPrivacy { .. }
        | AccountPrivacySaved { .. }
        | AccountPrivacyFailed { .. }
        | ChannelMutes(_)
        | ChannelNames { .. }
        | ChannelPictures(_)
        | InviteJoined { .. } => {}
    }
    Ok(())
}

fn hello_store(reply: &Value) -> Option<&str> {
    let hello = &reply["ok"];
    let store = hello["store"].as_str()?;
    (hello["protocol"].as_u64() == Some(PROTOCOL) && !store.is_empty()).then_some(store)
}

fn string(value: &Value) -> Option<String> {
    value.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn now() -> i64 {
    timestamp().as_secs() as i64
}

fn message_id() -> String {
    // Match the bridge host's client-generated message IDs.
    use std::hash::{BuildHasher, Hasher};
    let random = || {
        std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish()
    };
    format!("3EB0{:016X}{:02X}", random() ^ now() as u64, random() as u8)
}

fn persist(archive: &Archive, value: &Value) -> crate::archive::Result<Vec<Event>> {
    let mut output = Vec::new();
    let kind = value["event"].as_str();
    match kind {
        Some("status") => return persist_status(archive, value),
        Some("delete" | "mark")
            if kind == Some("delete") || value["gone"].as_bool() == Some(true) =>
        {
            if let (Some(chat), Some(id)) = (value["chat"].as_str(), value["id"].as_str()) {
                archive.delete_message(chat, id)?;
                output.push(Event::MessageDeleted {
                    chat: chat.into(),
                    id: id.into(),
                });
            }
            return Ok(output);
        }
        Some("chatGone") => {
            if let Some(chat) = value["chat"].as_str() {
                archive.delete_chat(chat)?;
                output.push(Event::ChatRemoved { chat: chat.into() });
            }
            return Ok(output);
        }
        Some("chatCleared") => {
            if let Some(chat) = value["chat"].as_str() {
                archive.clear_chat(chat)?;
                output.push(Event::ChatCleared {
                    chat: chat.into(),
                    through: i64::MAX,
                    delete_starred: true,
                    kept_starred: false,
                });
            }
            return Ok(output);
        }
        _ => {}
    }
    // Durable state belongs to the archive, including receipts that precede
    // their messages. Avoid retaining a second copy of the account's history
    // in Mapping; its live instance holds the watched chat's typing state.
    let mapped = baileys_mapping::events(value);
    let unread: std::collections::HashSet<_> = mapped
        .iter()
        .filter_map(|event| match event {
            Event::Incoming { chat, message, .. } => Some((chat.clone(), message.id.clone())),
            _ => None,
        })
        .collect();
    for event in mapped {
        match event {
            Event::ChatUpdated(chat) if kind == Some("chats") => {
                if let Some(row) = persist_chat(archive, value, *chat)? {
                    output.push(Event::ChatUpdated(Box::new(row)));
                }
            }
            Event::Contacts(contacts) => {
                for contact in &contacts {
                    archive.upsert_contact(contact)?;
                }
                output.push(Event::Contacts(archive.contacts()?));
            }
            Event::Messages {
                chat,
                messages,
                older,
                complete,
            } => {
                archive.ensure_chat(&chat, crate::model::phone_of(&chat).unwrap_or(&chat))?;
                let origin = value["origin"].as_str();
                let mut incoming = Vec::new();
                let mut stored = Vec::new();
                for message in messages {
                    let is_new = archive.message(&chat, &message.id)?.is_none();
                    archive.insert_message(&message, None)?;
                    if message.from_me && ChatKind::from_id(&chat) == ChatKind::Direct {
                        archive.settle_direct(&chat, &message.id)?;
                    }
                    if let Some(row) = archive.message(&chat, &message.id)? {
                        if is_new && unread.contains(&(chat.clone(), row.id.clone())) {
                            incoming.push(row.clone());
                        }
                        stored.push(row);
                    }
                }
                if let Some(chat_row) = archive.chat(&chat)? {
                    if !incoming.is_empty() {
                        archive.set_unread(
                            &chat,
                            chat_row.unread.saturating_add(incoming.len() as u32),
                        )?;
                    }
                    output.push(Event::ChatUpdated(Box::new(
                        archive.chat(&chat)?.unwrap_or(chat_row),
                    )));
                }
                output.push(Event::Messages {
                    chat: chat.clone(),
                    messages: stored,
                    older,
                    complete,
                });
                for message in incoming {
                    output.push(Event::Incoming {
                        chat: chat.clone(),
                        message: Box::new(message),
                        notify: origin == Some("live"),
                    });
                }
            }
            Event::Receipts(mut receipts) => {
                let direct = ChatKind::from_id(&receipts.chat) == ChatKind::Direct;
                for recipient in &receipts.recipients {
                    for (status, at) in [
                        (Delivery::Delivered, recipient.delivered_at),
                        (Delivery::Read, recipient.read_at),
                        (Delivery::Played, recipient.played_at),
                    ] {
                        if let Some(at) = at {
                            archive.file_receipt(
                                &receipts.chat,
                                &receipts.message,
                                &recipient.id,
                                status,
                                at,
                            )?;
                        }
                    }
                }
                if direct {
                    if archive
                        .settle_direct(&receipts.chat, &receipts.message)?
                        .is_some()
                    {
                        if let Some(message) = archive.message(&receipts.chat, &receipts.message)? {
                            output.push(Event::MessageUpdated(Box::new(message)));
                        }
                        if let Some(chat) = archive.chat(&receipts.chat)? {
                            output.push(Event::ChatUpdated(Box::new(chat)));
                        }
                    }
                } else {
                    receipts.recipients = archive.receipts(&receipts.chat, &receipts.message)?;
                    output.push(Event::Receipts(receipts));
                }
            }
            // Chat and message snapshots come from the archive. Receipts
            // update those rows once, through settle_direct above.
            Event::Incoming { .. } | Event::ChatUpdated(_) | Event::MessageUpdated(_) => {}
            event => output.push(event),
        }
    }
    Ok(output)
}

fn persist_chat(
    archive: &Archive,
    value: &Value,
    mut chat: Chat,
) -> crate::archive::Result<Option<Chat>> {
    let patch = value["chats"].as_array().and_then(|chats| {
        chats
            .iter()
            .find(|row| row["id"].as_str() == Some(chat.id.as_str()))
    });
    if let Some(previous) = archive.chat(&chat.id)?
        && let Some(patch) = patch
    {
        if patch.get("name").is_none() {
            chat.name = previous.name;
            chat.group_subject_known = previous.group_subject_known;
        }
        if patch.get("pinned").is_none() {
            chat.pinned = previous.pinned;
            chat.pinned_at = previous.pinned_at;
        }
        if patch.get("archived").is_none() {
            chat.archived = previous.archived;
        }
        if patch.get("mutedUntil").is_none() {
            chat.muted_until = previous.muted_until;
        }
    }
    archive.upsert_chat(&chat)?;
    if patch.is_some_and(|patch| patch.get("unread").is_some()) {
        archive.set_unread(&chat.id, chat.unread)?;
        archive.set_marked_unread(&chat.id, chat.marked_unread)?;
    }
    if patch.is_some_and(|patch| patch.get("disappearing").is_some())
        && let Some(seconds) = chat.ephemeral_expiration
    {
        archive.set_ephemeral(&chat.id, seconds, now())?;
    }
    archive.chat(&chat.id)
}

fn persist_status(archive: &Archive, value: &Value) -> crate::archive::Result<Vec<Event>> {
    let mut events = Vec::new();
    for update in value["updates"].as_array().into_iter().flatten() {
        let (Some(chat), Some(id), Some(status)) = (
            update["chat"].as_str(),
            update["id"].as_str(),
            update["status"].as_u64(),
        ) else {
            continue;
        };
        let status = match status {
            0 => Delivery::Failed,
            1 => Delivery::Pending,
            2 => Delivery::Sent,
            3 => Delivery::Delivered,
            4 => Delivery::Read,
            _ => continue,
        };
        if let Some(mut message) = archive.message(chat, id)?
            && message.from_me
            && match (message.status, status) {
                (Delivery::Failed, _) => status >= Delivery::Sent && status != Delivery::Failed,
                (_, Delivery::Failed) => message.status == Delivery::Pending,
                (previous, next) => previous < next,
            }
        {
            // A status-only frame establishes the ticks, not when they happened.
            message.status = status;
            archive.insert_message(&message, None)?;
            events.push(Event::MessageUpdated(Box::new(message)));
            if let Some(chat) = archive.chat(chat)? {
                events.push(Event::ChatUpdated(Box::new(chat)));
            }
        }
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "10000001@s.whatsapp.net";

    #[test]
    fn hello_requires_the_matching_protocol_and_a_store_identity() {
        assert_eq!(
            hello_store(&json!({ "ok": { "protocol": 1, "store": "fixture" } })),
            Some("fixture")
        );
        assert_eq!(
            hello_store(&json!({ "ok": { "protocol": 2, "store": "fixture" } })),
            None
        );
        assert_eq!(
            hello_store(&json!({ "ok": { "protocol": 1, "store": "" } })),
            None
        );
    }

    #[test]
    fn durable_messages_update_the_archive_and_do_not_notify_on_replay() {
        let archive = Archive::in_memory().unwrap();
        let frame = json!({
            "event": "messages", "origin": "live", "seq": 4,
            "messages": [{ "chat": CHAT, "id": "fixture-text", "fromMe": false,
                           "kind": "text", "text": "Synthetic text", "status": 2, "ts": 123 }],
        });
        let events = persist(&archive, &frame).unwrap();
        assert_eq!(archive.chat(CHAT).unwrap().unwrap().unread, 1);
        assert_eq!(archive.messages(CHAT, None, 10).unwrap().len(), 1);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::Incoming { notify: true, .. }))
                .count(),
            1
        );
        // A new process or a cache eviction may no longer remember the row.
        let replay = persist(&archive, &frame).unwrap();
        assert!(
            !replay
                .iter()
                .any(|event| matches!(event, Event::Incoming { .. }))
        );
        assert_eq!(archive.chat(CHAT).unwrap().unwrap().unread, 1);
    }

    #[test]
    fn sparse_chat_patches_preserve_the_saved_name_and_flags() {
        let archive = Archive::in_memory().unwrap();
        persist(&archive, &json!({
            "event": "chats", "chats": [{ "id": CHAT, "name": "Fixture", "archived": true, "pinned": true }],
        })).unwrap();
        persist(
            &archive,
            &json!({
                "event": "chats", "chats": [{ "id": CHAT, "unread": -1 }],
            }),
        )
        .unwrap();
        let chat = archive.chat(CHAT).unwrap().unwrap();
        assert_eq!(chat.name, "Fixture");
        assert!(chat.archived && chat.pinned && chat.marked_unread);
    }

    #[test]
    fn store_replacement_resets_the_replay_cursor() {
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        assert_eq!(worker.resume_sequence("first").unwrap(), 0);
        worker.archive.set_meta(SEQUENCE_KEY, "42").unwrap();
        assert_eq!(worker.resume_sequence("first").unwrap(), 42);
        assert_eq!(worker.resume_sequence("replacement").unwrap(), 0);
    }

    #[test]
    fn bridge_toasts_follow_a_locale_change() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        worker
            .command(Command::SetLocale(Locale::Dutch), None)
            .unwrap();
        worker.command(Command::Unlink, None).unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Error(message) if message == "De verbindingsservice is niet beschikbaar. Maak opnieuw verbinding voordat je dit apparaat ontkoppelt."
        ));
    }

    #[test]
    fn unsupported_file_send_returns_only_the_refused_draft() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let target = ReplyTarget::from("quoted-message");
        let path = PathBuf::from("fixture.jpg");
        worker
            .command(
                Command::SendFiles {
                    chat: CHAT.into(),
                    paths: vec![path.clone()],
                    documents: false,
                    view_once: true,
                    caption: Some("fixture caption".into()),
                    mentions: Vec::new(),
                    quoting: Some(target.clone()),
                },
                None,
            )
            .unwrap();
        let events: Vec<_> = received.try_iter().collect();
        assert!(matches!(
            events.as_slice(),
            [Event::SendRefused { chat, quoting: Some(quote),
                unsent: Unsent::Files { paths, documents: false, view_once: true, caption: Some(caption) },
                reason: Refusal::Unavailable }]
                if chat == CHAT && quote == &target && paths.as_slice() == std::slice::from_ref(&path)
                    && caption == "fixture caption"
        ));
    }

    #[test]
    fn unsupported_cache_clear_returns_a_failure_for_the_request() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::Dutch);
        worker
            .command(Command::ClearMediaCache { token: 7 }, None)
            .unwrap();
        let events: Vec<_> = received.try_iter().collect();
        assert!(matches!(
            events.as_slice(),
            [Event::StorageClearFailed { token: 7, error }]
                if error == "Deze actie is niet beschikbaar in deze versie van ZapFast."
        ));
    }

    #[test]
    fn refusal_unwinds_an_optimistic_chat_change_and_a_pending_status() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        worker.archive.ensure_chat(CHAT, "Fixture").unwrap();
        worker
            .command(Command::SetLocked(CHAT.into(), true), None)
            .unwrap();
        worker
            .command(
                Command::SendStatusText {
                    attempt: 17,
                    text: "synthetic status".into(),
                    background: 0,
                },
                None,
            )
            .unwrap();
        let events: Vec<_> = received.try_iter().collect();
        assert!(matches!(
            events.as_slice(),
            [Event::ChatUpdated(chat), Event::Error(_), Event::StatusFailed { attempt: 17, error }]
                if chat.id == CHAT && !chat.locked && !error.is_empty()
        ));
    }

    #[test]
    fn automatic_requests_do_not_toast_but_manual_download_gets_feedback() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let download = |manual| Command::Download {
            manual,
            card: Some(0),
            chat: CHAT.into(),
            message: "fixture".into(),
        };
        for command in [
            Command::FetchAvatar {
                id: CHAT.into(),
                full: true,
                force: false,
            },
            Command::FetchAccountPrivacy,
            Command::RefreshCommunities,
            Command::FetchOlder {
                chat: CHAT.into(),
                explicit: false,
            },
            Command::SetPreferredDevices(Default::default()),
            download(false),
        ] {
            worker.command(command, None).unwrap();
        }
        let quiet: Vec<_> = received.try_iter().collect();
        assert!(quiet.iter().all(|event| !matches!(event, Event::Error(_))));
        assert!(quiet.iter().any(|event| matches!(
            event,
            Event::Media {
                card: Some(0),
                result: Err(_),
                ..
            }
        )));
        assert!(quiet.iter().any(|event| matches!(
            event,
            Event::OlderFetched {
                more: false,
                silent: false,
                ..
            }
        )));

        worker.command(download(true), None).unwrap();
        let manual: Vec<_> = received.try_iter().collect();
        assert!(matches!(
            manual.as_slice(),
            [Event::Media { result: Err(_), .. }, Event::Error(_)]
        ));
    }

    #[test]
    fn group_typing_remembers_its_sender_until_the_link_is_reset() {
        const GROUP: &str = "10000000@g.us";
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        worker.set_account("10000002@s.whatsapp.net").unwrap();
        let start = json!({
            "event": "presence", "chat": GROUP, "participant": CHAT, "online": true, "typing": true,
        });
        let stop = json!({
            "event": "presence", "chat": GROUP, "online": false, "typing": false,
        });
        let clears_sender = |event: &Event| matches!(event, Event::Typing { sender, activity: None, .. } if sender == CHAT);
        worker.mapping.events(&start);
        assert!(worker.mapping.events(&stop).iter().any(clears_sender));
        worker.mapping.events(&start);
        worker.set_account("10000003@s.whatsapp.net").unwrap();
        assert!(!worker.mapping.events(&stop).iter().any(clears_sender));
    }

    #[test]
    fn direct_receipt_before_message_is_settled_once_in_the_archive() {
        let archive = Archive::in_memory().unwrap();
        persist(&archive, &json!({
            "event": "receipts",
            "updates": [{ "chat": CHAT, "id": "sent", "person": CHAT, "delivered": 11, "read": 12 }],
        })).unwrap();
        // A service restart or cache eviction between the two frames must
        // preserve the receipt, independently of the mapping's live state.
        persist(
            &archive,
            &json!({
                "event": "messages", "origin": "history",
                "messages": [{ "chat": CHAT, "id": "sent", "fromMe": true,
                               "kind": "text", "text": "Fixture", "status": 2, "ts": 10 }],
            }),
        )
        .unwrap();
        let row = archive.message(CHAT, "sent").unwrap().unwrap();
        assert_eq!(row.status, Delivery::Read);
        assert_eq!(row.delivered_at, Some(11));
        assert_eq!(row.read_at, Some(12));
        assert!(archive.receipts(CHAT, "sent").unwrap().is_empty());
    }

    #[test]
    fn group_receipt_frames_merge_in_one_archive_snapshot() {
        let archive = Archive::in_memory().unwrap();
        let group = "10000000@g.us";
        let receipt = |person, read| {
            json!({
                "event": "receipts",
                "updates": [{ "chat": group, "id": "sent", "person": person, "read": read }],
            })
        };
        persist(&archive, &receipt(CHAT, 11)).unwrap();
        let events = persist(&archive, &receipt("10000002@s.whatsapp.net", 12)).unwrap();
        let [Event::Receipts(receipts)] = events.as_slice() else {
            panic!("expected one merged group receipt snapshot");
        };
        assert_eq!(receipts.recipients.len(), 2);
        assert_eq!(receipts.recipients[0].read_at, Some(11));
        assert_eq!(receipts.recipients[1].read_at, Some(12));
    }

    #[tokio::test]
    async fn subprocess_replays_before_hello_sends_text_and_shuts_down_cleanly() {
        let node = PathBuf::from(if cfg!(windows) { "node.exe" } else { "node" });
        if std::process::Command::new(&node)
            .arg("--version")
            .output()
            .is_err()
        {
            return; // This synthetic subprocess requires a JS runtime on PATH.
        }
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("fixture.mjs");
        std::fs::write(
            &script,
            r#"
import { createInterface } from 'node:readline';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
const emit = value => process.stdout.write(JSON.stringify(value) + '\n');
let acknowledged = false;
createInterface({ input: process.stdin }).on('line', line => {
  const { id, method, params } = JSON.parse(line);
  let ok = null;
  if (method === 'hello') {
    emit({ event: 'chats', seq: 1, chats: [{ id: '10000001@s.whatsapp.net', name: 'Fixture' }] });
    ok = { protocol: 1, store: 'fixture-store' };
  } else if (method === 'ack') {
    acknowledged ||= params.seq === 1;
  } else if (method === 'connect') {
    emit({ event: 'connection', state: 'pairing', qr: 'synthetic-fixture' });
    emit({ event: 'connection', state: 'open', user: { id: '10000002@s.whatsapp.net' } });
    emit({ event: 'messages', seq: 2, origin: 'history', messages: [{
      chat: '10000001@s.whatsapp.net', id: 'incoming', fromMe: false,
      ts: 10, kind: 'text', text: 'Synthetic inbound', status: 2
    }] });
  } else if (method === 'send') {
    if (!params.id.startsWith('3EB0') || params.chat !== '10000001@s.whatsapp.net' ||
        params.text !== 'Synthetic outbound') throw new Error('unexpected send');
    ok = { ts: 11 };
  } else if (method === 'shutdown') {
    if (acknowledged) writeFileSync(join(process.argv[2], 'stopped'), 'ok');
    emit({ id, ok });
    process.exit(0);
    return;
  }
  emit({ id, ok });
});
"#,
        )
        .unwrap();
        let config = Config {
            node,
            script,
            data: temp.path().into(),
        };
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        let (send, mut commands) = mpsc::unbounded_channel();
        let drive = async {
            let mut saw_qr = false;
            loop {
                for event in received.try_iter() {
                    match event {
                        Event::Link(LinkStatus::Unlinked { qr: Some(qr), .. }) => {
                            saw_qr = qr == "synthetic-fixture";
                        }
                        Event::Link(LinkStatus::Connected) => {
                            assert!(saw_qr);
                            send.send(Command::SendText {
                                chat: CHAT.into(),
                                text: "Synthetic outbound".into(),
                                quoting: None,
                                mentions: Vec::new(),
                                preview: None,
                            })
                            .unwrap();
                        }
                        Event::Messages { messages, .. }
                            if messages.iter().any(|row| row.from_me) =>
                        {
                            send.send(Command::Shutdown).unwrap();
                            return;
                        }
                        _ => {}
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let (action, ()) = timeout(Duration::from_secs(12), async {
            tokio::join!(worker.run(&config, &mut commands), drive)
        })
        .await
        .unwrap();
        assert!(matches!(action.unwrap(), Action::Stop));
        assert_eq!(worker.archive.chat(CHAT).unwrap().unwrap().name, "Fixture");
        let messages = worker.archive.messages(CHAT, None, 10).unwrap();
        assert_eq!(messages.len(), 2);
        assert!(!messages[0].from_me && messages[1].from_me);
        assert_eq!(messages[1].timestamp, 11);
        assert_eq!(messages[1].status, Delivery::Sent);
        assert_eq!(
            std::fs::read_to_string(temp.path().join("stopped")).unwrap(),
            "ok"
        );
    }
}
