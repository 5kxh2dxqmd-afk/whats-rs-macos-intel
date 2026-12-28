//! Positive WhatsApp chat-lock evidence and optional, account-scoped favorite chat sync.

use super::*;
use crate::archive::Result;

const LOCK_KEY_PREFIX: &str = "baileys_chat_lock:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LockState {
    Unknown,
    Locked,
    // Reserved for a backend that verifies an explicit unlocked state.
    #[allow(dead_code)]
    Unlocked,
}

pub(super) enum Pending {
    Check {
        account: String,
        reply: tokio::sync::oneshot::Sender<LockState>,
    },
    Favorite {
        account: String,
    },
}

/// Optional consumer hook. Current-connection evidence is separate from the
/// sticky desktop protection used for replay.
pub(super) fn verify(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    chat: &str,
    reply: tokio::sync::oneshot::Sender<LockState>,
) {
    let Some(account) =
        w.me.as_ref()
            .filter(|_| w.link.is_connected() && eligible(chat))
    else {
        let _ = reply.send(LockState::Unknown);
        return;
    };
    bridge.ask(
        "chatLockState",
        json!({ "account": account, "chat": chat }),
        Request::Privacy(Box::new(Pending::Check {
            account: account.clone(),
            reply,
        })),
    );
}

pub(super) fn response(w: &mut Worker<'_>, pending: Pending, value: &Value) -> Result<()> {
    match pending {
        Pending::Check { account, reply } => {
            let state = if w.link.is_connected()
                && w.me.as_deref() == Some(account.as_str())
                && value.get("error").is_none()
                && value["ok"] == "locked"
            {
                LockState::Locked
            } else {
                LockState::Unknown
            };
            let _ = reply.send(state);
        }
        Pending::Favorite { account } => {
            if w.me.as_deref() == Some(account.as_str())
                && (value.get("error").is_some() || value.get("ok") != Some(&Value::Null))
            {
                w.ui.emit(Event::Error(gettext(w.locale, "WhatsApp did not confirm the favorite chat list.").into_owned()));
            }
        }
    }
    Ok(())
}

/// The bridge's hello snapshot contains previously observed locks, including
/// ones behind other durable events in the outbox. Apply it before showing
/// archived chats or dispatching replay events.
pub(super) fn prepare_replay(archive: &Archive, reply: &Value) -> Result<bool> {
    let Some(chats) = reply["ok"]["lockedChats"].as_array() else {
        return Ok(false);
    };
    let Some(chats) = chats
        .iter()
        .map(|chat| chat.as_str().filter(|chat| eligible(chat)))
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(false);
    };
    for chat in chats {
        record(archive, chat)?;
    }
    Ok(true)
}

/// Called inside the same archive batch as the durable sequence update.
pub(super) fn persist(archive: &Archive, value: &Value) -> Result<Option<Vec<Event>>> {
    if value["event"] == "favoriteChats" {
        return persist_favorites(archive, value).map(Some);
    }
    if value["event"] != "chatLock" {
        return Ok(None);
    }
    let mut events = Vec::new();
    if let Some(chat) = value["chat"].as_str().filter(|chat| eligible(chat)) {
        record(archive, chat)?;
        if let Some(row) = archive.chat(chat)? {
            events.push(Event::ChatUpdated(Box::new(row)));
        }
    }
    Ok(Some(events))
}

fn favorite_chat_id(jid: &str) -> Option<String> {
    fn digits(value: &str) -> bool {
        !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
    }
    let (user, server) = jid.split_once('@')?;
    match server {
        "s.whatsapp.net" | "lid" => {
            let (user, device) = user.split_once(':').unwrap_or((user, "0"));
            (digits(user) && digits(device)).then(|| format!("{user}@{server}"))
        }
        "g.us" => {
            let (first, second) = user.split_once('-').unwrap_or((user, "0"));
            (digits(first) && digits(second)).then(|| jid.to_owned())
        }
        _ => None,
    }
}

