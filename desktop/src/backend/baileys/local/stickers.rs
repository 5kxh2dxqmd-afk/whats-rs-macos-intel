//! Account-owned sticker library and pack import.
use super::*;
use crate::backend::{sticker_import, sticker_maker};
use std::fs;
use std::io::{Read, Write};
use std::path::Component;

mod favorites;
mod packs;
pub(in crate::backend::baileys) use packs::{Pending, bridge_command, response};

const STICKER_BYTES: u64 = 8 * 1024 * 1024;
const PHOTO_BYTES: u64 = 24 * 1024 * 1024;
const ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const ARCHIVE_ENTRIES: usize = 512;
const SIGNAL_STICKERS: usize = 200;
const RECEIVED: usize = 200;
const UNSAFE_PATH: &str = "This sticker file is not available";
const TOO_LARGE: &str = "The sticker archive is too large";

#[derive(Default)]
pub(super) struct Session(Arc<Mutex<bool>>, packs::PreviewState, favorites::State);

impl Session {
    pub(super) fn reset(&mut self) {
        *self.0.lock().unwrap() = true;
        *self = Self::default();
    }
}

pub(in crate::backend::baileys) fn event(
    w: &mut Worker<'_>,
    value: &Value,
) -> crate::archive::Result<()> {
    favorites::event(w, value)
}

