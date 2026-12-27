use super::*;

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::ImageEncoder;
use tempfile::TempDir;

use crate::archive::Result;
use crate::backend::worker::{gif_path, giphy_media_uri, safe_giphy_id, valid_gif_cache};
use crate::model::{ATTACHMENT_DOWNLOAD_LIMIT, Content, Gif, Message};

pub(super) enum Pending {
    Send {
        message: Value,
        account: Option<String>,
        draft: Option<(Option<ReplyTarget>, Unsent)>,
        // Baileys reads a generated file asynchronously, up to the reply.
        _staging: Option<TempDir>,
    },
    Download {
        chat: String,
        id: String,
        account: String,
        limit: Option<u64>,
        staging: TempDir,
    },
}

#[derive(Default)]
pub(super) struct Cleanup(BTreeSet<PathBuf>);

pub(super) fn before_event(w: &Worker<'_>, value: &Value) -> Result<Cleanup> {
    let mut cleanup = Cleanup::default();
    let Some(root) = cache_path(w).and_then(|path| cache_root(&path, false).ok()) else {
        return Ok(cleanup);
    };
    let mut add_message = |chat: &str, id: &str| -> Result<()> {
        if let Some(path) = w
            .archive
            .message(chat, id)?
            .and_then(|row| row.content.media()?.path.clone())
            .filter(|path| owned_cache_file(&root, path).is_some())
        {
            cleanup.0.insert(path);
        }
        Ok(())
    };
    match value["event"].as_str() {
        Some("delete" | "mark")
            if value["event"] == "delete" || value["gone"].as_bool() == Some(true) =>
        {
            if let (Some(chat), Some(id)) = (value["chat"].as_str(), value["id"].as_str()) {
                add_message(chat, id)?;
            }
        }
        Some("chatCleared" | "chatGone") => {
            if let Some(chat) = value["chat"].as_str() {
                cleanup.0.extend(
                    w.archive
                        .media_paths()?
                        .into_iter()
                        .filter(|(owner, _, path)| {
                            owner == chat && owned_cache_file(&root, path).is_some()
                        })
                        .map(|(_, _, path)| path),
                );
            }
        }
        Some("messages") => {
            for row in value["messages"].as_array().into_iter().flatten() {
                if matches!(row["kind"].as_str(), Some("deleted" | "viewOnce"))
                    && let (Some(chat), Some(id)) = (row["chat"].as_str(), row["id"].as_str())
                {
                    add_message(chat, id)?;
                }
            }
        }
        Some("forwarded") => {
            for row in value["viewOnce"].as_array().into_iter().flatten() {
                if let (Some(chat), Some(id)) = (row["chat"].as_str(), row["id"].as_str()) {
                    add_message(chat, id)?;
                }
            }
        }
        _ => {}
    }
    Ok(cleanup)
}

pub(super) fn after_commit(w: &Worker<'_>, cleanup: Cleanup) {
    if cleanup.0.is_empty() {
        return;
    }
    let Some(root) = cache_path(w).and_then(|path| cache_root(&path, false).ok()) else {
        return;
    };
    for path in cleanup.0 {
        // Check after commit: forwards, aliases and surviving messages may
        // still use this exact file. Do not delete when that check fails.
        if owned_cache_file(&root, &path).is_some()
            && matches!(w.archive.file_in_use(&path), Ok(false))
            && fs::remove_file(&path).is_ok()
            && let Some(dir) = path.parent()
        {
            let _ = fs::remove_dir(dir);
        }
    }
}

pub(super) fn reset(w: &Worker<'_>) {
    if let Some(path) = cache_path(w).and_then(|path| cache_root(&path, false).ok()) {
        let _ = fs::remove_dir_all(path);
    }
}

