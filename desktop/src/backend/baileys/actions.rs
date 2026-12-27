use super::*;
use crate::model::{Content, MentionRef, Message, PinDuration};

const LEGACY_PIN_DURATION: PinDuration = PinDuration::Days30;
const STARRED_LIMIT: usize = 200;

pub(super) enum Pending {
    Edit {
        chat: String,
        id: String,
        text: Option<String>,
    },
    React,
    Forward,
    Star {
        chat: String,
        id: String,
        starred: bool,
    },
    Pin {
        chat: String,
        id: String,
        pinned: bool,
    },
    Remove {
        chat: String,
        id: String,
        everyone: bool,
    },
}

fn ask(bridge: &mut Bridge, method: &str, params: Value, pending: Pending) {
    bridge.ask(method, params, Request::Actions(Box::new(pending)));
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> crate::archive::Result<Option<Command>> {
    if query(w, &cmd)? {
        return Ok(None);
    }
    match cmd {
        Command::EditText {
            chat,
            id,
            text,
            mentions,
        } => {
            for (request, _) in bridge.pending.values_mut() {
                if let Request::Actions(pending) = request
                    && let Pending::Edit {
                        chat: previous_chat,
                        id: previous_id,
                        text: previous_text,
                    } = pending.as_mut()
                    && previous_chat == &chat
                    && previous_id == &id
                {
                    // Only the newest edit can reopen the composer on failure.
                    *previous_text = None;
                }
            }
            ask(
                bridge,
                "edit",
                json!({ "chat": chat, "id": id, "text": text, "mentions": mentions }),
                Pending::Edit {
                    chat,
                    id,
                    text: Some(text),
                },
            );
        }
        Command::React {
            chat,
            message,
            emoji,
        } => ask(
            bridge,
            "react",
            json!({ "chat": chat, "id": message, "emoji": emoji }),
            Pending::React,
        ),
        Command::Forward {
            from_chat,
            messages,
            to_chats,
        } => {
            let limit = forward_limit(&w.archive, &from_chat, &messages)?;
            if to_chats.len() > limit {
                let error = if limit == 1 {
                    gettext(
                        w.locale,
                        "Messages forwarded many times can be forwarded to only one chat",
                    )
                    .into_owned()
                } else {
                    gettext(
                        w.locale,
                        "Messages can be forwarded to up to {limit} chats at once",
                    )
                    .replace("{limit}", &limit.to_string())
                };
                w.ui.emit(Event::Error(error));
                return Ok(None);
            }
            for to in to_chats {
                for id in &messages {
                    ask(
                        bridge,
                        "forward",
                        json!({ "chat": from_chat, "id": id, "to": to }),
                        Pending::Forward,
                    );
                }
            }
        }
        Command::SetStar {
            chat,
            message: id,
            starred,
        } => ask(
            bridge,
            "star",
            json!({ "chat": chat, "id": id, "starred": starred }),
            Pending::Star { chat, id, starred },
        ),
        Command::SetMessagePinned {
            chat,
            message: id,
            duration,
        } => {
            let pinned = duration.is_some();
            if pinned && w.archive.pin_full(&chat, &id, now())? {
                w.ui.emit(Event::Error(
                    gettext(w.locale, "This chat already has three pinned messages").into_owned(),
                ));
                return Ok(None);
            }
            let mut params = json!({ "chat": chat, "id": id, "pinned": pinned });
            if let Some(duration) = duration {
                params["duration"] = json!(duration.secs());
            }
            ask(bridge, "pin", params, Pending::Pin { chat, id, pinned });
        }
        Command::Revoke { chat, id } => remove(bridge, chat, id, true),
        Command::DeleteLocal { chat, id } => remove(bridge, chat, id, false),
        cmd => return Ok(Some(cmd)),
    }
    Ok(None)
}

fn remove(bridge: &mut Bridge, chat: String, id: String, everyone: bool) {
    ask(
        bridge,
        "remove",
        json!({ "chat": chat, "id": id, "everyone": everyone }),
        Pending::Remove { chat, id, everyone },
    );
}

pub(super) fn query(w: &Worker<'_>, cmd: &Command) -> crate::archive::Result<bool> {
    let event = match cmd {
        Command::ForwardLimit {
            from_chat,
            messages,
        } => Event::ForwardLimit {
            from_chat: from_chat.clone(),
            messages: messages.clone(),
            limit: forward_limit(&w.archive, from_chat, messages)?,
        },
        _ => return Ok(false),
    };
    w.ui.emit(event);
    Ok(true)
}

pub(super) fn load_chat(w: &Worker<'_>, chat: &str) -> crate::archive::Result<()> {
    w.ui.emit(stars(&w.archive, chat)?);
    w.ui.emit(pins(&w.archive, chat, now())?);
    Ok(())
}

fn forwarding_key(chat: &str, id: &str) -> String {
    format!("baileys_forwarding:{chat}:{id}")
}

fn forward_limit(
    archive: &Archive,
    chat: &str,
    messages: &[String],
) -> crate::archive::Result<usize> {
    for id in messages {
        if archive.meta(&forwarding_key(chat, id))?.is_some() {
            return Ok(crate::model::forward_limit(true));
        }
    }
    Ok(crate::model::forward_limit(false))
}

pub(super) fn response(
    w: &mut Worker<'_>,
    pending: Pending,
    value: &Value,
) -> crate::archive::Result<()> {
    // Successful action RPCs return null. Durable frames arrive separately
    // and are authoritative even when the reply times out.
    if value.get("ok").is_some_and(Value::is_null) {
        match pending {
            Pending::Star { chat, id, starred }
                if w.archive.starred_ids(&chat)?.contains(&id) == starred =>
            {
                w.ui.emit(Event::StarChanged {
                    chat,
                    message: id,
                    starred,
                    local: true,
                });
            }
            Pending::Pin { chat, id, pinned } => {
                let duration = w
                    .archive
                    .chat_pins(&chat, now())?
                    .iter()
                    .find(|pin| pin.id == id)
                    .and_then(|pin| pin_duration(pin.expires_at.saturating_sub(pin.pinned_at)));
                if duration.is_some() == pinned {
                    w.ui.emit(Event::PinChanged {
                        chat,
                        message: id,
                        duration,
                    });
                }
            }
            _ => {}
        }
        return Ok(());
    }

    let error = match pending {
        Pending::Edit { chat, id, text } => {
            if let Some(text) = text {
                if let Some(message) = w.archive.message(&chat, &id)? {
                    if message.edited && message.content == Content::text(text.clone()) {
                        return Ok(());
                    }
                    w.ui.emit(Event::MessageUpdated(Box::new(message)));
                }
                w.ui.emit(Event::EditRefused { chat, id, text });
            }
            gettext(w.locale, "Could not edit the message.")
        }
        Pending::React => gettext(w.locale, "Could not send the reaction."),
        Pending::Forward => gettext(w.locale, "Could not forward the message."),
        Pending::Star { .. } => gettext(w.locale, "Could not update the star."),
        Pending::Pin { .. } => gettext(w.locale, "Could not update the pin."),
        Pending::Remove {
            chat,
            id,
            everyone: true,
        } => {
            if let Some(message) = w.archive.message(&chat, &id)? {
                if matches!(message.content, Content::Revoked) {
                    return Ok(());
                }
                restore_revoked(w.ui, &w.archive, message)?;
            }
            gettext(w.locale, "Could not delete the message for everyone.")
        }
        Pending::Remove {
            everyone: false, ..
        } => gettext(w.locale, "Could not delete the message for me."),
    }
    .into_owned();
    w.ui.emit(Event::Error(error));
    Ok(())
}

/// Restores a bubble when an optimistic action is refused before it can be sent.
pub(super) fn reject_optimistic(
    ui: &Ui,
    archive: Option<&Archive>,
    cmd: &Command,
) -> crate::archive::Result<()> {
    let Some(archive) = archive else {
        return Ok(());
    };
    match cmd {
        Command::EditText { chat, id, .. } => {
            if let Some(message) = archive.message(chat, id)? {
                ui.emit(Event::MessageUpdated(Box::new(message)));
            }
        }
        Command::Revoke { chat, id } => {
            if let Some(message) = archive.message(chat, id)? {
                restore_revoked(ui, archive, message)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn restore_revoked(ui: &Ui, archive: &Archive, message: Message) -> crate::archive::Result<()> {
    let stars = stars(archive, &message.chat)?;
    ui.emit(Event::MessageUpdated(Box::new(message)));
    ui.emit(stars);
    ui.emit(Event::StarredList(archive.starred(STARRED_LIMIT)?));
    Ok(())
}

fn stars(archive: &Archive, chat: &str) -> crate::archive::Result<Event> {
    Ok(Event::Stars {
        chat: chat.to_owned(),
        ids: archive.starred_ids(chat)?.into_iter().collect(),
    })
}

fn pins(archive: &Archive, chat: &str, at: i64) -> crate::archive::Result<Event> {
    let items = if archive.chat(chat)?.is_some_and(|row| row.locked) {
        Vec::new()
    } else {
        archive.chat_pins(chat, at)?
    };
    Ok(Event::Pins {
        chat: chat.to_owned(),
        items,
    })
}

fn pin_duration(seconds: i64) -> Option<PinDuration> {
    PinDuration::ALL
        .into_iter()
        .find(|duration| duration.secs() == seconds)
}

fn persist_pin(
    archive: &Archive,
    chat: &str,
    id: &str,
    pinned: bool,
    value: &Value,
    now: i64,
) -> crate::archive::Result<()> {
    let pinned_at = value["pinnedAt"].as_i64().filter(|&at| at > 0);
    let at = pinned_at.unwrap_or(now);
    if !pinned {
        archive.unpin(chat, id, at)?;
        return Ok(());
    }
    let duration = value["pinDuration"].as_i64().and_then(pin_duration);
    if duration.is_none()
        && archive
            .chat_pins(chat, at)?
            .iter()
            .any(|pin| pin.id == id && pinned_at.is_none_or(|at| at == pin.pinned_at))
    {
        // A legacy/timing-less echo must not extend an already recorded pin.
        return Ok(());
    }
    let seconds = duration.unwrap_or(LEGACY_PIN_DURATION).secs();
    archive.pin(chat, id, at, at.saturating_add(seconds))?;
    Ok(())
}

/// Keep the last edit or revoke even if a later history frame brings the
/// original body again.
pub(super) fn preserve_body(message: &mut Message, existing: &Message) {
    if existing.edited || matches!(existing.content, Content::Revoked) {
        message.content = existing.content.clone();
        message.edited = existing.edited;
        message.mentions.clone_from(&existing.mentions);
        message.thumbnail.clone_from(&existing.thumbnail);
    }
}

/// Applies action frames in the parent's durable bridge batch.
pub(super) fn persist(
    archive: &Archive,
    value: &Value,
) -> crate::archive::Result<Option<Vec<Event>>> {
    let kind = value["event"].as_str();
    if matches!(kind, Some("messages" | "forwarded")) {
        for row in value["messages"].as_array().into_iter().flatten() {
            let forward_score = row["forwarded"].as_u64().or_else(|| row["count"].as_u64());
            if forward_score.is_some_and(|count| count >= 5)
                && let (Some(chat), Some(id)) = (row["chat"].as_str(), row["id"].as_str())
            {
                archive.set_meta(&forwarding_key(chat, id), "1")?;
            }
        }
        if kind == Some("messages") {
            return Ok(None);
        }
        return Ok(Some(Vec::new()));
    }
    if !matches!(kind, Some("edit" | "reaction" | "mark" | "delete")) {
        return Ok(None);
    }
    let mut events = Vec::new();
    let (Some(chat), Some(id)) = (value["chat"].as_str(), value["id"].as_str()) else {
        return Ok(Some(events));
    };
    let at = now();
    match kind {
        Some("edit") => {
            if let (Some(text), Some(message)) =
                (value["text"].as_str(), archive.message(chat, id)?)
            {
                let mentions = if let Some(rows) = value["mentions"].as_array() {
                    rows.iter()
                        .filter_map(|row| {
                            Some(MentionRef {
                                id: string(&row["id"])?,
                                user: string(&row["user"])?,
                            })
                        })
                        .collect()
                } else {
                    message.mentions
                };
                if archive.set_edited_content(chat, id, &Content::text(text), &mentions)? {
                    message_changed(archive, chat, id, at, &mut events)?;
                }
            }
        }
        Some("reaction") => {
            if let (Some(sender), Some(emoji), Some(message)) = (
                value["sender"].as_str().filter(|sender| !sender.is_empty()),
                value["emoji"].as_str(),
                archive.message(chat, id)?,
            ) && !matches!(message.content, Content::Revoked)
            {
                let me = archive.meta(ACCOUNT_KEY)?;
                if let Some(message) =
                    archive.set_reaction(chat, id, sender, me.as_deref() == Some(sender), emoji)?
                {
                    events.push(Event::MessageUpdated(Box::new(message)));
                }
            }
        }
        Some("delete") => {
            if archive.set_content(chat, id, &Content::Revoked, false)? {
                archive.unstar(chat, id, at)?;
                message_changed(archive, chat, id, at, &mut events)?;
            } else {
                // An original arriving after its revoke must not reappear.
                archive.delete_message(chat, id)?;
            }
        }
        Some("mark") if value["gone"].as_bool() == Some(true) => {
            archive.delete_message(chat, id)?;
            events.push(Event::MessageDeleted {
                chat: chat.to_owned(),
                id: id.to_owned(),
            });
            chat_changed(archive, chat, &mut events)?;
            events.push(pins(archive, chat, at)?);
        }
        Some("mark") => {
            if let Some(starred) = value["starred"].as_bool()
                && (!starred
                    || (!archive.message_removed(chat, id)?
                        && !archive
                            .message(chat, id)?
                            .is_some_and(|message| matches!(message.content, Content::Revoked))))
            {
                archive.set_star(chat, id, starred, at, false)?;
                events.push(Event::StarChanged {
                    chat: chat.to_owned(),
                    message: id.to_owned(),
                    starred,
                    local: false,
                });
            }
            if let Some(pinned) = value["pinned"].as_bool() {
                persist_pin(archive, chat, id, pinned, value, at)?;
                events.push(pins(archive, chat, at)?);
            }
        }
        _ => {}
    }
    Ok(Some(events))
}

fn message_changed(
    archive: &Archive,
    chat: &str,
    id: &str,
    at: i64,
    events: &mut Vec<Event>,
) -> crate::archive::Result<()> {
    if let Some(message) = archive.message(chat, id)? {
        events.push(Event::MessageUpdated(Box::new(message)));
    }
    chat_changed(archive, chat, events)?;
    events.push(pins(archive, chat, at)?);
    Ok(())
}

fn chat_changed(
    archive: &Archive,
    chat: &str,
    events: &mut Vec<Event>,
) -> crate::archive::Result<()> {
    if let Some(row) = archive.chat(chat)? {
        events.push(Event::ChatUpdated(Box::new(row)));
    }
    events.push(Event::ChatSharedChanged(chat.to_owned()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "120000000000000000@g.us";
    const ME: &str = "15550000001@s.whatsapp.net";
    const OTHER: &str = "15550000002@s.whatsapp.net";
    const ID: &str = "fixture-message";

    fn fixture() -> Archive {
        let archive = Archive::in_memory().unwrap();
        archive.set_meta(ACCOUNT_KEY, ME).unwrap();
        super::super::persist(
            &archive,
            &json!({
                "event": "messages", "origin": "history",
                "messages": [{
                    "chat": CHAT, "id": ID, "kind": "text", "text": "Original",
                    "sender": ME, "fromMe": true, "ts": 123, "status": 2
                }]
            }),
        )
        .unwrap();
        archive
    }

    fn apply(archive: &Archive, event: Value) -> Vec<Event> {
        persist(archive, &event).unwrap().unwrap()
    }

    #[test]
    fn edit_frames_replace_mentions_and_survive_old_message_snapshots() {
        let archive = fixture();
        let mut stale = archive.message(CHAT, ID).unwrap().unwrap();
        apply(
            &archive,
            json!({
                "event": "edit", "chat": CHAT, "id": ID, "text": "Hello @15550000002",
                "mentions": [{ "id": OTHER, "user": "15550000002" }]
            }),
        );
        let edited = archive.message(CHAT, ID).unwrap().unwrap();
        assert!(edited.edited);
        assert_eq!(edited.mentions[0].id, OTHER);
        preserve_body(&mut stale, &edited);
        assert!(stale.edited);
        assert_eq!(stale.content, Content::text("Hello @15550000002"));
        assert_eq!(stale.mentions, edited.mentions);
    }

    #[test]
    fn reaction_frames_replace_then_remove_our_own_reaction() {
        let archive = fixture();
        for (sender, emoji) in [(OTHER, "👍"), (ME, "👍"), (ME, "🎉")] {
            apply(
                &archive,
                json!({ "event": "reaction", "chat": CHAT, "id": ID,
                        "sender": sender, "emoji": emoji }),
            );
        }
        let message = archive.message(CHAT, ID).unwrap().unwrap();
        assert_eq!(message.reactions.len(), 2);
        assert!(
            message
                .reactions
                .iter()
                .any(|r| r.from_me && r.emoji == "🎉")
        );

        apply(
            &archive,
            json!({ "event": "reaction", "chat": CHAT, "id": ID, "sender": ME, "emoji": "" }),
        );
        let message = archive.message(CHAT, ID).unwrap().unwrap();
        assert_eq!(message.reactions.len(), 1);
        assert_eq!(message.reactions[0].sender, OTHER);
    }

    #[test]
    fn revoke_keeps_a_tombstone_and_delete_for_me_removes_it() {
        let archive = fixture();
        apply(
            &archive,
            json!({ "event": "mark", "chat": CHAT, "id": ID, "starred": true, "pinned": true }),
        );
        assert!(archive.starred_ids(CHAT).unwrap().contains(ID));
        let pinned = archive.chat_pins(CHAT, now()).unwrap();
        assert_eq!(
            pinned[0].expires_at - pinned[0].pinned_at,
            LEGACY_PIN_DURATION.secs()
        );

        let events = apply(
            &archive,
            json!({ "event": "delete", "chat": CHAT, "id": ID }),
        );
        assert!(events.iter().any(|event| matches!(
            event, Event::MessageUpdated(message) if matches!(message.content, Content::Revoked)
        )));
        assert!(archive.starred_ids(CHAT).unwrap().is_empty());
        assert!(archive.chat_pins(CHAT, now()).unwrap().is_empty());

        let events = apply(
            &archive,
            json!({ "event": "mark", "chat": CHAT, "id": ID, "gone": true }),
        );
        assert!(matches!(events.first(), Some(Event::MessageDeleted { id, .. }) if id == ID));
        assert!(archive.message(CHAT, ID).unwrap().is_none());
        assert!(archive.message_removed(CHAT, ID).unwrap());
    }

    #[test]
    fn timed_pin_acknowledges_the_stored_duration_and_never_restarts_on_replay() {
        let archive = fixture();
        let pinned_at = now() - 60;
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, archive, Locale::default());
        for duration in PinDuration::ALL {
            let frame = json!({
                "event": "mark", "chat": CHAT, "id": ID,
                "pinned": true, "pinnedAt": pinned_at, "pinDuration": duration.secs()
            });
            apply(&worker.archive, frame.clone());
            apply(&worker.archive, frame);
            apply(
                &worker.archive,
                json!({
                    "event": "mark", "chat": CHAT, "id": ID, "pinned": true, "pinnedAt": pinned_at
                }),
            );
            let expires_at = pinned_at + duration.secs();
            let rows = worker.archive.chat_pins(CHAT, expires_at - 1).unwrap();
            assert_eq!(rows[0].pinned_at, pinned_at);
            assert_eq!(rows[0].expires_at, expires_at);
            assert!(
                worker
                    .archive
                    .chat_pins(CHAT, expires_at)
                    .unwrap()
                    .is_empty()
            );
            response(
                &mut worker,
                Pending::Pin {
                    chat: CHAT.into(),
                    id: ID.into(),
                    pinned: true,
                },
                &json!({ "ok": null }),
            )
            .unwrap();
            assert!(
                matches!(received.try_recv(), Ok(Event::PinChanged { duration: Some(acknowledged), .. })
                if acknowledged == duration)
            );
        }
    }

    #[test]
    fn interrupted_edits_and_revokes_restore_the_archived_message_and_star() {
        let archive = fixture();
        archive.star(CHAT, ID, now()).unwrap();
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, archive, Locale::default());

        response(
            &mut worker,
            Pending::Edit {
                chat: CHAT.into(),
                id: ID.into(),
                text: Some("Draft".into()),
            },
            &json!({ "ok": null }),
        )
        .unwrap();
        assert!(received.try_recv().is_err());

        response(
            &mut worker,
            Pending::Edit {
                chat: CHAT.into(),
                id: ID.into(),
                text: Some("Draft".into()),
            },
            &json!({ "ok": false }),
        )
        .unwrap();
        assert!(
            matches!(received.try_recv(), Ok(Event::MessageUpdated(message))
            if message.content == Content::text("Original"))
        );
        assert!(
            matches!(received.try_recv(), Ok(Event::EditRefused { text, .. }) if text == "Draft")
        );
        assert!(matches!(received.try_recv(), Ok(Event::Error(_))));

        response(
            &mut worker,
            Pending::Remove {
                chat: CHAT.into(),
                id: ID.into(),
                everyone: true,
            },
            &json!({ "error": "fixture failure" }),
        )
        .unwrap();
        assert!(
            matches!(received.try_recv(), Ok(Event::MessageUpdated(message))
            if message.content == Content::text("Original"))
        );
        assert!(matches!(received.try_recv(), Ok(Event::Stars { ids, .. }) if ids == [ID]));
    }

    #[test]
    fn forwarding_limits_use_bridge_forwarding_scores() {
        let archive = fixture();
        apply(
            &archive,
            json!({ "event": "forwarded", "messages": [
                { "chat": CHAT, "id": ID, "count": 5 },
                { "chat": CHAT, "id": "once", "count": 1 }
            ] }),
        );
        assert_eq!(forward_limit(&archive, CHAT, &[ID.into()]).unwrap(), 1);
        assert_eq!(
            forward_limit(&archive, CHAT, &["once".into()]).unwrap(),
            crate::model::forward_limit(false)
        );
    }
}