pub(super) fn command(w: &mut Worker<'_>, cmd: Command) -> crate::archive::Result<Option<Command>> {
    if matches!(cmd, Command::RecentStickers) {
        refresh(w);
        return Ok(None);
    }
    let Some(dirs) = w.dirs.as_ref() else {
        return Ok(Some(cmd));
    };
    let saved = dirs.saved_sticker_dir();
    let packs = saved.join("packs");
    match cmd {
        Command::PickStickerPicture => pick_picture(w),
        Command::PickStickerArchive => import_pack(w, dirs, Import::Picker),
        Command::ImportStickerUrl { url } => {
            if sticker_import::looks_like_signal_url(&url) {
                import_pack(w, dirs, Import::Signal(url));
            } else {
                import_error(w.ui, w.locale, "Copy the full signal.art link");
            }
        }
        Command::ViewStickerPack { chat, message } => {
            return packs::view(w, chat, message);
        }
        Command::AddStickerPack { dir, name } => {
            packs::add(w, dirs, &dir, &name)?;
        }
        Command::SendStickerPack { chat, dir } => {
            if w.link.is_connected() {
                return Ok(Some(Command::SendStickerPack { chat, dir }));
            }
            w.ui.emit(Event::Error(
                gettext(w.locale, "Not connected to WhatsApp").into_owned(),
            ));
        }
        Command::MakeSticker {
            source,
            crop,
            transparent,
            emojis,
            chat,
            quoting,
        } => {
            let result = (|| {
                if !external_picture_visible(&w.archive, &source)? {
                    return Err(UNSAFE_PATH.into());
                }
                let source = chosen_picture(dirs, &source)?;
                let sticker = sticker_maker::make(&source, crop, transparent, &emojis)?;
                if chat.is_some() {
                    let made = ensure_directory(&dirs.cache, &["stickers", "made"])?;
                    store_image(&made, &sticker)
                } else {
                    let saved = ensure_directory(&dirs.state, &["stickers"])?;
                    store_image(&saved, &sticker)
                }
            })();
            match (result, chat) {
                (Ok(path), Some(chat)) => {
                    return Ok(Some(Command::SendSticker {
                        chat,
                        path,
                        quoting,
                    }));
                }
                (Ok(_), None) => {
                    refresh(w);
                    w.ui.emit(Event::Info(
                        gettext(w.locale, "Favorite saved on this computer only").into_owned(),
                    ));
                }
                (Err(error), _) => w.ui.emit(Event::Error(
                    gettext(w.locale, "Could not make the sticker: {error}")
                        .replace("{error}", &error),
                )),
            }
        }
        Command::SaveSticker { path } => match favorite(w, dirs, &path) {
            Ok(hash) => {
                refresh(w);
                return Ok(favorites::changed(w, path, hash, true));
            }
            Err(error) => w.ui.emit(Event::Error(error)),
        },
        Command::ForgetSticker { path } => match forget(dirs, &path) {
            Ok(hash) => {
                refresh(w);
                return Ok(favorites::changed(w, path, hash, false));
            }
            Err(error) => w.ui.emit(Event::Error(error)),
        },
        Command::RemoveRecentSticker { path } => {
            let mut removed = false;
            for (_, candidate, phone_hash) in recent(&w.archive, dirs)? {
                if path == candidate {
                    removed = true;
                    if let Some(hash) = phone_hash {
                        w.archive.remove_recent_sticker(&hash, now())?;
                    }
                    w.archive
                        .remove_recent_sticker(&path.to_string_lossy(), now())?;
                }
            }
            refresh(w);
            if removed {
                w.ui.emit(Event::Info(gettext(w.locale, "Sticker removed from Recent on this computer only").into_owned()));
            }
        }
        Command::CreateStickerPack { name } => {
            let result = {
                // Publish under the same lock as the import picker, so a
                // same-named pack created while the picker is open survives.
                let _publication = w.local.sticker_session.0.lock().unwrap();
                ensure_directory(&dirs.state, &["stickers", "packs"]).and_then(|root| {
                    sticker_store::create_local_pack(&root, &pack_name(&name), now())
                })
            };
            match result {
                Ok(_) => refresh(w),
                Err(error) => w.ui.emit(Event::Error(
                    gettext(w.locale, "Could not create the pack: {error}")
                        .replace("{error}", &error),
                )),
            }
        }
        Command::SetStickerPack {
            pack,
            sticker,
            member,
        } => {
            let result = (|| {
                if !account_pack(&saved, &pack) || !library_source(&w.archive, dirs, &sticker)? {
                    return Err(UNSAFE_PATH.into());
                }
                let bytes = sticker_bytes(&sticker)?;
                let hash = sticker_store::content_hash(&bytes);
                reject_indirect_file(&pack.join("pack.json"))?;
                reject_indirect_file(&pack.join(format!("{hash}.webp")))?;
                sticker_store::set_member(&pack, &sticker, member)
            })();
            match result {
                Ok(()) => refresh(w),
                Err(error) => w.ui.emit(Event::Error(error)),
            }
        }
        Command::DeleteStickerPack { dir } => {
            if dir.parent() == Some(packs.as_path()) && account_pack(&saved, &dir) {
                match fs::remove_dir_all(dir) {
                    Ok(()) => refresh(w),
                    Err(error) => w.ui.emit(Event::Error(error.to_string())),
                }
            }
        }
        other => return Ok(Some(other)),
    }
    Ok(None)
}

fn refresh(w: &Worker<'_>) {
    report(w, library(&w.archive, w.dirs.as_ref()), |event| event);
}

fn recent(
    archive: &Archive,
    dirs: &AccountDirs,
) -> crate::archive::Result<Vec<(i64, PathBuf, Option<String>)>> {
    let removed = archive.removed_recent_stickers()?;
    let mut rows = Vec::new();
    for sticker in archive.phone_stickers()? {
        if let Some(path) = sticker.path
            && sticker_path(dirs, &path)
            && source_visible(archive, &path).unwrap_or(false)
            && removed
                .get(&sticker.hash)
                .is_none_or(|at| *at < sticker.last_used)
        {
            rows.push((sticker.last_used, path, Some(sticker.hash)));
        }
    }
    for sticker in archive.recent_stickers(80, true)? {
        if sticker_path(dirs, &sticker.path)
            && source_visible(archive, &sticker.path).unwrap_or(false)
            && removed
                .get(sticker.path.to_string_lossy().as_ref())
                .is_none_or(|at| *at < sticker.last_used)
        {
            rows.push((sticker.last_used, sticker.path, None));
        }
    }
    rows.sort_by_key(|(used, _, _)| std::cmp::Reverse(*used));
    Ok(rows)
}

