//! Native pack requests and account-scoped, opened-pack cache.
use super::*;
use crate::model::{Content, StickerPack};
use serde::{Deserialize, Serialize};

mod share_media;

const PACK_LIMIT: usize = 60;
const NATIVE_STICKER_BYTES: u64 = 1024 * 1024;
pub(super) const PACK_BYTES: u64 = 64 * 1024 * 1024;
const UNAVAILABLE: &str = "This sticker pack is no longer available";
const PACK_SOURCE: &str = "pack-source.json";

#[derive(Default)]
pub(super) struct PreviewState {
    serial: u64,
    opened: Option<Opened>,
}

struct Opened {
    source: Source,
    dir: PathBuf,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Source {
    owner: Option<String>,
    chat: String,
    message: String,
    name: String,
    publisher: String,
    count: u32,
}

pub(in crate::backend::baileys) struct Pending {
    owner: Option<String>,
    account: Arc<Mutex<bool>>,
    kind: PendingKind,
}

enum PendingKind {
    View { serial: u64, source: Source, staging: tempfile::TempDir },
    Send { fallback: Value, _staging: tempfile::TempDir },
    Favorite(favorites::Change),
}

pub(super) fn view(
    w: &mut Worker<'_>,
    chat: String,
    message: String,
) -> crate::archive::Result<Option<Command>> {
    let preview = &mut w.local.sticker_session.1;
    preview.serial = preview.serial.wrapping_add(1);
    preview.opened = None;
    let Some(source) = source(&w.archive, &chat, &message)? else {
        view_error(w.ui, w.locale, UNAVAILABLE);
        return Ok(None);
    };
    if let Some(dirs) = &w.dirs
        && let Some(pack) = cached(dirs, &source)
    {
        show(w, source, pack);
    } else if w.link.is_connected() {
        return Ok(Some(Command::ViewStickerPack { chat, message }));
    } else {
        view_error(
            w.ui,
            w.locale,
            "Connect to WhatsApp to open this sticker pack",
        );
    }
    Ok(None)
}

pub(super) fn add(
    w: &Worker<'_>,
    dirs: &AccountDirs,
    dir: &Path,
    name: &str,
) -> crate::archive::Result<()> {
    let opened = w
        .local
        .sticker_session
        .1
        .opened
        .as_ref()
        .filter(|opened| opened.dir == dir && opened.source.name == name);
    let Some(opened) = opened else {
        import_error(w.ui, w.locale, UNAVAILABLE);
        return Ok(());
    };
    if source(&w.archive, &opened.source.chat, &opened.source.message)?.as_ref()
        != Some(&opened.source)
    {
        import_error(w.ui, w.locale, UNAVAILABLE);
        return Ok(());
    }
    let Some(pack) = cached(dirs, &opened.source) else {
        import_error(w.ui, w.locale, UNAVAILABLE);
        return Ok(());
    };
    let result = (|| {
        let base = ensure_directory(&dirs.state, &["stickers"])?;
        let staging = tempfile::tempdir_in(base).map_err(|error| error.to_string())?;
        let copy = staging.path().join("pack");
        fs::create_dir(&copy).map_err(|error| error.to_string())?;
        for (index, sticker) in pack.stickers.iter().enumerate() {
            let bytes = read_bounded(sticker, NATIVE_STICKER_BYTES)?;
            fs::write(copy.join(format!("{index:03}.webp")), bytes)
                .map_err(|error| error.to_string())?;
        }
        let provenance = serde_json::to_vec(&opened.source).map_err(|error| error.to_string())?;
        fs::write(copy.join(PACK_SOURCE), provenance).map_err(|error| error.to_string())?;
        let _publication = w.local.sticker_session.0.lock().unwrap();
        let root = ensure_directory(&dirs.state, &["stickers", "packs"])?;
        publish_pack(copy, &root, name)
    })();
    match result {
        Ok(name) => {
            refresh(w);
            w.ui.emit(Event::Info(
                gettext(w.locale, "Added sticker pack \"{name}\"").replace("{name}", &name),
            ));
        }
        Err(error) => import_error(w.ui, w.locale, &error),
    }
    Ok(())
}

pub(in crate::backend::baileys) fn bridge_command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
    request: impl FnOnce(Pending) -> Request,
) -> crate::archive::Result<Option<Command>> {
    if matches!(cmd, Command::SaveSticker { .. } | Command::ForgetSticker { .. }) {
        if let Some((params, change)) = favorites::take(w, &cmd)? {
            bridge.ask("stickerFavorite", params, request(Pending {
                owner: w.me.clone(),
                account: Arc::clone(&w.local.sticker_session.0),
                kind: PendingKind::Favorite(change),
            }));
        }
        return Ok(None);
    }
    let Some(dirs) = w.dirs.as_ref() else {
        return Ok(Some(cmd));
    };
    let (method, params, kind) = match cmd {
        Command::ViewStickerPack { chat, message } => {
            let Some(source) = source(&w.archive, &chat, &message)? else {
                view_error(w.ui, w.locale, UNAVAILABLE);
                return Ok(None);
            };
            if let Some(pack) = cached(dirs, &source) {
                show(w, source, pack);
                return Ok(None);
            }
            let result = stage(dirs, "view-pack-").and_then(|staging| {
                let path = staging.path().to_str().ok_or(UNSAFE_PATH)?;
                let params = json!({
                    "chat": chat, "id": message,
                    "bounded": { "dir": path, "maxBytes": PACK_BYTES, "stickerPack": true }
                });
                Ok((params, staging))
            });
            match result {
                Ok((params, staging)) => (
                    "download",
                    params,
                    PendingKind::View {
                        serial: w.local.sticker_session.1.serial,
                        source,
                        staging,
                    },
                ),
                Err(error) => {
                    view_error(w.ui, w.locale, &error);
                    return Ok(None);
                }
            }
        }
        Command::SendStickerPack { chat, dir } => {
            if !matches!(ChatKind::from_id(&chat), ChatKind::Direct | ChatKind::Group) {
                send_error(w, "This chat cannot receive sticker packs");
                return Ok(None);
            }
            let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
            let (staging, name, emojis) = match prepare_native(&w.archive, dirs, &dir) {
                Ok(prepared) => prepared,
                Err(error) => {
                    send_error(w, &error);
                    return Ok(None);
                }
            };
            let Some(path) = staging.path().to_str() else {
                send_error(w, UNSAFE_PATH);
                return Ok(None);
            };
            let id = message_id();
            let params = json!({
                "chat": chat, "id": id, "fresh": fresh,
                "stickerPack": { "dir": path, "name": name, "emojis": emojis }
            });
            let fallback = json!({
                "chat": chat, "id": id, "kind": "stickerPack", "text": "",
                "ts": now(), "fromMe": true, "sender": w.me,
                "media": { "stickerPack": { "name": name, "publisher": "", "count": emojis.len() } }
            });
            ("sendFile", params, PendingKind::Send { fallback, _staging: staging })
        }
        other => return Ok(Some(other)),
    };
    bridge.ask(
        method,
        params,
        request(Pending {
            owner: w.me.clone(),
            account: Arc::clone(&w.local.sticker_session.0),
            kind,
        }),
    );
    Ok(None)
}

