//! Archive reads and desktop-only settings, independent of the bridge.
use super::*;
use crate::archive::{GALLERY_PAGE, chat_export};
use crate::backend::{sticker_store, worker::measure_media};
use crate::model::{ChatMedia, MEDIA_LIST_LIMIT};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

mod cache;
mod gifs;
pub(super) mod stickers;

const SEARCH_LIMIT: usize = 50;
const STARRED_LIMIT: usize = 200;

#[derive(Default)]
pub(super) struct State {
    pub(super) export_allowed: bool,
    export_job: Arc<Mutex<Option<ExportJob>>>,
    sticker_session: stickers::Session,
    gif_session: Arc<gifs::Session>,
}

struct ExportJob {
    request: u64,
    cancelled: Arc<AtomicBool>,
}

impl State {
    pub(super) fn reset_export(&mut self) {
        // The app-lock setting belongs to the window, even when a phone
        // session goes away and is linked again.
        self.cancel_export();
        self.sticker_session.reset();
        self.gif_session.cancel();
        self.gif_session = Arc::default();
    }

    fn cancel_export(&self) -> Option<u64> {
        let mut current = self.export_job.lock().unwrap();
        let job = current.take()?;
        job.cancelled.store(true, Ordering::Release);
        Some(job.request)
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.reset_export();
    }
}