fn library(archive: &Archive, dirs: Option<&AccountDirs>) -> crate::archive::Result<Event> {
    let (mut favorites, mut packs, mut recent_paths, mut received) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    if let Some(dirs) = dirs {
        let saved = dirs.saved_sticker_dir();
        if plain_below(&dirs.state, &saved).is_some_and(|meta| meta.is_dir()) {
            favorites = sticker_store::saved(&saved);
            favorites.retain(|path| sticker_path(dirs, path));
        }
        let packs_root = saved.join("packs");
        // Check the pack directories and manifest sizes before the shared
        // reader opens them, including files it won't add to the shelf.
        if plain_below(&dirs.state, &packs_root).is_some_and(|meta| meta.is_dir())
            && fs::read_dir(&packs_root).is_ok_and(|entries| {
                entries.into_iter().all(|entry| {
                    entry.is_ok_and(|entry| {
                        plain_metadata(&entry.path()).is_ok_and(|meta| {
                            !meta.is_dir() || safe_manifest(&entry.path().join("pack.json"))
                        })
                    })
                })
            })
        {
            packs = sticker_store::packs(&packs_root);
            packs.retain(|pack| account_pack(&saved, &pack.dir));
            for pack in &mut packs {
                pack.stickers.retain(|path| sticker_path(dirs, path));
            }
        }
        let mut seen = HashSet::new();
        recent_paths = recent(archive, dirs)?
            .into_iter()
            .map(|(_, path, _)| path)
            .filter(|path| seen.insert(path.clone()))
            .collect();
        seen.extend(favorites.iter().cloned());
        received = archive
            .recent_stickers(RECEIVED * 4, false)?
            .into_iter()
            .map(|sticker| sticker.path)
            .filter(|path| sticker_path(dirs, path) && seen.insert(path.clone()))
            .take(RECEIVED)
            .collect();
    }
    let emojis = favorites
        .iter()
        .chain(&recent_paths)
        .chain(&received)
        .chain(packs.iter().flat_map(|pack| &pack.stickers))
        .filter_map(|path| {
            let emojis = crate::sticker_meta::emojis(&read_bounded(path, STICKER_BYTES).ok()?);
            (!emojis.is_empty()).then(|| (path.clone(), emojis))
        })
        .collect();
    Ok(Event::Stickers {
        favorites,
        packs,
        recent: recent_paths,
        received,
        emojis,
    })
}

fn source_visible(archive: &Archive, path: &Path) -> Result<bool, String> {
    let source = archive
        .sticker_source_by_path(path)
        .map_err(|error| error.to_string())?;
    source.map_or(Ok(true), |source| {
        visible_chat(archive, &source.chat).map_err(|error| error.to_string())
    })
}

fn library_source(archive: &Archive, dirs: &AccountDirs, path: &Path) -> Result<bool, String> {
    if !sticker_path(dirs, path) {
        return Ok(false);
    }
    if plain_below(&dirs.saved_sticker_dir(), path).is_some() {
        return Ok(true);
    }
    if let Some(source) = archive
        .sticker_source_by_path(path)
        .map_err(|error| error.to_string())?
    {
        return visible_chat(archive, &source.chat).map_err(|error| error.to_string());
    }
    let phone = archive
        .phone_stickers()
        .map_err(|error| error.to_string())?;
    Ok(phone
        .iter()
        .any(|sticker| sticker.path.as_deref() == Some(path)))
}

