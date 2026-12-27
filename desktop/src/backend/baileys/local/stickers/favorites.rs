//! Explicit account-state writes for favorites with a known message source.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub(super) struct State {
    next: u64,
    latest: HashMap<String, u64>,
    dispatch: Option<Change>,
}

impl State {
    fn pending(&self, hash: &str) -> bool {
        self.latest.contains_key(hash)
            || self.dispatch.as_ref().is_some_and(|change| change.hash == hash)
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Deserialize, Serialize)]
struct Origin {
    owner: String,
    chat: String,
    id: String,
}

pub(super) struct Change {
    hash: String,
    favorite: bool,
    path: PathBuf,
    origin: Origin,
    ticket: u64,
}

pub(super) fn changed(
    w: &mut Worker<'_>,
    path: PathBuf,
    hash: String,
    favorite: bool,
) -> Option<Command> {
    let state = &mut w.local.sticker_session.2;
    state.latest.remove(&hash);
    state.dispatch = None;
    let source = remember_source(w, &path, &hash, favorite).ok().flatten();
    let Some(origin) = source.filter(|origin| {
        w.link.is_connected()
            && w.me.as_deref() == Some(origin.owner.as_str())
            && w.deferred.is_some()
    }) else {
        local_notice(w, favorite, false);
        return None;
    };
    let state = &mut w.local.sticker_session.2;
    state.next = state.next.wrapping_add(1);
    let ticket = state.next;
    state.latest.insert(hash.clone(), ticket);
    state.dispatch = Some(Change { hash, favorite, path: path.clone(), origin, ticket });
    Some(if favorite { Command::SaveSticker { path } } else { Command::ForgetSticker { path } })
}

fn source_key(hash: &str) -> String {
    format!("baileys_favorite_source:{hash}")
}

fn remember_source(
    w: &Worker<'_>,
    path: &Path,
    hash: &str,
    favorite: bool,
) -> crate::archive::Result<Option<Origin>> {
    let archived = w.archive.meta(ACCOUNT_KEY)?;
    let me = w.me.as_deref();
    if let (Some(archived), Some(me)) = (&archived, me)
        && archived.as_str() != me
    {
        return Ok(None);
    }
    let Some(owner) = archived.or_else(|| me.map(str::to_owned)) else {
        return Ok(None);
    };
    let key = source_key(hash);
    if favorite
        && let Some(source) = w.archive.sticker_source_by_path(path)?
    {
        let origin = Origin { owner: owner.clone(), chat: source.chat, id: source.id };
        if source.has_audio || !eligible(&w.archive, &origin)? {
            return Ok(None);
        }
        if let Ok(value) = serde_json::to_string(&origin) {
            w.archive.set_meta(&key, &value)?;
        }
        return Ok(Some(origin));
    }
    let origin = w.archive.meta(&key)?
        .and_then(|stored| serde_json::from_str::<Origin>(&stored).ok())
        .filter(|origin| origin.owner == owner);
    if let Some(origin) = origin
        && eligible(&w.archive, &origin)?
    {
        return Ok(Some(origin));
    }
    Ok(None)
}

fn eligible(archive: &Archive, origin: &Origin) -> crate::archive::Result<bool> {
    Ok(visible_chat(archive, &origin.chat)?
        && archive.message(&origin.chat, &origin.id)?.is_some_and(|message| {
            matches!(message.content, crate::model::Content::Sticker { audio: None, .. })
        }))
}

pub(super) fn take(w: &mut Worker<'_>, cmd: &Command) -> crate::archive::Result<Option<(Value, Change)>> {
    let (path, favorite) = match cmd {
        Command::SaveSticker { path } => (path, true),
        Command::ForgetSticker { path } => (path, false),
        _ => return Ok(None),
    };
    let matching = w.local.sticker_session.2.dispatch.as_ref()
        .is_some_and(|change| change.path == *path && change.favorite == favorite);
    if !matching {
        return Ok(None);
    }
    let Some(change) = w.local.sticker_session.2.dispatch.take() else {
        return Ok(None);
    };
    if w.me.as_deref() != Some(change.origin.owner.as_str()) || !eligible(&w.archive, &change.origin)? {
        complete(w, change, false);
        return Ok(None);
    }
    let params = json!({
        "chat": change.origin.chat, "id": change.origin.id, "hash": change.hash, "favorite": change.favorite,
    });
    Ok(Some((params, change)))
}