pub(super) fn preserve_replayed_path(message: &mut Message, previous: Option<&Message>) {
    let Some(previous) = previous else { return };
    if message.chat != previous.chat
        || message.id != previous.id
        || message.from_me != previous.from_me
        || (!message.sender.is_empty()
            && !previous.sender.is_empty()
            && message.sender != previous.sender)
        || std::mem::discriminant(&message.content) != std::mem::discriminant(&previous.content)
    {
        return;
    }
    if let (Some(media), Some(old)) = (message.content.media_at_mut(None), previous.content.media())
        && media.path.is_none()
        && (media.mime == old.mime || media.mime.is_empty() || old.mime.is_empty())
        && (media.size == old.size || media.size == 0 || old.size == 0)
    {
        media.path.clone_from(&old.path);
    }
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> Result<Option<Command>> {
    match cmd {
        Command::SendFiles {
            chat,
            paths,
            documents,
            view_once,
            caption,
            mentions,
            quoting,
        } => {
            let quote = resolve_quote(w, &chat, quoting.as_ref())?;
            let mut reason = if view_once
                && (documents
                    || paths.len() != 1
                    || !crate::app::Pending::is_view_once_photo_file(&paths[0]))
            {
                Some(Refusal::UnsupportedViewOnce)
            } else {
                unsupported_options(
                    &chat,
                    caption.as_deref(),
                    &mentions,
                    view_once,
                    &quoting,
                    &quote,
                )
            };
            if reason.is_none() {
                let items = paths
                    .iter()
                    .map(|path| prepare_attachment(w, path, documents))
                    .collect::<Option<Vec<_>>>();
                if let Some(items) = items.filter(|items| {
                    !items.is_empty()
                        && (mentions.is_empty()
                            || items.first().is_some_and(|(file, _)| {
                                matches!(file.kind, "image" | "video" | "gif")
                            }))
                }) {
                    let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
                    let mut first = Some(SendOptions {
                        caption: caption.as_deref(),
                        mentions: &mentions,
                        draft: (view_once || quoting.is_some() || !mentions.is_empty()).then(
                            || {
                                (
                                    quoting.clone(),
                                    Unsent::Files {
                                        paths: vec![paths[0].clone()],
                                        documents,
                                        view_once,
                                        caption: caption.clone(),
                                    },
                                )
                            },
                        ),
                        quote,
                        view_once,
                    });
                    for (file, staging) in items {
                        send(
                            w,
                            bridge,
                            &chat,
                            file,
                            first.take().unwrap_or_default(),
                            fresh,
                            staging,
                        );
                    }
                } else {
                    reason = Some(Refusal::Unavailable);
                }
            }
            if let Some(reason) = reason {
                refuse(
                    w,
                    chat,
                    quoting,
                    Unsent::Files {
                        paths,
                        documents,
                        view_once,
                        caption,
                    },
                    reason,
                );
            }
        }
        Command::SendImage {
            chat,
            width,
            height,
            rgba,
            view_once,
            caption,
            mentions,
            quoting,
        } => {
            let unsent = |rgba, caption| Unsent::Image {
                width,
                height,
                rgba,
                view_once,
                caption,
            };
            let quote = resolve_quote(w, &chat, quoting.as_ref())?;
            if let Some(reason) = unsupported_options(
                &chat,
                caption.as_deref(),
                &mentions,
                view_once,
                &quoting,
                &quote,
            ) {
                refuse(w, chat, quoting, unsent(rgba, caption), reason);
            } else if let Some((staging, file)) =
                cache_path(w).and_then(|root| stage_image(&root, width, height, &rgba).ok())
            {
                let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
                let draft = (view_once || quoting.is_some() || !mentions.is_empty())
                    .then(|| (quoting, unsent(rgba, caption.clone())));
                send(
                    w,
                    bridge,
                    &chat,
                    file,
                    SendOptions {
                        caption: caption.as_deref(),
                        mentions: &mentions,
                        draft,
                        quote,
                        view_once,
                    },
                    fresh,
                    Some(staging),
                );
            } else {
                refuse(
                    w,
                    chat,
                    quoting,
                    unsent(rgba, caption),
                    Refusal::Unavailable,
                );
            }
        }
        Command::SendVoice {
            chat,
            samples,
            quoting,
        } => {
            let quote = resolve_quote(w, &chat, quoting.as_ref())?;
            if quoting.is_some() && quote.is_none() {
                refuse(
                    w,
                    chat,
                    quoting,
                    Unsent::Voice(samples),
                    Refusal::QuoteUnavailable,
                );
            } else if let Some((staging, file)) =
                cache_path(w).and_then(|root| stage_voice(&root, &samples).ok())
            {
                let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
                send(
                    w,
                    bridge,
                    &chat,
                    file,
                    SendOptions {
                        draft: quoting.is_some().then(|| (quoting, Unsent::Voice(samples))),
                        quote,
                        ..Default::default()
                    },
                    fresh,
                    Some(staging),
                );
            } else {
                refuse(
                    w,
                    chat,
                    quoting,
                    Unsent::Voice(samples),
                    Refusal::Unavailable,
                );
            }
        }
        Command::SendSticker {
            chat,
            path,
            quoting,
        } => {
            let quote = resolve_quote(w, &chat, quoting.as_ref())?;
            if quoting.is_some() && quote.is_none() {
                refuse(w, chat, quoting, Unsent::Sticker, Refusal::QuoteUnavailable);
            } else if let Some(file) = local_file(&path).filter(|file| file.kind == "sticker") {
                let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
                send(
                    w,
                    bridge,
                    &chat,
                    file,
                    SendOptions {
                        draft: quoting.is_some().then(|| (quoting, Unsent::Sticker)),
                        quote,
                        ..Default::default()
                    },
                    fresh,
                    None,
                );
            } else {
                refuse(w, chat, quoting, Unsent::Sticker, Refusal::Unavailable);
            }
        }
        Command::SendGif { chat, gif, quoting } => {
            let quote = resolve_quote(w, &chat, quoting.as_ref())?;
            if quoting.is_some() && quote.is_none() {
                refuse(w, chat, quoting, Unsent::Gif, Refusal::QuoteUnavailable);
            } else if let Some(file) = w
                .dirs
                .as_ref()
                .and_then(|dirs| cached_picker_gif(dirs, &gif))
            {
                let fresh = w.archive.messages(&chat, None, 1)?.is_empty();
                send(
                    w,
                    bridge,
                    &chat,
                    file,
                    SendOptions {
                        quote,
                        draft: Some((quoting, Unsent::Gif)),
                        ..Default::default()
                    },
                    fresh,
                    None,
                );
            } else {
                refuse(w, chat, quoting, Unsent::Gif, Refusal::Unavailable);
            }
        }
        Command::Download {
            chat,
            message,
            card,
            manual,
        } => {
            download(w, bridge, chat, message, card, manual)?;
        }
        Command::AttachmentMissing {
            chat,
            message,
            card: None,
            path,
        } => {
            if w.archive
                .message(&chat, &message)?
                .and_then(|row| row.content.media()?.path.clone())
                .as_ref()
                == Some(&path)
                && let Some(row) = w.archive.clear_media_path(&chat, &message)?
            {
                w.ui.emit(Event::MessageUpdated(Box::new(row)));
            }
        }
        cmd => return Ok(Some(cmd)),
    }
    Ok(None)
}

fn resolve_quote(w: &Worker<'_>, chat: &str, quote: Option<&ReplyTarget>) -> Result<Option<Value>> {
    let Some(quote) = quote.filter(|quote| quote.source_chat(chat) == chat) else {
        return Ok(None);
    };
    Ok(w.archive
        .message(chat, &quote.id)?
        .filter(|row| !row.content.is_placeholder() && !matches!(row.content, Content::Revoked))
        .map(|row| json!({ "id": row.id, "sender": row.sender, "text": row.content.summary() })))
}

fn unsupported_options(
    chat: &str,
    caption: Option<&str>,
    mentions: &[String],
    view_once: bool,
    requested_quote: &Option<ReplyTarget>,
    quote: &Option<Value>,
) -> Option<Refusal> {
    if requested_quote.is_some() && quote.is_none() {
        return Some(Refusal::QuoteUnavailable);
    }
    let group = ChatKind::from_id(chat) == ChatKind::Group;
    // The wire has individual mentions only. Baileys also cannot encode
    // quote/mention context inside its view-once wrapper.
    ((group && caption.is_some_and(crate::mentions::has_everyone_token))
        || (!mentions.is_empty() && (!group || caption.is_none_or(str::is_empty)))
        || (view_once
            && (ChatKind::from_id(chat) == ChatKind::Broadcast
                || !mentions.is_empty()
                || quote.is_some())))
    .then_some(Refusal::Unavailable)
}

fn refuse(
    w: &Worker<'_>,
    chat: String,
    quoting: Option<ReplyTarget>,
    unsent: Unsent,
    reason: Refusal,
) {
    w.ui.emit(Event::SendRefused {
        chat,
        quoting,
        unsent,
        reason,
    });
}

struct File {
    path: PathBuf,
    kind: &'static str,
    mime: &'static str,
    size: u64,
    metadata: Value,
}

pub(super) fn picker_gif_path(dirs: &AccountDirs, id: &str) -> Option<PathBuf> {
    if !safe_giphy_id(id) || !plain_metadata(&dirs.cache).is_some_and(|meta| meta.is_dir()) {
        return None;
    }
    let gifs = dirs.cache.join("gifs");
    let root = gifs.join("baileys");
    if ![&gifs, &root]
        .into_iter()
        .all(|dir| plain_metadata(dir).is_some_and(|meta| meta.is_dir()))
    {
        return None;
    }
    Some(root.join(format!("send-{id}.mp4")))
}

fn cached_picker_gif(dirs: &AccountDirs, gif: &Gif) -> Option<File> {
    // Never fetch or interpret the command's URL as a path. A cached MP4
    // preview is interchangeable only if it came from this exact rendition.
    giphy_media_uri(&gif.mp4)?;
    let selected = picker_gif_path(dirs, &gif.id)?;
    let root = selected.parent()?;
    let preview = gif.animated_source.as_ref().and_then(|(url, ext)| {
        (url == &gif.mp4 && ext == "mp4").then(|| gif_path(root, &gif.id, "mp4"))
    });
    let path = std::iter::once(selected)
        .chain(preview)
        .find(|path| valid_gif_cache(path, "mp4"))?;
    let mut file = local_file(&path)?;
    file.kind = "gif";
    file.metadata = json!({ "width": gif.width, "height": gif.height });
    Some(file)
}

pub(super) fn picker_gif_is_ready(dirs: &AccountDirs, gif: &Gif) -> bool {
    cached_picker_gif(dirs, gif).is_some()
}

fn prepare_attachment(
    w: &Worker<'_>,
    path: &Path,
    documents: bool,
) -> Option<(File, Option<TempDir>)> {
    let file = local_file(path)?;
    // The bridge chooses the kind by extension, even when the reader asked
    // for documents. Refuse whenever that would disclose an inline preview.
    if documents {
        return (file.kind == "document").then_some((file, None));
    }
    let is_photo = matches!(file.kind, "image" | "sticker")
        || path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "bmp" | "tif" | "tiff"));
    if !is_photo {
        return Some((file, None));
    }

    // Match the old inline-photo path: send the original only for JPEG and
    // rebuild other formats from pixels so their metadata never goes out.
    // In particular, a WebP attachment must stay a photo rather than turning
    // into a sticker and silently losing its caption.
    let bytes = fs::read(&file.path).ok()?;
    let format = image::guess_format(&bytes).ok()?;
    let pixels = image::load_from_memory_with_format(&bytes, format).ok()?;
    let root = cache_path(w)?;
    if format == image::ImageFormat::Jpeg && file.mime == "image/jpeg" {
        let staging = staging(&root, "send-").ok()?;
        let path = staging.path().join("image.jpg");
        fs::File::create_new(&path).ok()?.write_all(&bytes).ok()?;
        let mut file = local_file(&path)?;
        file.metadata = json!({ "width": pixels.width(), "height": pixels.height() });
        return Some((file, Some(staging)));
    }
    let pixels = pixels.into_rgba8();
    let (staging, file) =
        stage_image(&root, pixels.width(), pixels.height(), pixels.as_raw()).ok()?;
    Some((file, Some(staging)))
}