fn favorite(w: &Worker<'_>, dirs: &AccountDirs, path: &Path) -> Result<String, String> {
    if !library_source(&w.archive, dirs, path)? {
        return Err(UNSAFE_PATH.into());
    }
    let bytes = sticker_bytes(path)?;
    let root = ensure_directory(&dirs.state, &["stickers"])?;
    let hash = sticker_store::content_hash(&bytes);
    let target = root.join(format!("{hash}.webp"));
    reject_indirect_file(&target)?;
    if path == target {
        return Ok(hash);
    }
    if let Some(source) = w
        .archive
        .sticker_source_by_path(path)
        .map_err(|error| error.to_string())?
        && source.has_audio
    {
        let audio_path = source
            .audio_path
            .filter(|path| plain_below(&dirs.cache, path).is_some_and(|meta| meta.is_file()))
            .ok_or("The sticker's sound is not available on this computer")?;
        let audio = read_bounded(&audio_path, STICKER_BYTES)?;
        let mime = match audio.as_slice() {
            [b'O', b'g', b'g', b'S', ..] => "audio/ogg",
            [
                b'R',
                b'I',
                b'F',
                b'F',
                _,
                _,
                _,
                _,
                b'W',
                b'A',
                b'V',
                b'E',
                ..,
            ] => "audio/wav",
            [b'I', b'D', b'3', ..] => "audio/mpeg",
            [_, _, _, _, b'f', b't', b'y', b'p', ..] => "audio/mp4",
            _ => return Err("The sticker's sound format is not supported".into()),
        };
        let had_sound = root.join(format!("{hash}.audio")).exists();
        reject_indirect_file(&root.join(format!("{hash}.audio")))?;
        sticker_store::save_sound(
            &root,
            &hash,
            &sticker_store::SavedSound {
                bytes: audio,
                mime: mime.into(),
                seconds: None,
            },
        )?;
        if let Err(error) = store_image(&root, &bytes) {
            if !had_sound {
                let _ = sticker_store::remove_sound(&root, &hash);
            }
            return Err(error);
        }
    } else {
        store_image(&root, &bytes)?;
    }
    Ok(hash)
}

fn forget(dirs: &AccountDirs, path: &Path) -> Result<String, String> {
    let root = dirs.saved_sticker_dir();
    if path.parent() != Some(root.as_path())
        || !plain_below(&dirs.state, path).is_some_and(|meta| meta.is_file())
    {
        return Err(UNSAFE_PATH.into());
    }
    let bytes = sticker_bytes(path)?;
    let hash = sticker_store::content_hash(&bytes);
    if path.extension().is_none_or(|ext| ext != "webp") {
        return Err(UNSAFE_PATH.into());
    }
    // Stage the removal on the same filesystem, so a sound-removal error
    // can leave the favorite intact rather than silently changing it.
    let staging = tempfile::tempdir_in(&root).map_err(|error| error.to_string())?;
    let backup = staging.path().join("favorite.webp");
    let sidecar = root.join(format!("{hash}.audio"));
    reject_indirect_file(&sidecar)?;
    fs::rename(path, &backup).map_err(|error| error.to_string())?;
    if let Err(error) = sticker_store::remove_sound(&root, &hash) {
        if let Err(restore) = fs::rename(&backup, path) {
            let backup = staging.keep();
            return Err(format!(
                "{error}; could not restore the favorite ({restore}): {}",
                backup.display()
            ));
        }
        return Err(error);
    }
    Ok(hash)
}

fn store_image(root: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let target = root.join(format!("{}.webp", sticker_store::content_hash(bytes)));
    let result = (|| -> io::Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(root)?;
        temporary.write_all(bytes)?;
        match temporary.persist_noclobber(&target) {
            Ok(_) => Ok(()),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                if plain_metadata(&target)?.is_file() {
                    Ok(())
                } else {
                    Err(error.error)
                }
            }
            Err(error) => Err(error.error),
        }
    })();
    result.map(|()| target).map_err(|error| error.to_string())
}

pub(super) fn plain_below(root: &Path, path: &Path) -> Option<fs::Metadata> {
    let mut meta = plain_metadata(root).ok()?;
    let canonical = root.canonicalize().ok()?;
    let relative = path
        .strip_prefix(root)
        .or_else(|_| path.strip_prefix(&canonical))
        .ok()?;
    let mut current = canonical;
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return None;
        };
        if !meta.is_dir() {
            return None;
        }
        current.push(name);
        meta = plain_metadata(&current).ok()?;
    }
    Some(meta)
}