pub(in crate::backend::baileys) fn response(
    w: &mut Worker<'_>,
    pending: Pending,
    value: &Value,
) -> crate::archive::Result<()> {
    if pending.owner != w.me || *pending.account.lock().unwrap() {
        return Ok(());
    }
    let ok = value.get("ok");
    match pending.kind {
        PendingKind::Favorite(change) => {
            let confirmed = ok.is_some_and(Value::is_null) && value.get("error").is_none();
            favorites::complete(w, change, confirmed);
        }
        PendingKind::Send { mut fallback, _staging } => {
            if let Some(timestamp) = ok.and_then(|ok| ok["ts"].as_i64()).filter(|ts| *ts > 0) {
                fallback["ts"] = json!(timestamp);
            }
            w.finish_send(fallback, ok.is_some())?;
        }
        PendingKind::View {
            serial,
            source: requested,
            staging,
        } => {
            if w.local.sticker_session.1.serial != serial {
                return Ok(());
            }
            if source(&w.archive, &requested.chat, &requested.message)?.as_ref() != Some(&requested)
            {
                view_error(w.ui, w.locale, UNAVAILABLE);
                return Ok(());
            }
            let result = w
                .dirs
                .as_ref()
                .zip(ok)
                .ok_or("WhatsApp did not return the sticker pack")
                .and_then(|(dirs, ok)| {
                    install_view(dirs, &requested, staging.path(), ok)
                        .map_err(|_| "The sticker pack could not be read")
                });
            match result {
                Ok(pack) => show(w, requested, pack),
                Err(error) => view_error(w.ui, w.locale, error),
            }
        }
    }
    Ok(())
}

