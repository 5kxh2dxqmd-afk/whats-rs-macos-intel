//! Publishes verified attachments into a user's download folder.

use super::{AppDirs, DownloadDestination, Worker, files, plain_metadata};
use crate::archive::Archive;
use crate::model::{Content, phone_of};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const FOLDER_SEPARATOR: char = '\u{1f}';

pub(super) fn destination(
    w: &Worker<'_>,
    chat: &str,
    content: &Content,
) -> Option<DownloadDestination> {
    let root = w.utilities.download_folder.as_deref()?;
    let dirs = w.dirs.as_ref()?;
    let protected = protected_paths(w);
    let result = (|| -> anyhow::Result<_> {
        if !root.is_absolute() || !plain_metadata(root)?.is_dir() {
            return Err(invalid_destination().into());
        }
        let root = root.canonicalize()?;
        let account = match w.me.as_deref().and_then(account_number) {
            Some(digits) => root.join(format!("+{digits}")),
            None => root.join(format!("Account {}", dirs.id)),
        };
        let contact = w.archive.contact(chat)?;
        let name = contact
            .as_ref()
            .and_then(|contact| contact.display_name())
            .map(str::to_owned)
            .or(w.archive.chat(chat)?.map(|row| row.name))
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| phone_of(chat).unwrap_or("Chat").to_owned());
        let folder = account.join(chat_folder(&w.archive, chat, &name)?);
        if protected.iter().any(|dir| folder.starts_with(dir)) {
            return Err(invalid_destination().into());
        }
        let document = content.document_name().map(str::to_owned);
        Ok(DownloadDestination {
            folder,
            protected,
            document,
        })
    })();
    match result {
        Ok(destination) => Some(destination),
        Err(_) => {
            log::warn!("the download folder is unavailable; using the cache");
            None
        }
    }
}

fn account_number(id: &str) -> Option<&str> {
    let (user, server) = id.split_once('@')?;
    let digits = user.split(':').next()?;
    (server == "s.whatsapp.net"
        && (1..=20).contains(&digits.len())
        && digits.bytes().all(|byte| byte.is_ascii_digit()))
    .then_some(digits)
}

fn protected_paths(w: &Worker<'_>) -> Vec<PathBuf> {
    let app = AppDirs::discover();
    let mut paths = vec![app.config, app.state, app.cache, app.runtime];
    if let Some(dirs) = &w.dirs {
        paths.extend([dirs.state.clone(), dirs.cache.clone()]);
        if dirs.state.ends_with("baileys")
            && let Some(account) = dirs.state.parent()
        {
            paths.push(account.to_path_buf());
        }
    }
    paths
        .into_iter()
        .map(|path| path.canonicalize().unwrap_or(path))
        .collect()
}

fn chat_folder(archive: &Archive, chat: &str, name: &str) -> anyhow::Result<String> {
    let base = folder_component(name);
    let key = format!("download_folder:{chat}");
    let stored = archive.meta(&key)?;
    let stored = stored
        .as_deref()
        .and_then(|value| value.split_once(FOLDER_SEPARATOR));
    for number in 1..=u32::MAX {
        let folder = if let Some((from, folder)) = stored
            && number == 1
            && from == base
            && assigned_folder(&base, folder)
        {
            folder.to_owned()
        } else if number == 1 {
            base.clone()
        } else {
            format!("{base} ({number})")
        };
        let owner = format!("download_folder_owner:{}", folder.to_lowercase());
        if archive.meta(&owner)?.is_none_or(|owner| owner == chat) {
            archive.set_meta(&owner, chat)?;
            archive.set_meta(&key, &format!("{base}{FOLDER_SEPARATOR}{folder}"))?;
            return Ok(folder);
        }
    }
    Err(invalid_destination().into())
}

fn assigned_folder(base: &str, folder: &str) -> bool {
    folder == base
        || folder
            .strip_prefix(base)
            .and_then(|suffix| suffix.strip_prefix(" ("))
            .and_then(|number| number.strip_suffix(')'))
            .and_then(|number| number.parse::<u32>().ok())
            .is_some_and(|number| number >= 2)
}

fn folder_component(name: &str) -> String {
    let mut name: String = name
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_control() || crate::safety::disguises(ch) || "/\\.".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .take(48)
        .collect();
    name.truncate(name.floor_char_boundary(48));
    if name.trim().is_empty() {
        "Chat".into()
    } else {
        files::attachment_name(&name)
    }
}