fn sticker_path(dirs: &AccountDirs, path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "webp")
        && (plain_below(&dirs.saved_sticker_dir(), path).is_some_and(|meta| meta.is_file())
            || plain_below(&dirs.cache, path).is_some_and(|meta| meta.is_file()))
}

fn account_pack(saved: &Path, pack: &Path) -> bool {
    pack.parent() == Some(saved.join("packs").as_path())
        && plain_below(saved, pack).is_some_and(|meta| meta.is_dir())
        && safe_manifest(&pack.join("pack.json"))
}

fn safe_manifest(path: &Path) -> bool {
    match plain_metadata(path) {
        Ok(meta) => meta.is_file() && meta.len() <= 256 * 1024,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

fn ensure_directory(base: &Path, children: &[&str]) -> Result<PathBuf, String> {
    let result = (|| -> io::Result<PathBuf> {
        let mut dir = base.to_path_buf();
        if !plain_metadata(&dir)?.is_dir() {
            return Err(io::Error::other(UNSAFE_PATH));
        }
        for child in children {
            dir.push(child);
            match fs::create_dir(&dir) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => {}
            }
            if !plain_metadata(&dir)?.is_dir() {
                return Err(io::Error::other(UNSAFE_PATH));
            }
        }
        Ok(dir)
    })();
    result.map_err(|error| error.to_string())
}

fn reject_indirect_file(path: &Path) -> Result<(), String> {
    match plain_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(UNSAFE_PATH.into()),
    }
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    if !plain_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= limit) {
        return Err(UNSAFE_PATH.into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > limit {
        return Err(UNSAFE_PATH.into());
    }
    Ok(bytes)
}

fn dimensions(bytes: &[u8]) -> Result<(u32, u32), String> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .and_then(|reader| reader.into_dimensions().map_err(io::Error::other))
        .map_err(|error| format!("This picture could not be read: {error}"))
}

fn picture_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = read_bounded(path, PHOTO_BYTES)?;
    let (width, height) = dimensions(&bytes)?;
    if u64::from(width) * u64::from(height) > 16_000_000 {
        return Err("This picture is too large".into());
    }
    Ok(bytes)
}

fn chosen_picture(dirs: &AccountDirs, path: &Path) -> Result<Vec<u8>, String> {
    outside_profile(dirs, path)?;
    picture_bytes(path)
}

fn outside_profile(dirs: &AccountDirs, path: &Path) -> Result<(), String> {
    let canonical = path.canonicalize().map_err(|error| error.to_string())?;
    let state = if dirs.state.file_name().is_some_and(|name| name == "baileys") {
        dirs.state.parent().unwrap_or(&dirs.state)
    } else {
        &dirs.state
    };
    let in_profile = [state, dirs.cache.as_path()].into_iter().any(|root| {
        root.canonicalize()
            .is_ok_and(|root| canonical.starts_with(root))
    });
    if in_profile {
        return Err(UNSAFE_PATH.into());
    }
    Ok(())
}

fn external_picture_visible(archive: &Archive, path: &Path) -> Result<bool, String> {
    let checked = (|| -> crate::archive::Result<bool> {
        // Attachment copies outside the cache may still be listed in a
        // locked chat (e.g. a prior release's download folder).
        for (chat, _, file) in archive.media_paths()?.into_iter().chain(
            archive
                .carousel_media_paths()?
                .into_iter()
                .map(|(chat, id, _, file)| (chat, id, file)),
        ) {
            if file == path && !visible_chat(archive, &chat)? {
                return Ok(false);
            }
        }
        Ok(true)
    })();
    checked.map_err(|error| error.to_string())
}

fn sticker_bytes(path: &Path) -> Result<Vec<u8>, String> {
    let bytes = read_bounded(path, STICKER_BYTES)?;
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return Err("This is not a WebP sticker".into());
    }
    let (width, height) = dimensions(&bytes)?;
    if width > 4096 || height > 4096 {
        return Err("This picture is too large".into());
    }
    Ok(bytes)
}