fn local_file(path: &Path) -> Option<File> {
    let meta = plain_metadata(path)?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    // Send the selected basename (document name on the wire), while always
    // giving Node an absolute filesystem path, never a URL.
    let path = std::path::absolute(path).ok()?;
    path.to_str()?;
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    // Keep this classification in step with sendFile in bridge/src/wa.ts.
    let (kind, mime) = match extension.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "png" => ("image", "image/png"),
        "mp4" => ("video", "video/mp4"),
        "gif" => ("gif", "video/mp4"),
        "webp" => ("sticker", "image/webp"),
        "pdf" => ("document", "application/pdf"),
        "txt" => ("document", "text/plain"),
        "csv" => ("document", "text/csv"),
        "zip" => ("document", "application/zip"),
        "mp3" => ("document", "audio/mpeg"),
        "ogg" => ("document", "audio/ogg"),
        "docx" => (
            "document",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ),
        "xlsx" => (
            "document",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        "pptx" => (
            "document",
            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ),
        _ => ("document", "application/octet-stream"),
    };
    let metadata = if kind == "document" {
        json!({ "name": path.file_name()?.to_str()? })
    } else {
        json!({})
    };
    Some(File {
        path,
        kind,
        mime,
        size: meta.len(),
        metadata,
    })
}

fn stage_image(root: &Path, width: u32, height: u32, rgba: &[u8]) -> io::Result<(TempDir, File)> {
    if width == 0
        || height == 0
        || u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|pixels| pixels.checked_mul(4))
            != u64::try_from(rgba.len()).ok()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid RGBA dimensions",
        ));
    }
    let staging = staging(root, "send-")?;
    let path = staging.path().join("image.png");
    let output = fs::File::create_new(&path)?;
    image::codecs::png::PngEncoder::new(output)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(io::Error::other)?;
    let mut file = local_file(&path).ok_or_else(invalid_path)?;
    file.metadata = json!({ "width": width, "height": height });
    Ok((staging, file))
}

