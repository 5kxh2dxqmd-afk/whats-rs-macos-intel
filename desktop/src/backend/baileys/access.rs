//! Read-only preview MCP policy. User approval is local and connection-scoped;
//! no MCP method can grant it or provide privacy evidence.

mod desktop;
mod output;
mod wire;

pub(crate) use desktop::Desktop;
pub(crate) use output::isolate as isolate_stdout;

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::PathBuf;

use serde_json::{Value, json};

use crate::archive::Archive;
use crate::backend::baileys_mapping::expiry::State as Expiry;
use crate::model::{ChatKind, Content, Delivery, Message};

use super::privacy::LockState;

pub(in crate::backend) use desktop::{Request, Lease};
pub(super) use desktop::command;

const MAX_ROWS: usize = 20;
const MAX_TEXT: usize = 2_000;
const MAX_SCAN: usize = 1_000;
const PAGE: usize = 50;

pub(in crate::backend) struct Access {
    audit: PathBuf,
    account: Option<String>,
    app_unlocked: bool,
    approved: Option<String>,
    #[cfg(test)]
    protocol: wire::Protocol,
}

impl Access {
    /// Construct only for explicitly opted-in preview MCP sessions. The
    /// desktop owns `audit`; no client request can name or change the path.
    pub(in crate::backend) fn new(audit: PathBuf) -> Self {
        Self {
            audit,
            account: None,
            app_unlocked: false,
            approved: None,
            #[cfg(test)]
            protocol: wire::Protocol::default(),
        }
    }

    /// Call on a new or replaced connection, or with `None` before leaving an
    /// account or disconnecting. Even a reconnect to the same account revokes.
    pub(in crate::backend) fn connection(&mut self, account: Option<&str>) {
        self.revoke_if_approved();
        self.account = account.filter(|id| !id.is_empty()).map(str::to_owned);
    }

    /// App-lock state comes directly from the desktop, never from JSON-RPC.
    pub(in crate::backend) fn app_unlocked(&mut self, unlocked: bool) {
        self.app_unlocked = unlocked;
        if !unlocked {
            self.revoke_if_approved();
        }
    }

    /// Never transfer an approval across a chat removal, lock or identity
    /// merge. Call this for the old and new identities when remapping.
    pub(in crate::backend) fn chat_restricted(&mut self, chat: &str) {
        if self.approved.as_deref() == Some(chat) {
            self.revoke_if_approved();
        }
    }

    fn revoke_if_approved(&mut self) {
        if self.approved.is_some() {
            let _ = self.revoke();
        }
    }

    /// Record explicit desktop approval of one exact chat. This is consent,
    /// not a promise that the privacy evidence required to read it exists.
    pub(in crate::backend) fn approve(&mut self, archive: &Archive, chat: &str) -> bool {
        self.approved = None;
        let approved = self.app_unlocked
            && self.account.is_some()
            && self.chat_eligible(archive, chat).unwrap_or(false);
        if self
            .audit("approval", if approved { "recorded" } else { "denied" })
            .is_err()
            || !approved
        {
            return false;
        }
        self.approved = Some(chat.into());
        true
    }

    /// Revocation takes effect even when the audit destination has failed.
    pub(in crate::backend) fn revoke(&mut self) -> io::Result<()> {
        self.approved = None;
        self.audit("revocation", "recorded")
    }

    pub(in crate::backend) fn approved_chat(&self) -> Option<&str> {
        self.approved.as_deref()
    }

    /// Invoke in the owner's event loop, after current app/link events. Do
    /// not serve these on a detached archive connection or from a UI cache.
    #[cfg(test)]
    fn respond(
        &mut self,
        archive: &Archive,
        request: &Value,
    ) -> Option<Value> {
        // The pinned Baileys API cannot prove an unlocked chat. The desktop
        // row's `locked == false` and an empty startup lock list are unknown.
        // Text permanence is not retained by the archive, either.
        self.respond_with(archive, request, LockState::Unknown, |_| Expiry::Unknown)
    }

    #[cfg(test)]
    fn respond_with(
        &mut self,
        archive: &Archive,
        request: &Value,
        lock: LockState,
        evidence: impl Fn(&Message) -> Expiry,
    ) -> Option<Value> {
        match self.protocol.receive(request) {
            wire::Incoming::Reply(reply) => Some(reply),
            wire::Incoming::Notification => None,
            wire::Incoming::Tool { id, params, ready } =>
                Some(self.tool(archive, id, params, ready, lock, evidence)),
        }
    }

    fn tool(
        &self,
        archive: &Archive,
        id: &Value,
        params: &Value,
        ready: bool,
        lock: LockState,
        evidence: impl Fn(&Message) -> Expiry,
    ) -> Value {
        let rows = Operation::parse(params).filter(|_| ready).and_then(|operation| {
            let chat = self.approved.as_deref().filter(|_| {
                self.app_unlocked && self.account.is_some() && lock == LockState::Unlocked
            })?;
            if !self.chat_eligible(archive, chat).ok()? {
                return None;
            }
            read(archive, chat, operation, evidence).ok()
        });
        let outcome = if rows.is_some() { "allowed" } else { "denied" };
        let recorded = self.audit(Operation::audit_name(params), outcome).is_ok();
        match rows.filter(|_| recorded) {
            Some(rows) => json!({"jsonrpc":"2.0","id":id,"result":{
                "content":[{"type":"text","text":json!(rows).to_string()}]
            }}),
            None => denied(id),
        }
    }

