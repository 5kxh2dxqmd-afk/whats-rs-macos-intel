//! Chat actions acknowledged by the bridge before they change the archive.

use std::collections::HashSet;

use super::*;
use crate::backend::ArchiveFailure;
use crate::blocking::{self, Blocklist, Failure};

const BLOCKLIST_KEY: &str = "baileys_blocklist";
const KEEP_ARCHIVED_KEY: &str = "baileys_keep_chats_archived";
const MUTE_FOREVER: i64 = 9_007_199_254_740_991;

pub(super) enum Pending {
    Modify {
        chat: String,
        change: Change,
        at: i64,
    },
    Block {
        chat: String,
        blocked: bool,
    },
    FetchBlocklist,
    Disappearing {
        chat: String,
        seconds: u32,
        at: i64,
    },
    Leave {
        chat: String,
        archive: bool,
    },
    Delete {
        chat: String,
    },
}

impl Pending {
    /// A leave and an archive are separate RPCs. Archive only after the leave
    /// succeeded; a refused archive must not undo the confirmed leave.
    pub(super) fn follow_up(&self, value: &Value) -> Option<Command> {
        match self {
            Self::Leave {
                chat,
                archive: true,
            } if accepted(value) => Some(Command::SetArchived(chat.clone(), true)),
            _ => None,
        }
    }
}

pub(super) enum Change {
    Mute(Option<i64>),
    Archive(bool),
    Pin(bool),
    Unread,
}

impl Change {
    fn params(&self, chat: &str) -> Value {
        match self {
            Self::Mute(until) => json!({
                "chat": chat,
                "mutedUntil": match until {
                    None => 0,
                    Some(0) => MUTE_FOREVER,
                    Some(until) => *until,
                }
            }),
            Self::Archive(archived) => json!({ "chat": chat, "archived": archived }),
            Self::Pin(pinned) => json!({ "chat": chat, "pinned": pinned }),
            Self::Unread => json!({ "chat": chat, "markRead": false }),
        }
    }

    fn save(self, archive: &Archive, chat: &str, at: i64) -> crate::archive::Result<()> {
        match self {
            Self::Mute(until) => archive.set_muted_at(chat, until, at),
            Self::Archive(archived) => archive.set_archived_at(chat, archived, at),
            Self::Pin(pinned) => archive.set_pinned_at(chat, pinned, at),
            Self::Unread => {
                // New messages received during the RPC already make this chat
                // unread. Keep their count instead of replacing it with a mark.
                if archive.chat(chat)?.is_some_and(|row| row.unread == 0) {
                    archive.set_marked_unread(chat, true)?;
                }
                Ok(())
            }
        }
    }

    fn failure(&self, w: &Worker<'_>) {
        if let Self::Archive(archived) = self {
            w.ui.emit(Event::ArchiveFailed {
                archived: *archived,
                failure: ArchiveFailure::Sync,
            });
        } else {
            let message = match self {
                Self::Mute(_) => "Could not change this chat's mute setting.",
                Self::Pin(_) => "Could not change this chat's pin.",
                _ => "Could not mark this chat as unread.",
            };
            w.ui.emit(Event::Error(gettext(w.locale, message).into_owned()));
        }
    }
}

/// Handle saved preferences and offline chat commands before connected dispatch.
pub(super) fn local_command(
    w: &mut Worker<'_>,
    connected: bool,
    cmd: Command,
) -> crate::archive::Result<Option<Command>> {
    match cmd {
        Command::SetKeepChatsArchived(keep) => {
            w.archive
                .set_meta(KEEP_ARCHIVED_KEY, if keep { "1" } else { "0" })?;
        }
        Command::FetchBlocklist if !connected => {
            w.ui.emit(blocklist_event(blocklist(&w.archive)?, None));
        }
        Command::SetBlocked { .. } if !connected => {
            w.ui.emit(blocklist_event(
                blocklist(&w.archive)?,
                Some(Failure::Offline),
            ));
        }
        Command::SetArchived(chat, archived) if !connected => {
            refuse_archive(w, &chat, archived, ArchiveFailure::Offline)?;
        }
        cmd => return Ok(Some(cmd)),
    }
    Ok(None)
}