fn stage_voice(root: &Path, samples: &[f32]) -> io::Result<(TempDir, File)> {
    if samples.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty voice note",
        ));
    }
    let mut samples = samples.to_vec();
    crate::voice::normalize(&mut samples);
    let bytes = crate::voice::encode(&samples).map_err(io::Error::other)?;
    let staging = staging(root, "send-")?;
    let path = staging.path().join("voice.ogg");
    fs::File::create_new(&path)?.write_all(&bytes)?;
    let mut file = local_file(&path).ok_or_else(invalid_path)?;
    file.kind = "voice";
    file.mime = "audio/ogg; codecs=opus";
    let seconds = (samples.len() as f64 / f64::from(crate::voice::RATE))
        .round()
        .max(1.0) as u32;
    file.metadata = json!({
        "seconds": seconds, "waveform": STANDARD.encode(crate::voice::waveform(&samples)),
    });
    Ok((staging, file))
}

#[derive(Default)]
struct SendOptions<'a> {
    caption: Option<&'a str>,
    mentions: &'a [String],
    quote: Option<Value>,
    view_once: bool,
    draft: Option<(Option<ReplyTarget>, Unsent)>,
}

fn send(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    chat: &str,
    mut file: File,
    options: SendOptions<'_>,
    fresh: bool,
    staging: Option<TempDir>,
) {
    let id = message_id();
    let SendOptions {
        caption,
        mentions,
        quote,
        view_once,
        draft,
    } = options;
    file.metadata["mime"] = json!(file.mime);
    file.metadata["size"] = json!(file.size);
    let message = json!({
        "chat": chat, "id": id, "ts": now(), "fromMe": true, "sender": w.me,
        "text": if view_once { "" } else { caption.unwrap_or_default() },
        "kind": if view_once { "viewOnce" } else { file.kind },
        "media": (!view_once).then_some(file.metadata), "quote": quote,
        "mentions": mentions.iter().filter_map(|id| id.split_once('@').map(|(user, _)| json!({ "id": id, "user": user }))).collect::<Vec<_>>(),
    });
    let mut params = json!({
        "chat": chat, "id": id, "fresh": fresh, "voice": file.kind == "voice",
    });
    if let Some(caption) = caption {
        params["caption"] = json!(caption);
    }
    let picker_gif = file.kind == "gif"
        && file.mime == "video/mp4"
        && file.path.extension().is_some_and(|ext| ext == "mp4");
    if view_once || quote.is_some() || !mentions.is_empty() || picker_gif {
        // Withhold top-level `path`: legacy bridges fail before opening the
        // file rather than sending it without the requested options.
        let mut media = json!({ "path": file.path, "viewOnce": view_once, "mentions": mentions });
        if let Some(quote) = quote {
            media["quote"] = quote["id"].clone();
        }
        if picker_gif {
            media["gifPlayback"] = json!(true);
        }
        params["media"] = media;
    } else {
        params["path"] = json!(file.path);
    }
    bridge.ask(
        "sendFile",
        params,
        Request::Media(Box::new(Pending::Send {
            message,
            account: w.me.clone(),
            draft,
            _staging: staging,
        })),
    );
}

