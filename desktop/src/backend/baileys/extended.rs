//! Polls, static locations, and on-demand history for the bridge worker.

use std::collections::{HashMap, HashSet};

use super::{
    Archive, Bridge, Command, Event, Request, Worker, baileys_mapping, confirmed_send_timestamp,
    message_id, now,
};
use crate::archive::Result;
use crate::backend::{Refusal, Unsent};
use crate::i18n::gettext;
use crate::model::{ChatKind, Content, Delivery, Message, PollDraft, ReplyTarget};
use serde_json::{Value, json};
use tokio::time::Instant;

const HISTORY_COUNT: usize = 50;
const PHONE_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(6);
const PHONE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);
const PREFETCH_GAP: std::time::Duration = std::time::Duration::from_secs(300);
const PREFETCH_MAX_PAGES: u8 = 5;

#[derive(Default)]
pub(super) struct State {
    voting: HashSet<(String, String)>,
    refreshing: HashSet<(String, String)>,
    history: HashMap<String, History>,
    cooldown: HashMap<String, Instant>,
    prefetch_focus: Option<String>,
    prefetch_due: Option<Instant>,
    prefetched: HashMap<String, Prefetched>,
    early_pages: HashSet<String>,
    warned: HashSet<String>,
    phone_silent: bool,
    serial: u64,
}