pub(super) fn complete(w: &mut Worker<'_>, change: Change, confirmed: bool) {
    let latest = &mut w.local.sticker_session.2.latest;
    if latest.get(&change.hash) != Some(&change.ticket) { return; }
    latest.remove(&change.hash);
    if confirmed {
        w.ui.emit(Event::Info((if change.favorite {
            gettext(w.locale, "Favorite change sent to WhatsApp")
        } else {
            gettext(w.locale, "Favorite removal sent to WhatsApp")
        }).into_owned()));
    } else {
        local_notice(w, change.favorite, true);
    }
}

fn sticker_hash(value: &Value) -> Option<String> {
    let hash = value.as_str()?;
    (hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| hash.to_ascii_lowercase())
}

fn sticker_timestamp(value: Option<&Value>) -> Option<Option<i64>> {
    match value {
        None => Some(None),
        Some(value) => {
            let timestamp = value.as_i64()?;
            (0..=9_007_199_254_740_991).contains(&timestamp).then_some(Some(timestamp))
        }
    }
}

fn timestamp_seconds(timestamp: i64) -> i64 {
    if timestamp > 100_000_000_000 {
        timestamp / 1000
    } else {
        timestamp
    }
}

fn has_saved_sound(w: &Worker<'_>, hash: &str) -> bool {
    w.dirs.as_ref().is_some_and(|dirs| {
        plain_below(&dirs.state, &dirs.saved_sticker_dir().join(format!("{hash}.audio"))).is_some()
    })
}

fn known_sticker(w: &Worker<'_>, hash: &str) -> crate::archive::Result<bool> {
    if w.archive.favorite_sticker(hash)?.is_some()
        || w.archive.meta(&source_key(hash))?.is_some()
    {
        return Ok(true);
    }
    if let Some(dirs) = w.dirs.as_ref() {
        let path = dirs.saved_sticker_dir().join(format!("{hash}.webp"));
        if plain_below(&dirs.state, &path).is_some_and(|meta| meta.is_file()) {
            return Ok(true);
        }
    }
    Ok(w.archive.phone_stickers()?.iter().any(|sticker| sticker.hash == hash))
}

fn remove_saved_favorite(w: &Worker<'_>, hash: &str) -> bool {
    let Some(dirs) = w.dirs.as_ref() else { return false; };
    let path = dirs.saved_sticker_dir().join(format!("{hash}.webp"));
    if !plain_below(&dirs.state, &path).is_some_and(|meta| meta.is_file()) {
        return false;
    }
    let matches = sticker_bytes(&path)
        .ok()
        .is_some_and(|bytes| crate::backend::sticker_store::content_hash(&bytes) == hash);
    if !matches {
        log::warn!("ignored a favorite sticker removal whose file did not match its hash");
        return false;
    }
    match forget(dirs, &path) {
        Ok(_) => true,
        Err(error) => {
            log::warn!("could not remove a phone-unfavorited sticker: {error}");
            false
        }
    }
}

fn apply_favorite(
    w: &mut Worker<'_>,
    account: &str,
    hash: &str,
    favorite: bool,
) -> crate::archive::Result<bool> {
    // Never race a local optimistic favorite change while its account-scoped
    // ticket or RPC is still pending.
    if w.local.sticker_session.2.pending(hash) {
        return Ok(false);
    }
    // Audio favorites stay local-only, matching the outbound sync restriction.
    if has_saved_sound(w, hash) {
        return Ok(false);
    }
    let origin = match w.archive.meta(&source_key(hash))? {
        Some(stored) => {
            let Ok(origin) = serde_json::from_str::<Origin>(&stored) else {
                return Ok(false);
            };
            if origin.owner != account || !eligible(&w.archive, &origin)? {
                return Ok(false);
            }
            Some(origin)
        }
        None => None,
    };
    if !known_sticker(w, hash)? {
        return Ok(false);
    }
    w.archive
        .set_favorite_sticker(hash, favorite, now() * 1000, None, true)?;
    // Never create a favorite file from a phone event. Only a phone removal of
    // an eligible, already-local favorite removes its picture and sound.
    if !favorite && origin.is_some() {
        remove_saved_favorite(w, hash);
    }
    refresh(w);
    Ok(true)
}