fn source(archive: &Archive, chat: &str, message: &str) -> crate::archive::Result<Option<Source>> {
    if !visible_chat(archive, chat)? {
        return Ok(None);
    }
    let Some(row) = archive.message(chat, message)? else {
        return Ok(None);
    };
    let Content::StickerPack {
        name,
        publisher,
        count,
        ..
    } = row.content
    else {
        return Ok(None);
    };
    if count as usize > PACK_LIMIT {
        return Ok(None);
    }
    Ok(Some(Source {
        owner: archive.meta(ACCOUNT_KEY)?,
        chat: chat.into(),
        message: message.into(),
        name,
        publisher,
        count,
    }))
}

fn view_key(source: &Source) -> String {
    sticker_store::content_hash(
        &serde_json::to_vec(&(&source.owner, &source.chat, &source.message)).unwrap_or_default(),
    )
}

fn cached(dirs: &AccountDirs, source: &Source) -> Option<StickerPack> {
    let dir = dirs
        .sticker_cache_dir()
        .join("shared")
        .join(view_key(source));
    plain_below(&dirs.cache, &dir).filter(|meta| meta.is_dir())?;
    let stickers = checked_files(&dir, PACK_BYTES, NATIVE_STICKER_BYTES, PACK_LIMIT).ok()?;
    if source.count != 0 && stickers.len() != source.count as usize {
        return None;
    }
    if !stickers.iter().all(|path| {
        let mut header = [0; 12];
        fs::File::open(path)
            .and_then(|mut file| file.read_exact(&mut header))
            .is_ok()
            && header.starts_with(b"RIFF")
            && &header[8..] == b"WEBP"
    }) {
        return None;
    }
    Some(StickerPack {
        name: source.name.clone(),
        dir,
        stickers,
        local: false,
    })
}

fn show(w: &mut Worker<'_>, source: Source, pack: StickerPack) {
    let publisher = source.publisher.clone();
    w.local.sticker_session.1.opened = Some(Opened {
        source,
        dir: pack.dir.clone(),
    });
    w.ui.emit(Event::StickerPackPreview(Ok((pack, publisher))));
}

fn view_error(ui: &Ui, locale: Locale, error: &str) {
    let error = match error {
        UNAVAILABLE => gettext(locale, "This sticker pack is no longer available").into_owned(),
        "Connect to WhatsApp to open this sticker pack" => {
            gettext(locale, "Connect to WhatsApp to open this sticker pack").into_owned()
        }
        _ => gettext(locale, "Could not download the sticker pack: {error}")
            .replace("{error}", error),
    };
    ui.emit(Event::StickerPackPreview(Err(error)));
}

