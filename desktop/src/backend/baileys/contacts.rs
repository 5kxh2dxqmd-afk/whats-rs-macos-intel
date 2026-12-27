//! WhatsApp contact operations and desktop-only chat labels.

use super::*;
use crate::archive::Result;
use crate::model::Contact;

pub(super) enum Pending {
    Check { request: u64, name: Option<String> },
    Save { name: String },
    Send(Value),
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> Result<Option<Command>> {
    match cmd {
        Command::NewContact {
            request,
            phone,
            full_name,
            first_name,
            to_phone,
        } => {
            let Some(phone) = crate::util::international_phone(&phone) else {
                failed(w, request, "Enter a valid international phone number");
                return Ok(None);
            };
            let name = full_name.as_deref().and_then(nonblank).map(str::to_owned);
            let mut params = json!({ "phone": phone });
            if let Some(name) = &name {
                params["save"] = save_params(name, first_name.as_deref(), to_phone);
            }
            bridge.ask(
                "checkContact",
                params,
                Request::Contacts(Box::new(Pending::Check { request, name })),
            );
        }
        Command::SaveContact { id, full_name, first_name, to_phone } => {
            let Some(name) = nonblank(&full_name) else {
                save_failure(w, "Enter a contact name");
                return Ok(None);
            };
            let mut params = save_params(name, first_name.as_deref(), to_phone);
            params["id"] = json!(id);
            bridge.ask(
                "saveContact",
                params,
                Request::Contacts(Box::new(Pending::Save { name: name.to_owned() })),
            );
        }
        Command::SendContact { chat, contact, name } => {
            let Some(phone) = crate::model::phone_of(&contact).filter(|phone| !phone.is_empty()) else {
                error(w, "This contact has no phone number");
                return Ok(None);
            };
            let blocked = w.archive.meta("baileys_blocklist")?
                .and_then(|json| serde_json::from_str::<std::collections::HashSet<String>>(&json).ok())
                .is_some_and(|ids| ids.contains(&chat));
            if blocked {
                error(w, "Unblock this contact to send messages.");
                return Ok(None);
            }
            if ChatKind::from_id(&chat) == ChatKind::Broadcast
                || w.archive.chat(&chat)?.is_some_and(|row| !row.can_send())
            {
                error(w, "This conversation is read-only in ZapFast");
                return Ok(None);
            }
            let (name, vcard) = card(&name, phone);
            let id = message_id();
            let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
            let message = json!({
                "chat": chat, "id": id, "text": name, "vcard": vcard,
                "ts": now(), "kind": "contact", "fromMe": true, "sender": w.me,
            });
            bridge.ask(
                "sendContact",
                json!({ "chat": chat, "id": id, "name": name, "vcard": vcard, "fresh": fresh }),
                Request::Contacts(Box::new(Pending::Send(message))),
            );
        }
        cmd => return Ok(Some(cmd)),
    }
    Ok(None)
}

pub(super) fn response(w: &mut Worker<'_>, pending: Pending, value: &Value) -> Result<()> {
    let ok = &value["ok"];
    match pending {
        Pending::Check { request, name } => match ok.get("jid") {
            Some(Value::Null) => failed(w, request, "This number is not on WhatsApp"),
            Some(Value::String(id))
                if crate::model::phone_of(id).is_some_and(|phone| (7..=15).contains(&phone.len())) =>
            {
                if let Some(name) = &name {
                    if ok["saved"].as_bool() == Some(true) {
                        saved(w, name);
                    } else {
                        save_failure(w, "WhatsApp did not confirm the change.");
                    }
                }
                w.ui.emit(Event::ContactReady { request, id: id.clone(), name });
            }
            _ => failed(w, request, "Could not check the number. Please try again."),
        },
        Pending::Save { name } => {
            if ok["id"].as_str().is_some_and(|id| !id.is_empty()) {
                saved(w, &name);
            } else {
                save_failure(w, "WhatsApp did not confirm the change.");
            }
        }
        Pending::Send(mut message) => {
            let sent_at = ok["ts"].as_i64();
            if let Some(ts) = sent_at.filter(|ts| *ts > 0) {
                message["ts"] = json!(ts);
            }
            w.finish_send(message, sent_at.is_some())?;
        }
    }
    Ok(())
}

fn save_params(name: &str, first_name: Option<&str>, to_phone: bool) -> Value {
    let mut params = json!({ "name": name, "toPhone": to_phone });
    if let Some(first) = first_name.and_then(nonblank) {
        params["firstName"] = json!(first);
    }
    params
}

fn nonblank(text: &str) -> Option<&str> {
    let text = text.trim();
    (!text.is_empty()).then_some(text)
}

fn card(name: &str, phone: &str) -> (String, String) {
    let name = name.split(char::is_control)
        .filter_map(nonblank)
        .collect::<Vec<_>>()
        .join(" ");
    let name = if name.is_empty() { format!("+{phone}") } else { name };
    let escaped = name.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,");
    let vcard = format!(
        "BEGIN:VCARD\nVERSION:3.0\nN:;{escaped};;;\nFN:{escaped}\nTEL;type=CELL;waid={phone}:+{phone}\nEND:VCARD"
    );
    (name, vcard)
}

fn error(w: &Worker<'_>, message: &'static str) {
    w.ui.emit(Event::Error(gettext(w.locale, message).into_owned()));
}

fn failed(w: &Worker<'_>, request: u64, error: &str) {
    w.ui.emit(Event::ContactFailed { request, error: error.to_owned() });
}

fn save_failure(w: &Worker<'_>, cause: &'static str) {
    w.ui.emit(Event::Error(
        gettext(w.locale, "Could not save contact: {error}")
            .replace("{error}", &gettext(w.locale, cause)),
    ));
}

fn saved(w: &Worker<'_>, name: &str) {
    w.ui.emit(Event::Info(
        gettext(w.locale, "Added {name} to contacts").replace("{name}", name),
    ));
}

/// Supported during startup and while the phone is disconnected.
pub(super) fn emit_labels(w: &Worker<'_>) -> Result<()> {
    w.ui.emit(Event::Labels(w.archive.labels()?));
    Ok(())
}

pub(super) fn local_command(w: &mut Worker<'_>, cmd: Command) -> Result<Option<Command>> {
    match cmd {
        Command::CreateLabel { name, color_hex } => {
            if w.archive.create_label(&name, &color_hex, now())?.is_some() {
                emit_labels(w)?;
            }
        }
        Command::UpdateLabel { id, name, color_hex } => {
            if w.archive.update_label(&id, &name, &color_hex)? {
                emit_labels(w)?;
            }
        }
        Command::DeleteLabel(id) => {
            if w.archive.delete_label(&id)? {
                emit_labels(w)?;
            }
        }
        Command::SetChatLabels { chat, labels } => {
            w.archive.set_chat_labels(&chat, &labels)?;
            if let Some(row) = w.archive.chat(&chat)? {
                w.ui.emit(Event::ChatUpdated(Box::new(row)));
            }
        }
        cmd => return Ok(Some(cmd)),
    }
    Ok(None)
}

/// Only a confirmed save carries an explicit first name. Sparse phone frames
/// with the same full name must not erase it; an explicit null clears it.
pub(super) fn persist(archive: &Archive, value: &Value) -> Result<Vec<Event>> {
    let Some(rows) = value["contacts"].as_array() else { return Ok(Vec::new()) };
    let mut changed = false;
    for row in rows {
        let Some(id) = row["id"].as_str().and_then(nonblank) else { continue };
        let full_name = row["name"].as_str().and_then(nonblank).map(str::to_owned);
        let push_name = row["notify"].as_str().and_then(nonblank).map(str::to_owned);
        if full_name.is_none() && push_name.is_none() {
            continue;
        }
        let first_name = match row.get("firstName") {
            Some(value) => value.as_str().and_then(nonblank).map(str::to_owned),
            None if full_name.is_some() => archive.contact(id)?
                .filter(|previous| previous.full_name == full_name)
                .and_then(|previous| previous.first_name),
            None => None,
        };
        archive.upsert_contact(&Contact {
            id: id.to_owned(),
            saved: full_name.is_some(),
            full_name,
            first_name,
            push_name,
        })?;
        changed = true;
    }
    Ok(if changed { vec![Event::Contacts(archive.contacts()?)] } else { Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "15550100200@s.whatsapp.net";

    fn with_worker(test: impl FnOnce(&mut Worker<'_>, std::sync::mpsc::Receiver<Event>)) {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui { events, waker: Waker::default() };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        test(&mut worker, received);
    }

    #[test]
    fn lookup_uses_the_returned_number_and_reports_no_match_and_interruption() {
        with_worker(|w, received| {
            for (request, reply) in [
                (1, json!({ "ok": { "jid": ID } })),
                (2, json!({ "ok": { "jid": null } })),
                (3, json!({ "error": "interrupted" })),
            ] {
                response(w, Pending::Check { request, name: None }, &reply).unwrap();
            }
            assert!(matches!(received.try_recv().unwrap(), Event::ContactReady { request: 1, id, .. } if id == ID));
            assert!(matches!(received.try_recv().unwrap(), Event::ContactFailed { request: 2, error } if error == "This number is not on WhatsApp"));
            assert!(matches!(received.try_recv().unwrap(), Event::ContactFailed { request: 3, error } if error == "Could not check the number. Please try again."));
            assert!(w.archive.contacts().unwrap().is_empty());
        });
    }

    #[test]
    fn confirmed_names_preserve_first_and_push_names_on_sparse_replay() {
        let archive = Archive::in_memory().unwrap();
        for patch in [
            json!({ "id": ID, "notify": "Peer's push name" }),
            json!({ "id": ID, "name": "Joseph Example", "firstName": "Joseph" }),
            json!({ "id": ID, "name": "Joseph Example" }),
        ] {
            persist(&archive, &json!({ "contacts": [patch] })).unwrap();
        }
        let contact = archive.contact(ID).unwrap().unwrap();
        assert!(contact.saved);
        assert_eq!(contact.first_name.as_deref(), Some("Joseph"));
        assert_eq!(contact.push_name.as_deref(), Some("Peer's push name"));
        persist(&archive, &json!({ "contacts": [{ "id": ID, "name": "Joseph Example", "firstName": null }] })).unwrap();
        assert_eq!(archive.contact(ID).unwrap().unwrap().first_name, None);
    }

    #[test]
    fn labels_work_without_a_bridge() {
        with_worker(|w, received| {
            w.archive.ensure_chat(ID, "Fixture").unwrap();
            assert!(local_command(w, Command::CreateLabel {
                name: "Work".into(), color_hex: "#07BC4C".into(),
            }).unwrap().is_none());
            let Event::Labels(labels) = received.try_recv().unwrap() else { panic!("missing labels") };
            let label = labels[0].id.clone();
            local_command(w, Command::SetChatLabels {
                chat: ID.into(), labels: vec![label.clone()],
            }).unwrap();
            assert!(matches!(received.try_recv().unwrap(), Event::ChatUpdated(chat) if chat.labels == [label.clone()]));
            assert_eq!(w.archive.chats().unwrap()[0].labels, [label.clone()]);
            w.emit_chat(ID).unwrap();
            assert!(matches!(received.try_recv().unwrap(), Event::ChatUpdated(chat) if chat.labels == [label]));
        });
    }

    #[test]
    fn vcard_escapes_values_and_prevents_injected_properties() {
        let (name, vcard) = card("A; B, C\\D\r\nTEL:+999", "15550100200");
        assert_eq!(name, "A; B, C\\D TEL:+999");
        assert!(vcard.contains("\nFN:A\\; B\\, C\\\\D TEL:+999\n"));
        assert_eq!(vcard.lines().filter(|line| line.starts_with("TEL")).collect::<Vec<_>>(),
            ["TEL;type=CELL;waid=15550100200:+15550100200"]);
    }
}