    fn chat_eligible(&self, archive: &Archive, id: &str) -> crate::archive::Result<bool> {
        if archive.meta(super::ACCOUNT_KEY)?.as_deref() != self.account.as_deref() {
            return Ok(false);
        }
        let Some((user, server)) = id.split_once('@') else {
            return Ok(false);
        };
        if user.is_empty() || !matches!(server, "s.whatsapp.net" | "lid" | "g.us") {
            return Ok(false);
        }
        let Some(chat) = archive.chat(id)? else {
            return Ok(false);
        };
        if chat.locked
            || chat.left
            || chat.is_parent_group
            || chat.kind == ChatKind::Broadcast
            || chat.ephemeral_expiration != Some(0)
        {
            return Ok(false);
        }
        if chat.kind == ChatKind::Direct {
            // Same persisted snapshot used by the Baileys chat backend.
            let ids = archive
                .meta("baileys_blocklist")?
                .and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok());
            if ids.is_none_or(|ids| ids.iter().any(|blocked| blocked == id)) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn audit(&self, operation: &str, decision: &str) -> io::Result<()> {
        audit(&self.audit, operation, decision)
    }
}

fn denied(id: &Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":{"isError":true,"content":[{"type":"text","text":
        "Access denied or unavailable. This preview cannot verify that the WhatsApp chat is unlocked."
    }]}})
}

fn audit(path: &std::path::Path, operation: &str, decision: &str) -> io::Result<()> {
        let mut out = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        let line = format!("{} {operation} {decision}\n", crate::util::now());
        // Only fixed operation/result labels and the timestamp leave memory.
        out.write_all(line.as_bytes())?;
        out.sync_data()
}

enum Operation<'a> {
    Recent,
    Search(&'a str),
}

impl<'a> Operation<'a> {
    fn parse(params: &'a Value) -> Option<Self> {
        if params
            .as_object()?
            .keys()
            .any(|key| key != "name" && key != "arguments")
        {
            return None;
        }
        let args = &params["arguments"];
        match params["name"].as_str()? {
            "read_recent"
                if args.is_null() || args.as_object().is_some_and(|args| args.is_empty()) =>
            {
                Some(Self::Recent)
            }
            "search_messages" if args.as_object().is_some_and(|args| args.len() == 1) => {
                let query = args["query"].as_str()?;
                (!query.trim().is_empty() && query.chars().count() <= 128)
                    .then_some(Self::Search(query))
            }
            _ => None,
        }
    }

    fn audit_name(params: &Value) -> &'static str {
        match params["name"].as_str() {
            Some("read_recent") => "read",
            Some("search_messages") => "search",
            _ => "unknown",
        }
    }
}

fn read(
    archive: &Archive,
    chat: &str,
    operation: Operation<'_>,
    evidence: impl Fn(&Message) -> Expiry,
) -> crate::archive::Result<Vec<Value>> {
    // Preserve the legacy chat-wide timer gate in addition to requiring
    // permanence of each message; a now-disabled timer proves nothing about
    // messages sent while it was on.
    if archive.ephemeral_expiration(chat)? != Some(0) {
        return Ok(Vec::new());
    }
    let account = archive.meta(super::ACCOUNT_KEY)?;
    let Some(account) = account else {
        return Ok(Vec::new());
    };
    let tombstones: std::collections::HashSet<_> = archive
        .pending_message_removals(&account)?
        .into_iter()
        .chain(archive.confirmed_message_removals(&account)?)
        .filter_map(|(owner, id)| (owner == chat).then_some(id))
        .collect();
    let query = match operation {
        Operation::Search(query) => Some(query.to_lowercase()),
        Operation::Recent => None,
    };
    let mut output = Vec::new();
    let mut before = None;
    for _ in 0..MAX_SCAN / PAGE {
        let messages = archive.messages(
            chat,
            before
                .as_ref()
                .map(|(at, id): &(i64, String)| (*at, id.as_str())),
            PAGE,
        )?;
        let Some(oldest) = messages.first() else {
            break;
        };
        before = Some((oldest.timestamp, oldest.id.clone()));
        for message in messages.iter().rev() {
            let Content::Text { text, .. } = &message.content else {
                continue;
            };
            if message.chat != chat
                || message.timestamp <= 0
                || !matches!(
                    message.status,
                    Delivery::Sent | Delivery::Delivered | Delivery::Read | Delivery::Played
                )
                || tombstones.contains(&message.id)
                || archive.message_removed(chat, &message.id)?
                || evidence(message) != Expiry::Permanent
            {
                continue;
            }
            let text: String = text.chars().take(MAX_TEXT).collect();
            if text.trim().is_empty()
                || query
                    .as_ref()
                    .is_some_and(|q| !text.to_lowercase().contains(q))
            {
                continue;
            }
            output.push(
                json!({"timestamp": message.timestamp, "fromMe": message.from_me, "text": text}),
            );
            if output.len() == MAX_ROWS {
                return Ok(output);
            }
        }
        if messages.len() < PAGE {
            break;
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests;