fn send_error(w: &Worker<'_>, error: &str) {
    w.ui.emit(Event::Error(
        gettext(w.locale, "Could not send the sticker pack: {error}").replace("{error}", error),
    ));
}

fn stage(dirs: &AccountDirs, prefix: &str) -> Result<tempfile::TempDir, String> {
    let root = ensure_directory(&dirs.cache, &["stickers"])?;
    tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(root)
        .map_err(|error| error.to_string())
}

fn prepare_native(
    archive: &Archive,
    dirs: &AccountDirs,
    dir: &Path,
) -> Result<(tempfile::TempDir, String, Vec<Vec<String>>), String> {
    use image::ImageEncoder;

    let saved = dirs.saved_sticker_dir();
    if !plain_below(&dirs.state, dir).is_some_and(|meta| meta.is_dir())
        || !account_pack(&saved, dir)
    {
        return Err(UNSAFE_PATH.into());
    }
    check_share_source(archive, dir)?;
    let mut stickers = checked_files(dir, PACK_BYTES, NATIVE_STICKER_BYTES, PACK_LIMIT)?;
    let manifest = dir.join("pack.json");
    let manifest = if manifest.exists() {
        serde_json::from_slice::<Value>(&read_bounded(&manifest, 256 * 1024)?)
            .map_err(|error| error.to_string())?
    } else {
        Value::Null
    };
    if let Some(order) = manifest["stickers"].as_array() {
        stickers.sort_by_key(|path| {
            order
                .iter()
                .position(|name| name.as_str() == path.file_name().and_then(|name| name.to_str()))
                .unwrap_or(usize::MAX)
        });
    }
    let name = manifest["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .or_else(|| dir.file_name().and_then(|name| name.to_str()))
        .ok_or(UNSAFE_PATH)?;
    if name.encode_utf16().count() > 128 {
        return Err("The sticker pack name is too long".into());
    }
    let staging = stage(dirs, "send-pack-")?;
    let mut emojis = Vec::with_capacity(stickers.len());
    let mut artwork = HashSet::new();
    for (index, sticker) in stickers.iter().enumerate() {
        let bytes = read_bounded(sticker, NATIVE_STICKER_BYTES)?;
        let (width, height) = dimensions(&bytes)?;
        if bytes.get(..4) != Some(b"RIFF")
            || bytes.get(8..12) != Some(b"WEBP")
            || width > 512
            || height > 512
        {
            return Err(
                "Sticker packs require WebP stickers no larger than 512 pixels per side".into(),
            );
        }
        if index == 0 {
            const TRAY_SIDE: u32 = 252;
            let image = image::load_from_memory(&bytes)
                .map_err(|error| error.to_string())?
                .resize(TRAY_SIDE, TRAY_SIDE, image::imageops::FilterType::Lanczos3)
                .to_rgba8();
            let mut tray = image::RgbaImage::new(TRAY_SIDE, TRAY_SIDE);
            image::imageops::overlay(
                &mut tray,
                &image,
                i64::from((TRAY_SIDE - image.width()) / 2),
                i64::from((TRAY_SIDE - image.height()) / 2),
            );
            let file = fs::File::create(staging.path().join("cover.png"))
                .map_err(|error| error.to_string())?;
            image::codecs::png::PngEncoder::new(file)
                .write_image(&tray, TRAY_SIDE, TRAY_SIDE, image::ExtendedColorType::Rgba8)
                .map_err(|error| error.to_string())?;
        }
        let tags = crate::sticker_meta::emojis(&bytes).into_iter()
            .flat_map(|tag| crate::sticker_meta::clean_emojis(&tag))
            .collect::<Vec<_>>();
        if tags.iter().any(|tag| tag.encode_utf16().count() > 64) {
            return Err("A sticker's emoji metadata is too long".into());
        }
        emojis.push(tags);
        let public = share_media::image_only(&bytes)?;
        if !artwork.insert(sticker_store::content_hash(&public)) {
            return Err("This sticker pack contains duplicate images".into());
        }
        fs::write(staging.path().join(format!("{index:03}.webp")), public)
            .map_err(|error| error.to_string())?;
    }
    if emojis.iter().map(Vec::len).sum::<usize>() > 180 {
        return Err("The sticker pack has too many emojis".into());
    }
    Ok((staging, name.to_owned(), emojis))
}

fn check_share_source(archive: &Archive, dir: &Path) -> Result<(), String> {
    let path = dir.join(PACK_SOURCE);
    match plain_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if meta.is_file() => {}
        _ => return Err(UNSAFE_PATH.into()),
    }
    let original: Source = serde_json::from_slice(&read_bounded(&path, 32 * 1024)?)
        .map_err(|_| UNSAFE_PATH.to_owned())?;
    if source(archive, &original.chat, &original.message)
        .map_err(|error| error.to_string())?.as_ref() != Some(&original)
    {
        return Err("The original sticker pack is no longer available to share".into());
    }
    Ok(())
}