fn download_name(document: Option<&str>, source: &Path) -> String {
    let downloaded = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("attachment.bin");
    let fallback = || files::attachment_name(downloaded);
    let Some(document) = document.filter(|name| !name.trim().is_empty()) else {
        return fallback();
    };
    let extension = |value: &str| {
        (1..=16).contains(&value.len())
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let document = document.rsplit(['/', '\\']).next().unwrap_or_default();
    let (stem, ext) = document.rsplit_once('.').map_or_else(
        || {
            (
                document,
                source
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .unwrap_or("bin"),
            )
        },
        |(stem, ext)| (stem, ext),
    );
    if stem.trim_matches(['.', ' ']).is_empty() {
        return fallback();
    }
    let stem: String = stem.chars().take(120).collect();
    let mut stem = crate::safety::plain_file_name(&stem);
    stem.truncate(stem.floor_char_boundary(200));
    let extension = if extension(ext) {
        ext.to_ascii_lowercase()
    } else {
        "bin".into()
    };
    files::attachment_name(&format!(
        "{}.{extension}",
        stem.trim_end_matches(['.', ' '])
    ))
}

pub(super) fn save(destination: &DownloadDestination, staged: &Path) -> io::Result<PathBuf> {
    let folder = &destination.folder;
    let account = folder.parent().ok_or_else(invalid_destination)?;
    let root = account.parent().ok_or_else(invalid_destination)?;
    if !plain_metadata(root)?.is_dir()
        || root.canonicalize()? != root
        || !plain_metadata(staged)?.is_file()
    {
        return Err(invalid_destination());
    }
    for directory in [account, folder.as_path()] {
        if destination
            .protected
            .iter()
            .any(|dir| directory.starts_with(dir))
        {
            return Err(invalid_destination());
        }
        files::ensure_plain_directory(directory)?;
    }
    let name = download_name(destination.document.as_deref(), staged);
    files::save_album_copy(staged, folder, &name)
}

pub(super) fn saved_metadata(w: &Worker<'_>, path: &Path) -> Option<fs::Metadata> {
    if !path.is_absolute()
        || path.canonicalize().ok()? != path
        || protected_paths(w).iter().any(|dir| path.starts_with(dir))
    {
        return None;
    }
    plain_metadata(path).ok().filter(fs::Metadata::is_file)
}

fn invalid_destination() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "unsafe attachment download destination",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_folder_names_are_stable_unique_and_never_use_stored_paths() {
        let archive = Archive::in_memory().unwrap();
        assert_eq!(
            chat_folder(&archive, "first", "Library").unwrap(),
            "Library"
        );
        assert_eq!(
            chat_folder(&archive, "second", "library").unwrap(),
            "library (2)"
        );
        assert_eq!(
            chat_folder(&archive, "second", "library").unwrap(),
            "library (2)"
        );
        archive
            .set_meta("download_folder:first", "Library\u{1f}../outside")
            .unwrap();
        assert_eq!(
            chat_folder(&archive, "first", "Library").unwrap(),
            "Library"
        );
        assert_eq!(folder_component(r"..\AUX"), "___AUX");
    }

    #[test]
    fn external_save_sanitizes_names_and_preserves_existing_files() {
        let chosen = tempfile::tempdir().unwrap();
        let staged = tempfile::tempdir().unwrap();
        let source = staged.path().join("staged.pdf");
        fs::write(&source, b"new").unwrap();
        let folder = chosen
            .path()
            .canonicalize()
            .unwrap()
            .join("+15550001111")
            .join("Library");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("_NUL.pdf"), b"existing").unwrap();
        let mut destination = DownloadDestination {
            folder: folder.clone(),
            protected: vec![staged.path().canonicalize().unwrap()],
            document: Some(r"..\..\NUL.PDF".into()),
        };
        let saved = save(&destination, &source).unwrap();
        assert_eq!(saved, folder.join("_NUL (2).pdf"));
        assert_eq!(fs::read(saved).unwrap(), b"new");
        assert_eq!(fs::read(folder.join("_NUL.pdf")).unwrap(), b"existing");
        assert_eq!(fs::read(&source).unwrap(), b"new");
        destination.folder = staged
            .path()
            .canonicalize()
            .unwrap()
            .join("Account 1")
            .join("Library");
        assert!(save(&destination, &source).is_err());
        assert!(!destination.folder.exists());
    }

    #[test]
    fn remote_alternate_streams_and_disguised_names_are_neutralized() {
        let staged = Path::new("file.pdf");
        assert_eq!(
            download_name(Some(r"C:\dir\report.pdf:stream"), staged),
            "report.bin"
        );
        assert_eq!(
            download_name(Some("invoice\u{202e}cod.txt"), staged),
            "invoice_cod.txt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn redirected_chat_directory_cannot_capture_a_save() {
        let chosen = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let account = chosen.path().canonicalize().unwrap().join("Account 1");
        fs::create_dir(&account).unwrap();
        let folder = account.join("Library");
        std::os::unix::fs::symlink(outside.path(), &folder).unwrap();
        let source = chosen.path().join("staged.pdf");
        fs::write(&source, b"synthetic").unwrap();
        let destination = DownloadDestination {
            folder,
            protected: Vec::new(),
            document: None,
        };
        assert!(save(&destination, &source).is_err());
        assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    }
}