struct History {
    serial: u64,
    anchor: (i64, String),
    audience: Audience,
    reply: Option<(String, Instant)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Audience {
    Reader { explicit: bool },
    Background,
    Cancelled,
}

struct Prefetched {
    anchor: String,
    pages: u8,
}

pub(super) enum Pending {
    Create(Value),
    Vote { chat: String, id: String },
    Refresh { chat: String, id: String },
    Location(Value),
    History { chat: String, serial: u64 },
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> Result<Option<Command>> {
    match cmd {
        Command::CreatePoll { chat, draft } => create(w, bridge, chat, draft)?,
        Command::VotePoll {
            chat,
            message,
            choices,
        } => vote(w, bridge, chat, message, choices)?,
        Command::RefreshPoll { chat, message } => {
            if w.extended
                .refreshing
                .insert((chat.clone(), message.clone()))
            {
                ask(
                    bridge,
                    "pollResults",
                    json!({"chat": chat, "id": message}),
                    Pending::Refresh { chat, id: message },
                );
            }
        }
        Command::SendLocation {
            chat,
            latitude,
            longitude,
            quoting,
        } => {
            send_location(w, bridge, chat, latitude, longitude, quoting)?;
        }
        Command::FetchOlder { chat, explicit } => fetch(w, bridge, chat, explicit)?,
        Command::ReloadHistory { chat, message } => reload(w, bridge, chat, message)?,
        cmd => return Ok(Some(cmd)),
    }
    Ok(None)
}

/// The UI only sends changes to this setting, so consume it even while offline.
pub(super) fn local_command(w: &mut Worker<'_>, cmd: Command) -> Option<Command> {
    let Command::SetHistoryPrefetch { on, focused } = cmd else {
        return Some(cmd);
    };
    let focus = focused.filter(|_| on);
    for (chat, history) in &mut w.extended.history {
        if history.audience == Audience::Background && focus.as_ref() != Some(chat) {
            // The RPC cannot be recalled. Retain its slot for deduplication,
            // but never treat its completion as the reader's answer.
            history.audience = Audience::Cancelled;
        }
    }
    w.extended.prefetch_focus = focus;
    None
}

fn ask(bridge: &mut Bridge, method: &str, params: Value, pending: Pending) {
    bridge.ask(method, params, Request::Extended(Box::new(pending)));
}

fn create(w: &mut Worker<'_>, bridge: &mut Bridge, chat: String, draft: PollDraft) -> Result<()> {
    let draft = match draft.validated() {
        Ok(draft) => draft,
        Err(error) => {
            w.ui.emit(Event::PollCreated {
                chat,
                error: Some(error.to_string()),
            });
            return Ok(());
        }
    };
    if ChatKind::from_id(&chat) == ChatKind::Broadcast
        || w.archive.chat(&chat)?.is_some_and(|row| row.read_only)
    {
        w.ui.emit(Event::PollCreated {
            chat,
            error: Some(gettext(w.locale, "Polls cannot be sent to this chat.").into_owned()),
        });
        return Ok(());
    }
    let id = message_id();
    let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
    let selectable = draft.selectable();
    let poll = json!({"question": draft.question, "options": draft.options, "selectableCount": selectable});
    let row = json!({
        "chat": chat, "id": id, "ts": now(), "fromMe": true, "sender": w.me,
        "kind": "poll", "text": draft.question, "poll": poll,
    });
    ask(
        bridge,
        "sendPoll",
        json!({
            "chat": chat, "id": id, "fresh": fresh, "question": draft.question,
            "options": draft.options, "selectableCount": selectable,
        }),
        Pending::Create(row),
    );
    Ok(())
}

fn vote(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    chat: String,
    id: String,
    mut choices: Vec<usize>,
) -> Result<()> {
    let key = (chat.clone(), id.clone());
    if w.extended.voting.contains(&key) {
        return Ok(());
    }
    choices.sort_unstable();
    choices.dedup();
    let valid = w.archive.message(&chat, &id)?.is_some_and(|row| {
        matches!(row.content, Content::Poll { options, state, .. }
            if state.can_vote && choices.len() <= state.selectable
                && choices.iter().all(|&index| index < options.len()))
    });
    if !valid {
        w.ui.emit(Event::PollVoted {
            chat,
            message: id,
            error: Some(
                gettext(
                    w.locale,
                    "This poll is not ready for voting. Reconnect and try again.",
                )
                .into_owned(),
            ),
        });
        return Ok(());
    }
    w.extended.voting.insert(key);
    ask(
        bridge,
        "votePoll",
        json!({"chat": chat, "id": id, "selected": choices}),
        Pending::Vote { chat, id },
    );
    Ok(())
}

fn send_location(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    chat: String,
    latitude: f64,
    longitude: f64,
    quoting: Option<ReplyTarget>,
) -> Result<()> {
    if quoting.is_some() {
        // The location RPC has no quote field; never drop an explicit reply target.
        w.ui.emit(Event::SendRefused {
            chat,
            quoting,
            unsent: Unsent::Location {
                latitude,
                longitude,
            },
            reason: Refusal::QuoteUnavailable,
        });
        return Ok(());
    }
    if !baileys_mapping::valid_coordinates(latitude, longitude) {
        w.ui.emit(Event::Error(
            gettext(w.locale, "That is not a location.").into_owned(),
        ));
        return Ok(());
    }
    let id = message_id();
    let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
    let row = json!({
        "chat": chat, "id": id, "ts": now(), "fromMe": true, "sender": w.me,
        "kind": "location", "text": format!("{latitude}, {longitude}"),
    });
    ask(
        bridge,
        "sendLocation",
        json!({"chat": chat, "id": id, "latitude": latitude, "longitude": longitude, "fresh": fresh}),
        Pending::Location(row),
    );
    Ok(())
}

pub(super) fn response(w: &mut Worker<'_>, pending: Pending, value: &Value) -> Result<()> {
    let ok = value.get("ok");
    let sent_at = confirmed_send_timestamp(value);
    match pending {
        Pending::Create(mut row) => {
            let chat = row["chat"].as_str().unwrap_or_default().to_owned();
            let id = row["id"].as_str().unwrap_or_default();
            let seen = w.archive.message(&chat, id)?.is_some_and(|message| {
                message.from_me
                    && matches!(
                        message.status,
                        Delivery::Sent | Delivery::Delivered | Delivery::Read | Delivery::Played
                    )
            });
            if let Some(ts) = sent_at {
                row["ts"] = json!(ts);
                w.finish_send(row, true)?;
            }
            w.ui.emit(Event::PollCreated {
                chat,
                error: (sent_at.is_none() && !seen).then(|| {
                    gettext(w.locale, "Could not send the poll. Please try again.").into_owned()
                }),
            });
        }
        Pending::Vote { chat, id } => {
            w.extended.voting.remove(&(chat.clone(), id.clone()));
            w.ui.emit(Event::PollVoted {
                chat,
                message: id,
                error: ok.is_none().then(|| {
                    gettext(w.locale, "Could not send your vote. Please try again.").into_owned()
                }),
            });
        }
        Pending::Refresh { chat, id } => {
            w.extended.refreshing.remove(&(chat.clone(), id.clone()));
            if let Some(content) = ok.and_then(tally) {
                for event in update_poll(&w.archive, &chat, &id, content)? {
                    w.ui.emit(event);
                }
            } else if let Some(mut row) = w.archive.message(&chat, &id)?
                && let Content::Poll { state, .. } = &mut row.content
            {
                state.refreshing = false;
                state.refresh_needed = false;
                state.refresh_failed = !state.history_complete;
                w.ui.emit(Event::MessageUpdated(Box::new(row)));
            }
        }
        Pending::Location(mut row) => {
            if let Some(ts) = sent_at {
                row["ts"] = json!(ts);
            }
            w.finish_send(row, sent_at.is_some())?;
        }
        Pending::History { chat, serial } => history_response(w, chat, serial, value),
    }
    Ok(())
}

fn indexes(value: &Value) -> Option<Vec<usize>> {
    value
        .as_array()?
        .iter()
        .map(|item| usize::try_from(item.as_u64()?).ok())
        .collect()
}

fn tally(value: &Value) -> Option<Content> {
    let mut content = baileys_mapping::poll_content(&value["poll"])?;
    let Content::Poll { state, options, .. } = &mut content else {
        return None;
    };
    let counts = indexes(&value["counts"])?;
    let mut selected = indexes(&value["selected"])?;
    selected.sort_unstable();
    if counts.len() != options.len()
        || selected.len() > state.selectable
        || selected.windows(2).any(|pair| pair[0] == pair[1])
        || selected
            .iter()
            .any(|&index| counts.get(index).is_none_or(|&count| count == 0))
    {
        return None;
    }
    // Older frames only give a total for single-choice polls (or one nonzero option).
    let voters = value["voters"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .or_else(|| {
            (state.selectable == 1 || counts.iter().filter(|&&count| count > 0).count() <= 1)
                .then(|| counts.iter().copied().fold(0usize, usize::saturating_add))
        });
    state.counts = counts;
    state.selected = selected;
    state.voters = voters.unwrap_or_default();
    state.history_complete = voters.is_some();
    state.refresh_needed = false;
    Some(content)
}

fn update_poll(archive: &Archive, chat: &str, id: &str, content: Content) -> Result<Vec<Event>> {
    let Some(mut row) = archive.message(chat, id)? else {
        return Ok(Vec::new());
    };
    if !matches!(row.content, Content::Poll { .. }) {
        return Ok(Vec::new());
    }
    if row.content != content {
        archive.set_content(chat, id, &content, row.edited)?;
        row.content = content;
    }
    Ok(vec![Event::MessageUpdated(Box::new(row))])
}

pub(super) fn persist(archive: &Archive, value: &Value) -> Result<Option<Vec<Event>>> {
    if value["event"] != "pollResults" {
        return Ok(None);
    }
    let (Some(chat), Some(id), Some(content)) =
        (value["chat"].as_str(), value["id"].as_str(), tally(value))
    else {
        return Ok(Some(Vec::new()));
    };
    update_poll(archive, chat, id, content).map(Some)
}

fn fetch(w: &mut Worker<'_>, bridge: &mut Bridge, chat: String, explicit: bool) -> Result<()> {
    if !history_allowed(&w.archive, &chat)? {
        older_fetched(w, chat, true);
        return Ok(());
    }
    if claim_history(w, &chat, None, explicit) {
        return Ok(());
    }
    if w.archive.history_start(&chat)? {
        older_fetched(w, chat, false);
        return Ok(());
    }
    if cooling_down(&w.extended, &chat, Instant::now()) {
        older_fetched(w, chat, true);
        return Ok(());
    }
    let Some(anchor) = w.archive.oldest(&chat)?.filter(|row| row.timestamp > 0) else {
        // The bridge needs a message key. A later sync can supply the anchor.
        older_fetched(w, chat, true);
        return Ok(());
    };
    start_history(w, bridge, anchor, Audience::Reader { explicit });
    Ok(())
}

fn reload(w: &mut Worker<'_>, bridge: &mut Bridge, chat: String, id: String) -> Result<()> {
    let Some(anchor) = reload_anchor(&w.archive, &chat, &id)? else {
        older_fetched(w, chat, true);
        w.ui.emit(Event::Error(
            gettext(w.locale, "This message is no longer in the archive").into_owned(),
        ));
        return Ok(());
    };
    if claim_history(w, &chat, Some(&id), true) {
        return Ok(());
    }
    if cooling_down(&w.extended, &chat, Instant::now()) {
        older_fetched(w, chat, true);
        return Ok(());
    }
    // A gap inside the archive can still need repair even when the phone has
    // already said there is nothing before the start of this chat.
    w.extended.warned.remove(&chat);
    start_history(w, bridge, anchor, Audience::Reader { explicit: true });
    Ok(())
}

fn reload_anchor(archive: &Archive, chat: &str, id: &str) -> Result<Option<Message>> {
    if !history_allowed(archive, chat)? {
        return Ok(None);
    }
    Ok(archive.message(chat, id)?.filter(|row| row.timestamp > 0))
}

fn history_allowed(archive: &Archive, chat: &str) -> Result<bool> {
    Ok(archive.chat(chat)?.is_some_and(|row| !row.locked))
}

fn claim_history(w: &mut Worker<'_>, chat: &str, anchor: Option<&str>, explicit: bool) -> bool {
    let Some(history) = w.extended.history.get_mut(chat) else {
        return false;
    };
    let reader = matches!(history.audience, Audience::Reader { .. });
    if anchor.is_none_or(|id| id == history.anchor.1) {
        let was_explicit = history.audience == Audience::Reader { explicit: true };
        history.audience = Audience::Reader {
            explicit: explicit || was_explicit,
        };
    } else if !reader {
        // A different in-flight anchor cannot repair this gap. Leave that
        // request alone rather than waking the phone for the same chat twice.
        older_fetched(w, chat.to_owned(), true);
        w.ui.emit(Event::Error(
            gettext(w.locale, "History is already being requested for this chat").into_owned(),
        ));
    }
    true
}

fn cooling_down(state: &State, chat: &str, at: Instant) -> bool {
    state.cooldown.get(chat).is_some_and(|until| *until > at)
}

fn start_history(w: &mut Worker<'_>, bridge: &mut Bridge, anchor: Message, audience: Audience) {
    let chat = anchor.chat;
    w.extended.serial += 1;
    let serial = w.extended.serial;
    w.extended.history.insert(
        chat.clone(),
        History {
            serial,
            anchor: (anchor.timestamp, anchor.id.clone()),
            audience,
            reply: None,
        },
    );
    ask(
        bridge,
        "fetchHistory",
        json!({"chat": chat, "id": anchor.id, "count": HISTORY_COUNT}),
        Pending::History { chat, serial },
    );
}

fn prefetch_anchor(w: &Worker<'_>, at: Instant) -> Result<Option<Message>> {
    let Some(chat) = w.extended.prefetch_focus.as_deref() else {
        return Ok(None);
    };
    if !w.link.is_connected()
        || !w.extended.history.is_empty()
        || w.extended.prefetch_due.is_some_and(|due| due > at)
        || cooling_down(&w.extended, chat, at)
        || !history_allowed(&w.archive, chat)?
        || w.archive.history_start(chat)?
    {
        return Ok(None);
    }
    Ok(w.archive.oldest(chat)?.filter(|row| {
        row.timestamp > 0
            && w.extended.prefetched.get(chat).is_none_or(|prefetched| {
                prefetched.pages < PREFETCH_MAX_PAGES && prefetched.anchor != row.id
            })
    }))
}

/// Call on the supervisor's timer after `tick`; this may send one quiet RPC.
pub(super) fn pump_prefetch(w: &mut Worker<'_>, bridge: &mut Bridge) -> Result<()> {
    let at = Instant::now();
    let Some(anchor) = prefetch_anchor(w, at)? else {
        return Ok(());
    };
    let prefetched = w
        .extended
        .prefetched
        .entry(anchor.chat.clone())
        .or_insert_with(|| Prefetched {
            anchor: String::new(),
            pages: 0,
        });
    prefetched.anchor.clone_from(&anchor.id);
    prefetched.pages += 1;
    w.extended.prefetch_due = Some(at + PREFETCH_GAP);
    start_history(w, bridge, anchor, Audience::Background);
    Ok(())
}

fn history_response(w: &mut Worker<'_>, chat: String, serial: u64, value: &Value) {
    let Some(history) = w
        .extended
        .history
        .get_mut(&chat)
        .filter(|req| req.serial == serial)
    else {
        return;
    };
    if let Some(id) = field(&value["ok"]["requestId"]) {
        history.reply = Some((id.to_owned(), Instant::now() + PHONE_PATIENCE));
        if w.extended.early_pages.remove(id) {
            complete_history(w, chat);
        }
    } else {
        let explicit = history.audience == (Audience::Reader { explicit: true });
        let show_error = explicit
            && value["error"] != "interrupted"
            && history_allowed(&w.archive, &chat).unwrap_or(false);
        finish_history(w, chat);
        if show_error {
            w.ui.emit(Event::Error(
                gettext(w.locale, "Could not request older messages from your phone").into_owned(),
            ));
        }
    }
    if w.extended
        .history
        .values()
        .all(|history| history.reply.is_some())
    {
        w.extended.early_pages.clear();
    }
}

fn field(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

pub(super) fn event(w: &mut Worker<'_>, value: &Value) {
    let Some(id) = field(&value["requestId"]).filter(|_| value["event"] == "historyPage") else {
        return;
    };
    let chat = w.extended.history.iter().find_map(|(chat, request)| {
        request
            .reply
            .as_ref()
            .filter(|(request, _)| request == id)
            .map(|_| chat.clone())
    });
    if let Some(chat) = chat {
        complete_history(w, chat);
    } else if w.extended.early_pages.len() < 64
        && w.extended
            .history
            .values()
            .any(|history| history.reply.is_none())
    {
        // The phone event can overtake the RPC response assigning its ID.
        w.extended.early_pages.insert(id.to_owned());
    }
}

fn complete_history(w: &mut Worker<'_>, chat: String) {
    let history = &w.extended.history[&chat];
    let visible = history.audience != Audience::Cancelled
        && history_allowed(&w.archive, &chat).unwrap_or(false);
    if visible {
        // The durable stream may still have parts of the page in flight.
        match history.audience {
            Audience::Reader { .. } => {
                if let Ok(messages) = w.archive.messages(
                    &chat,
                    Some((history.anchor.0, &history.anchor.1)),
                    HISTORY_COUNT,
                ) && !messages.is_empty()
                {
                    w.ui.emit(Event::Messages {
                        chat: chat.clone(),
                        messages,
                        older: true,
                        complete: false,
                    });
                }
            }
            Audience::Background => {
                if w.archive
                    .oldest(&chat)
                    .ok()
                    .flatten()
                    .is_some_and(|row| row.id != history.anchor.1)
                {
                    w.ui.emit(Event::OlderFetched {
                        chat: chat.clone(),
                        more: true,
                        silent: true,
                    });
                }
            }
            Audience::Cancelled => {}
        }
    }
    if visible && std::mem::take(&mut w.extended.phone_silent) {
        w.extended.warned.clear();
        w.ui.emit(Event::PhoneAnswered);
    }
    // A matching page can contain only overlap; the wire has no exhaustion flag.
    finish_history(w, chat);
}

fn older_fetched(w: &Worker<'_>, chat: String, more: bool) {
    w.ui.emit(Event::OlderFetched {
        chat,
        more,
        silent: false,
    });
}

fn finish_history(w: &mut Worker<'_>, chat: String) {
    let Some(history) = w.extended.history.remove(&chat) else {
        return;
    };
    w.extended
        .cooldown
        .insert(chat.clone(), Instant::now() + PHONE_COOLDOWN);
    if matches!(history.audience, Audience::Reader { .. }) {
        older_fetched(w, chat, true);
    }
}

pub(super) fn tick(w: &mut Worker<'_>) {
    let now = Instant::now();
    let expired: Vec<_> = w
        .extended
        .history
        .iter()
        .filter(|(_, history)| {
            history
                .reply
                .as_ref()
                .is_some_and(|(_, until)| *until <= now)
        })
        .map(|(chat, history)| (chat.clone(), history.audience))
        .collect();
    for (chat, audience) in expired {
        finish_history(w, chat.clone());
        if audience == (Audience::Reader { explicit: true })
            && history_allowed(&w.archive, &chat).unwrap_or(false)
            && w.extended.warned.insert(chat)
        {
            w.extended.phone_silent = true;
            w.ui.emit(Event::PhoneSilent(
                gettext(
                    w.locale,
                    "Your phone did not send older messages. Check that it is online",
                )
                .into_owned(),
            ));
        }
    }
    w.extended.cooldown.retain(|_, until| *until > now);
}

pub(super) fn reset(w: &mut Worker<'_>) {
    for (chat, history) in std::mem::take(&mut w.extended.history) {
        if matches!(history.audience, Audience::Reader { .. }) {
            older_fetched(w, chat, true);
        }
    }
    w.extended.cooldown.clear();
    w.extended.early_pages.clear();
    w.extended.warned.clear();
    if std::mem::take(&mut w.extended.phone_silent) {
        w.ui.emit(Event::PhoneAnswered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::baileys::{Ui, persist as archive_frame};
    use crate::backend::{LinkStatus, Waker};
    use crate::i18n::Locale;
    use std::sync::mpsc;

    const CHAT: &str = "15550000042@s.whatsapp.net";
    const OTHER: &str = "15550000043@s.whatsapp.net";

    fn message(archive: &Archive, chat: &str, id: &str, ts: i64, kind: &str) {
        archive_frame(
            archive,
            &json!({
                "event": "messages", "origin": "history", "messages": [{
                    "chat": chat, "id": id, "ts": ts, "kind": kind,
                    "text": "Test", "fromMe": false, "status": 2,
                }],
            }),
        )
        .unwrap();
    }

    #[test]
    fn results_populate_legacy_poll_and_replace_withdrawn_vote() {
        let archive = Archive::in_memory().unwrap();
        message(&archive, CHAT, "poll", 10, "poll");
        message(&archive, OTHER, "poll", 10, "poll");
        let mut frame = json!({
            "event": "pollResults", "chat": CHAT, "id": "poll",
            "poll": {"question": "Test", "options": ["One", "Two"], "selectableCount": 1},
            "counts": [2, 1], "selected": [0],
        });
        let events = persist(&archive, &frame).unwrap().unwrap();
        assert!(matches!(&events[..], [Event::MessageUpdated(row)]
            if matches!(&row.content, Content::Poll { options, state, .. }
                if options == &["One", "Two"] && state.can_vote && state.selectable == 1
                    && state.counts == [2, 1] && state.selected == [0] && state.voters == 3)));
        assert!(
            matches!(archive.message(OTHER, "poll").unwrap().unwrap().content,
            Content::Poll { options, .. } if options.is_empty())
        );

        frame["counts"] = json!([1, 1]);
        frame["selected"] = json!([]);
        persist(&archive, &frame).unwrap();
        let row = archive.message(CHAT, "poll").unwrap().unwrap();
        assert!(matches!(&row.content, Content::Poll { state, .. }
            if state.counts == [1, 1] && state.selected.is_empty() && state.voters == 2));

        frame["selected"] = json!([5]);
        assert!(persist(&archive, &frame).unwrap().unwrap().is_empty());
        assert_eq!(archive.message(CHAT, "poll").unwrap().unwrap(), row);

        archive
            .set_content(CHAT, "poll", &Content::Revoked, false)
            .unwrap();
        frame["selected"] = json!([1]);
        assert!(persist(&archive, &frame).unwrap().unwrap().is_empty());
        assert!(matches!(
            archive.message(CHAT, "poll").unwrap().unwrap().content,
            Content::Revoked
        ));
    }

    #[test]
    fn history_request_waits_for_the_own_page_even_when_it_overtakes_the_reply() {
        let (events, received) = mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        message(&w.archive, CHAT, "anchor", 20, "text");
        message(&w.archive, CHAT, "new", 10, "text");
        w.extended.history.insert(
            CHAT.into(),
            History {
                serial: 1,
                anchor: (20, "anchor".into()),
                audience: Audience::Reader { explicit: false },
                reply: None,
            },
        );
        event(
            &mut w,
            &json!({"event": "historyPage", "requestId": "ours"}),
        );
        event(
            &mut w,
            &json!({"event": "historyPage", "requestId": "another"}),
        );
        assert!(received.try_recv().is_err());
        history_response(
            &mut w,
            CHAT.into(),
            2,
            &json!({"ok": {"requestId": "another"}}),
        );
        assert!(received.try_recv().is_err());
        history_response(
            &mut w,
            CHAT.into(),
            1,
            &json!({"ok": {"requestId": "ours"}}),
        );
        assert!(
            matches!(received.try_recv(), Ok(Event::Messages { chat, older: true, messages, .. })
            if chat == CHAT && messages.len() == 1 && messages[0].id == "new")
        );
        assert!(
            matches!(received.try_recv(), Ok(Event::OlderFetched { chat, more: true, silent: false })
            if chat == CHAT)
        );
        assert!(w.extended.cooldown[CHAT] > Instant::now());
        assert!(w.extended.early_pages.is_empty());
    }

    #[test]
    fn history_expiry_and_interruptions_clear_pending_ui() {
        let (events, received) = mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        message(&w.archive, CHAT, "anchor", 20, "text");
        for (chat, id, explicit) in [(CHAT, "x", true), (OTHER, "y", false)] {
            w.extended.history.insert(
                chat.into(),
                History {
                    serial: 1,
                    anchor: (20, "anchor".into()),
                    audience: Audience::Reader { explicit },
                    reply: Some((id.into(), Instant::now())),
                },
            );
        }
        tick(&mut w);
        let events: Vec<_> = received.try_iter().collect();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::OlderFetched { more: true, .. }))
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::PhoneSilent(_)))
                .count(),
            1
        );
        assert!(w.extended.history.is_empty());

        let key = (CHAT.to_owned(), "poll".to_owned());
        w.extended.voting.insert(key.clone());
        response(
            &mut w,
            Pending::Vote {
                chat: key.0.clone(),
                id: key.1.clone(),
            },
            &json!({"error": "interrupted"}),
        )
        .unwrap();
        assert!(
            matches!(received.try_recv(), Ok(Event::PollVoted { chat, message, error: Some(_) })
            if chat == key.0 && message == key.1)
        );
        assert!(w.extended.voting.is_empty());
        reset(&mut w);
        assert!(matches!(received.try_recv(), Ok(Event::PhoneAnswered)));
    }