fn persist_favorites(archive: &Archive, value: &Value) -> Result<Vec<Event>> {
    let owner = archive.meta(ACCOUNT_KEY)?;
    if owner
        .as_deref()
        .is_none_or(|owner| value["account"] != owner)
    {
        return Ok(Vec::new());
    }
    let Some(ids) = value["ids"].as_array().filter(|ids| ids.len() <= 100) else {
        return Ok(Vec::new());
    };
    let aliases: std::collections::HashMap<_, _> = archive.lids()?.into_iter().collect();
    let Some(list) = ids
        .iter()
        .map(|value| {
            let jid = value.as_str()?;
            let normalized = favorite_chat_id(jid)?;
            let chat = normalized
                .strip_suffix("@lid")
                .and_then(|lid| aliases.get(lid))
                .map_or(normalized.clone(), |pn| format!("{pn}@s.whatsapp.net"));
            Some(crate::archive::Favorite {
                chat,
                jid: jid.into(),
            })
        })
        .collect::<Option<Vec<_>>>()
    else {
        return Ok(Vec::new());
    };
    let mut seen = std::collections::HashSet::new();
    if !list.iter().all(|favorite| seen.insert(&favorite.jid)) {
        return Ok(Vec::new());
    }

    // Replay ordering is established by the bridge's durable sequence. The
    // legacy worker's timestamps and queued, unverified edits are not sent back.
    let at = (now() * 1000).max(archive.favorites_synced_at()?.unwrap_or(0));
    archive.favorites_sent(i64::MAX, at)?;
    let touched = archive
        .apply_phone_favorites(&list, at)?
        .unwrap_or_default();
    let mut events = Vec::new();
    for chat in touched {
        protect(archive, &chat)?;
        if let Some(row) = archive.chat(&chat)? {
            events.push(Event::ChatUpdated(Box::new(row)));
        }
    }
    Ok(events)
}

pub(super) fn availability(w: &Worker<'_>, value: &Value) {
    if w.link.is_connected()
        && w.me
            .as_deref()
            .is_some_and(|account| value["account"] == account)
        && let Some(available) = value["available"].as_bool()
    {
        w.ui.emit(Event::FavoriteChatsAvailable(available));
    }
}

fn eligible(chat: &str) -> bool {
    chat.split_once('@').is_some_and(|(user, server)| {
        !user.is_empty()
            && !user.contains('@')
            && matches!(server, "s.whatsapp.net" | "lid" | "g.us")
    })
}

fn record(archive: &Archive, chat: &str) -> Result<()> {
    archive.set_meta(&format!("{LOCK_KEY_PREFIX}{chat}"), "1")?;
    protect(archive, chat)
}