fn apply_recent_removed(
    w: &mut Worker<'_>,
    hash: &str,
    last_sticker_sent_ts: Option<i64>,
) -> crate::archive::Result<bool> {
    let at = last_sticker_sent_ts.map(timestamp_seconds).unwrap_or_else(now);
    w.archive.remove_recent_sticker(hash, at)?;
    refresh(w);
    Ok(true)
}

/// Candidate-only phone app-state sticker events, already validated by the
/// bridge. Scope to the connected, proven account and never create files.
pub(super) fn event(w: &mut Worker<'_>, value: &Value) -> crate::archive::Result<()> {
    let Some(kind) = value["event"].as_str() else { return Ok(()); };
    if !matches!(kind, "stickerFavorite" | "stickerRecentRemoved") || !w.link.is_connected() {
        return Ok(());
    }
    let Some(me) = w.me.clone() else { return Ok(()); };
    if w.archive.meta(ACCOUNT_KEY)?.as_deref().is_some_and(|owner| owner != me.as_str())
        || value["account"].as_str() != Some(me.as_str())
    {
        return Ok(());
    }
    let Some(hash) = sticker_hash(&value["hash"]) else { return Ok(()); };
    if kind == "stickerFavorite" {
        let Some(favorite) = value["favorite"].as_bool() else { return Ok(()); };
        apply_favorite(w, &me, &hash, favorite)?;
    } else {
        let Some(timestamp) = sticker_timestamp(value.get("lastStickerSentTs")) else {
            return Ok(());
        };
        apply_recent_removed(w, &hash, timestamp)?;
    }
    Ok(())
}