    #[test]
    fn outgoing_location_uses_the_confirmed_timestamp_and_keeps_its_coordinates() {
        let (events, received) = mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        response(
            &mut w,
            Pending::Location(json!({
                "chat": CHAT, "id": "location", "ts": 10, "fromMe": true,
                "kind": "location", "text": "-20, 0",
            })),
            &json!({"ok": {"ts": 12}}),
        )
        .unwrap();
        let row = w.archive.message(CHAT, "location").unwrap().unwrap();
        assert_eq!(row.timestamp, 12);
        assert_eq!(row.status, Delivery::Sent);
        assert!(
            matches!(row.content, Content::Location { latitude, longitude, .. }
            if latitude == -20.0 && longitude == 0.0)
        );
        assert!(
            !received
                .try_iter()
                .any(|event| matches!(event, Event::Error(_)))
        );
    }

    #[test]
    fn reload_uses_the_selected_message_even_when_older_history_is_exhausted() {
        let archive = Archive::in_memory().unwrap();
        message(&archive, CHAT, "oldest", 10, "text");
        message(&archive, CHAT, "selected", 20, "text");
        archive.set_history_start(CHAT).unwrap();
        assert_eq!(
            reload_anchor(&archive, CHAT, "selected")
                .unwrap()
                .unwrap()
                .id,
            "selected"
        );
        assert!(reload_anchor(&archive, CHAT, "unknown").unwrap().is_none());
        archive.set_locked(CHAT, true).unwrap();
        assert!(reload_anchor(&archive, CHAT, "selected").unwrap().is_none());
    }

