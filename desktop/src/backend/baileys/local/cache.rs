//! Cleanup of committed attachment downloads without touching bridge staging.
use super::*;
use std::fs;
use std::path::Component;

enum Attachment {
    Main,
    Card(usize),
    Motion,
}

pub(super) fn clear(w: &Worker<'_>, token: u64) -> crate::archive::Result<()> {
    let dirs = w
        .dirs
        .as_ref()
        .expect("cache command needs account directories");
    let root = dirs.media_cache_dir();
    let canonical = match plain_metadata(&root) {
        Ok(meta) if meta.is_dir() => root.canonicalize(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(root.clone()),
        _ => Err(io::Error::other("Unsafe media cache path")),
    };
    let Ok(canonical) = canonical else {
        w.ui.emit(Event::StorageClearFailed {
            token,
            error: gettext(w.locale, "Could not clear the media cache").into_owned(),
        });
        return Ok(());
    };
    if !plain_metadata(&dirs.cache).is_ok_and(|meta| meta.is_dir()) {
        w.ui.emit(Event::StorageClearFailed {
            token,
            error: gettext(w.locale, "Could not clear the media cache").into_owned(),
        });
        return Ok(());
    }
    // Read the set before deleting anything. The bridge uses the same
    // download-* layout for in-flight and finished downloads, so only paths
    // that have made it into the archive are safe to delete here.
    let mut entries: Vec<_> = w
        .archive
        .media_paths()?
        .into_iter()
        .map(|(chat, id, path)| (chat, id, path, Attachment::Main))
        .collect();
    entries.extend(
        w.archive
            .carousel_media_paths()?
            .into_iter()
            .map(|(chat, id, card, path)| (chat, id, path, Attachment::Card(card))),
    );
    entries.extend(
        w.archive
            .motion_paths()?
            .into_iter()
            .map(|(chat, id, path)| (chat, id, path, Attachment::Motion)),
    );
    let mut failed = false;
    let mut removed = false;
    for (chat, id, path, attachment) in entries {
        let Ok(relative) = path
            .strip_prefix(&root)
            .or_else(|_| path.strip_prefix(&canonical))
        else {
            continue;
        };
        if relative.as_os_str().is_empty() {
            continue;
        }
        match delete_within(&canonical, relative) {
            Ok(()) => {
                removed = true;
                match attachment {
                    Attachment::Main => {
                        w.archive.clear_media_path(&chat, &id)?;
                    }
                    Attachment::Card(card) => {
                        w.archive.put_media_path_at(&chat, &id, Some(card), None)?;
                    }
                    Attachment::Motion => {
                        w.archive.put_motion_path(&chat, &id, None)?;
                    }
                }
            }
            Err(_) => failed = true,
        }
    }
    if failed && !removed {
        w.ui.emit(Event::StorageClearFailed {
            token,
            error: gettext(w.locale, "Could not clear the media cache").into_owned(),
        });
    } else {
        w.ui.emit(Event::StorageStats {
            stats: measure_media(&root).ok(),
            token,
            cleared: true,
        });
        if failed {
            w.ui.emit(Event::Error(
                gettext(w.locale, "Could not clear the media cache").into_owned(),
            ));
        }
    }
    Ok(())
}

fn delete_within(root: &Path, relative: &Path) -> io::Result<()> {
    let mut path = root.to_path_buf();
    let mut components = relative.components().peekable();
    if relative
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
        || relative
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with('.') && name.ends_with(".part"))
    {
        return Err(io::Error::other("Unsafe media cache path"));
    }
    while let Some(component) = components.next() {
        path.push(component.as_os_str());
        let meta = match plain_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if components.peek().is_some() {
            if !meta.is_dir() {
                return Err(io::Error::other("Unsafe media cache directory"));
            }
        } else if meta.is_file() {
            fs::remove_file(&path)?;
            if let Some(dir) = path.parent()
                && dir != root
            {
                // A directory with another download is left alone.
                let _ = fs::remove_dir(dir);
            }
        } else {
            return Err(io::Error::other("Unsafe media cache file"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "10000001@s.whatsapp.net";

    #[test]
    fn clears_committed_downloads_but_keeps_inflight_and_external_files() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path()).as_account();
        dirs.ensure().unwrap();
        let cached = dirs
            .media_cache_dir()
            .join("baileys")
            .join("download-finished");
        let in_flight = dirs
            .media_cache_dir()
            .join("baileys")
            .join("download-active");
        fs::create_dir_all(&cached).unwrap();
        fs::create_dir_all(&in_flight).unwrap();
        let attachment = cached.join("ready.jpg");
        let partial = in_flight.join("unfinished.jpg");
        let external = directory.path().join("saved.jpg");
        for path in [&attachment, &partial, &external] {
            fs::write(path, b"fixture").unwrap();
        }
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.dirs = Some(dirs);
        persist(&w.archive, &json!({
            "event": "messages", "origin": "history",
            "messages": [
                {"chat": CHAT, "id": "ready", "ts": 1, "kind": "image", "text": "", "fromMe": false},
                {"chat": CHAT, "id": "external", "ts": 2, "kind": "image", "text": "", "fromMe": false},
            ],
        })).unwrap();
        w.archive
            .set_media_path(CHAT, "ready", &attachment)
            .unwrap()
            .unwrap();
        w.archive
            .set_media_path(CHAT, "external", &external)
            .unwrap()
            .unwrap();
        assert!(
            super::super::command(&mut w, Command::ClearMediaCache { token: 5 })
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::StorageStats {
                token: 5,
                cleared: true,
                ..
            }
        ));
        assert!(!attachment.exists());
        assert!(partial.exists() && external.exists());
        assert!(
            w.archive
                .message(CHAT, "ready")
                .unwrap()
                .unwrap()
                .content
                .media()
                .unwrap()
                .path
                .is_none()
        );
        assert_eq!(
            w.archive
                .message(CHAT, "external")
                .unwrap()
                .unwrap()
                .content
                .media()
                .unwrap()
                .path
                .as_deref(),
            Some(external.as_path())
        );
    }

    #[test]
    fn refuses_parent_traversal_even_when_the_file_is_real() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("cache");
        fs::create_dir(&root).unwrap();
        let outside = directory.path().join("outside.jpg");
        fs::write(&outside, b"keep").unwrap();
        assert!(delete_within(&root, Path::new("../outside.jpg")).is_err());
        assert_eq!(fs::read(outside).unwrap(), b"keep");
    }
}