pub(super) fn command(w: &mut Worker<'_>, cmd: Command) -> crate::archive::Result<Option<Command>> {
    match cmd {
        Command::SearchMessages { query } => {
            // Archive search also serves the legacy worker, which filters in
            // the window. Keep locked messages off this event channel.
            let result = (|| -> crate::archive::Result<_> {
                let locked: HashSet<_> = w
                    .archive
                    .chats()?
                    .into_iter()
                    .filter(|chat| chat.locked)
                    .map(|chat| chat.id)
                    .collect();
                let mut messages = w.archive.search_messages(&query, SEARCH_LIMIT)?;
                messages.retain(|message| !locked.contains(&message.chat));
                Ok(messages)
            })();
            report(w, result, |messages| Event::SearchHits { query, messages });
        }
        Command::SearchChatMessages {
            chat,
            query,
            from,
            until,
            limit,
            request,
        } => match visible_chat(&w.archive, &chat).and_then(|visible| {
            if visible {
                w.archive.search_chat_messages(
                    &chat,
                    &query,
                    from,
                    until,
                    limit.saturating_add(1).min(i64::MAX as usize),
                )
            } else {
                Ok(Vec::new())
            }
        }) {
            Ok(mut messages) => {
                let truncated = messages.len() > limit;
                messages.truncate(limit);
                w.ui.emit(Event::ChatHits {
                    chat,
                    query,
                    from,
                    until,
                    request,
                    messages,
                    truncated,
                });
            }
            Err(error) => {
                w.ui.emit(Event::Error(
                    gettext(w.locale, "Could not search: {error}")
                        .replace("{error}", &error.to_string()),
                ));
                w.ui.emit(Event::ChatSearchFailed(request));
            }
        },
        Command::ListChatShared { chat, request } => {
            let result = visible_chat(&w.archive, &chat)
                .and_then(|visible| {
                    if visible {
                        w.archive.media_docs_links(&chat, MEDIA_LIST_LIMIT + 1)
                    } else {
                        Ok(Vec::new())
                    }
                })
                .map(|rows| ChatMedia::collect(chat, rows, MEDIA_LIST_LIMIT))
                .map_err(|error| error.to_string());
            w.ui.emit(Event::ChatShared { request, result });
        }
        Command::LoadChatMedia { chat, around } => {
            let items = visible_chat(&w.archive, &chat).and_then(|visible| {
                if !visible {
                    return Ok(Vec::new());
                }
                match around.as_deref() {
                    Some(message) => w.archive.gallery_around(&chat, message, GALLERY_PAGE),
                    None => w.archive.gallery_media(&chat, GALLERY_PAGE),
                }
            });
            report(w, items, |items| Event::ChatMedia {
                chat,
                around,
                items,
            });
        }
        Command::LoadUntil { chat, id, before } => {
            let result = visible_chat(&w.archive, &chat).and_then(|visible| {
                if !visible {
                    return Ok(None);
                }
                let Some(target) = w.archive.message(&chat, &id)? else {
                    return Ok(None);
                };
                w.archive
                    .messages_range(&chat, target.timestamp, (before.0, &before.1), 2000)
                    .map(Some)
            });
            w.ui.emit(match result {
                Ok(Some(messages)) => Event::Messages {
                    chat,
                    messages,
                    older: true,
                    complete: false,
                },
                Ok(None) => Event::HistoryUnavailable {
                    chat,
                    error: gettext(w.locale, "This message is not stored on this computer")
                        .into_owned(),
                },
                Err(error) => Event::HistoryUnavailable {
                    chat,
                    error: gettext(w.locale, "Could not read the chat: {error}")
                        .replace("{error}", &error.to_string()),
                },
            });
        }
        Command::LoadStarred => report(w, w.archive.starred(STARRED_LIMIT), Event::StarredList),
        Command::LoadPins(chat) => {
            let items = visible_chat(&w.archive, &chat).and_then(|visible| {
                if visible {
                    w.archive.chat_pins(&chat, now())
                } else {
                    Ok(Vec::new())
                }
            });
            report(w, items, |items| Event::Pins { chat, items });
        }
        Command::SetChatSound { chat, sound } => {
            if let Err(error) = w.archive.set_notification_sound(&chat, sound.as_ref()) {
                w.ui.emit(Event::Error(error.to_string()));
            }
            w.emit_chat(&chat)?;
        }
        Command::SetChatVoiceSpeed { chat, speed } => {
            if let Err(error) = w.archive.set_voice_speed(&chat, speed) {
                w.ui.emit(Event::Error(error.to_string()));
            }
            w.emit_chat(&chat)?;
        }
        Command::PickChatSound(chat) if w.dirs.is_some() => {
            let root = crate::sounds::chat_root(&w.dirs.as_ref().unwrap().state);
            let ui = owned_ui(w);
            let locale = w.locale;
            tokio::task::spawn_blocking(move || {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title(gettext(locale, "Choose a notification sound"))
                    .add_filter(gettext(locale, "Audio"), &["wav", "mp3", "ogg", "oga"])
                    .pick_file()
                {
                    let result = crate::sounds::import(&path, &root);
                    ui.emit(Event::ChatSoundPicked { chat, result });
                }
            });
        }
        Command::LoadStorageStats { token } => {
            if let Some(dirs) = &w.dirs {
                let dir = dirs.media_cache_dir();
                let ui = owned_ui(w);
                tokio::task::spawn_blocking(move || {
                    ui.emit(Event::StorageStats {
                        stats: measure_media(&dir).ok(),
                        token,
                        cleared: false,
                    });
                });
            } else {
                w.ui.emit(Event::StorageStats {
                    stats: None,
                    token,
                    cleared: false,
                });
            }
        }
        Command::ClearMediaCache { token } if w.dirs.is_some() => {
            cache::clear(w, token)?;
        }
        Command::SearchGifs {
            query,
            key,
            offset,
            request,
        } => gifs::search(w, query, key, offset, request),
        Command::FetchGifAnimation { id, url, extension } => gifs::animation(w, id, url, extension),
        Command::SendGif { chat, gif, quoting } => return Ok(gifs::send(w, chat, gif, quoting)),
        Command::SetChatExportAllowed(allowed) => {
            w.local.export_allowed = allowed;
            if !allowed {
                cancel_export(w);
            }
        }
        Command::CancelChatExport => cancel_export(w),
        Command::ExportChat {
            request,
            chat,
            include_media,
        } => {
            cancel_export(w);
            match &w.dirs {
                Some(dirs)
                    if w.local.export_allowed
                        && visible_chat(&w.archive, &chat).unwrap_or(false) =>
                {
                    begin_export(w, dirs.clone(), request, chat, include_media);
                }
                _ => w.ui.emit(Event::ChatExportFinished {
                    request,
                    result: Err(
                        gettext(w.locale, "This chat is not available for export").into_owned()
                    ),
                }),
            }
        }
        other => return stickers::command(w, other),
    }
    Ok(None)
}

fn visible_chat(archive: &Archive, chat: &str) -> crate::archive::Result<bool> {
    Ok(archive.chat(chat)?.is_some_and(|chat| !chat.locked))
}

fn report<T>(w: &Worker<'_>, result: crate::archive::Result<T>, event: impl FnOnce(T) -> Event) {
    w.ui.emit(match result {
        Ok(value) => event(value),
        Err(error) => Event::Error(error.to_string()),
    });
}

fn owned_ui(w: &Worker<'_>) -> Ui {
    Ui {
        events: w.ui.events.clone(),
        waker: w.ui.waker.clone(),
    }
}

// Reject symlinks and Windows reparse points even when their targets happen to
// be in the account. Callers also check the ancestors they intend to traverse.
fn plain_metadata(path: &Path) -> io::Result<std::fs::Metadata> {
    let meta = std::fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let reparse_point = {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse_point = false;
    if meta.is_symlink() || reparse_point {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Unsafe local path",
        ));
    }
    Ok(meta)
}

