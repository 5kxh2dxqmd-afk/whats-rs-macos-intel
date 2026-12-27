//! Desktop jobs that can run before a WhatsApp connection exists.

mod files;
mod pictures;

use super::{Command, Event, Ui, Worker};
use crate::i18n::{Locale, gettext};
use crate::paths::AppDirs;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

pub(super) fn command(w: &mut Worker<'_>, cmd: Command) -> crate::archive::Result<Option<Command>> {
    match cmd {
        Command::PickFiles { chat, documents } => background(w, move |locale| {
            let paths = rfd::FileDialog::new()
                .set_title(gettext(locale, "Send to WhatsApp"))
                .pick_files()
                .unwrap_or_default();
            Some(Event::Picked {
                chat,
                paths,
                documents,
            })
        }),
        Command::Picked {
            chat,
            paths,
            documents,
        } => {
            w.ui.emit(Event::Picked {
                chat,
                paths,
                documents,
            });
        }
        Command::PickDownloadFolder => background(w, |locale| {
            rfd::FileDialog::new()
                .set_title(gettext(locale, "Choose a folder for downloads"))
                .pick_folder()
                .map(Event::DownloadFolderPicked)
        }),
        Command::PickWallpaperImage => {
            let state = w
                .dirs
                .as_ref()
                .and_then(|dirs| dirs.state.parent())
                .map(Path::to_path_buf);
            background(w, move |locale| {
                let path = rfd::FileDialog::new()
                    .set_title(gettext(locale, "Choose a wallpaper image"))
                    .add_filter(
                        gettext(locale, "Images"),
                        &["jpg", "jpeg", "png", "webp", "gif"],
                    )
                    .pick_file()?;
                Some(Event::WallpaperImagePicked(
                    state
                        .ok_or_else(unavailable_directory)
                        .and_then(|state| pictures::import_wallpaper(&path, &state)),
                ))
            });
        }
        Command::RemoveWallpaperImage => {
            if let Some(state) = w.dirs.as_ref().and_then(|dirs| dirs.state.parent())
                && plain_metadata(state).is_ok_and(|info| info.is_dir())
            {
                crate::wallpaper::remove(state);
            }
        }
        Command::PickNotificationSound { mention, root } => background(w, move |locale| {
            let path = rfd::FileDialog::new()
                .set_title(gettext(locale, "Choose a notification sound"))
                .add_filter(gettext(locale, "Audio"), &["wav", "mp3", "ogg", "oga"])
                .pick_file()?;
            Some(Event::NotificationSoundPicked {
                mention,
                result: files::import_sound(&path, &root),
            })
        }),
        Command::AdoptSound {
            mention,
            from,
            root,
        } => background(w, move |_| match files::import_sound(&from, &root) {
            Ok(to) => Some(Event::SoundAdopted { mention, from, to }),
            Err(_) => {
                log::warn!("could not copy a notification sound");
                None
            }
        }),
        Command::OpenLog(path) => {
            let dirs = AppDirs::discover();
            background(w, move |locale| {
                if !files::is_app_log(&dirs, &path) {
                    return Some(Event::Error(
                        gettext(locale, "The file is unavailable").into_owned(),
                    ));
                }
                crate::opener::open_or_reveal(locale, &path)
                    .err()
                    .map(Event::Error)
            });
        }
        Command::CheckForUpdates => {
            w.ui.emit(Event::UpdateChecked(Err(crate::updates::DISABLED.into())))
        }
        Command::InspectUpdate => {
            w.ui.emit(Event::UpdateSupport(Err(crate::updates::DISABLED.into())))
        }
        Command::DownloadUpdate { .. } => w.ui.emit(Event::UpdateDownloaded(Err(
            crate::updates::DISABLED.into(),
        ))),
        Command::InstallUpdate { .. } => w.ui.emit(Event::UpdateInstalling(Err(
            crate::updates::DISABLED.into(),
        ))),
        cmd => {
            let Some(cmd) = files::command(w, cmd)? else {
                return Ok(None);
            };
            return Ok(pictures::command(w, cmd));
        }
    }
    Ok(None)
}

fn background(w: &Worker<'_>, job: impl FnOnce(Locale) -> Option<Event> + Send + 'static) {
    let ui = Ui {
        events: w.ui.events.clone(),
        waker: w.ui.waker.clone(),
    };
    let locale = w.locale;
    tokio::task::spawn_blocking(move || {
        if let Some(event) = job(locale) {
            ui.emit(event);
        }
    });
}

fn unavailable_directory() -> String {
    "The local storage folder is unavailable".into()
}

/// Managed files and directory components must not redirect through a link.
fn plain_metadata(path: &Path) -> io::Result<fs::Metadata> {
    let info = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    let reparse_point = {
        use std::os::windows::fs::MetadataExt;
        info.file_attributes() & 0x400 != 0
    };
    #[cfg(not(windows))]
    let reparse_point = false;
    if info.file_type().is_symlink() || reparse_point {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Unexpected file redirect",
        ));
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::super::{Action, Archive, Waker, persist};
    use super::*;

    #[test]
    fn the_offline_worker_only_forgets_the_current_missing_attachment() {
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old.jpg");
        let current = dir.path().join("current.jpg");
        fs::write(&current, b"synthetic").unwrap();
        let chat = "10000001@s.whatsapp.net";
        let message = "synthetic-image";
        persist(&worker.archive, &serde_json::json!({
            "event": "messages",
            "origin": "history",
            "messages": [{
                "chat": chat, "id": message, "ts": 1, "kind": "image", "fromMe": false, "text": "",
            }],
        })).unwrap();
        assert!(
            worker
                .archive
                .put_media_path_at(chat, message, None, Some(&current))
                .unwrap()
                .is_some()
        );
        let missing = |path: &Path| Command::AttachmentMissing {
            chat: chat.into(),
            message: message.into(),
            card: None,
            path: path.to_path_buf(),
        };
        for path in [&old, &current] {
            assert!(matches!(
                worker.command(missing(path), None).unwrap(),
                Action::Continue
            ));
            assert!(received.try_recv().is_err());
        }
        fs::remove_file(&current).unwrap();
        assert!(matches!(
            worker.command(missing(&current), None).unwrap(),
            Action::Continue
        ));
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::MessageUpdated(row) if row.content.media().is_some_and(|media| media.path.is_none())
        ));
    }
}