fn pack_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
        })
        .take(60)
        .collect();
    let clean = clean.trim_matches([' ', '.']);
    if clean.is_empty() {
        "Stickers".into()
    } else {
        clean.into()
    }
}

fn pick_picture(w: &Worker<'_>) {
    let ui = owned_ui(w);
    let locale = w.locale;
    let session = Arc::clone(&w.local.sticker_session.0);
    let dirs = w.dirs.as_ref().unwrap().clone();
    tokio::task::spawn_blocking(move || {
        let Some(path) = rfd::FileDialog::new()
            .set_title(gettext(locale, "Make a sticker"))
            .add_filter(
                gettext(locale, "Pictures"),
                &["png", "jpg", "jpeg", "webp", "gif"],
            )
            .pick_file()
        else {
            return;
        };
        let result = chosen_picture(&dirs, &path).and_then(|bytes| sticker_maker::inspect(&bytes));
        if !*session.lock().unwrap() {
            ui.emit(match result {
                Ok((width, height, transparent)) => Event::StickerPicture {
                    path,
                    width,
                    height,
                    transparent,
                },
                Err(error) => Event::Error(error),
            });
        }
    });
}

enum Import {
    Picker,
    Signal(String),
}

fn import_error(ui: &Ui, locale: Locale, error: &str) {
    ui.emit(Event::Error(
        gettext(locale, "Could not add sticker pack: {error}").replace("{error}", error),
    ));
}

fn import_pack(w: &Worker<'_>, dirs: &AccountDirs, source: Import) {
    let dirs = dirs.clone();
    let session = Arc::clone(&w.local.sticker_session.0);
    let ui = owned_ui(w);
    let locale = w.locale;
    let staging = ensure_directory(&dirs.state, &["stickers"])
        .and_then(|root| tempfile::tempdir_in(root).map_err(|error| error.to_string()));
    tokio::task::spawn_blocking(move || {
        let imported = (|| {
            let staging = staging?;
            if *session.lock().unwrap() {
                return Ok(None);
            }
            let title = match source {
                Import::Picker => {
                    let Some(path) = rfd::FileDialog::new()
                        .set_title(gettext(locale, "Add a sticker pack"))
                        .add_filter(gettext(locale, "Sticker packs"), &["wastickers", "zip"])
                        .pick_file()
                    else {
                        return Ok(None);
                    };
                    if *session.lock().unwrap() {
                        return Ok(None);
                    }
                    outside_profile(&dirs, &path)?;
                    import_archive(&path, staging.path())?
                }
                Import::Signal(url) => {
                    let title = sticker_import::import_signal_pack(url.trim(), staging.path())?;
                    packs::checked_files(
                        &staging.path().join(&title),
                        packs::PACK_BYTES,
                        STICKER_BYTES,
                        SIGNAL_STICKERS,
                    )?;
                    title
                }
            };
            let ended = session.lock().unwrap();
            if *ended {
                return Ok(None);
            }
            let root = ensure_directory(&dirs.state, &["stickers", "packs"])?;
            publish_pack(staging.path().join(&title), &root, &title).map(Some)
        })();
        // The picker is off the account thread, so re-read the current
        // library with a read-only connection instead of sending old shelves.
        let refreshed = imported.as_ref().ok().and_then(|_| {
            Archive::export_reader(&dirs.archive_db())
                .ok()
                .and_then(|archive| library(&archive, Some(&dirs)).ok())
        });
        if !*session.lock().unwrap() {
            if let Some(event) = refreshed {
                ui.emit(event);
            } else if imported.is_ok() {
                ui.emit(Event::Error(
                    gettext(locale, "The archive is unavailable").into_owned(),
                ));
            }
            match imported {
                Ok(Some(name)) => ui.emit(Event::Info(
                    gettext(locale, "Added sticker pack \"{name}\"").replace("{name}", &name),
                )),
                Ok(None) => {}
                Err(error) => import_error(&ui, locale, &error),
            }
        }
    });
}