fn cancel_export(w: &Worker<'_>) {
    if let Some(request) = w.local.cancel_export() {
        w.ui.emit(Event::ChatExportFinished {
            request,
            result: Ok(None),
        });
    }
}

fn begin_export(
    w: &Worker<'_>,
    dirs: AccountDirs,
    request: u64,
    chat: String,
    include_media: bool,
) {
    let job = Arc::clone(&w.local.export_job);
    let cancelled = Arc::new(AtomicBool::new(false));
    *job.lock().unwrap() = Some(ExportJob {
        request,
        cancelled: Arc::clone(&cancelled),
    });
    let ui = owned_ui(w);
    let locale = w.locale;
    tokio::task::spawn_blocking(move || {
        let result = (|| -> anyhow::Result<_> {
            chat_export::check_cancelled(&cancelled)?;
            let extension = if include_media { "zip" } else { "txt" };
            let description = if include_media {
                gettext(locale, "Chat with attachments")
            } else {
                gettext(locale, "Text file")
            };
            let Some(target) = rfd::FileDialog::new()
                .set_title(gettext(locale, "Export chat"))
                .set_file_name(format!("Chat export.{extension}"))
                .add_filter(description, &[extension])
                .save_file()
            else {
                return Ok(None);
            };
            chat_export::check_cancelled(&cancelled)?;
            check_export_destination(&dirs, &target, locale)?;
            let reader = Archive::export_reader(&dirs.archive_db())?;
            chat_export::check_cancelled(&cancelled)?;
            let counts =
                reader.export_chat(&chat, &target, include_media, &cancelled, |counts| {
                    let current = job.lock().unwrap();
                    if current
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(&current.cancelled, &cancelled))
                    {
                        ui.emit(Event::ChatExportProgress { request, counts });
                    }
                })?;
            Ok(Some((target, counts)))
        })();
        let mut current = job.lock().unwrap();
        if current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.cancelled, &cancelled))
        {
            *current = None;
            ui.emit(Event::ChatExportFinished {
                request,
                result: result.map_err(|error| export_failure(locale, &error.to_string())),
            });
        }
    });
}

fn check_export_destination(
    dirs: &AccountDirs,
    target: &Path,
    locale: Locale,
) -> anyhow::Result<()> {
    use anyhow::Context;

    let parent = target
        .parent()
        .context(gettext(locale, "Choose an export folder").into_owned())?
        .canonicalize()?;
    let account_state = dirs.state.parent().unwrap_or(&dirs.state);
    for root in [account_state, dirs.cache.as_path()] {
        // Production keeps accounts in <state or cache>/accounts/<id>.
        // Root-level fixture accounts omit those two intermediate components.
        let root = root
            .parent()
            .filter(|parent| parent.file_name().is_some_and(|name| name == "accounts"))
            .and_then(Path::parent)
            .unwrap_or(root);
        if let Ok(root) = root.canonicalize()
            && parent.starts_with(root)
        {
            let inside = gettext(locale, "Choose a folder outside whats-rs's application data");
            anyhow::bail!("{}", inside);
        }
    }
    Ok(())
}