/// Called for a newly filed live or offline message before publishing its chat.
pub(super) fn unarchive_for_message(
    archive: &Archive,
    chat: &str,
    timestamp: i64,
) -> crate::archive::Result<()> {
    let unarchive = match archive.unarchive_chats()? {
        Some(unarchive) => unarchive,
        None => archive.meta(KEEP_ARCHIVED_KEY)?.as_deref() == Some("0"),
    };
    if unarchive && timestamp > 0 {
        archive.unarchive_for_message(chat, timestamp.saturating_mul(1000))?;
    }
    Ok(())
}

fn refuse_archive(
    w: &Worker<'_>,
    chat: &str,
    archived: bool,
    failure: ArchiveFailure,
) -> crate::archive::Result<()> {
    w.ui.emit(Event::ArchiveFailed { archived, failure });
    w.emit_chat(chat)
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> crate::archive::Result<Option<Command>> {
    let at = timestamp().as_millis() as i64;
    let (chat, change) = match cmd {
        Command::SetMuted(chat, until) if ChatKind::from_id(&chat) != ChatKind::Broadcast => {
            (chat, Change::Mute(until))
        }
        Command::SetArchived(chat, archived) => {
            if ChatKind::from_id(&chat) == ChatKind::Broadcast {
                refuse_archive(w, &chat, archived, ArchiveFailure::Sync)?;
                return Ok(None);
            }
            if w.archive.chat(&chat)?.is_none() {
                refuse_archive(w, &chat, archived, ArchiveFailure::Read)?;
                return Ok(None);
            }
            (chat, Change::Archive(archived))
        }
        Command::SetPinned(chat, pinned) if ChatKind::from_id(&chat) != ChatKind::Broadcast => {
            (chat, Change::Pin(pinned))
        }
        Command::MarkUnread(chat) if ChatKind::from_id(&chat) != ChatKind::Broadcast => {
            if w.archive.chat(&chat)?.is_none_or(|row| row.unread > 0) {
                w.emit_chat(&chat)?;
                return Ok(None);
            }
            (chat, Change::Unread)
        }
        Command::FetchBlocklist => {
            let mut state = blocklist(&w.archive)?;
            state.pending = block_pending(bridge);
            state.loading = blocklist_loading(bridge);
            if !state.pending && !state.loading {
                state.loading = true;
                bridge.ask(
                    "fetchBlocklist",
                    json!({}),
                    Request::Chats(Box::new(Pending::FetchBlocklist)),
                );
            }
            w.ui.emit(blocklist_event(state, None));
            return Ok(None);
        }
        Command::SetBlocked { chat, blocked } => {
            let mut state = blocklist(&w.archive)?;
            state.pending = block_pending(bridge);
            state.loading = blocklist_loading(bridge);
            state.failed = state.ids.is_none() && !state.loading;
            if state.ids.is_none()
                || state.pending
                || state.loading
                || !blocking::eligible(&chat, w.me.as_deref(), None)
            {
                w.ui.emit(blocklist_event(state, Some(Failure::Refused)));
                return Ok(None);
            }
            state.pending = true;
            w.ui.emit(blocklist_event(state, None));
            bridge.ask(
                "block",
                json!({ "chat": chat, "blocked": blocked }),
                Request::Chats(Box::new(Pending::Block { chat, blocked })),
            );
            return Ok(None);
        }
        Command::SetDisappearingTimer { chat, seconds }
            if ChatKind::from_id(&chat) != ChatKind::Broadcast =>
        {
            w.ui.emit(Event::TimerSaving {
                chat: chat.clone(),
                saving: true,
            });
            bridge.ask(
                "disappearing",
                json!({ "chat": chat, "seconds": seconds }),
                Request::Chats(Box::new(Pending::Disappearing { chat, seconds, at })),
            );
            return Ok(None);
        }
        Command::LeaveGroup { chat, archive } if ChatKind::from_id(&chat) == ChatKind::Group => {
            bridge.ask(
                "leave",
                json!({ "chat": chat }),
                Request::Chats(Box::new(Pending::Leave { chat, archive })),
            );
            return Ok(None);
        }
        Command::DeleteChat(chat) if ChatKind::from_id(&chat) != ChatKind::Broadcast => {
            let Some(boundary) = w.archive.messages(&chat, None, 1)?.pop().filter(|row| {
                row.timestamp > 0 && !matches!(row.status, Delivery::Pending | Delivery::Failed)
            }) else {
                w.ui.emit(Event::Error(
                    gettext(w.locale, "Could not read this chat's messages. Try again")
                        .into_owned(),
                ));
                return Ok(None);
            };
            if !bridge.pending.values().any(|(request, _)| {
                matches!(request, Request::Chats(pending)
                    if matches!(pending.as_ref(), Pending::Delete { chat: active } if *active == chat))
            }) {
                bridge.ask(
                    "deleteChat",
                    json!({ "boundary": { "chat": chat, "id": boundary.id, "ts": boundary.timestamp } }),
                    Request::Chats(Box::new(Pending::Delete { chat })),
                );
            }
            return Ok(None);
        }
        Command::ClearChat(_) => {
            // The desktop promises to keep stars; the legacy RPC deletes them.
            w.ui.unavailable(w.locale);
            return Ok(None);
        }
        cmd => return Ok(Some(cmd)),
    };
    bridge.ask(
        "modify",
        change.params(&chat),
        Request::Chats(Box::new(Pending::Modify { chat, change, at })),
    );
    Ok(None)
}

pub(super) fn response(
    w: &mut Worker<'_>,
    pending: Pending,
    value: &Value,
) -> crate::archive::Result<()> {
    let success = accepted(value);
    match pending {
        Pending::Modify { chat, change, at } => {
            if success {
                let archived = match &change {
                    Change::Archive(archived) => Some(*archived),
                    _ => None,
                };
                if let Err(error) = change.save(&w.archive, &chat, at) {
                    if let Some(archived) = archived {
                        return refuse_archive(w, &chat, archived, ArchiveFailure::Write);
                    }
                    return Err(error);
                }
            } else {
                change.failure(w);
            }
            w.emit_chat(&chat)?;
        }
        Pending::Block { chat, blocked } => {
            let mut state = blocklist(&w.archive)?;
            let error = if success {
                if let Some(ids) = &mut state.ids {
                    set_blocked(ids, &chat, blocked);
                    save_blocklist(&w.archive, ids)?;
                }
                None
            } else {
                Some(Failure::Refused)
            };
            w.ui.emit(blocklist_event(state, error));
        }
        Pending::FetchBlocklist => {
            let mut state = blocklist(&w.archive)?;
            // The durable snapshot is the only writer. It may still be behind
            // older outbox events when this reply arrives.
            state.failed = !value["ok"]["chats"].is_array();
            w.ui.emit(blocklist_event(state, None));
        }
        Pending::Disappearing { chat, seconds, at } => {
            w.ui.emit(Event::TimerSaving {
                chat: chat.clone(),
                saving: false,
            });
            if success {
                w.archive.set_ephemeral(&chat, seconds, at / 1000)?;
            } else {
                w.ui.emit(Event::Error(
                    gettext(w.locale, "Could not change disappearing messages.").into_owned(),
                ));
            }
            w.emit_chat(&chat)?;
        }
        Pending::Leave { chat, .. } => {
            if success {
                if let Some(row) = w.archive.chat(&chat)? {
                    let mut participants = row.participants;
                    participants.retain(|id| Some(id.as_str()) != w.me.as_deref());
                    w.archive.begin_batch()?;
                    w.archive.set_group_info(&chat, None, &participants, true)?;
                    w.archive.set_left(&chat, true)?;
                    w.archive.end_batch()?;
                }
            } else {
                w.ui.emit(Event::Error(
                    gettext(w.locale, "Could not leave the group.").into_owned(),
                ));
            }
            w.emit_chat(&chat)?;
        }
        Pending::Delete { chat } => {
            // The durable per-message deletions, not this unbounded reply,
            // are the authority on which rows have gone.
            if !success {
                w.ui.emit(Event::Error(
                    gettext(
                        w.locale,
                        "The phone did not delete this chat. Try again when connected",
                    )
                    .into_owned(),
                ));
                w.emit_chat(&chat)?;
            }
        }
    }
    Ok(())
}

fn accepted(value: &Value) -> bool {
    // Each chat mutation returns an explicit JSON null on success.
    value.get("ok") == Some(&Value::Null)
}

/// The marker has no message range. Remove an empty conversation only;
/// individual deletion events identify the messages that WhatsApp removed.
pub(super) fn persist_chat_gone(
    archive: &Archive,
    chat: &str,
) -> crate::archive::Result<Option<Event>> {
    if !archive.messages(chat, None, 1)?.is_empty() {
        return Ok(archive
            .chat(chat)?
            .map(|row| Event::ChatUpdated(Box::new(row))));
    }
    let removed = archive.delete_chat(chat)?;
    Ok(removed
        .existed
        .then(|| Event::ChatRemoved { chat: chat.into() }))
}

/// Apply explicit phone settings even after request acknowledgments have
/// established a version in the archive.
pub(super) fn persist_flags(
    archive: &Archive,
    chat: &Chat,
    patch: &Value,
) -> crate::archive::Result<()> {
    let at = timestamp().as_millis() as i64;
    if patch["mutedUntil"].is_i64() {
        archive.set_muted_at(&chat.id, chat.muted_until, at)?;
    }
    if patch["archived"].is_boolean() {
        archive.set_archived_at(&chat.id, chat.archived, at)?;
    }
    if patch["pinned"].is_boolean() {
        archive.set_pinned_at(&chat.id, chat.pinned, at)?;
    }
    Ok(())
}

/// Called inside the durable bridge event transaction so advancing its cursor
/// cannot lose the confirmed blocklist.
pub(super) fn persist_blocklist(
    archive: &Archive,
    value: &Value,
) -> crate::archive::Result<Option<Event>> {
    let Some(rows) = value["chats"].as_array() else {
        return Ok(None);
    };
    let ids = match value["event"].as_str() {
        Some("blocklist") => rows
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| blocking::eligible(id, None, None))
            .map(str::to_owned)
            .collect(),
        Some("chats") => {
            let patches: Vec<_> = rows
                .iter()
                .filter_map(|row| Some((row["id"].as_str()?, row["blocked"].as_bool()?)))
                .filter(|(id, _)| blocking::eligible(id, None, None))
                .collect();
            if patches.is_empty() {
                return Ok(None);
            }
            let Some(mut ids) = blocklist(archive)?.ids else {
                // The bridge fetches a complete snapshot when it connects.
                return Ok(None);
            };
            for (id, blocked) in patches {
                set_blocked(&mut ids, id, blocked);
            }
            ids
        }
        _ => return Ok(None),
    };
    save_blocklist(archive, &ids)?;
    Ok(Some(blocklist_event(
        Blocklist {
            ids: Some(ids),
            ..Blocklist::default()
        },
        None,
    )))
}

