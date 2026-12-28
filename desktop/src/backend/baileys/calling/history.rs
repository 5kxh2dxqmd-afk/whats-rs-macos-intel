use super::*;

/// Runs inside the same archive transaction as the durable outbox cursor.
pub(super) fn persist(
    archive: &Archive,
    value: &Value,
) -> crate::archive::Result<Option<Vec<Event>>> {
    if value["event"] != "callHistory" {
        return Ok(None);
    }
    let mut events = Vec::new();
    let Some(me) = archive.meta(ACCOUNT_KEY)? else {
        return Ok(Some(events));
    };
    let mut chats = std::collections::BTreeMap::<String, Vec<Message>>::new();
    let own = own_ids(archive, &me)?;
    let backfill = value["backfill"] == true;
    for entry in value["entries"].as_array().into_iter().flatten().take(200) {
        let Some((message, source)) = message(entry, &me, &own) else {
            continue;
        };
        if store(archive, &message, source, backfill, &mut events)? {
            chats.entry(message.chat.clone()).or_default().push(message);
        }
    }
    let changed = !chats.is_empty() || !events.is_empty();
    for (chat, messages) in chats {
        if chat == CALL_LINK_CHAT {
            continue;
        }
        events.push(Event::Messages {
            chat: chat.clone(),
            messages,
            older: backfill,
            complete: false,
        });
        if let Some(row) = archive.chat(&chat)? {
            events.push(Event::ChatUpdated(Box::new(row)));
        }
    }
    if changed {
        events.push(Event::CallLog {
            entries: archive.call_log(crate::archive::CALL_LOG_LIMIT)?,
            session: CALL_LOG_SESSION,
        });
    }
    Ok(Some(events))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Missed,
    Message,
    Record,
}