fn export_failure(locale: Locale, error: &str) -> String {
    match error {
        "The archive is unavailable" => gettext(locale, "The archive is unavailable"),
        "This chat is no longer available" => gettext(locale, "This chat is no longer available"),
        "Locked chats cannot be exported" => gettext(locale, "Locked chats cannot be exported"),
        "Choose an export folder" => gettext(locale, "Choose an export folder"),
        "This chat is no longer available for export" => {
            gettext(locale, "This chat is no longer available for export")
        }
        "An archived message could not be read" => {
            gettext(locale, "An archived message could not be read")
        }
        "An attachment could not be read; try exporting without attachments" => gettext(
            locale,
            "An attachment could not be read; try exporting without attachments",
        ),
        "An attachment is not a regular file" => {
            gettext(locale, "An attachment is not a regular file")
        }
        "Export cancelled" => gettext(locale, "Export cancelled"),
        written => return written.to_owned(),
    }
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "10000001@s.whatsapp.net";
    const LOCKED: &str = "10000002@s.whatsapp.net";

    fn ui() -> (Ui, std::sync::mpsc::Receiver<Event>) {
        let (events, received) = std::sync::mpsc::channel();
        (
            Ui {
                events,
                waker: Waker::default(),
            },
            received,
        )
    }

    #[test]
    fn search_excludes_locked_rows_and_chat_search_reports_truncation() {
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        persist(
            &w.archive,
            &json!({
                "event": "messages", "origin": "history",
                "messages": [
                    { "chat": CHAT, "id": "old", "ts": 123, "kind": "text", "text": "fixture", "fromMe": false },
                    { "chat": CHAT, "id": "new", "ts": 124, "kind": "text", "text": "fixture", "fromMe": false },
                    { "chat": LOCKED, "id": "hidden", "ts": 125, "kind": "text", "text": "fixture", "fromMe": false }
                ],
            }),
        )
        .unwrap();
        w.archive.set_locked(LOCKED, true).unwrap();

        let search = |chat: &str, request| Command::SearchChatMessages {
            chat: chat.into(),
            query: "fixture".into(),
            from: Some(123),
            until: Some(126),
            limit: 1,
            request,
        };
        for request in [
            Command::SearchMessages {
                query: "fixture".into(),
            },
            search(CHAT, 2),
            search(LOCKED, 3),
            Command::LoadChatMedia {
                chat: LOCKED.into(),
                around: Some("hidden".into()),
            },
        ] {
            assert!(command(&mut w, request).unwrap().is_none());
        }
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::SearchHits { messages, .. }
                if messages.len() == 2 && messages.iter().all(|message| message.chat == CHAT)
        ));
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::ChatHits { request: 2, messages, truncated: true, .. }
                if messages.len() == 1 && messages[0].id == "new"
        ));
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::ChatHits { request: 3, messages, truncated: false, .. } if messages.is_empty()
        ));
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::ChatMedia { chat, items, .. } if chat == LOCKED && items.is_empty()
        ));
    }

    #[test]
    fn preferences_persist_without_consuming_phone_mutations() {
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.archive.ensure_chat(CHAT, "Fixture").unwrap();
        assert!(
            command(
                &mut w,
                Command::SetChatVoiceSpeed {
                    chat: CHAT.into(),
                    speed: Some(1.3),
                },
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(
            w.archive.chat(CHAT).unwrap().unwrap().voice_speed,
            Some(1.25)
        );
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::ChatUpdated(chat) if chat.voice_speed == Some(1.25)
        ));
        assert!(matches!(
            command(&mut w, Command::SetLocked(CHAT.into(), true)).unwrap(),
            Some(Command::SetLocked(chat, true)) if chat == CHAT
        ));
        assert!(!w.archive.chat(CHAT).unwrap().unwrap().locked);
    }

    #[test]
    fn locked_export_cannot_start_and_revoking_permission_cancels_pending_export() {
        let directory = tempfile::tempdir().unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.dirs = Some(crate::paths::AppDirs::under(directory.path()).as_account());
        w.archive.ensure_chat(LOCKED, "Fixture").unwrap();
        w.archive.set_locked(LOCKED, true).unwrap();
        command(&mut w, Command::SetChatExportAllowed(true)).unwrap();
        command(
            &mut w,
            Command::ExportChat {
                request: 7,
                chat: LOCKED.into(),
                include_media: false,
            },
        )
        .unwrap();
        assert!(w.local.export_job.lock().unwrap().is_none());
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::ChatExportFinished {
                request: 7,
                result: Err(_)
            }
        ));

        let cancelled = Arc::new(AtomicBool::new(false));
        *w.local.export_job.lock().unwrap() = Some(ExportJob {
            request: 8,
            cancelled: Arc::clone(&cancelled),
        });
        command(&mut w, Command::SetChatExportAllowed(false)).unwrap();
        assert!(cancelled.load(Ordering::Acquire));
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::ChatExportFinished {
                request: 8,
                result: Ok(None)
            }
        ));
    }

    #[test]
    fn export_destination_excludes_other_accounts_application_data() {
        let directory = tempfile::tempdir().unwrap();
        let app = crate::paths::AppDirs::under(&directory.path().join("app"));
        let mut dirs = app.account(&crate::model::AccountId::first());
        dirs.state = dirs.state.join("baileys");
        dirs.ensure().unwrap();
        let other = app.state.join("accounts").join("other");
        std::fs::create_dir_all(&other).unwrap();
        assert!(
            check_export_destination(&dirs, &other.join("export.txt"), Locale::English).is_err()
        );
        assert!(
            check_export_destination(&dirs, &directory.path().join("export.txt"), Locale::English,)
                .is_ok()
        );
    }

    #[tokio::test]
    async fn storage_measures_only_this_accounts_media_cache() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path()).as_account();
        std::fs::create_dir_all(dirs.media_cache_dir()).unwrap();
        std::fs::write(dirs.media_cache_dir().join("photo.jpg"), b"fixture").unwrap();
        std::fs::write(dirs.cache.join("other.jpg"), b"outside-media").unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.dirs = Some(dirs);

        assert!(
            command(&mut w, Command::LoadStorageStats { token: 3 })
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::StorageStats { token: 3, cleared: false, stats: Some(stats) }
                if stats.images == 1 && stats.image_bytes == 7
        ));
    }
}
