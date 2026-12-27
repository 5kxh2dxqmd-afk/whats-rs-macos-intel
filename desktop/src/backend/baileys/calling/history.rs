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
    let backfill = value["backfill"] == true;
    for entry in value["entries"].as_array().into_iter().flatten().take(200) {
        let Some((message, source)) = message(entry, &me) else {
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

fn message(entry: &Value, me: &str) -> Option<(Message, Source)> {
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
        if !matches!(ChatKind::from_id(chat), ChatKind::Direct | ChatKind::Group) || chat == me {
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
    let group = entry["group"] == true || chat == CALL_LINK_CHAT || chat.ends_with("@g.us");
    let sender = if from_me {
        me
    } else if group {
        entry["sender"]
            .as_str()
            .filter(|id| ChatKind::from_id(id) == ChatKind::Direct)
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
    if archive
        .removal_point(chat)?
        .is_some_and(|through| message.timestamp <= through)
        || archive.message_removed(chat, id)?
    {
        if source != Source::Message && chat.ends_with("@g.us") {
            archive.remember_unfiled_group_call(chat, id)?;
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

    let twin = if let Some(raw) = id.strip_prefix(CALL_ENTRY_PREFIX) {
        if archive
            .message(chat, raw)?
            .is_some_and(|row| matches!(row.content, Content::Call { .. }))
        {
            return Ok(false);
        }
        // Baileys can first report a group ring under its creator and later
        // supply the exact same call id with its actual group.
        let elsewhere = archive.call_entry_elsewhere(id, chat)?;
        if !chat.ends_with("@g.us")
            && (elsewhere.iter().any(|(_, group)| *group) || archive.group_call_removed(id)?)
        {
            return Ok(false);
        }
        if chat.ends_with("@g.us") {
            for (other, is_group) in elsewhere {
                if !is_group {
                    archive.keep_call_cleared(id, &other, chat)?;
                    remove(archive, &other, id, events)?;
                }
            }
        }
        None
    } else {
        let twin = format!("{CALL_ENTRY_PREFIX}{id}");
        archive
            .message(chat, &twin)?
            .filter(|row| matches!(row.content, Content::Call { .. }))
            .map(|_| twin)
    };

    if chat != CALL_LINK_CHAT {
        archive.ensure_chat(chat, crate::model::phone_of(chat).unwrap_or(chat))?;
        crate::backend::baileys::privacy::protect(archive, chat)?;
    }
    archive.insert_with_call_log_state(message, None, backfill)?;
    if let Some(twin) = twin {
        remove(archive, chat, &twin, events)?;
    }
    Ok(true)
}

fn remove(
    archive: &Archive,
    chat: &str,
    id: &str,
    events: &mut Vec<Event>,
) -> crate::archive::Result<()> {
    archive.delete_message(chat, id)?;
    events.push(Event::MessageDeleted {
        chat: chat.to_owned(),
        id: id.to_owned(),
    });
    Ok(())
}
