use super::*;
use crate::model::{
    Content, InteractiveAction, InteractiveButton, InteractiveCard, InteractiveOption,
};

pub(super) enum Pending {
    Reply {
        chat: String,
        message: String,
        fallback: Value,
    },
    Played,
}

fn set_pending(w: &Worker<'_>, chat: String, message: String, pending: bool) {
    w.ui.emit(Event::InteractiveReplyState {
        chat,
        message,
        pending,
    });
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> crate::archive::Result<Option<Command>> {
    match cmd {
        Command::ReplyInteractive {
            chat,
            message,
            button,
            choice,
        } => {
            if bridge.pending.values().any(|(request, _)| {
                matches!(request, Request::Interactive(p)
                    if matches!(&**p, Pending::Reply { chat: c, message: m, .. }
                        if c == &chat && m == &message))
            }) {
                return Ok(None);
            }
            let source = w.archive.message(&chat, &message)?;
            let allowed = w.archive.chat(&chat)?.is_some_and(|row| row.can_send());
            let selected = source
                .as_ref()
                .filter(|row| allowed && !row.from_me && !row.edited)
                .and_then(|row| match &row.content {
                    Content::Interactive {
                        card: Some(card), ..
                    } => card.buttons.get(button),
                    _ => None,
                })
                .and_then(|button| match (&button.action, choice) {
                    (InteractiveAction::Reply, None) => Some(button.label.as_str()),
                    (InteractiveAction::Select(options), Some(index)) => {
                        options.get(index).map(|option| option.title.as_str())
                    }
                    _ => None,
                });
            if let (Some(source), Some(text)) = (source.as_ref(), selected) {
                let id = message_id();
                let fallback = json!({
                    "chat": chat, "id": id, "text": text, "ts": now(), "kind": "text",
                    "fromMe": true, "sender": w.me,
                    "quote": { "id": source.id, "sender": source.sender, "text": source.content.summary() },
                });
                let mut params =
                    json!({ "chat": chat, "message": message, "id": id, "button": button });
                if let Some(choice) = choice {
                    params["choice"] = json!(choice);
                }
                set_pending(w, chat.clone(), message.clone(), true);
                bridge.ask(
                    "replyInteractive",
                    params,
                    Request::Interactive(Box::new(Pending::Reply {
                        chat,
                        message,
                        fallback,
                    })),
                );
            } else {
                set_pending(w, chat, message, false);
                unavailable(w);
            }
        }
        Command::MarkPlayed {
            chat,
            message,
            receipts,
            ..
        } => {
            if store_played(w, &chat, &message)? && receipts {
                bridge.ask(
                    "markPlayed",
                    json!({ "chat": chat, "id": message, "receipts": true }),
                    Request::Interactive(Box::new(Pending::Played)),
                );
            }
        }
        _ => return Ok(Some(cmd)),
    }
    Ok(None)
}

/// Remember completed playback in the account archive, even while offline.
pub(super) fn store_played(
    w: &Worker<'_>,
    chat: &str,
    message: &str,
) -> crate::archive::Result<bool> {
    let Some(mut row) = w.archive.message(chat, message)? else {
        return Ok(false);
    };
    if row.from_me
        || !matches!(
            row.content,
            Content::Audio {
                voice_note: true,
                ..
            }
        )
    {
        return Ok(false);
    }
    if !w.archive.mark_played(chat, message)? {
        return Ok(false);
    }
    row.status = Delivery::Played;
    w.ui.emit(Event::MessageUpdated(Box::new(row)));
    Ok(true)
}

fn unavailable(w: &Worker<'_>) {
    w.ui.emit(Event::Error(gettext(w.locale,
        "This option is unavailable in ZapFast. Open the message in WhatsApp Web or on your phone.",
    ).into_owned()));
}

pub(super) fn response(
    w: &mut Worker<'_>,
    pending: Pending,
    value: &Value,
) -> crate::archive::Result<()> {
    if let Pending::Reply {
        chat,
        message,
        mut fallback,
    } = pending
    {
        set_pending(w, chat, message, false);
        if let Some(ok) = value.get("ok") {
            if let Some(ts) = ok["ts"].as_i64().filter(|ts| *ts > 0) {
                fallback["ts"] = json!(ts);
            }
            w.finish_send(fallback, true)?;
        } else if value["error"] == "interactive option unavailable" {
            unavailable(w);
        } else if let (Some(chat), Some(id)) = (fallback["chat"].as_str(), fallback["id"].as_str())
            && w.archive.message(chat, id)?.is_some()
        {
            w.finish_send(fallback, false)?;
        } else {
            w.ui.emit(Event::Error(
                gettext(w.locale, "WhatsApp did not confirm the message.").into_owned(),
            ));
        }
    }
    Ok(())
}

/// Decode display-only actions; a bridge without the optional field still shows text.
pub(in crate::backend) fn content(row: &Value, text: &str) -> Option<Content> {
    let mut buttons = Vec::new();
    for button in row["interactive"].as_array()? {
        let label = button["label"].as_str()?.to_owned();
        let action = match button["action"].as_str()? {
            "reply" => InteractiveAction::Reply,
            "select" => InteractiveAction::Select(
                serde_json::from_value::<Vec<InteractiveOption>>(button["options"].clone()).ok()?,
            ),
            _ => return None,
        };
        buttons.push(InteractiveButton {
            label,
            action,
            url: None,
        });
    }
    (!buttons.is_empty()).then(|| Content::Interactive {
        text: text.to_owned(),
        card: Some(Box::new(InteractiveCard {
            body: text.to_owned(),
            buttons,
            ..Default::default()
        })),
    })
}