fn import_archive(path: &Path, staging: &Path) -> Result<String, String> {
    // Parse the exact bytes we checked. The legacy importer also enforces
    // its streaming decompression budgets and writes generated filenames.
    let bytes = read_bounded(path, ARCHIVE_BYTES)?;
    validate_archive(&bytes)?;
    let name = path.file_name().ok_or(UNSAFE_PATH)?;
    let input_dir = tempfile::tempdir_in(staging).map_err(|error| error.to_string())?;
    let input = input_dir.path().join(name);
    fs::write(&input, bytes).map_err(|error| error.to_string())?;
    sticker_import::import_archive(&input, staging)
}

fn validate_archive(bytes: &[u8]) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|error| format!("This file is not a sticker archive: {error}"))?;
    if archive.len() > ARCHIVE_ENTRIES {
        return Err(TOO_LARGE.into());
    }
    let mut budget = ARCHIVE_BYTES;
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|error| error.to_string())?;
        let name = entry
            .enclosed_name()
            .ok_or("Unsafe path in sticker archive")?
            .to_path_buf();
        if entry.size() > budget.min(STICKER_BYTES) {
            return Err(TOO_LARGE.into());
        }
        let mut payload = Vec::new();
        entry
            .take(budget.min(STICKER_BYTES) + 1)
            .read_to_end(&mut payload)
            .map_err(|error| error.to_string())?;
        let size = payload.len() as u64;
        if size > budget.min(STICKER_BYTES) {
            return Err(TOO_LARGE.into());
        }
        budget -= size;
        if name
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "webp"
                )
            })
        {
            let (width, height) = dimensions(&payload)?;
            // The shared importer can retain up to 200 APNG frames.
            let animated = if payload.starts_with(b"\x89PNG\r\n\x1a\n") {
                image::codecs::png::PngDecoder::new(std::io::Cursor::new(&payload))
                    .and_then(|decoder| decoder.is_apng())
                    .map_err(|error| error.to_string())?
            } else {
                payload.starts_with(b"GIF8")
            };
            let side = if animated { 512 } else { 4096 };
            if width > side || height > side {
                return Err("This picture is too large".into());
            }
        }
    }
    Ok(())
}