pub(super) fn checked_files(
    dir: &Path,
    maximum: u64,
    per_file: u64,
    max_files: usize,
) -> Result<Vec<PathBuf>, String> {
    if !plain_metadata(dir).is_ok_and(|meta| meta.is_dir()) {
        return Err(UNSAFE_PATH.into());
    }
    let entries = fs::read_dir(dir).map_err(|error| error.to_string())?;
    let mut files = Vec::new();
    let mut bytes = 0;
    for (index, entry) in entries.enumerate() {
        if index >= ARCHIVE_ENTRIES {
            return Err(TOO_LARGE.into());
        }
        let path = entry.map_err(|error| error.to_string())?.path();
        if !path.extension().is_some_and(|ext| ext == "webp") {
            continue;
        }
        let meta = plain_metadata(&path).map_err(|error| error.to_string())?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(UNSAFE_PATH.into());
        }
        bytes += meta.len().min(maximum + 1);
        if meta.len() > per_file || bytes > maximum || files.len() == max_files {
            return Err(TOO_LARGE.into());
        }
        files.push(path);
    }
    if files.is_empty() {
        return Err("This pack has no stickers".into());
    }
    files.sort();
    Ok(files)
}

fn install_view(
    dirs: &AccountDirs,
    source: &Source,
    staging: &Path,
    ok: &Value,
) -> Result<StickerPack, String> {
    let path = PathBuf::from(ok["path"].as_str().ok_or(UNSAFE_PATH)?);
    if path.parent() != Some(staging) || path.extension().is_none_or(|extension| extension != "zip")
    {
        return Err(UNSAFE_PATH.into());
    }
    let value = &ok["stickerPack"];
    let mut list = Vec::new();
    let mut names = HashSet::new();
    let mut tag_count = 0;
    for item in value["stickers"].as_array().ok_or(UNSAFE_PATH)? {
        let name = item["fileName"]
            .as_str()
            .filter(|name| name.len() <= 512)
            .ok_or(UNSAFE_PATH)?;
        let tags = item["emojis"].as_array().ok_or(UNSAFE_PATH)?;
        tag_count += tags.len();
        if list.len() >= PACK_LIMIT || tag_count > 180 || !names.insert(name) {
            return Err(TOO_LARGE.into());
        }
        let emojis = tags
            .iter()
            .map(|tag| {
                tag.as_str()
                    .filter(|tag| tag.encode_utf16().count() <= 64)
                    .map(str::to_owned)
                    .ok_or(UNSAFE_PATH)
            })
            .collect::<Result<Vec<_>, _>>()?;
        list.push((name.to_owned(), emojis));
    }
    if list.is_empty() || (source.count != 0 && source.count as usize != list.len()) {
        return Err(UNAVAILABLE.into());
    }
    let tray = value["tray"].as_str();
    let archive = read_bounded(&path, PACK_BYTES)?;
    validate_native_archive(&archive, &names, tray)?;
    let output = staging.join("images");
    sticker_import::extract_whatsapp_pack(&archive, &list, tray, &source.name, &output)?;
    let files = checked_files(&output, PACK_BYTES, NATIVE_STICKER_BYTES, PACK_LIMIT)?;
    if files.len() != list.len() {
        return Err(UNAVAILABLE.into());
    }
    for file in files {
        sticker_bytes(&file)?;
    }
    let root = ensure_directory(&dirs.cache, &["stickers", "shared"])?;
    let target = root.join(view_key(source));
    if let Some(pack) = cached(dirs, source) {
        return Ok(pack);
    }
    fs::rename(&output, &target).map_err(|error| error.to_string())?;
    cached(dirs, source).ok_or_else(|| UNAVAILABLE.into())
}

