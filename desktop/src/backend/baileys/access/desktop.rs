use std::fs::File;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::sync::mpsc::TryRecvError;

use serde_json::Value;

use crate::backend::{Backend, Command, PreviewAccessRequest, Waker};

use super::super::{Worker, privacy::LockState};
use super::{Access, Expiry, Operation, audit, denied, wire};

pub(crate) struct Desktop {
    stdio: wire::Stdio,
    protocol: wire::Protocol,
    audit: PathBuf,
    lease: Option<Arc<Lease>>,
}

impl Desktop {
    pub(crate) fn start(output: File, audit: PathBuf, waker: Waker) -> io::Result<Self> {
        Ok(Self {
            stdio: wire::Stdio::start(output, move || waker.wake())?,
            protocol: wire::Protocol::default(),
            audit,
            lease: None,
        })
    }

    /// Called after backend events and UI actions. `false` means no account
    /// worker can ever receive an authorized request from this frame.
    pub(crate) fn poll(&mut self, backend: &Backend, permitted: bool) -> bool {
        if !permitted {
            self.revoke();
        } else if self.lease.as_ref().is_none_or(|lease| lease.closed()) {
            self.lease = Some(Arc::new(Lease::new(self.audit.clone())));
        }
        let frame = match self.stdio.try_recv() {
            Ok(frame) => frame,
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => {
                self.revoke();
                return false;
            }
        };
        match self.protocol.receive(&frame.request) {
            wire::Incoming::Reply(reply) => frame.reply(Some(reply)),
            wire::Incoming::Notification => frame.reply(None),
            wire::Incoming::Tool { id, params, ready } => {
                let id = id.clone();
                let params = params.clone();
                let tool = Tool { frame: Some(frame), id, params, audit: self.audit.clone() };
                if let Some(lease) = self.lease.as_ref().filter(|_| ready) {
                    backend.send(Command::PreviewAccess(PreviewAccessRequest(Request::Tool(lease.clone(), tool))));
                }
                // A dropped tool replies denied, including on channel failure.
            }
        }
        true
    }

    pub(crate) fn approve(&self, backend: &Backend, chat: String) {
        if let Some(lease) = self.lease.as_ref().filter(|lease| !lease.closed()) {
            backend.send(Command::PreviewAccess(PreviewAccessRequest(Request::Approve(
                lease.clone(), chat,
            ))));
        }
    }

    pub(crate) fn approved_chat(&self) -> Option<String> {
        let lease = self.lease.as_ref().filter(|lease| !lease.closed())?;
        lease.access.lock().ok()?.approved_chat().map(str::to_owned)
    }

    pub(crate) fn revoke(&mut self) {
        if let Some(lease) = self.lease.take() {
            lease.close();
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.revoke();
    }
}

pub(in crate::backend) struct Lease {
    closed: AtomicBool,
    access: Mutex<Access>,
}

impl Lease {
    fn new(audit: PathBuf) -> Self {
        Self { closed: AtomicBool::new(false), access: Mutex::new(Access::new(audit)) }
    }

    fn closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub(in crate::backend) fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Ok(mut access) = self.access.lock() {
            access.app_unlocked(false);
        }
    }

    pub(in crate::backend) fn restrict(&self, value: &Value) {
        let Ok(mut access) = self.access.lock() else { return };
        match value["event"].as_str() {
            Some("chatLock" | "chatGone") => {
                if let Some(chat) = value["chat"].as_str() {
                    access.chat_restricted(chat);
                }
            }
            Some("merge") => {
                for key in ["from", "to"] {
                    if let Some(chat) = value[key].as_str() {
                        access.chat_restricted(chat);
                    }
                }
            }
            _ => {}
        }
    }
}

pub(in crate::backend) enum Request {
    Tool(Arc<Lease>, Tool),
    Approve(Arc<Lease>, String),
}

pub(in crate::backend) struct Tool {
    frame: Option<wire::Envelope>,
    id: Value,
    params: Value,
    audit: PathBuf,
}

impl Tool {
    fn reply(&mut self, response: Value) {
        if let Some(frame) = self.frame.take() {
            frame.reply(Some(response));
        }
    }
}