    #[test]
    fn prefetch_requires_opt_in_and_focused_unlocked_chat_and_respects_its_budget() {
        let (events, _) = mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        message(&w.archive, CHAT, "anchor", 20, "text");
        message(&w.archive, OTHER, "other", 10, "text");
        let at = Instant::now();
        assert!(
            local_command(
                &mut w,
                Command::SetHistoryPrefetch {
                    on: true,
                    focused: Some(CHAT.into())
                }
            )
            .is_none()
        );
        assert!(prefetch_anchor(&w, at).unwrap().is_none());
        w.link = LinkStatus::Connected;
        assert_eq!(prefetch_anchor(&w, at).unwrap().unwrap().id, "anchor");
        w.archive.set_locked(CHAT, true).unwrap();
        assert!(prefetch_anchor(&w, at).unwrap().is_none());
        w.archive.set_locked(CHAT, false).unwrap();

        w.extended.prefetch_due = Some(at + PREFETCH_GAP);
        assert!(prefetch_anchor(&w, at).unwrap().is_none());
        w.extended.prefetched.insert(
            CHAT.into(),
            Prefetched {
                anchor: "anchor".into(),
                pages: 1,
            },
        );
        let later = at + PREFETCH_GAP;
        assert!(prefetch_anchor(&w, later).unwrap().is_none());
        message(&w.archive, CHAT, "older", 5, "text");
        assert_eq!(prefetch_anchor(&w, later).unwrap().unwrap().id, "older");
        w.extended.prefetched.get_mut(CHAT).unwrap().pages = PREFETCH_MAX_PAGES;
        assert!(prefetch_anchor(&w, later).unwrap().is_none());
        local_command(
            &mut w,
            Command::SetHistoryPrefetch {
                on: false,
                focused: Some(OTHER.into()),
            },
        );
        assert!(prefetch_anchor(&w, later).unwrap().is_none());
    }