fn download(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    chat: String,
    id: String,
    card: Option<usize>,
    manual: bool,
) -> Result<()> {
    let limit = (!manual).then_some(ATTACHMENT_DOWNLOAD_LIMIT);
    let unavailable = || {
        gettext(
            w.locale,
            "This action is not available in this version of ZapFast.",
        )
        .into_owned()
    };
    let Some(account) = w.me.clone() else {
        media_event(w, chat, id, card, Err(unavailable()));
        return Ok(());
    };
    let Some(root) = cache_path(w) else {
        media_event(w, chat, id, card, Err(unavailable()));
        return Ok(());
    };
    let Some(mut row) = w.archive.message(&chat, &id)? else {
        media_event(w, chat, id, card, Err(unavailable()));
        return Ok(());
    };
    // The RPC has no card selector. Phone-only, including view-once, never
    // has an ordinary downloadable media field in the desktop archive.
    let Some(media) = row.content.media_at_mut(None).filter(|_| card.is_none()) else {
        media_event(w, chat, id, card, Err(unavailable()));
        return Ok(());
    };
    if let Some(path) = media.path.take() {
        if let Some(meta) = cached_file(&root, &path, &id) {
            let result = if manual || meta.len() <= ATTACHMENT_DOWNLOAD_LIMIT {
                Ok(path)
            } else {
                Err(automatic_download_error(w.locale))
            };
            media_event(w, chat, id, card, result);
            return Ok(());
        }
        w.archive.clear_media_path(&chat, &id)?;
    }
    if limit.is_some_and(|limit| media.size > limit) {
        media_event(w, chat, id, card, Err(automatic_download_error(w.locale)));
        return Ok(());
    }
    if download_stem(&id).is_none() {
        media_event(w, chat, id, card, Err(unavailable()));
        return Ok(());
    }
    if bridge.pending.values().any(|(request, _)| {
        matches!(request, Request::Media(pending) if matches!(
            pending.as_ref(), Pending::Download { chat: pending_chat, id: pending_id, .. }
                if pending_chat == &chat && pending_id == &id
        ))
    }) {
        return Ok(());
    }
    let Ok(staging) = staging(&root, "download-") else {
        media_event(w, chat, id, card, Err(download_error(w.locale)));
        return Ok(());
    };
    bridge.ask(
        "download",
        download_params(&chat, &id, staging.path(), limit),
        Request::Media(Box::new(Pending::Download {
            chat,
            id,
            account,
            limit,
            staging,
        })),
    );
    Ok(())
}

fn download_params(chat: &str, id: &str, dir: &Path, limit: Option<u64>) -> Value {
    match limit {
        // An old bridge requires `dir`; omitting it makes it fail before
        // reading a single byte instead of silently ignoring the ceiling.
        Some(max) => json!({ "chat": chat, "id": id, "bounded": { "dir": dir, "maxBytes": max } }),
        None => json!({ "chat": chat, "id": id, "dir": dir }),
    }
}

pub(super) fn response(w: &mut Worker<'_>, pending: Pending, value: &Value) -> Result<()> {
    match pending {
        Pending::Send {
            mut message,
            account,
            draft,
            _staging,
        } => {
            if w.me != account || matches!(w.link, LinkStatus::LoggedOut) {
                return Ok(());
            }
            if let Some((quoting, unsent)) = draft
                && let Some(reason) = preflight_rejection(value)
                && let Some(chat) = string(&message["chat"])
            {
                refuse(w, chat, quoting, unsent, reason);
                return Ok(());
            }
            let timestamp = value["ok"]["ts"].as_i64();
            if let Some(timestamp) = timestamp.filter(|ts| *ts > 0) {
                message["ts"] = json!(timestamp);
            }
            w.finish_send(message, timestamp.is_some())?;
        }
        Pending::Download {
            chat,
            id,
            account,
            limit,
            staging,
        } => {
            if w.me.as_ref() != Some(&account) || matches!(w.link, LinkStatus::LoggedOut) {
                return Ok(());
            }
            let completed = value["ok"]["path"].as_str().and_then(|path| {
                let path = PathBuf::from(path);
                if path.parent() != Some(staging.path()) {
                    return None;
                }
                let meta = cached_file(&cache_path(w)?, &path, &id)?;
                Some((path, meta.len()))
            });
            let too_large = value["error"] == "attachment exceeds automatic download limit"
                || completed
                    .as_ref()
                    .is_some_and(|(_, size)| limit.is_some_and(|limit| *size > limit));
            if too_large {
                media_event(w, chat, id, None, Err(automatic_download_error(w.locale)));
            } else if let Some((path, _)) = completed
                && w.archive.set_media_path(&chat, &id, &path)?.is_some()
            {
                staging.keep();
                media_event(w, chat, id, None, Ok(path));
            } else {
                media_event(w, chat, id, None, Err(download_error(w.locale)));
            }
        }
    }
    Ok(())
}

fn preflight_rejection(value: &Value) -> Option<Refusal> {
    match value["error"].as_str()? {
        "media quote not found" => Some(Refusal::QuoteUnavailable),
        "media mentions require an image or video caption"
        | "invalid group mention"
        | "mentions require a group"
        | "view-once requires an image without quote or mentions"
        // Legacy bridge extname(undefined) rejects before opening the file.
        | "The \"path\" argument must be of type string. Received undefined" => Some(Refusal::Unavailable),
        _ => None,
    }
}

fn media_event(
    w: &Worker<'_>,
    chat: String,
    message: String,
    card: Option<usize>,
    result: std::result::Result<PathBuf, String>,
) {
    w.ui.emit(Event::Media {
        card,
        chat,
        message,
        result,
    });
}

fn download_error(locale: Locale) -> String {
    gettext(locale, "Could not download the attachment").into_owned()
}

