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
    let Some(account) = w.me.as_deref().filter(|_| w.link.is_connected() && !lease.closed()) else {
        return;
    };
    let Ok(mut access) = lease.access.lock() else { return };
    if lease.closed() {
        return;
    }
    if w.preview_access.as_ref().is_none_or(|active| !Arc::ptr_eq(active, &lease)) {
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
            let reply = access.tool(&w.archive, &tool.id, &tool.params, true, LockState::Unknown, |_| Expiry::Unknown);
            tool.reply(reply);
        }
    }
}