    #[test]
    fn focus_loss_cancels_background_delivery_but_keeps_the_rpc_slot_until_the_reply() {
        let (events, received) = mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.link = LinkStatus::Connected;
        message(&w.archive, CHAT, "anchor", 20, "text");
        message(&w.archive, CHAT, "older", 10, "text");
        message(&w.archive, OTHER, "other", 10, "text");
        w.extended.prefetch_focus = Some(CHAT.into());
        w.extended.history.insert(
            CHAT.into(),
            History {
                serial: 1,
                anchor: (20, "anchor".into()),
                audience: Audience::Background,
                reply: Some(("ours".into(), Instant::now() + PHONE_PATIENCE)),
            },
        );
        local_command(
            &mut w,
            Command::SetHistoryPrefetch {
                on: true,
                focused: Some(OTHER.into()),
            },
        );
        assert!(w.extended.history[CHAT].audience == Audience::Cancelled);
        assert!(prefetch_anchor(&w, Instant::now()).unwrap().is_none());
        event(
            &mut w,
            &json!({"event": "historyPage", "requestId": "ours"}),
        );
        assert!(received.try_recv().is_err());
        assert_eq!(
            prefetch_anchor(&w, Instant::now()).unwrap().unwrap().chat,
            OTHER
        );

        w.extended.history.insert(
            CHAT.into(),
            History {
                serial: 2,
                anchor: (20, "anchor".into()),
                audience: Audience::Background,
                reply: Some(("next".into(), Instant::now() + PHONE_PATIENCE)),
            },
        );
        assert!(claim_history(&mut w, CHAT, Some("anchor"), true));
        assert!(w.extended.history[CHAT].audience == (Audience::Reader { explicit: true }));
        local_command(
            &mut w,
            Command::SetHistoryPrefetch {
                on: false,
                focused: None,
            },
        );
        event(
            &mut w,
            &json!({"event": "historyPage", "requestId": "next"}),
        );
        assert!(matches!(
            received.try_recv(),
            Ok(Event::Messages { older: true, .. })
        ));
        assert!(matches!(
            received.try_recv(),
            Ok(Event::OlderFetched { silent: false, .. })
        ));
    }
}
