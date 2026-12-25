//! The supervisor against a bridge that crashes, hangs and talks nonsense.
use dak::engine::{self, Command, Config, Update};
use dak::protocol::Link;
use dak::store::Store;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const CHAT: &str = "1@s.whatsapp.net";

struct Rig {
    dir: tempfile::TempDir,
    commands: UnboundedSender<Command>,
    updates: UnboundedReceiver<Update>,
    thread: Option<std::thread::JoinHandle<()>>,
    view: Store,
}

fn rig(mode: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("dak.db");
    let store = Store::open(&db).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake.mjs");
    let config = Config {
        program: "node".into(),
        args: vec![script.to_string_lossy().into(), dir.path().to_string_lossy().into(), mode.into()],
        data: dir.path().into(),
        patience: Duration::from_secs(3),
        first_backoff: Duration::from_millis(50),
    };
    let (ui, updates) = unbounded_channel();
    let (commands, rx) = unbounded_channel();
    let thread = Some(std::thread::spawn(move || engine::run(config, store, ui, rx)));
    Rig { view: Store::open(&db).unwrap(), dir, commands, updates, thread }
}

impl Rig {
    fn until(&mut self, what: &str, mut ok: impl FnMut(&Update) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            match self.updates.try_recv() {
                Ok(u) if ok(&u) => return,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        panic!("never saw: {what}");
    }
    fn open(&mut self) {
        self.until("open", |u| matches!(u, Update::Link { state: Link::Open, .. }));
    }
    fn status(&self, text: &str) -> Option<u8> {
        self.view.messages(CHAT, 50).unwrap().into_iter().find(|m| m.text == text).map(|m| m.status)
    }
    fn settles(&self, text: &str, status: u8) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.status(text) != Some(status) {
            assert!(Instant::now() < end, "{text}: {:?}", self.status(text));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn send(&self, text: &str) {
        self.commands.send(Command::Send { chat: CHAT.into(), text: text.into(), quote: None }).unwrap();
    }
    fn calls(&self, method: &str) -> Vec<serde_json::Value> {
        let all = std::fs::read_to_string(self.dir.path().join("calls")).unwrap();
        all.lines().map(|l| serde_json::from_str::<(String, serde_json::Value)>(l).unwrap()).filter(|c| c.0 == method).map(|c| c.1).collect()
    }
    fn stop(&mut self) {
        self.commands.send(Command::Shutdown).unwrap();
        self.thread.take().unwrap().join().unwrap();
    }
}

#[test]
fn receives_confirms_sends_and_stops() {
    let mut r = rig("good");
    r.open();
    r.settles("5", 3);
    r.send("hello");
    r.settles("hello", 2);
    r.commands.send(Command::Read { chat: CHAT.into() }).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while r.calls("read").is_empty() || !r.view.receipts().unwrap().is_empty() {
        assert!(Instant::now() < end, "receipts never sent");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(r.view.chats(0).unwrap()[0].unread, 0);
    r.stop();
    assert_eq!(r.calls("ack").iter().filter_map(|p| p["seq"].as_i64()).max(), Some(5));
    assert_eq!(r.calls("shutdown").len(), 1);
}

#[test]
fn a_crash_while_sending_loses_nothing_and_repeats_the_same_id() {
    let mut r = rig("crash");
    r.open();
    r.send("important");
    r.until("offline", |u| matches!(u, Update::Link { state: Link::Offline, .. }));
    r.settles("important", 2);
    r.stop();
    let sent = r.calls("send");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["id"], sent[1]["id"]);
    // The restarted bridge repeated its events; nothing is doubled.
    assert_eq!(r.view.chats(0).unwrap()[0].unread, 4);
}

#[test]
fn a_bridge_that_hangs_is_replaced() {
    let mut r = rig("hang");
    r.open();
    r.stop();
    assert_eq!(r.calls("hello").len(), 2);
}

#[test]
fn a_refused_message_fails_without_blocking_the_next() {
    let mut r = rig("good");
    r.open();
    r.send("bad");
    r.send("good");
    r.settles("good", 2);
    assert_eq!(r.status("bad"), Some(0));
    r.stop();
}

#[test]
fn a_missing_runtime_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("dak.db")).unwrap();
    let config = Config { program: "no-such-program".into(), args: vec![], data: dir.path().into(), patience: Duration::from_secs(1), first_backoff: Duration::from_millis(50) };
    let (ui, mut updates) = unbounded_channel();
    let (commands, rx) = unbounded_channel();
    let t = std::thread::spawn(move || engine::run(config, store, ui, rx));
    assert!(matches!(updates.blocking_recv(), Some(Update::Problem(_))));
    drop(commands);
    t.join().unwrap();
}