impl Drop for Tool {
    fn drop(&mut self) {
        if self.frame.is_some() {
            let _ = audit(&self.audit, Operation::audit_name(&self.params), "denied");
            self.reply(denied(&self.id));
        }
    }
}

pub(in crate::backend::baileys) fn command(w: &mut Worker<'_>, request: Request) {
    let lease = match &request {
        Request::Tool(lease, _) | Request::Approve(lease, _) => Arc::clone(lease),
    };
    let connected = w
        .me
        .as_deref()
        .filter(|_| w.link.is_connected() && !lease.closed())
        .map(str::to_owned);
    let Ok(mut access) = lease.access.lock() else {
        return;
    };
    let Some(account) = connected.as_deref().filter(|_| !lease.closed()) else {
        if matches!(&request, Request::Approve(..)) {
            access.deny_approval();
        }
        // Dropping a queued tool denies and answers it from Tool::drop.
        return;
    };
    if w
        .preview_access
        .as_ref()
        .is_none_or(|active| !Arc::ptr_eq(active, &lease))
    {
        if let Some(active) = w.preview_access.replace(lease.clone()) {
            active.close();
        }
        access.connection(Some(account));
        access.app_unlocked(true);
    }
    match request {
        Request::Approve(_, chat) => {
            access.approve(&w.archive, &chat);
            w.ui.waker.wake();
        }
        Request::Tool(_, mut tool) => {
            // Neither the bridge nor the desktop row can verify unlocked on
            // this pin. There is no production caller that can supply it.
            let mut reply = access.tool(
                &w.archive,
                &tool.id,
                &tool.params,
                true,
                LockState::Unknown,
                |_| Expiry::Unknown,
                || lease.closed(),
            );
            if lease.closed() {
                reply = denied(&tool.id);
            }
            tool.reply(reply);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::super::super::{ACCOUNT_KEY, Ui, Worker};
    use super::*;
    use crate::archive::Archive;
    use crate::i18n::Locale;
    use crate::model::{Content, Delivery, Message};

    const ACCOUNT: &str = "15550000000@s.whatsapp.net";
    const CHAT: &str = "15550000001@s.whatsapp.net";
    const OTHER: &str = "15550000002@s.whatsapp.net";

    fn fixture() -> Archive {
        let archive = Archive::in_memory().unwrap();
        archive.set_meta(ACCOUNT_KEY, ACCOUNT).unwrap();
        archive.set_meta("baileys_blocklist", "[]").unwrap();
        for chat in [CHAT, OTHER] {
            archive.ensure_chat(chat, "Fixture").unwrap();
            archive.set_ephemeral(chat, 0, 1).unwrap();
        }
        archive
    }

    fn private_message() -> Message {
        Message {
            id: "private-message".into(),
            chat: CHAT.into(),
            sender: CHAT.into(),
            sender_name: Some("Hidden fixture sender".into()),
            from_me: false,
            timestamp: 1,
            history_order: None,
            content: Content::Text {
                text: "private secret fixture text".into(),
                preview: None,
            },
            status: Delivery::Delivered,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    fn tool_request() -> Value {
        json!({"name":"search_messages","arguments":{"query":"private"}})
    }

    fn queued_tool(audit: PathBuf, id: i64) -> (Tool, std::sync::mpsc::Receiver<Option<Value>>) {
        let params = tool_request();
        let (frame, response) =
            crate::backend::baileys::access::wire::test_envelope(json!({
                "jsonrpc":"2.0","id":id,"method":"tools/call","params":params.clone()
            }));
        (
            Tool {
                frame: Some(frame),
                id: json!(id),
                params,
                audit,
            },
            response,
        )
    }

    #[test]
    fn production_command_denies_reads_without_authoritative_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let audit = dir.path().join("audit");
        let archive = fixture();
        archive.insert_message(&private_message(), None).unwrap();
        let (events, _received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, archive, Locale::default());
        worker.link = crate::backend::LinkStatus::Connected;
        worker.me = Some(ACCOUNT.into());
        let lease = Arc::new(Lease::new(audit.clone()));

        let (tool, response) = queued_tool(audit.clone(), 1);
        command(&mut worker, Request::Tool(lease.clone(), tool));
        let reply = response.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        assert_eq!(reply["result"]["isError"], true);
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Approve")
        );
        assert_eq!(lease.access.lock().unwrap().approved_chat(), None);

        command(
            &mut worker,
            Request::Approve(lease.clone(), CHAT.into()),
        );
        assert_eq!(
            lease.access.lock().unwrap().approved_chat(),
            Some(CHAT)
        );

        let (tool, response) = queued_tool(audit.clone(), 2);
        command(&mut worker, Request::Tool(lease.clone(), tool));
        let reply = response.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        assert_eq!(reply["result"]["isError"], true);
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("cannot verify"), "{text}");
        assert!(!reply.to_string().contains("private secret fixture text"));

        let log = std::fs::read_to_string(&audit).unwrap();
        assert!(log.contains("approval recorded"));
        assert!(log.contains("search denied"));
        for private in [
            ACCOUNT,
            CHAT,
            OTHER,
            "private",
            "secret",
            "Hidden fixture sender",
        ] {
            assert!(!log.contains(private), "audit leaked {private}");
        }
    }

    #[test]
    fn disconnect_and_close_revoke_approval_and_deny_queued_requests() {
        let dir = tempfile::tempdir().unwrap();
        let audit = dir.path().join("audit");
        let archive = fixture();
        let (events, _received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, archive, Locale::default());
        worker.link = crate::backend::LinkStatus::Connected;
        worker.me = Some(ACCOUNT.into());
        let lease = Arc::new(Lease::new(audit.clone()));
        command(
            &mut worker,
            Request::Approve(lease.clone(), CHAT.into()),
        );
        assert!(lease.access.lock().unwrap().approved_chat().is_some());

        worker.link(crate::backend::LinkStatus::Disconnected {
            reason: "fixture disconnect".into(),
        });
        assert!(lease.closed());
        assert!(lease.access.lock().unwrap().approved_chat().is_none());

        let (tool, response) = queued_tool(audit.clone(), 3);
        command(&mut worker, Request::Tool(lease.clone(), tool));
        let reply = response.recv_timeout(Duration::from_secs(1)).unwrap().unwrap();
        assert_eq!(reply["result"]["isError"], true);

        let log = std::fs::read_to_string(&audit).unwrap();
        assert!(log.contains("revocation recorded"));
        assert!(log.contains("search denied"));
        assert!(!log.contains(ACCOUNT) && !log.contains(CHAT));
    }

    #[test]
    fn restricting_events_revoke_only_matching_approvals() {
        let dir = tempfile::tempdir().unwrap();
        let audit = dir.path().join("audit");
        let archive = fixture();
        let lease = Lease::new(audit.clone());
        let approve = || {
            let mut access = lease.access.lock().unwrap();
            access.connection(Some(ACCOUNT));
            access.app_unlocked(true);
            assert!(access.approve(&archive, CHAT));
        };
        approve();
        lease.restrict(&json!({"event":"presence","chat":CHAT}));
        assert_eq!(
            lease.access.lock().unwrap().approved_chat(),
            Some(CHAT)
        );
        lease.restrict(&json!({"event":"chatLock","chat":CHAT}));
        assert!(lease.access.lock().unwrap().approved_chat().is_none());

        approve();
        lease.restrict(&json!({"event":"chatGone","chat":OTHER}));
        assert_eq!(
            lease.access.lock().unwrap().approved_chat(),
            Some(CHAT)
        );
        lease.restrict(&json!({"event":"chatGone","chat":CHAT}));
        assert!(lease.access.lock().unwrap().approved_chat().is_none());

        approve();
        lease.restrict(&json!({"event":"merge","from":OTHER,"to":CHAT}));
        assert!(lease.access.lock().unwrap().approved_chat().is_none());

        approve();
        lease.restrict(&json!({"event":"merge","from":CHAT,"to":OTHER}));
        assert!(lease.access.lock().unwrap().approved_chat().is_none());

        let log = std::fs::read_to_string(&audit).unwrap();
        assert!(!log.contains(ACCOUNT) && !log.contains(CHAT) && !log.contains(OTHER));
    }
}