fn automatic_download_error(locale: Locale) -> String {
    gettext(
        locale,
        "This attachment is larger than the 64 MiB automatic download limit",
    )
    .into_owned()
}

fn download_stem(id: &str) -> Option<String> {
    // Mirror the bridge's sanitized filename. Each download has a different
    // directory, so lossy sanitization cannot collide across messages/chats.
    let stem: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    if stem.is_empty() || stem.len() > 128 {
        return None;
    }
    let upper = stem.to_ascii_uppercase();
    let device = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || matches!(
            upper.as_bytes(),
            [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
        );
    (!device).then_some(stem)
}

fn cached_file(root: &Path, path: &Path, id: &str) -> Option<fs::Metadata> {
    let root = cache_root(root, false).ok()?;
    let stem = download_stem(id)?;
    (path.file_stem().and_then(|stem| stem.to_str()) == Some(stem.as_str()))
        .then(|| owned_cache_file(&root, path))
        .flatten()
}

fn owned_cache_file(root: &Path, path: &Path) -> Option<fs::Metadata> {
    let dir = path.parent()?;
    let valid = dir.parent() == Some(root)
        && dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("download-"))
        && plain_metadata(dir).is_some_and(|meta| meta.is_dir())
        && path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| download_stem(stem).as_deref() == Some(stem))
        && path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                (1..=8).contains(&ext.len())
                    && ext
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
    valid
        .then(|| plain_metadata(path))
        .flatten()
        .filter(|meta| meta.is_file())
}

fn plain_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.is_symlink() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            // FILE_ATTRIBUTE_REPARSE_POINT, including junctions
            return None;
        }
    }
    Some(meta)
}

fn invalid_path() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "unsafe Baileys media path")
}

fn cache_root(root: &Path, create: bool) -> io::Result<PathBuf> {
    let media = root.parent().ok_or_else(invalid_path)?;
    let account = media.parent().ok_or_else(invalid_path)?;
    if !plain_metadata(account).is_some_and(|meta| meta.is_dir()) {
        return Err(invalid_path());
    }
    for dir in [media, root] {
        if create {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(dir) {
                Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
                _ => {}
            }
        }
        if !plain_metadata(dir).is_some_and(|meta| meta.is_dir()) {
            return Err(invalid_path());
        }
    }
    let canonical = root.canonicalize()?;
    canonical.to_str().ok_or_else(invalid_path)?;
    Ok(canonical)
}

fn staging(root: &Path, prefix: &str) -> io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(cache_root(root, true)?)
}