fn digits(value: &str) -> bool {
    !value.is_empty() && value.len() <= 32 && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn direct_id(id: &str) -> bool {
    id.split_once('@')
        .is_some_and(|(user, host)| digits(user) && matches!(host, "s.whatsapp.net" | "lid"))
}

fn group_id(id: &str) -> bool {
    id.strip_suffix("@g.us").is_some_and(|user| {
        user.split_once('-')
            .map_or_else(|| digits(user), |(first, second)| digits(first) && digits(second))
    })
}

fn own_ids(archive: &Archive, me: &str) -> crate::archive::Result<Vec<String>> {
    let mut own = vec![me.to_owned()];
    let Some((user, host)) = me.split_once('@') else {
        return Ok(own);
    };
    for (lid, pn) in archive.lids()? {
        let candidate = match host {
            "s.whatsapp.net" if pn == user => format!("{lid}@lid"),
            "lid" if lid == user => format!("{pn}@s.whatsapp.net"),
            _ => continue,
        };
        if direct_id(&candidate) && !own.iter().any(|id| id.as_str() == candidate.as_str()) {
            own.push(candidate);
        }
    }
    Ok(own)
}

fn message(entry: &Value, me: &str, own: &[String]) -> Option<(Message, Source)> {
    let raw_id = entry["id"].as_str()?;
    if raw_id.is_empty()
        || raw_id.len() > 192
        || !raw_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.:-".contains(&c))
        || raw_id.starts_with(CALL_ENTRY_PREFIX)
    {
        return None;
    }
    let source = match entry["source"].as_str()? {
        "missed" => Source::Missed,
        "message" => Source::Message,
        "record" => Source::Record,
        _ => return None,
    };
    let chat = if let Some(chat) = entry["chat"].as_str() {
        if (!direct_id(chat) && !group_id(chat)) || own.iter().any(|id| id.as_str() == chat) {
            return None;
        }
        chat
    } else if source == Source::Record && entry.get("chat").is_some_and(Value::is_null) {
        CALL_LINK_CHAT
    } else {
        return None;
    };
    let timestamp = entry["ts"].as_i64().filter(|time| *time > 0)?;
    let from_me = entry["fromMe"].as_bool()?;
    let status = match entry["outcome"].as_str()? {
        "answered" => CallOutcome::Answered,
        "answered_elsewhere" => CallOutcome::AnsweredElsewhere,
        "missed" => CallOutcome::Missed,
        "declined" => CallOutcome::Declined,
        "failed" => CallOutcome::Failed,
        "no_answer" => CallOutcome::NoAnswer,
        _ => return None,
    };
    let group = entry["group"] == true || chat == CALL_LINK_CHAT || group_id(chat);
    let sender = if from_me {
        me
    } else if group {
        entry["sender"]
            .as_str()
            .filter(|id| direct_id(id) && !own.iter().any(|own| own.as_str() == *id))
            .unwrap_or(chat)
    } else {
        chat
    };
    let id = if source == Source::Message {
        raw_id.to_owned()
    } else {
        format!("{CALL_ENTRY_PREFIX}{raw_id}")
    };
    Some((
        Message {
            id,
            chat: chat.to_owned(),
            sender: sender.to_owned(),
            sender_name: None,
            from_me,
            timestamp,
            history_order: None,
            content: Content::Call {
                status,
                group,
                video: entry["video"] == true,
                duration: entry["duration"].as_u64().unwrap_or(0),
                participants: entry["participants"]
                    .as_u64()
                    .and_then(|count| u32::try_from(count).ok())
                    .filter(|count| group && *count > 0),
            },
            status: Delivery::None,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        },
        source,
    ))
}

fn store(
    archive: &Archive,
    message: &Message,
    source: Source,
    backfill: bool,
    events: &mut Vec<Event>,
) -> crate::archive::Result<bool> {
    let chat = &message.chat;
    let id = &message.id;
    let raw_id = id.strip_prefix(CALL_ENTRY_PREFIX);
    let local_id = if raw_id.is_some() {
        id.clone()
    } else {
        format!("{CALL_ENTRY_PREFIX}{id}")
    };
    // Baileys can first report a group ring under its creator and later
    // supply the exact same call id with its actual group. Settle that move
    // before any removal barrier can skip the group entry, so an earlier
    // notice in the caller's own chat is still retracted.
    if chat != CALL_LINK_CHAT {
        if group_id(chat) {
            for (other, is_group) in archive.call_entry_elsewhere(&local_id, chat)? {
                if !is_group {
                    archive.keep_call_cleared(&local_id, &other, chat)?;
                    remove(archive, &other, &local_id, events, true)?;
                }
            }
        } else if archive
            .call_entry_elsewhere(&local_id, chat)?
            .iter()
            .any(|(_, group)| *group)
            || archive.group_call_removed(&local_id)?
        {
            return Ok(false);
        }
        if let Some(raw) = raw_id
            && archive
                .message(chat, raw)?
                .is_some_and(|row| matches!(row.content, Content::Call { .. }))
        {
            return Ok(false);
        }
    }
    let paired = raw_id.unwrap_or(&local_id);
    if archive
        .removal_point(chat)?
        .is_some_and(|through| message.timestamp <= through)
        || archive.message_removed(chat, id)?
        || archive.message_removed(chat, paired)?
    {
        if chat != CALL_LINK_CHAT && group_id(chat) {
            archive.remember_unfiled_group_call(chat, &local_id)?;
        }
        return Ok(false);
    }
    let exact = archive.message(chat, id)?;
    if exact.as_ref().is_some_and(|existing| {
        existing.content == message.content && existing.sender == message.sender
    }) || (source == Source::Missed
        && exact.as_ref().is_some_and(|existing| {
            matches!(existing.content, Content::Call { status, video, .. }
                if !matches!(status, CallOutcome::Missed | CallOutcome::NoAnswer)
                    || (video && !matches!(message.content, Content::Call { video: true, .. })))
        }))
    {
        return Ok(false);
    }

    let twin = if raw_id.is_some() {
        None
    } else {
        archive
            .message(chat, &local_id)?
            .filter(|row| matches!(row.content, Content::Call { .. }))
            .map(|_| local_id)
    };

    if chat != CALL_LINK_CHAT {
        archive.ensure_chat(chat, crate::model::phone_of(chat).unwrap_or(chat))?;
        crate::backend::baileys::privacy::protect(archive, chat)?;
    }
    archive.insert_with_call_log_state(message, None, backfill)?;
    if let Some(twin) = twin {
        remove(archive, chat, &twin, events, false)?;
    }
    Ok(true)
}

fn remove(
    archive: &Archive,
    chat: &str,
    id: &str,
    events: &mut Vec<Event>,
    refresh_chat: bool,
) -> crate::archive::Result<()> {
    archive.delete_message(chat, id)?;
    events.push(Event::MessageDeleted {
        chat: chat.to_owned(),
        id: id.to_owned(),
    });
    if refresh_chat && let Some(row) = archive.chat(chat)? {
        events.push(Event::ChatUpdated(Box::new(row)));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Archive;
    use crate::model::CALL_LINK_CHAT;

    const ME: &str = "15550000009@s.whatsapp.net";
    const ME_LID: &str = "900000000009@lid";
    const PEER: &str = "15550000001@s.whatsapp.net";
    const CALLER: &str = "15550000002@s.whatsapp.net";
    const GROUP: &str = "120363000000000001@g.us";

    fn new_archive() -> Archive {
        let archive = Archive::in_memory().unwrap();
        archive.set_meta(ACCOUNT_KEY, ME).unwrap();
        archive
    }

    fn entry(id: &str, chat: &str, source: &str, ts: i64, from_me: bool, outcome: &str) -> Value {
        json!({
            "id": id, "chat": chat, "source": source, "ts": ts,
            "fromMe": from_me, "outcome": outcome,
        })
    }

    fn apply(archive: &Archive, entries: Vec<Value>) -> Vec<Event> {
        persist(
            archive,
            &json!({ "event": "callHistory", "entries": entries, "backfill": false }),
        )
        .unwrap()
        .unwrap()
    }

    fn ids(archive: &Archive) -> Vec<(String, String)> {
        archive
            .call_log(20)
            .unwrap()
            .into_iter()
            .map(|message| (message.chat, message.id))
            .collect()
    }

    fn status(archive: &Archive, chat: &str, id: &str) -> Option<CallOutcome> {
        archive.message(chat, id).unwrap().and_then(|message| match message.content {
            Content::Call { status, .. } => Some(status),
            _ => None,
        })
    }

    #[test]
    fn phone_call_messages_and_records_deduplicate_in_either_order() {
        for message_first in [true, false] {
            let archive = new_archive();
            let phone = entry("CALL1", PEER, "message", 100, false, "answered");
            let record = entry("CALL1", PEER, "record", 100, false, "answered");
            let (first, second) = if message_first { (phone, record) } else { (record, phone) };
            let first_events = apply(&archive, vec![first]);
            assert!(
                first_events
                    .iter()
                    .any(|event| matches!(event, Event::Messages { .. }))
            );
            let second_events = apply(&archive, vec![second]);
            assert_eq!(
                ids(&archive),
                [(PEER.to_owned(), "CALL1".to_owned())],
                "message-first={message_first}"
            );
            let local = format!("{CALL_ENTRY_PREFIX}CALL1");
            assert!(archive.message(PEER, &local).unwrap().is_none());
            if message_first {
                assert!(
                    !second_events
                        .iter()
                        .any(|event| matches!(event, Event::MessageDeleted { .. }))
                );
            } else {
                assert!(second_events.iter().any(|event| matches!(
                    event,
                    Event::MessageDeleted { chat, id }
                        if chat.as_str() == PEER && id.as_str() == local.as_str()
                )));
            }
            // Replaying either copy changes nothing and emits no duplicate update.
            assert!(apply(&archive, vec![entry("CALL1", PEER, "message", 100, false, "answered")]).is_empty());
            assert!(apply(&archive, vec![entry("CALL1", PEER, "record", 100, false, "answered")]).is_empty());
        }
    }

    #[test]
    fn missed_stubs_cannot_downgrade_completed_calls_and_records_upgrade_misses() {
        let archive = new_archive();
        let record = entry("CALL1", PEER, "record", 100, false, "answered");
        apply(&archive, vec![record]);
        let lower = apply(
            &archive,
            vec![entry("CALL1", PEER, "missed", 100, false, "missed")],
        );
        assert!(lower.is_empty());
        assert_eq!(
            status(&archive, PEER, &format!("{CALL_ENTRY_PREFIX}CALL1")),
            Some(CallOutcome::Answered)
        );

        let upgraded = new_archive();
        let missed = apply(
            &upgraded,
            vec![entry("CALL2", PEER, "missed", 100, false, "missed")],
        );
        assert!(missed.iter().any(|event| matches!(event, Event::Messages { .. })));
        let completed = apply(
            &upgraded,
            vec![entry("CALL2", PEER, "record", 100, false, "answered")],
        );
        assert!(completed.iter().any(|event| matches!(event, Event::Messages { .. })));
        assert_eq!(
            status(&upgraded, PEER, &format!("{CALL_ENTRY_PREFIX}CALL2")),
            Some(CallOutcome::Answered)
        );
        assert_eq!(ids(&upgraded).len(), 1);
    }

    #[test]
    fn a_removed_groups_record_still_retracts_an_earlier_direct_notice() {
        for notice_first in [true, false] {
            let archive = new_archive();
            archive.ensure_chat(GROUP, "Deleted group").unwrap();
            archive.remove_chat_through(GROUP, 200, true).unwrap();
            let local = format!("{CALL_ENTRY_PREFIX}CALLGROUP");
            if notice_first {
                let _ = apply(
                    &archive,
                    vec![entry("CALLGROUP", CALLER, "missed", 150, false, "missed")],
                );
                assert_eq!(ids(&archive), [(CALLER.to_owned(), local.clone())]);
            }
            let record = apply(
                &archive,
                vec![entry("CALLGROUP", GROUP, "record", 150, false, "missed")],
            );
            if notice_first {
                assert!(record.iter().any(|event| matches!(
                    event,
                    Event::MessageDeleted { chat, id }
                        if chat.as_str() == CALLER && id.as_str() == local.as_str()
                )));
                assert!(record.iter().any(|event| matches!(
                    event,
                    Event::ChatUpdated(chat) if chat.id.as_str() == CALLER
                )));
                assert!(record
                    .iter()
                    .any(|event| matches!(event, Event::CallLog { entries, .. } if entries.is_empty())));
            }
            assert!(archive.message(CALLER, &local).unwrap().is_none());
            assert!(archive.message(GROUP, &local).unwrap().is_none());
            assert!(archive.chat(GROUP).unwrap().is_none());
            assert!(ids(&archive).is_empty());
            // The deleted group's barrier keeps its call out of the caller's own chat afterwards.
            let replay = apply(
                &archive,
                vec![entry("CALLGROUP", CALLER, "missed", 150, false, "missed")],
            );
            assert!(replay.is_empty());
            assert!(ids(&archive).is_empty());
        }
    }

    #[test]
    fn a_group_record_keeps_a_cleared_direct_notices_state() {
        let archive = new_archive();
        apply(
            &archive,
            vec![entry("CALLGROUP", CALLER, "missed", 150, false, "missed")],
        );
        archive.clear_call_log(150).unwrap();
        assert!(ids(&archive).is_empty());
        apply(
            &archive,
            vec![entry("CALLGROUP", GROUP, "record", 150, false, "missed")],
        );
        let local = format!("{CALL_ENTRY_PREFIX}CALLGROUP");
        assert!(archive.message(CALLER, &local).unwrap().is_none());
        assert!(archive.message(GROUP, &local).unwrap().is_some());
        assert!(ids(&archive).is_empty());
    }

    #[test]
    fn a_group_phone_message_retracts_a_direct_notice_and_wins_its_id() {
        let archive = new_archive();
        apply(
            &archive,
            vec![entry("CALLGROUP", CALLER, "missed", 150, false, "missed")],
        );
        let local = format!("{CALL_ENTRY_PREFIX}CALLGROUP");
        apply(
            &archive,
            vec![entry("CALLGROUP", GROUP, "message", 150, false, "missed")],
        );
        assert!(archive.message(CALLER, &local).unwrap().is_none());
        assert!(archive.message(GROUP, &local).unwrap().is_none());
        assert!(archive.message(GROUP, "CALLGROUP").unwrap().is_some());
        assert_eq!(ids(&archive), [(GROUP.to_owned(), "CALLGROUP".to_owned())]);
    }

    #[test]
    fn account_and_chat_validation_rejects_foreign_and_malformed_entries() {
        let no_account = Archive::in_memory().unwrap();
        let events = persist(
            &no_account,
            &json!({
                "event": "callHistory",
                "entries": [entry("CALL1", PEER, "record", 100, false, "missed")],
            }),
        )
        .unwrap()
        .unwrap();
        assert!(events.is_empty());
        assert!(no_account.chat(PEER).unwrap().is_none());
        assert!(no_account.message(PEER, "CALL1").unwrap().is_none());

        let archive = new_archive();
        archive.put_lid("900000000009", "15550000009").unwrap();
        for bad in [
            json!({"id": "CALL1", "chat": ME, "source": "record", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": ME_LID, "source": "record", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": CALL_LINK_CHAT, "source": "message", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": "not-a-chat", "source": "message", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": "123@broadcast", "source": "message", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": "abc@g.us", "source": "message", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": null, "source": "missed", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": "not-a-chat", "source": "record", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "whats-rs-call-spoof", "chat": PEER, "source": "message", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": PEER, "source": "bogus", "ts": 100, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": PEER, "source": "message", "ts": 0, "fromMe": false, "outcome": "missed"}),
            json!({"id": "CALL1", "chat": PEER, "source": "message", "ts": 100, "fromMe": false, "outcome": "bogus"}),
        ] {
            let events = apply(&archive, vec![bad]);
            assert!(events.is_empty());
        }
        assert!(archive.chat(PEER).unwrap().is_none());
        assert!(archive.chat(ME).unwrap().is_none());
        assert!(archive.chat(ME_LID).unwrap().is_none());

        let link = apply(
            &archive,
            vec![json!({
                "id": "LINKCALL", "chat": null, "source": "record", "ts": 100,
                "fromMe": true, "outcome": "answered", "group": true, "video": true,
                "participants": 2,
            })],
        );
        assert!(link.iter().any(|event| matches!(event, Event::CallLog { entries, .. } if entries.len() == 1)));
        assert!(link.iter().all(|event| !matches!(event, Event::Messages { .. } | Event::ChatUpdated(_))));
        assert!(archive.chat(CALL_LINK_CHAT).unwrap().is_none());
        assert!(archive.message(CALL_LINK_CHAT, &format!("{CALL_ENTRY_PREFIX}LINKCALL")).unwrap().is_some());
        assert!(matches!(
            archive.message(CALL_LINK_CHAT, &format!("{CALL_ENTRY_PREFIX}LINKCALL"))
                .unwrap()
                .unwrap()
                .content,
            Content::Call { group: true, video: true, participants: Some(2), .. }
        ));
    }

    #[test]
    fn removed_messages_and_paired_ids_cannot_replay_into_the_call_log() {
        let archive = new_archive();
        apply(
            &archive,
            vec![entry("PAIR1", PEER, "message", 100, false, "missed")],
        );
        archive.delete_message(PEER, "PAIR1").unwrap();
        assert!(ids(&archive).is_empty());
        assert!(apply(
            &archive,
            vec![entry("PAIR1", PEER, "record", 100, false, "missed")],
        )
        .is_empty());
        assert!(ids(&archive).is_empty());
        assert!(archive.message(PEER, &format!("{CALL_ENTRY_PREFIX}PAIR1")).unwrap().is_none());

        let other = new_archive();
        let local = format!("{CALL_ENTRY_PREFIX}PAIR2");
        apply(&other, vec![entry("PAIR2", PEER, "record", 100, false, "missed")]);
        other.delete_message(PEER, &local).unwrap();
        assert!(apply(&other, vec![entry("PAIR2", PEER, "message", 100, false, "missed")]).is_empty());
        assert!(ids(&other).is_empty());
        assert!(other.message(PEER, "PAIR2").unwrap().is_none());

        let gone = new_archive();
        gone.ensure_chat(PEER, "Deleted").unwrap();
        gone.remove_chat_through(PEER, 200, true).unwrap();
        assert!(apply(&gone, vec![entry("OLD", PEER, "record", 100, false, "missed")]).is_empty());
        assert!(gone.chat(PEER).unwrap().is_none());
        assert!(ids(&gone).is_empty());
    }
}