fn publish_pack(staged: PathBuf, root: &Path, title: &str) -> Result<String, String> {
    if !plain_metadata(&staged).is_ok_and(|meta| meta.is_dir()) {
        return Err(UNSAFE_PATH.into());
    }
    let title = pack_name(title);
    for index in 1..=100 {
        let name = if index == 1 {
            title.clone()
        } else {
            format!("{title} {index}")
        };
        let target = root.join(&name);
        match fs::symlink_metadata(&target) {
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        fs::rename(&staged, target).map_err(|error| error.to_string())?;
        return Ok(name);
    }
    Err("Too many sticker packs have this name".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StickerCrop;

    #[test]
    fn signal_import_accepts_only_the_official_https_pack_link() {
        let fragment = format!("pack_id={}&pack_key={}", "01".repeat(16), "ab".repeat(32));
        assert!(sticker_import::looks_like_signal_url(&format!(
            "https://signal.art/addstickers/#{fragment}"
        )));
        for address in [
            "https://signal.art.invalid/addstickers/",
            "https://attacker@signal.art/addstickers/",
            "http://signal.art/addstickers/",
            "https://signal.art:8080/addstickers/",
            "https://signal.art/another-path/",
        ] {
            assert!(!sticker_import::looks_like_signal_url(&format!(
                "{address}#{fragment}"
            )));
        }
    }

    const CHAT: &str = "10000001@s.whatsapp.net";

    fn picture() -> Vec<u8> {
        use image::ImageEncoder;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[200, 100, 40, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(
                *name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn imports_a_local_pack_but_rejects_traversal_and_oversized_members() {
        let image = picture();
        let input = tempfile::tempdir().unwrap();
        let file = input.path().join("Fixture.wastickers");
        let staging = tempfile::tempdir().unwrap();
        let packs = tempfile::tempdir().unwrap();
        fs::write(
            &file,
            zip(&[("title.txt", b"Imported"), ("pack/frame.png", &image)]),
        )
        .unwrap();
        let name = import_archive(&file, staging.path()).unwrap();
        assert_eq!(
            publish_pack(staging.path().join(&name), packs.path(), &name).unwrap(),
            "Imported"
        );
        let saved = sticker_store::packs(packs.path());
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].stickers.len(), 1);

        let mut traversal = zip(&[("ok/outside.png", &image)]);
        for start in (0..=traversal.len() - "ok/outside.png".len()).rev() {
            if traversal[start..].starts_with(b"ok/outside.png") {
                traversal[start..start + 2].copy_from_slice(b"..");
            }
        }
        assert!(validate_archive(&traversal).is_err());
        let big = vec![0; STICKER_BYTES as usize + 1];
        assert_eq!(
            validate_archive(&zip(&[("huge.png", &big)])).unwrap_err(),
            TOO_LARGE
        );
    }

    #[test]
    fn a_made_sticker_can_be_removed_without_touching_other_files() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(&directory.path().join("profile")).as_account();
        dirs.ensure().unwrap();
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.dirs = Some(dirs.clone());
        let source = directory.path().join("picture.png");
        fs::write(&source, picture()).unwrap();
        let made = command(
            &mut w,
            Command::MakeSticker {
                source,
                crop: StickerCrop::centered(1, 1),
                transparent: false,
                emojis: vec!["🎨".into()],
                chat: None,
                quoting: None,
            },
        )
        .unwrap();
        assert!(made.is_none());
        let Event::Stickers {
            favorites, emojis, ..
        } = received.try_recv().unwrap()
        else {
            panic!("expected the refreshed sticker library");
        };
        let [favorite] = favorites.as_slice() else {
            panic!("expected one favorite");
        };
        assert_eq!(emojis.get(favorite).unwrap(), &["🎨".to_owned()]);
        let unrelated = dirs.state.join("keep.webp");
        fs::copy(favorite, &unrelated).unwrap();
        assert!(forget(&dirs, &unrelated).is_err());
        command(
            &mut w,
            Command::ForgetSticker {
                path: favorite.clone(),
            },
        )
        .unwrap();
        assert!(unrelated.is_file());
        assert!(!favorite.exists());
    }

    #[test]
    fn a_locked_cached_sticker_cannot_be_favorited_or_reopened_as_a_picture() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path()).as_account();
        dirs.ensure().unwrap();
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.dirs = Some(dirs.clone());
        let path = dirs.cache.join("private.webp");
        let webp =
            sticker_maker::make(&picture(), StickerCrop::centered(1, 1), false, &[]).unwrap();
        fs::write(&path, webp).unwrap();
        persist(&w.archive, &json!({
            "event": "messages", "origin": "history",
            "messages": [{"chat": CHAT, "id": "photo", "ts": 123, "kind": "sticker", "text": "", "fromMe": false}],
        })).unwrap();
        assert!(
            w.archive
                .set_media_path(CHAT, "photo", &path)
                .unwrap()
                .is_some()
        );
        w.archive.set_locked(CHAT, true).unwrap();
        command(&mut w, Command::SaveSticker { path: path.clone() }).unwrap();
        assert!(matches!(received.try_recv().unwrap(), Event::Error(_)));
        assert!(chosen_picture(&dirs, &path).is_err());
        assert!(matches!(
            library(&w.archive, Some(&dirs)).unwrap(),
            Event::Stickers { favorites, received, .. } if favorites.is_empty() && received.is_empty()
        ));
        w.archive.set_locked(CHAT, false).unwrap();
        command(&mut w, Command::SaveSticker { path }).unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Stickers { favorites, .. } if favorites.len() == 1
        ));
    }
}