fn local_notice(w: &Worker<'_>, favorite: bool, attempted: bool) {
    w.ui.emit(Event::Info((match (favorite, attempted) {
        (true, false) => gettext(w.locale, "Favorite saved on this computer only"),
        (false, false) => gettext(w.locale, "Favorite removed on this computer only"),
        (true, true) => gettext(w.locale, "Favorite saved here; WhatsApp did not confirm the change"),
        (false, true) => gettext(w.locale, "Favorite removed here; WhatsApp did not confirm the change"),
    }).into_owned()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Archive;
    use std::sync::mpsc::Receiver;

    const ACCOUNT: &str = "10000001@s.whatsapp.net";
    const OTHER: &str = "10000002@s.whatsapp.net";
    const CHAT: &str = "10000010@s.whatsapp.net";
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn with_worker(test: impl FnOnce(&mut Worker<'_>, &Receiver<Event>, PathBuf)) {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.archive.set_meta(ACCOUNT_KEY, ACCOUNT).unwrap();
        w.me = Some(ACCOUNT.to_owned());
        w.link = LinkStatus::Connected;
        let (commands, _pending) = tokio::sync::mpsc::unbounded_channel();
        w.deferred = Some(commands);
        let path = std::env::temp_dir().join("dak-favorite-fixture.webp");
        persist(&w.archive, &json!({
            "event": "messages", "origin": "history",
            "messages": [{
                "chat": CHAT, "id": "sticker-1", "ts": 10, "kind": "sticker", "text": "",
                "fromMe": false, "media": { "mime": "image/webp", "size": 10 }
            }],
        })).unwrap();
        w.archive.set_media_path(CHAT, "sticker-1", &path).unwrap();
        test(&mut w, &received, path);
    }

    fn info(received: &Receiver<Event>) -> String {
        match received.try_recv().unwrap() {
            Event::Info(text) => text,
            _ => panic!("expected an informational notice"),
        }
    }

    fn webp() -> Vec<u8> {
        use image::ImageEncoder;
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[40, 80, 120, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        crate::backend::sticker_maker::make(
            &png,
            crate::model::StickerCrop::centered(1, 1),
            false,
            &[],
        )
        .unwrap()
    }

    fn saved_favorite_worker(
        test: impl FnOnce(&mut Worker<'_>, &Receiver<Event>, crate::paths::AccountDirs, String),
    ) {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(&directory.path().join("profile")).as_account();
        dirs.ensure().unwrap();
        let bytes = webp();
        let hash = crate::backend::sticker_store::content_hash(&bytes);
        with_worker(|w, received, _path| {
            w.dirs = Some(dirs.clone());
            let saved = dirs.saved_sticker_dir();
            std::fs::create_dir_all(&saved).unwrap();
            std::fs::write(saved.join(format!("{hash}.webp")), &bytes).unwrap();
            w.archive.set_favorite_sticker(&hash, true, 1, None, true).unwrap();
            w.archive
                .set_meta(
                    &source_key(&hash),
                    &serde_json::to_string(&Origin {
                        owner: ACCOUNT.to_owned(),
                        chat: CHAT.to_owned(),
                        id: "sticker-1".to_owned(),
                    })
                    .unwrap(),
                )
                .unwrap();
            test(w, received, dirs, hash);
        });
    }

    #[test]
    fn a_change_dispatches_once_and_a_mismatched_take_keeps_it_pending() {
        with_worker(|w, received, path| {
            let Some(cmd) = changed(w, path.clone(), HASH.to_owned(), true) else {
                panic!("eligible sticker should schedule a sync");
            };
            assert!(matches!(&cmd, Command::SaveSticker { path: queued } if queued == &path));
            assert!(w
                .local
                .sticker_session
                .2
                .dispatch
                .is_some());
            assert!(take(
                w,
                &Command::ForgetSticker {
                    path: PathBuf::from("other.webp"),
                },
            )
            .unwrap()
            .is_none());
            assert!(w
                .local
                .sticker_session
                .2
                .dispatch
                .is_some());
            let (params, change) = take(w, &cmd).unwrap().unwrap();
            assert_eq!(params["chat"], CHAT);
            assert_eq!(params["id"], "sticker-1");
            assert_eq!(params["hash"], HASH);
            assert_eq!(params["favorite"], true);
            assert!(take(w, &cmd).unwrap().is_none());
            complete(w, change, true);
            assert!(info(received).contains("Favorite change sent to WhatsApp"));
        });
    }

    #[test]
    fn a_source_removed_before_take_keeps_the_local_favorite_but_reports_no_confirmation() {
        with_worker(|w, received, path| {
            let cmd = changed(w, path.clone(), HASH.to_owned(), true).unwrap();
            w.archive.delete_message(CHAT, "sticker-1").unwrap();
            assert!(take(w, &cmd).unwrap().is_none());
            assert!(info(received).contains("WhatsApp did not confirm the change"));
            assert!(changed(
                w,
                std::env::temp_dir().join("missing.webp"),
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                true,
            )
            .is_none());
            assert!(info(received).contains("Favorite saved on this computer only"));
        });
    }

    #[test]
    fn out_of_order_responses_only_announce_the_latest_change_for_a_hash() {
        with_worker(|w, received, path| {
            let first_cmd = changed(w, path.clone(), HASH.to_owned(), true).unwrap();
            let (_, first) = take(w, &first_cmd).unwrap().unwrap();
            let second_cmd = changed(w, path, HASH.to_owned(), false).unwrap();
            let (_, second) = take(w, &second_cmd).unwrap().unwrap();
            complete(w, second, true);
            assert!(info(received).contains("Favorite removal sent to WhatsApp"));
            complete(w, first, false);
            assert!(received.try_recv().is_err());
        });
    }

    #[test]
    fn foreign_accounts_and_locked_or_audio_sources_never_leave_a_stored_sync_origin() {
        with_worker(|w, received, path| {
            w.me = Some(OTHER.to_owned());
            assert!(changed(w, path.clone(), HASH.to_owned(), true).is_none());
            assert!(w
                .archive
                .meta(&format!("baileys_favorite_source:{HASH}"))
                .unwrap()
                .is_none());
            assert!(info(received).contains("Favorite saved on this computer only"));

            w.me = Some(ACCOUNT.to_owned());
            w.archive.set_locked(CHAT, true).unwrap();
            assert!(changed(w, path, HASH.to_owned(), true).is_none());
            assert!(info(received).contains("Favorite saved on this computer only"));
        });

        with_worker(|w, received, _path| {
            persist(&w.archive, &json!({
                "event": "messages", "origin": "history",
                "messages": [{
                    "chat": CHAT, "id": "audio-sticker", "ts": 11, "kind": "sticker", "text": "",
                    "fromMe": false, "media": { "mime": "image/webp", "size": 10, "stickerAudio": true }
                }],
            })).unwrap();
            let audio_path = std::env::temp_dir().join("dak-favorite-audio.webp");
            w.archive.set_media_path(CHAT, "audio-sticker", &audio_path).unwrap();
            assert!(changed(w, audio_path, HASH.to_owned(), true).is_none());
            assert!(info(received).contains("Favorite saved on this computer only"));
        });
    }

    #[test]
    fn resetting_the_sticker_session_invalidates_pending_account_work() {
        with_worker(|w, _received, _path| {
            let account = Arc::clone(&w.local.sticker_session.0);
            assert!(!*account.lock().unwrap());
            w.local.sticker_session.reset();
            assert!(*account.lock().unwrap(), "the old account flag stays invalidated");
            assert!(!*w.local.sticker_session.0.lock().unwrap(), "a new session starts valid");
        });
    }

    #[test]
    fn inbound_favorite_events_apply_only_to_the_current_account() {
        saved_favorite_worker(|w, received, dirs, hash| {
            let saved = dirs.saved_sticker_dir().join(format!("{hash}.webp"));
            let send = |w: &mut Worker<'_>, value: serde_json::Value| event(w, &value).unwrap();
            send(w, serde_json::json!({"event": "stickerFavorite", "account": OTHER, "hash": hash, "favorite": false}));
            assert!(w.archive.favorite_sticker(&hash).unwrap().unwrap().favorite);
            assert!(saved.is_file());
            assert!(received.try_recv().is_err());

            w.link = LinkStatus::Disconnected { reason: "offline".into() };
            send(w, serde_json::json!({"event": "stickerFavorite", "account": ACCOUNT, "hash": hash, "favorite": false}));
            assert!(saved.is_file());
            assert!(received.try_recv().is_err());
            w.link = LinkStatus::Connected;

            send(w, serde_json::json!({"event": "stickerFavorite", "account": ACCOUNT, "hash": "missing", "favorite": false}));
            send(w, serde_json::json!({"event": "stickerFavorite", "account": ACCOUNT, "hash": hash, "favorite": "false"}));
            send(w, serde_json::json!({"event": "stickerFavorite", "account": ACCOUNT, "hash": hash}));
            assert!(saved.is_file());
            assert!(received.try_recv().is_err());

            send(w, serde_json::json!({"event": "stickerFavorite", "account": ACCOUNT, "hash": hash.to_ascii_uppercase(), "favorite": false}));
            assert!(!saved.exists());
            let known = w.archive.favorite_sticker(&hash).unwrap().unwrap();
            assert!(!known.favorite && known.pushed);
            assert!(matches!(received.try_recv().unwrap(), Event::Stickers { .. }));
        });
    }

    #[test]
    fn inbound_favorite_does_not_override_a_pending_local_change() {
        with_worker(|w, received, path| {
            let cmd = changed(w, path, HASH.to_owned(), true).unwrap();
            let phone = serde_json::json!({
                "event": "stickerFavorite", "account": ACCOUNT, "hash": HASH, "favorite": false,
            });
            event(w, &phone).unwrap();
            assert!(w.archive.favorite_sticker(HASH).unwrap().is_none());
            assert!(received.try_recv().is_err());

            let (_, change) = take(w, &cmd).unwrap().unwrap();
            event(w, &phone).unwrap();
            assert!(w.archive.favorite_sticker(HASH).unwrap().is_none());
            assert!(received.try_recv().is_err());

            complete(w, change, true);
            assert!(info(received).contains("Favorite change sent to WhatsApp"));
            event(w, &phone).unwrap();
            let known = w.archive.favorite_sticker(HASH).unwrap().unwrap();
            assert!(!known.favorite && known.pushed);
            assert!(matches!(received.try_recv().unwrap(), Event::Stickers { .. }));
        });
    }

    #[test]
    fn inbound_favorite_respects_locks_and_audio() {
        saved_favorite_worker(|w, received, dirs, hash| {
            let saved = dirs.saved_sticker_dir().join(format!("{hash}.webp"));
            let remove = serde_json::json!({
                "event": "stickerFavorite", "account": ACCOUNT, "hash": hash, "favorite": false,
            });
            w.archive.set_locked(CHAT, true).unwrap();
            event(w, &remove).unwrap();
            assert!(saved.is_file());
            assert!(w.archive.favorite_sticker(&hash).unwrap().unwrap().favorite);
            assert!(received.try_recv().is_err());
        });
    }

    #[test]
    fn inbound_favorite_ignores_audio_and_does_not_create_files() {
        saved_favorite_worker(|w, received, dirs, hash| {
            let saved = dirs.saved_sticker_dir().join(format!("{hash}.webp"));
            let sound = dirs.saved_sticker_dir().join(format!("{hash}.audio"));
            std::fs::write(&sound, b"fixture sound").unwrap();
            let remove = serde_json::json!({
                "event": "stickerFavorite", "account": ACCOUNT, "hash": hash, "favorite": false,
            });
            event(w, &remove).unwrap();
            assert!(saved.is_file());
            assert!(w.archive.favorite_sticker(&hash).unwrap().unwrap().favorite);
            assert!(received.try_recv().is_err());
        });
    }

    #[test]
    fn inbound_recent_removal_updates_recent_list() {
        with_worker(|w, received, _path| {
            let hash = "b".repeat(64);
            w.archive.upsert_phone_sticker(&hash, b"meta", 100, 0.5).unwrap();
            let remove = serde_json::json!({
                "event": "stickerRecentRemoved", "account": ACCOUNT, "hash": hash,
                "lastStickerSentTs": 150,
            });
            event(w, &remove).unwrap();
            assert!(w.archive.phone_stickers().unwrap().is_empty());
            assert_eq!(w.archive.removed_recent_stickers().unwrap()[&hash], 150);
            assert!(matches!(received.try_recv().unwrap(), Event::Stickers { .. }));

            let other = "c".repeat(64);
            w.archive.upsert_phone_sticker(&other, b"meta", 100, 0.5).unwrap();
            let bad = serde_json::json!({
                "event": "stickerRecentRemoved", "account": ACCOUNT, "hash": other,
                "lastStickerSentTs": -1,
            });
            event(w, &bad).unwrap();
            assert_eq!(w.archive.phone_stickers().unwrap().len(), 1);
            assert!(received.try_recv().is_err());
        });
    }

    #[test]
    fn inbound_favorite_records_a_known_phone_sticker_without_a_file() {
        with_worker(|w, received, _path| {
            let dir = tempfile::tempdir().unwrap();
            let dirs = crate::paths::AppDirs::under(&dir.path().join("p")).as_account();
            dirs.ensure().unwrap();
            w.dirs = Some(dirs.clone());
            let hash = "d".repeat(64);
            w.archive.upsert_phone_sticker(&hash, b"meta", 100, 0.5).unwrap();
            let add = serde_json::json!({
                "event": "stickerFavorite", "account": ACCOUNT, "hash": hash, "favorite": true,
            });
            event(w, &add).unwrap();
            let known = w.archive.favorite_sticker(&hash).unwrap().unwrap();
            assert!(known.favorite && known.pushed);
            assert!(!dirs.saved_sticker_dir().join(format!("{hash}.webp")).exists());
            assert!(matches!(received.try_recv().unwrap(), Event::Stickers { .. }));
        });
    }
}