fn cache_path(w: &Worker<'_>) -> Option<PathBuf> {
    Some(w.dirs.as_ref()?.media_cache_dir().join("baileys"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = "10000001@s.whatsapp.net";

    #[test]
    fn uploaded_filenames_keep_the_bridge_message_kind() {
        let root = tempfile::tempdir().unwrap();
        for (name, kind) in [
            ("report.pdf", "document"),
            ("photo.JPG", "image"),
            ("clip.mp4", "video"),
            ("clip.gif", "gif"),
            ("sticker.webp", "sticker"),
        ] {
            let path = root.path().join(name);
            fs::write(&path, b"fixture").unwrap();
            let file = local_file(&path).unwrap();
            assert!(file.path.is_absolute());
            assert_eq!(file.kind, kind);
            if kind == "document" {
                assert_eq!(file.metadata["name"], name);
            }
        }
    }

    #[test]
    fn private_send_options_are_not_downgraded() {
        let group = "12345@g.us";
        let mentions = [CHAT.to_owned()];
        let quote = Some("fixture".into());
        let resolved = Some(json!({"id":"fixture"}));
        assert_eq!(
            unsupported_options(CHAT, None, &[], true, &None, &None),
            None
        );
        assert_eq!(
            unsupported_options(CHAT, None, &[], false, &quote, &resolved),
            None
        );
        assert_eq!(
            unsupported_options(group, Some("hello"), &mentions, false, &None, &None),
            None
        );
        assert_eq!(
            unsupported_options(CHAT, None, &[], false, &quote, &None),
            Some(Refusal::QuoteUnavailable)
        );
        assert_eq!(
            unsupported_options(CHAT, None, &[], true, &quote, &resolved),
            Some(Refusal::Unavailable)
        );
        assert_eq!(
            unsupported_options(group, Some("Hi @all"), &[], false, &None, &None),
            Some(Refusal::Unavailable)
        );
        assert_eq!(
            unsupported_options(group, Some("hello"), &mentions, true, &None, &None),
            Some(Refusal::Unavailable)
        );
    }

    #[test]
    fn generated_media_stays_staged_only_while_the_request_owns_it() {
        let account = tempfile::tempdir().unwrap();
        let root = account.path().join("media").join("baileys");
        assert!(stage_image(&root, 2, 2, &[0; 4]).is_err());
        let (image, file) = stage_image(&root, 1, 1, &[0, 0, 0, 255]).unwrap();
        assert!(file.path.starts_with(root.canonicalize().unwrap()));
        assert!(
            fs::read(&file.path)
                .unwrap()
                .starts_with(b"\x89PNG\r\n\x1a\n")
        );
        drop(image);
        assert!(!file.path.exists());

        let (voice, file) = stage_voice(&root, &[0.0; 4800]).unwrap();
        assert_eq!(file.kind, "voice");
        assert!(fs::read(&file.path).unwrap().starts_with(b"OggS"));
        drop(voice);
        assert!(!file.path.exists());
    }

    #[test]
    fn inline_png_is_rebuilt_without_copying_surplus_file_data() {
        let account = tempfile::tempdir().unwrap();
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        w.dirs = Some(AccountDirs {
            id: crate::model::AccountId::first(),
            cache: account.path().to_owned(),
            state: account.path().to_owned(),
        });
        let (source, original) =
            stage_image(&cache_path(&w).unwrap(), 1, 1, &[0, 0, 0, 255]).unwrap();
        let pixels_only = fs::read(&original.path).unwrap();
        let mut bytes = pixels_only.clone();
        bytes.extend_from_slice(b"private fixture data");
        fs::write(&original.path, &bytes).unwrap();
        assert!(prepare_attachment(&w, &original.path, true).is_none());
        let (prepared, _staging) = prepare_attachment(&w, &original.path, false).unwrap();
        assert_eq!(fs::read(prepared.path).unwrap(), pixels_only);
        drop(source);
    }

    #[test]
    fn download_paths_cannot_escape_the_account_or_match_a_partial_file() {
        let account = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let root = account.path().join("media").join("baileys");
        let other_root = other.path().join("media").join("baileys");
        let first = staging(&root, "download-").unwrap();
        let second = staging(&root, "download-").unwrap();
        let outside = staging(&other_root, "download-").unwrap();
        let good = first.path().join("fixture1.png");
        let part = first.path().join("fixture1.png.part");
        let same_stem = second.path().join("fixture1.png");
        let foreign = outside.path().join("fixture1.png");
        for path in [&good, &part, &same_stem, &foreign] {
            fs::write(path, b"fixture").unwrap();
        }
        assert!(cached_file(&root, &good, "fixture-1").is_some());
        assert!(cached_file(&root, &same_stem, "fixture1").is_some());
        assert_ne!(good, same_stem);
        assert!(cached_file(&root, &good, "fixture2").is_none());
        assert!(cached_file(&root, &part, "fixture1").is_none());
        assert!(cached_file(&root, &foreign, "fixture1").is_none());
        assert_eq!(download_stem(".."), None);
        assert_eq!(download_stem("N-U-L"), None);
    }

    #[test]
    fn automatic_requests_cannot_be_read_as_legacy_unlimited_requests() {
        let dir = Path::new("fixture");
        let automatic = download_params(CHAT, "fixture", dir, Some(ATTACHMENT_DOWNLOAD_LIMIT));
        assert!(automatic.get("dir").is_none());
        assert_eq!(automatic["bounded"]["maxBytes"], ATTACHMENT_DOWNLOAD_LIMIT);
        assert_eq!(
            download_params(CHAT, "fixture", dir, None)["dir"],
            "fixture"
        );
    }

    #[test]
    fn the_picker_can_only_send_valid_mp4_files_from_its_account_cache() {
        let account = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let dirs = |root: &TempDir| AccountDirs {
            id: crate::model::AccountId::first(),
            cache: root.path().to_owned(),
            state: root.path().to_owned(),
        };
        let account_dirs = dirs(&account);
        let other_dirs = dirs(&other);
        let mut gif = Gif {
            id: "fixture".into(),
            still: None,
            animated: None,
            animated_source: None,
            mp4: "https://media.giphy.com/media/fixture/giphy.mp4".into(),
            width: 16,
            height: 16,
        };
        let cache = account_dirs.cache.join("gifs").join("baileys");
        fs::create_dir_all(&cache).unwrap();
        let path = cache.join("send-fixture.mp4");
        fs::write(&path, b"not an mp4").unwrap();
        assert!(cached_picker_gif(&account_dirs, &gif).is_none());
        fs::write(&path, b"\x00\x00\x00\x0cftypisom").unwrap();
        let file = cached_picker_gif(&account_dirs, &gif).unwrap();
        assert_eq!(file.path, path);
        assert_eq!(file.kind, "gif");
        assert!(cached_picker_gif(&other_dirs, &gif).is_none());
        fs::remove_file(&path).unwrap();
        let preview = cache.join("fixture.mp4");
        fs::write(&preview, b"\x00\x00\x00\x0cftypisom").unwrap();
        assert!(cached_picker_gif(&account_dirs, &gif).is_none());
        gif.animated_source = Some((gif.mp4.clone(), "mp4".into()));
        assert_eq!(
            cached_picker_gif(&account_dirs, &gif).unwrap().path,
            preview
        );
        gif.id = "../fixture".into();
        assert!(cached_picker_gif(&account_dirs, &gif).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn download_paths_refuse_symbolic_links() {
        use std::os::unix::fs::symlink;

        let account = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let media = account.path().join("media");
        let root = media.join("baileys");
        symlink(outside.path(), &media).unwrap();
        assert!(staging(&root, "download-").is_err());
        fs::remove_file(&media).unwrap();
        let dir = staging(&root, "download-").unwrap();
        let foreign = outside.path().join("fixture.png");
        fs::write(&foreign, b"fixture").unwrap();
        let linked_file = dir.path().join("fixture.png");
        symlink(&foreign, &linked_file).unwrap();
        assert!(cached_file(&root, &linked_file, "fixture").is_none());
    }

    #[test]
    fn only_a_completed_matching_download_becomes_an_archive_path() {
        let account = tempfile::tempdir().unwrap();
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        w.dirs = Some(AccountDirs {
            id: crate::model::AccountId::first(),
            cache: account.path().to_owned(),
            state: account.path().to_owned(),
        });
        persist(
            &w.archive,
            &json!({
                "event": "messages", "origin": "history", "messages": [{
                    "id": "fixture", "chat": CHAT, "ts": 123, "kind": "image",
                    "text": "", "fromMe": false, "media": { "mime": "image/png" },
                }],
            }),
        )
        .unwrap();
        let root = cache_path(&w).unwrap();
        let valid = staging(&root, "download-").unwrap();
        let path = valid.path().join("fixture.png");
        fs::write(&path, b"fixture").unwrap();
        let unrelated = staging(&root, "download-").unwrap();
        let request = |staging, limit| Pending::Download {
            chat: CHAT.into(),
            id: "fixture".into(),
            account: "self@s.whatsapp.net".into(),
            limit,
            staging,
        };
        w.me = Some("self@s.whatsapp.net".into());

        response(
            &mut w,
            request(unrelated, None),
            &json!({ "ok": { "path": path } }),
        )
        .unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Media { result: Err(_), .. }
        ));
        let interrupted = staging(&root, "download-").unwrap();
        let temporary = interrupted.path().join("fixture.png.part");
        fs::write(&temporary, b"fixture").unwrap();
        response(&mut w, request(interrupted, None), &json!({ "ok": false })).unwrap();
        assert!(!temporary.exists());
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Media { result: Err(_), .. }
        ));
        assert!(w.archive.media_paths().unwrap().is_empty());

        let oversized = staging(&root, "download-").unwrap();
        let oversized_path = oversized.path().join("fixture.png");
        fs::write(&oversized_path, b"fixture").unwrap();
        response(
            &mut w,
            request(oversized, Some(3)),
            &json!({ "ok": { "path": oversized_path } }),
        )
        .unwrap();
        assert!(!oversized_path.exists());
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Media { result: Err(_), .. }
        ));
        assert!(w.archive.media_paths().unwrap().is_empty());

        let stale = staging(&root, "download-").unwrap();
        let old_path = stale.path().join("fixture.png");
        fs::write(&old_path, b"fixture").unwrap();
        w.me = Some("other@s.whatsapp.net".into());
        response(
            &mut w,
            request(stale, None),
            &json!({ "ok": { "path": old_path } }),
        )
        .unwrap();
        assert!(!old_path.exists());
        assert!(received.try_recv().is_err());
        assert!(w.archive.media_paths().unwrap().is_empty());
        w.me = Some("self@s.whatsapp.net".into());

        response(
            &mut w,
            request(valid, Some(7)),
            &json!({ "ok": { "path": path } }),
        )
        .unwrap();
        assert!(
            matches!(received.try_recv().unwrap(), Event::Media { result: Ok(got), .. } if got == path)
        );
        assert_eq!(
            w.archive.media_paths().unwrap(),
            [(CHAT.to_owned(), "fixture".to_owned(), path.clone())]
        );
        assert!(path.is_file());
    }

    #[test]
    fn replay_keeps_downloads_and_committed_deletion_keeps_shared_files() {
        let account = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let (events, _) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: Waker::default(),
        };
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::default());
        w.dirs = Some(AccountDirs {
            id: crate::model::AccountId::first(),
            cache: account.path().to_owned(),
            state: account.path().to_owned(),
        });
        let root = cache_path(&w).unwrap();
        let folder = staging(&root, "download-").unwrap();
        let path = folder.path().join("fixture.png");
        let foreign = outside.path().join("fixture.png");
        fs::write(&path, b"fixture").unwrap();
        fs::write(&foreign, b"fixture").unwrap();
        folder.keep();

        let frame = json!({
            "event": "messages", "origin": "history", "messages": [{
                "id": "fixture", "chat": CHAT, "ts": 123, "kind": "image",
                "text": "", "fromMe": false, "media": { "mime": "image/png" },
            }],
        });
        persist(&w.archive, &frame).unwrap();
        let previous = w
            .archive
            .set_media_path(CHAT, "fixture", &path)
            .unwrap()
            .unwrap();
        let mut replay = previous.clone();
        replay.content.media_at_mut(None).unwrap().path = None;
        preserve_replayed_path(&mut replay, Some(&previous));
        w.archive.insert_message(&replay, None).unwrap();
        assert!(w.archive.file_in_use(&path).unwrap());

        let mut shared = previous.clone();
        shared.chat = "other@s.whatsapp.net".into();
        let mut external = previous;
        external.id = "external".into();
        external.content.media_at_mut(None).unwrap().path = Some(foreign.clone());
        w.archive.ensure_chat(&shared.chat, "Other").unwrap();
        for row in [&shared, &external] {
            w.archive.insert_message(row, None).unwrap();
        }

        for event in ["chatCleared", "chatGone", "mark"] {
            let frame = json!({ "event": event, "chat": CHAT, "id": "fixture", "gone": true });
            let cleanup = before_event(&w, &frame).unwrap();
            assert_eq!(cleanup.0, BTreeSet::from([path.clone()]));
            persist(&w.archive, &frame).unwrap();
            after_commit(&w, cleanup);
            assert!(path.is_file());
        }
        let delete = json!({ "event": "delete", "chat": shared.chat, "id": shared.id });
        let cleanup = before_event(&w, &delete).unwrap();
        assert!(path.is_file());
        persist(&w.archive, &delete).unwrap();
        after_commit(&w, cleanup);
        assert!(!path.exists());
        assert!(foreign.is_file());

        reset(&w);
        assert!(!root.exists());
        assert!(foreign.is_file());
    }
}