/// Reapply the desktop's effective lock after a chat is recreated. Evidence
/// remains even when the chat is deleted; ordinary chat events cannot clear it.
pub(super) fn protect(archive: &Archive, chat: &str) -> Result<()> {
    if archive.meta(&format!("{LOCK_KEY_PREFIX}{chat}"))?.is_some()
        && archive.chat(chat)?.is_some_and(|row| !row.locked)
    {
        archive.set_locked(chat, true)?;
        // An older backend may have stamped the row with a future time. Refuse
        // to publish it if that stamp prevented applying known lock evidence.
        if archive.chat(chat)?.is_some_and(|row| !row.locked) {
            return Err(rusqlite::Error::InvalidQuery);
        }
    }
    Ok(())
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> Result<Option<Command>> {
    let (chat, message) = match cmd {
        Command::SetLocked(chat, _) => (
            chat,
            "Changing a WhatsApp chat lock is unavailable in this version of whats-rs.",
        ),
        Command::SetFavorite(chat, favorite) => {
            protect(&w.archive, &chat)?;
            if let Some(account) = w.me.as_ref().filter(|_| w.link.is_connected())
                && favorite_chat_id(&chat).is_some()
                && w.archive.chat(&chat)?.is_some_and(|row| !row.locked)
            {
                bridge.ask(
                    "setChatFavorite",
                    json!({ "account": account, "chat": chat, "favorite": favorite }),
                    Request::Privacy(Box::new(Pending::Favorite {
                        account: account.clone(),
                    })),
                );
                return Ok(None);
            }
            (chat, "Syncing favorite chats is unavailable for this chat.")
        }
        cmd => return Ok(Some(cmd)),
    };
    protect(&w.archive, &chat)?;
    w.emit_chat(&chat)?;
    w.ui.emit(Event::Error(gettext(w.locale, message).into_owned()));
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "15550000001@s.whatsapp.net";

    #[test]
    fn hello_protects_known_chats_before_replay_and_keeps_evidence_for_missing_rows() {
        let archive = Archive::in_memory().unwrap();
        let other = "100000001@lid";
        archive.ensure_chat(CHAT, "Fixture").unwrap();
        assert!(prepare_replay(&archive, &json!({"ok": {"lockedChats": [CHAT, other]}}),).unwrap());
        assert!(archive.chat(CHAT).unwrap().unwrap().locked);
        assert!(archive.chat(other).unwrap().is_none());
        archive.ensure_chat(other, "Other fixture").unwrap();
        protect(&archive, other).unwrap();
        assert!(archive.chat(other).unwrap().unwrap().locked);
    }

    #[test]
    fn missing_or_malformed_snapshots_cannot_release_the_startup_gate() {
        let archive = Archive::in_memory().unwrap();
        archive.ensure_chat(CHAT, "Fixture").unwrap();
        for reply in [
            json!({"ok": {}}),
            json!({"ok": {"lockedChats": [CHAT, false]}}),
        ] {
            assert!(!prepare_replay(&archive, &reply).unwrap());
            assert!(!archive.chat(CHAT).unwrap().unwrap().locked);
        }
    }

    #[test]
    fn only_a_valid_owner_snapshot_replaces_the_full_ordered_list() {
        let archive = Archive::in_memory().unwrap();
        let owner = "15550000000@s.whatsapp.net";
        let lid = "100000001@lid";
        let group = "120363000000000001@g.us";
        archive.set_meta(ACCOUNT_KEY, owner).unwrap();
        archive.ensure_chat(CHAT, "Contact").unwrap();
        archive.put_lid("100000001", "15550000001").unwrap();
        archive.set_favorite(CHAT, true).unwrap();

        for invalid in [
            json!({"event":"favoriteChats", "account":CHAT, "ids":[]}),
            json!({"event":"favoriteChats", "account":owner, "ids":[group, false]}),
            json!({"event":"favoriteChats", "account":owner, "ids":[group, group]}),
        ] {
            assert!(persist(&archive, &invalid).unwrap().unwrap().is_empty());
            assert!(archive.chat(CHAT).unwrap().unwrap().favorite);
            assert!(archive.pending_favorites().unwrap().is_some());
        }

        let initial = json!({"event":"favoriteChats", "account":owner, "ids":[group, lid]});
        persist(&archive, &initial).unwrap();
        assert_eq!(archive.chat(CHAT).unwrap().unwrap().favorite_position, 1);
        assert_eq!(archive.favorites().unwrap()[1].jid, lid);
        assert!(archive.pending_favorites().unwrap().is_none());
        archive.ensure_chat(group, "Group").unwrap();
        let group_row = archive.chat(group).unwrap().unwrap();
        assert!(group_row.favorite);
        assert_eq!(group_row.favorite_position, 0);

        let empty = json!({"event":"favoriteChats", "account":owner, "ids":[]});
        assert_eq!(persist(&archive, &empty).unwrap().unwrap().len(), 2);
        assert!(archive.favorites().unwrap().is_empty());
    }

    #[test]
    fn interrupted_or_unverifiable_replies_do_not_establish_unlocked() {
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.me = Some(CHAT.into());
        w.link = LinkStatus::Connected;
        for (account, value, expected) in [
            (CHAT, json!({"ok": "locked"}), LockState::Locked),
            ("100000001@lid", json!({"ok": "locked"}), LockState::Unknown),
            (CHAT, json!({"ok": "unlocked"}), LockState::Unknown),
            (CHAT, json!({"error": "interrupted"}), LockState::Unknown),
        ] {
            let (reply, mut read) = tokio::sync::oneshot::channel();
            response(
                &mut w,
                Pending::Check {
                    account: account.into(),
                    reply,
                },
                &value,
            )
            .unwrap();
            assert_eq!(read.try_recv().unwrap(), expected);
        }
    }
}