fn blocklist(archive: &Archive) -> crate::archive::Result<Blocklist> {
    Ok(Blocklist {
        ids: archive
            .meta(BLOCKLIST_KEY)?
            .and_then(|value| serde_json::from_str(&value).ok()),
        ..Blocklist::default()
    })
}

fn save_blocklist(archive: &Archive, ids: &HashSet<String>) -> crate::archive::Result<()> {
    archive.set_meta(BLOCKLIST_KEY, &json!(ids).to_string())
}

fn set_blocked(ids: &mut HashSet<String>, chat: &str, blocked: bool) {
    if blocked {
        ids.insert(chat.to_owned());
    } else {
        ids.remove(chat);
    }
}

fn blocklist_event(state: Blocklist, error: Option<Failure>) -> Event {
    Event::Blocklist { state, error }
}

fn block_pending(bridge: &Bridge) -> bool {
    bridge.pending.values().any(|(request, _)| {
        matches!(request, Request::Chats(pending) if matches!(pending.as_ref(), Pending::Block { .. }))
    })
}

fn blocklist_loading(bridge: &Bridge) -> bool {
    bridge.pending.values().any(|(request, _)| {
        matches!(request, Request::Chats(pending) if matches!(pending.as_ref(), Pending::FetchBlocklist))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "15550002222@s.whatsapp.net";
    const GROUP: &str = "120363000000001@g.us";

    fn with_worker(test: impl FnOnce(&mut Worker<'_>, std::sync::mpsc::Receiver<Event>)) {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        worker.archive.ensure_chat(CHAT, "Fixture").unwrap();
        test(&mut worker, received);
    }

    #[test]
    fn mute_encoding_distinguishes_off_forever_and_an_expiry() {
        for (until, wire) in [(None, 0), (Some(0), MUTE_FOREVER), (Some(12_345), 12_345)] {
            assert_eq!(
                Change::Mute(until).params(CHAT),
                json!({ "chat": CHAT, "mutedUntil": wire })
            );
        }
        assert_eq!(
            Change::Unread.params(CHAT),
            json!({ "chat": CHAT, "markRead": false })
        );
    }

    #[test]
    fn settings_wait_for_success_and_failures_restore_the_saved_chat() {
        with_worker(|worker, received| {
            for (change, reply) in [
                (Change::Mute(Some(0)), json!({ "ok": null })),
                (Change::Pin(true), json!({ "ok": null })),
                (Change::Archive(true), json!({ "ok": null })),
                (Change::Unread, json!({ "ok": null })),
                (Change::Pin(false), json!({ "ok": false })),
                (Change::Mute(None), json!({ "error": "fixture rejection" })),
            ] {
                response(
                    worker,
                    Pending::Modify {
                        chat: CHAT.into(),
                        change,
                        at: 1234,
                    },
                    &reply,
                )
                .unwrap();
            }
            let row = worker.archive.chat(CHAT).unwrap().unwrap();
            assert!(row.pinned && row.archived && row.marked_unread);
            assert_eq!(row.muted_until, Some(0));
            assert_eq!(row.pinned_at, 1234);
            assert!(received.try_iter().any(|event| matches!(
                event, Event::ChatUpdated(row) if row.pinned && row.muted_until == Some(0)
            )));

            let mut phone = row;
            phone.pinned = false;
            persist_flags(&worker.archive, &phone, &json!({ "pinned": false })).unwrap();
            let row = worker.archive.chat(CHAT).unwrap().unwrap();
            assert!(!row.pinned && row.archived);
            assert_eq!(row.muted_until, Some(0));
        });
    }

    #[test]
    fn block_changes_use_the_confirmed_list_and_a_failed_unblock_leaves_it_intact() {
        with_worker(|worker, received| {
            let snapshot = json!({ "event": "blocklist", "chats": [] });
            assert!(matches!(
                persist_blocklist(&worker.archive, &snapshot).unwrap(),
                Some(Event::Blocklist { state, .. }) if state.ids.is_some()
            ));
            response(
                worker,
                Pending::Block {
                    chat: CHAT.into(),
                    blocked: true,
                },
                &json!({ "ok": null }),
            )
            .unwrap();
            response(
                worker,
                Pending::Block {
                    chat: CHAT.into(),
                    blocked: false,
                },
                &json!({ "ok": false }),
            )
            .unwrap();
            assert!(received.try_iter().any(|event| matches!(
                event,
                Event::Blocklist { state, error: Some(Failure::Refused) }
                    if state.contains(CHAT) && !state.pending
            )));
            persist_blocklist(
                &worker.archive,
                &json!({ "event": "chats", "chats": [{ "id": CHAT, "blocked": false }] }),
            )
            .unwrap();
            assert!(!blocklist(&worker.archive).unwrap().contains(CHAT));
        });
    }

    #[test]
    fn blocklist_refresh_replaces_the_cache_and_offline_reads_use_it() {
        with_worker(|worker, received| {
            let previous = "15550003333@s.whatsapp.net";
            for chats in [json!([previous]), json!([CHAT])] {
                persist_blocklist(
                    &worker.archive,
                    &json!({ "event": "blocklist", "chats": chats }),
                )
                .unwrap();
            }
            response(worker, Pending::FetchBlocklist, &json!({ "ok": false })).unwrap();
            assert!(matches!(
                received.try_recv(),
                Ok(Event::Blocklist { state, .. })
                    if state.failed && state.contains(CHAT) && !state.contains(previous)
            ));
            assert!(
                local_command(worker, false, Command::FetchBlocklist)
                    .unwrap()
                    .is_none()
            );
            assert!(matches!(
                received.try_recv(),
                Ok(Event::Blocklist { state, error: None })
                    if state.contains(CHAT) && !state.loading
            ));
            assert!(
                local_command(worker, true, Command::FetchBlocklist)
                    .unwrap()
                    .is_some()
            );
        });
    }

    #[test]
    fn offline_archive_rolls_back_and_keep_archived_respects_the_message_boundary() {
        with_worker(|worker, received| {
            worker.archive.set_archived_at(CHAT, true, 2_000).unwrap();
            assert!(
                local_command(worker, false, Command::SetArchived(CHAT.into(), false))
                    .unwrap()
                    .is_none()
            );
            assert!(matches!(
                received.try_recv(),
                Ok(Event::ArchiveFailed {
                    archived: false,
                    failure: ArchiveFailure::Offline
                })
            ));
            assert!(matches!(received.try_recv(), Ok(Event::ChatUpdated(row)) if row.archived));
            unarchive_for_message(&worker.archive, CHAT, 3).unwrap();
            assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);

            assert!(
                local_command(worker, false, Command::SetKeepChatsArchived(false))
                    .unwrap()
                    .is_none()
            );
            unarchive_for_message(&worker.archive, CHAT, 2).unwrap();
            assert!(worker.archive.chat(CHAT).unwrap().unwrap().archived);
            unarchive_for_message(&worker.archive, CHAT, 3).unwrap();
            assert!(!worker.archive.chat(CHAT).unwrap().unwrap().archived);
        });
    }

    #[test]
    fn interrupted_timer_clears_saving_without_changing_the_expiration() {
        with_worker(|worker, received| {
            for (seconds, reply) in [(86_400, json!({ "ok": null })), (0, json!({ "ok": false }))] {
                response(
                    worker,
                    Pending::Disappearing {
                        chat: CHAT.into(),
                        seconds,
                        at: 1234,
                    },
                    &reply,
                )
                .unwrap();
            }
            assert_eq!(
                worker.archive.ephemeral_expiration(CHAT).unwrap(),
                Some(86_400)
            );
            assert_eq!(
                received
                    .try_iter()
                    .filter(|event| matches!(
                        event,
                        Event::TimerSaving { chat, saving: false } if chat == CHAT
                    ))
                    .count(),
                2,
            );
        });
    }

    #[test]
    fn leave_marks_membership_only_on_success_and_archives_as_a_follow_up() {
        with_worker(|worker, _| {
            worker.archive.ensure_chat(GROUP, "Fixture group").unwrap();
            for (reply, success) in [
                (json!({ "ok": false }), false),
                (json!({ "ok": null }), true),
            ] {
                let pending = Pending::Leave {
                    chat: GROUP.into(),
                    archive: true,
                };
                let follow_up = pending.follow_up(&reply);
                assert_eq!(
                    matches!(follow_up, Some(Command::SetArchived(chat, true)) if chat == GROUP),
                    success
                );
                response(worker, pending, &reply).unwrap();
                let row = worker.archive.chat(GROUP).unwrap().unwrap();
                assert_eq!(row.left, success);
                assert_eq!(row.read_only, success);
                assert!(!row.archived);
            }
        });
    }

    #[test]
    fn a_chat_gone_marker_leaves_unlisted_messages_intact() {
        with_worker(|worker, received| {
            persist(
                &worker.archive,
                &json!({
                    "event": "messages", "origin": "live", "messages": [
                        {"chat": CHAT, "id": "old", "kind": "text", "text": "old", "ts": 200, "fromMe": false},
                        {"chat": CHAT, "id": "new", "kind": "text", "text": "new", "ts": 200, "fromMe": false},
                    ]
                }),
            )
            .unwrap();
            response(
                worker,
                Pending::Delete { chat: CHAT.into() },
                &json!({ "ok": false }),
            )
            .unwrap();
            assert!(
                received
                    .try_iter()
                    .any(|event| matches!(event, Event::Error(_)))
            );
            assert_eq!(worker.archive.messages(CHAT, None, 10).unwrap().len(), 2);
            worker.archive.delete_message(CHAT, "old").unwrap();
            assert!(matches!(
                persist_chat_gone(&worker.archive, CHAT).unwrap(),
                Some(Event::ChatUpdated(_))
            ));
            assert!(worker.archive.message(CHAT, "new").unwrap().is_some());
            worker.archive.delete_message(CHAT, "new").unwrap();
            assert!(matches!(
                persist_chat_gone(&worker.archive, CHAT).unwrap(),
                Some(Event::ChatRemoved { chat }) if chat == CHAT
            ));
        });
    }
}