fn validate_native_archive(
    bytes: &[u8],
    names: &HashSet<&str>,
    tray: Option<&str>,
) -> Result<(), String> {
    let mut zip =
        zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|error| error.to_string())?;
    if zip.len() > ARCHIVE_ENTRIES {
        return Err(TOO_LARGE.into());
    }
    let mut seen = HashSet::new();
    let mut total = 0;
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|error| error.to_string())?;
        let name = entry
            .name()
            .map_err(|error| error.to_string())?
            .into_owned();
        if entry.enclosed_name().is_none() || entry.size() > NATIVE_STICKER_BYTES {
            return Err(UNSAFE_PATH.into());
        }
        if Some(name.as_str()) != tray && name.to_ascii_lowercase().ends_with(".webp") {
            if !names.contains(name.as_str()) || !seen.insert(name) {
                return Err(UNAVAILABLE.into());
            }
        }
        let length = io::copy(&mut entry.take(NATIVE_STICKER_BYTES + 1), &mut io::sink())
            .map_err(|error| error.to_string())?;
        total += length;
        if length > NATIVE_STICKER_BYTES || total > PACK_BYTES {
            return Err(TOO_LARGE.into());
        }
    }
    if seen.len() != names.len() {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "10000001@s.whatsapp.net";

    fn sticker() -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::webp::WebPEncoder::new_lossless(&mut bytes)
            .encode(&[250, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn an_opened_pack_can_be_copied_offline_but_a_locked_source_cannot() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path()).as_account();
        dirs.ensure().unwrap();
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        worker.dirs = Some(dirs.clone());
        persist(&worker.archive, &json!({
            "event": "messages", "origin": "history",
            "messages": [{
                "chat": CHAT, "id": "fixture", "ts": 5, "kind": "stickerPack", "text": "",
                "fromMe": false, "media": { "stickerPack": { "name": "Fixture", "publisher": "Sender", "count": 1 } }
            }],
        })).unwrap();
        let source = source(&worker.archive, CHAT, "fixture").unwrap().unwrap();
        assert_eq!(source.count, 1);
        let staging = stage(&dirs, "view-pack-").unwrap();
        let attachment = staging.path().join("fixture.zip");
        fs::write(&attachment, zip(&[("sticker.webp", &sticker())])).unwrap();
        let installed = install_view(
            &dirs,
            &source,
            staging.path(),
            &json!({
                "path": attachment,
                "stickerPack": { "stickers": [{ "fileName": "sticker.webp", "emojis": ["😺"] }] }
            }),
        )
        .unwrap();
        add(&worker, &dirs, &installed.dir, "Fixture").unwrap();
        assert!(matches!(received.try_recv().unwrap(), Event::Error(_)));
        assert!(
            view(&mut worker, CHAT.into(), "fixture".into())
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::StickerPackPreview(Ok((pack, publisher))) if pack.dir == installed.dir && publisher == "Sender"
        ));
        add(&worker, &dirs, &installed.dir, "Fixture").unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Stickers { packs, .. } if packs.len() == 1 && packs[0].stickers.len() == 1
        ));
        assert!(matches!(received.try_recv().unwrap(), Event::Info(_)));
        worker.archive.set_locked(CHAT, true).unwrap();
        add(&worker, &dirs, &installed.dir, "Fixture").unwrap();
        assert!(matches!(received.try_recv().unwrap(), Event::Error(_)));
        assert!(
            view(&mut worker, CHAT.into(), "fixture".into())
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::StickerPackPreview(Err(_))
        ));
    }

    #[test]
    fn native_archives_reject_undeclared_members_and_over_limit_files() {
        let names = HashSet::from(["sticker.webp"]);
        let webp = sticker();
        assert!(validate_native_archive(&zip(&[("sticker.webp", &webp)]), &names, None).is_ok());
        assert!(
            validate_native_archive(
                &zip(&[("sticker.webp", &webp), ("extra.webp", &webp)]),
                &names,
                None,
            )
            .is_err()
        );
        let oversized = vec![0; NATIVE_STICKER_BYTES as usize + 1];
        assert!(
            validate_native_archive(&zip(&[("sticker.webp", &oversized)]), &names, None).is_err()
        );
    }

    #[test]
    fn outgoing_pack_prepares_a_png_cover_and_only_reads_account_pack_files() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path()).as_account();
        dirs.ensure().unwrap();
        let root = ensure_directory(&dirs.state, &["stickers", "packs"]).unwrap();
        let pack = sticker_store::create_local_pack(&root, "Fixture", now()).unwrap();
        fs::write(pack.join("sticker.webp"), sticker()).unwrap();
        let archive = Archive::in_memory().unwrap();
        let (stage, name, emojis) = prepare_native(&archive, &dirs, &pack).unwrap();
        assert_eq!(name, "Fixture");
        assert_eq!(emojis.len(), 1);
        assert!(
            fs::read(stage.path().join("cover.png"))
                .unwrap()
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );
        assert!(stage.path().join("000.webp").is_file());
        assert!(prepare_native(&archive, &dirs, stage.path()).is_err());
    }

    const ACCOUNT: &str = "15550000000@s.whatsapp.net";
    const OTHER_ACCOUNT: &str = "15550000001@s.whatsapp.net";
    const FAVORITE_HASH: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

    fn info(received: &std::sync::mpsc::Receiver<Event>) -> String {
        match received.try_recv().unwrap() {
            Event::Info(text) => text,
            _ => panic!("expected an informational notice"),
        }
    }

    fn with_favorite_worker(
        test: impl FnOnce(&mut Worker<'_>, &std::sync::mpsc::Receiver<Event>, PathBuf),
    ) {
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
        let path = std::env::temp_dir().join("dak-pack-favorite-fixture.webp");
        persist(&w.archive, &json!({
            "event": "messages", "origin": "history",
            "messages": [{
                "chat": CHAT, "id": "favorite-source", "ts": 10, "kind": "sticker", "text": "",
                "fromMe": false, "media": { "mime": "image/webp", "size": 10 }
            }],
        })).unwrap();
        w.archive
            .set_media_path(CHAT, "favorite-source", &path)
            .unwrap();
        test(&mut w, &received, path);
    }

    fn favorite_change(
        w: &mut Worker<'_>,
        path: &Path,
        favorite: bool,
    ) -> favorites::Change {
        let cmd = favorites::changed(w, path.to_path_buf(), FAVORITE_HASH.to_owned(), favorite)
            .unwrap();
        let (_, change) = favorites::take(w, &cmd).unwrap().unwrap();
        change
    }

    fn favorite_pending(w: &Worker<'_>, change: favorites::Change) -> Pending {
        Pending {
            owner: w.me.clone(),
            account: Arc::clone(&w.local.sticker_session.0),
            kind: PendingKind::Favorite(change),
        }
    }

    #[test]
    fn favorite_responses_only_confirm_a_null_ok_without_an_error() {
        with_favorite_worker(|w, received, path| {
            let change = favorite_change(w, &path, true);
            let pending = favorite_pending(w, change);
            response(w, pending, &json!({"ok": null})).unwrap();
            assert!(info(received).contains("Favorite change sent to WhatsApp"));

            let change = favorite_change(w, &path, true);
            let pending = favorite_pending(w, change);
            response(
                w,
                pending,
                &json!({"ok": null, "error": "refused"}),
            )
            .unwrap();
            assert!(info(received).contains("WhatsApp did not confirm the change"));

            let change = favorite_change(w, &path, false);
            let pending = favorite_pending(w, change);
            response(w, pending, &json!({"error": "offline"})).unwrap();
            assert!(info(received).contains("Favorite removed here; WhatsApp did not confirm"));

            let change = favorite_change(w, &path, false);
            let pending = favorite_pending(w, change);
            response(w, pending, &json!({})).unwrap();
            assert!(info(received).contains("WhatsApp did not confirm the change"));
        });
    }

    #[test]
    fn stale_out_of_order_and_foreign_favorite_responses_stay_quiet() {
        with_favorite_worker(|w, received, path| {
            let first = favorite_change(w, &path, true);
            let second = favorite_change(w, &path, false);
            let pending = favorite_pending(w, second);
            response(w, pending, &json!({"ok": null})).unwrap();
            assert!(info(received).contains("Favorite removal sent"));
            let pending = favorite_pending(w, first);
            response(w, pending, &json!({"error": "late"})).unwrap();
            assert!(received.try_recv().is_err());

            let foreign = favorite_change(w, &path, true);
            let mut pending = favorite_pending(w, foreign);
            pending.owner = Some(OTHER_ACCOUNT.to_owned());
            response(w, pending, &json!({"ok": null})).unwrap();
            assert!(received.try_recv().is_err());

            let change = favorite_change(w, &path, true);
            let pending = favorite_pending(w, change);
            w.local.sticker_session.reset();
            response(w, pending, &json!({"ok": null})).unwrap();
            assert!(received.try_recv().is_err());
        });
    }

    #[test]
    fn a_missing_pack_source_reports_unavailable_and_foreign_responses_are_ignored() {
        with_favorite_worker(|w, received, _path| {
            persist(&w.archive, &json!({
                "event": "messages", "origin": "history",
                "messages": [{
                    "chat": CHAT, "id": "pack-source", "ts": 5, "kind": "stickerPack", "text": "",
                    "fromMe": false,
                    "media": { "stickerPack": { "name": "Fixture", "publisher": "Sender", "count": 1 } }
                }],
            })).unwrap();
            let source = source(&w.archive, CHAT, "pack-source").unwrap().unwrap();
            let foreign = Pending {
                owner: Some(OTHER_ACCOUNT.to_owned()),
                account: Arc::clone(&w.local.sticker_session.0),
                kind: PendingKind::View {
                    serial: w.local.sticker_session.1.serial,
                    source: source.clone(),
                    staging: tempfile::tempdir().unwrap(),
                },
            };
            response(w, foreign, &json!({"ok": {"path": "x", "stickerPack": {}}})).unwrap();
            assert!(received.try_recv().is_err());

            w.archive.delete_message(CHAT, "pack-source").unwrap();
            let missing = Pending {
                owner: Some(ACCOUNT.to_owned()),
                account: Arc::clone(&w.local.sticker_session.0),
                kind: PendingKind::View {
                    serial: w.local.sticker_session.1.serial,
                    source,
                    staging: tempfile::tempdir().unwrap(),
                },
            };
            response(w, missing, &json!({"ok": {"path": "x", "stickerPack": {}}})).unwrap();
            assert!(matches!(
                received.try_recv().unwrap(),
                Event::StickerPackPreview(Err(error)) if error.contains("no longer available")
            ));
        });
    }
}
