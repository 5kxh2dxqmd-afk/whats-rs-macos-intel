//! The Updates feed and its separate bridge requests.

use super::*;

use std::fs;

use tempfile::{NamedTempFile, TempDir};

use crate::archive::{Result, STATUS_CHAT};
use crate::model::{Content, Media, STATUS_LIFE_SECS, StatusUpdate};

const DOWNLOADS: usize = 4;
const CACHE_PREFIX: &str = "status-";

#[derive(Default)]
pub(super) struct State {
    early_views: HashMap<String, i64>,
}

pub(super) enum Pending {
    Post {
        attempt: u64,
        _picture: Option<NamedTempFile>,
    },
    Media {
        id: String,
        staging: TempDir,
    },
}

pub(super) fn command(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    cmd: Command,
) -> Result<Option<Command>> {
    match cmd {
        Command::SendStatusText {
            attempt,
            text,
            background,
        } => {
            bridge.ask(
                "postStatus",
                json!({ "text": text, "background": background }),
                Request::Statuses(Box::new(Pending::Post {
                    attempt,
                    _picture: None,
                })),
            );
        }
        Command::SendStatusImage {
            attempt,
            path,
            caption,
        } => match prepare_image(&path) {
            Ok(picture) => bridge.ask(
                "postStatus",
                json!({ "path": picture.path(), "caption": caption }),
                Request::Statuses(Box::new(Pending::Post {
                    attempt,
                    _picture: Some(picture),
                })),
            ),
            Err(_) => fail(w, attempt, "Could not prepare the status picture"),
        },
        Command::FetchStatusMedia { id } => {
            if let Some(post) = w
                .archive
                .status(&id)?
                .filter(|post| post.is_live(crate::util::now()))
            {
                fetch(w, bridge, &post, false)?;
            }
        }
        Command::MarkStatusViewed {
            id,
            receipts: true,
            sender,
        } => {
            if let Some(post) = w.archive.status(&id)?
                && post.sender == sender
                && !post.from_me
                && !post.viewed
                && post.is_live(crate::util::now())
            {
                // Persist the local intent even when the network or privacy setting
                // prevents the remote receipt.
                w.archive.mark_status_viewed(&id)?;
                bridge.ask(
                    "viewStatus",
                    json!({ "id": id, "sender": sender }),
                    Request::Quiet,
                );
                publish(w)?;
            }
        }
        other => return local(w, other),
    }
    Ok(None)
}

/// These operations also work while the bridge is disconnected.
pub(super) fn local(w: &mut Worker<'_>, cmd: Command) -> Result<Option<Command>> {
    match cmd {
        Command::LoadStatuses => publish(w)?,
        command @ Command::MarkStatusViewed { receipts: true, .. } if w.link.is_connected() => {
            return Ok(Some(command));
        }
        Command::MarkStatusViewed { id, .. } => {
            w.archive.mark_status_viewed(&id)?;
            publish(w)?;
        }
        Command::FetchStatusMedia { id } if !w.link.is_connected() => offline_download(w, &id)?,
        Command::PickStatusImage { token } => {
            let (events, waker, locale) = (w.ui.events.clone(), w.ui.waker.clone(), w.locale);
            tokio::task::spawn_blocking(move || {
                let path = rfd::FileDialog::new()
                    .set_title(gettext(locale, "Choose a picture for your status").into_owned())
                    .add_filter(
                        gettext(locale, "Images").into_owned(),
                        &["jpg", "jpeg", "png", "webp", "gif"],
                    )
                    .pick_file();
                if events
                    .send(Event::StatusImagePicked { token, path })
                    .is_ok()
                {
                    waker.wake();
                }
            });
        }
        other => return Ok(Some(other)),
    }
    Ok(None)
}

pub(super) fn offline_download(w: &Worker<'_>, id: &str) -> Result<()> {
    w.archive.set_status_download_failed(id, true)?;
    publish(w)
}

fn prepare_image(path: &Path) -> io::Result<NamedTempFile> {
    use image::codecs::jpeg::JpegEncoder;

    if fs::metadata(path)?.len() > crate::model::ATTACHMENT_DOWNLOAD_LIMIT {
        return Err(io::Error::other("status picture too large"));
    }
    let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    reader.limits(limits);
    let picture = reader.decode().map_err(io::Error::other)?;
    let mut file = NamedTempFile::new()?;
    JpegEncoder::new_with_quality(&mut file, 90)
        .encode_image(&picture.to_rgb8())
        .map_err(io::Error::other)?;
    Ok(file)
}

pub(super) fn is_event(value: &Value) -> bool {
    matches!(
        value["event"].as_str(),
        Some("statusPosts" | "statusRevoked" | "statusViewed")
    ) || (value["event"] == "delete" && value["chat"] == STATUS_CHAT)
}

pub(super) fn event(w: &mut Worker<'_>, value: &Value) -> Result<()> {
    match value["event"].as_str() {
        Some("statusPosts") => {
            for row in value["posts"].as_array().into_iter().flatten() {
                ingest(w, row)?;
            }
        }
        Some("statusRevoked") => {
            if let Some(id) = string(&value["id"]) {
                let old = w.archive.status(&id)?;
                w.archive.remove_status(&id)?;
                if let Some(post) = old {
                    remove_cached(w, &post);
                }
            }
        }
        Some("statusViewed") => {
            if let Some(id) = string(&value["id"]) {
                if w.archive.status(&id)?.is_some() {
                    w.archive.mark_status_viewed(&id)?;
                } else {
                    let now = crate::util::now();
                    w.statuses
                        .early_views
                        .retain(|_, seen| *seen > now - STATUS_LIFE_SECS);
                    if w.statuses.early_views.len() < 4096 {
                        w.statuses.early_views.insert(id, now);
                    }
                }
            }
        }
        Some("delete") if value["chat"] == STATUS_CHAT => {}
        _ => {}
    }
    Ok(())
}

fn ingest(w: &mut Worker<'_>, row: &Value) -> Result<()> {
    let now = crate::util::now();
    let Some(mut post) = story(row, now) else {
        return Ok(());
    };
    if w.archive.status_removed(&post.id)? {
        return Ok(());
    }
    if let Some(old) = w.archive.status(&post.id)? {
        if old.from_me != post.from_me {
            return Ok(());
        }
        // Keep the existing sender when an alias was learned between copies.
        post.sender = old.sender;
    }
    if let Some(seen) = w.statuses.early_views.remove(&post.id)
        && seen > now - STATUS_LIFE_SECS
    {
        post.viewed = true;
    }
    w.archive.put_status(&post)
}

fn story(row: &Value, now: i64) -> Option<StatusUpdate> {
    let ts = row["ts"].as_i64()?;
    if ts <= 0 || ts > now + 300 || ts <= now - STATUS_LIFE_SECS {
        return None;
    }
    let kind = row["kind"].as_str()?;
    let text = row["text"].as_str()?.to_owned();
    let media = &row["media"];
    let dimensions = |field: &str| media[field].as_u64().and_then(|n| u32::try_from(n).ok());
    let attachment = |mime| Media {
        mime: media["mime"].as_str().unwrap_or(mime).to_owned(),
        size: media["size"].as_u64().unwrap_or_default(),
        width: dimensions("width"),
        height: dimensions("height"),
        album: None,
        path: None,
        state: Default::default(),
    };
    let caption = || (!text.is_empty()).then(|| text.clone());
    let content = match kind {
        "text" => Content::Text {
            text,
            preview: None,
        },
        "image" => Content::Image {
            caption: caption(),
            media: attachment("image/jpeg"),
            motion: None,
        },
        "video" | "gif" => Content::Video {
            caption: caption(),
            media: attachment("video/mp4"),
            seconds: dimensions("seconds"),
            gif: kind == "gif",
            note: false,
        },
        _ => return None,
    };
    let from_me = row["fromMe"].as_bool()?;
    Some(StatusUpdate {
        id: string(&row["id"])?,
        sender: string(&row["sender"])?,
        sender_name: string(&row["senderName"]),
        timestamp: ts,
        from_me,
        content,
        background: row["background"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok()),
        viewed: from_me,
        download_failed: false,
    })
}

pub(super) fn publish(w: &Worker<'_>) -> Result<()> {
    let now = crate::util::now();
    let mut posts = w.archive.statuses()?;
    for post in &posts {
        if !post.is_live(now) {
            remove_cached(w, post);
        }
    }
    w.archive.prune_statuses(now - STATUS_LIFE_SECS + 1)?;
    posts.retain(|post| post.is_live(now));
    w.ui.emit(Event::Statuses(posts));
    Ok(())
}

/// Advance automatic pictures after a feed event, connection, or media reply.
pub(super) fn pump(w: &Worker<'_>, bridge: &mut Bridge) -> Result<()> {
    if !matches!(w.link, LinkStatus::Connected) {
        return Ok(());
    }
    let pending = bridge.pending.values().filter(|(req, _)| {
        matches!(req, Request::Statuses(p) if matches!(p.as_ref(), Pending::Media { .. }))
    }).count();
    let mut remaining = DOWNLOADS.saturating_sub(pending);
    if remaining == 0 {
        return Ok(());
    }
    let now = crate::util::now();
    for post in w.archive.statuses()? {
        if post.is_live(now)
            && !post.download_failed
            && matches!(&post.content, Content::Image { media, .. } if media.path.is_none())
            && fetch(w, bridge, &post, true)?
        {
            remaining -= 1;
            if remaining == 0 {
                break;
            }
        }
    }
    Ok(())
}

fn fetch(
    w: &Worker<'_>,
    bridge: &mut Bridge,
    post: &StatusUpdate,
    automatic: bool,
) -> Result<bool> {
    let Some(media) = post.content.media() else {
        return Ok(false);
    };
    if media.path.as_ref().is_some_and(|path| path.is_file())
        || bridge.pending.values().any(|(req, _)| {
            matches!(req, Request::Statuses(p) if matches!(p.as_ref(), Pending::Media { id, .. } if id == &post.id))
        })
    {
        return Ok(false);
    }
    let staging = w
        .dirs
        .as_ref()
        .map(AccountDirs::media_cache_dir)
        .ok_or_else(|| io::Error::other("account directory unavailable"))
        .and_then(|dir| {
            fs::create_dir_all(&dir)?;
            tempfile::Builder::new()
                .prefix(CACHE_PREFIX)
                .tempdir_in(dir.canonicalize()?)
        });
    let Ok(staging) = staging else {
        offline_download(w, &post.id)?;
        return Ok(false);
    };
    bridge.ask(
        "statusMedia",
        json!({ "id": post.id, "sender": post.sender, "dir": staging.path(), "automatic": automatic }),
        Request::Statuses(Box::new(Pending::Media { id: post.id.clone(), staging })),
    );
    Ok(true)
}

fn remove_cached(w: &Worker<'_>, post: &StatusUpdate) {
    let Some(path) = post.content.media().and_then(|media| media.path.as_deref()) else {
        return;
    };
    let Some(parent) = path.parent() else { return };
    let Some(root) = w
        .dirs
        .as_ref()
        .and_then(|dirs| dirs.media_cache_dir().canonicalize().ok())
    else {
        return;
    };
    if parent.parent() == Some(root.as_path())
        && parent
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with(CACHE_PREFIX))
        && valid_cache_file(path, parent)
    {
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir(parent);
    }
}

fn valid_cache_file(path: &Path, parent: &Path) -> bool {
    path.parent() == Some(parent)
        && path.file_stem().is_some_and(|name| name == "status")
        && path.canonicalize().is_ok_and(|actual| actual == path)
        && fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

pub(super) fn response(w: &mut Worker<'_>, pending: Pending, value: &Value) -> Result<()> {
    match pending {
        Pending::Post { attempt, .. } => {
            if story(&value["ok"], crate::util::now()).is_some_and(|post| post.from_me) {
                ingest(w, &value["ok"])?;
                w.ui.emit(Event::StatusPosted { attempt });
                publish(w)?;
            } else {
                fail(
                    w,
                    attempt,
                    value["error"]
                        .as_str()
                        .unwrap_or("Could not post the status"),
                );
            }
        }
        Pending::Media { id, staging } => {
            if let Some(post) = w
                .archive
                .status(&id)?
                .filter(|post| post.is_live(crate::util::now()))
            {
                let path = value["ok"]["path"].as_str().map(PathBuf::from);
                if let Some(path) = path.filter(|path| valid_cache_file(path, staging.path())) {
                    w.archive.set_status_media_path(&id, &path)?;
                    w.archive.set_status_download_failed(&id, false)?;
                    let _ = staging.keep();
                    remove_cached(w, &post);
                } else {
                    w.archive.set_status_download_failed(&id, true)?;
                }
            }
            publish(w)?;
        }
    }
    Ok(())
}

fn fail(w: &Worker<'_>, attempt: u64, error: &str) {
    let error = match error {
        "Your status audience has not reached this device yet" => gettext(
            w.locale,
            "Your status audience has not reached this device yet",
        ),
        "No contacts to share the status with" => {
            gettext(w.locale, "No contacts to share the status with")
        }
        "Your status audience names someone this device does not know yet" => gettext(
            w.locale,
            "Your status audience names someone this device does not know yet",
        ),
        "Could not prepare the status picture" => {
            gettext(w.locale, "Could not prepare the status picture")
        }
        "offline" | "interrupted" => gettext(w.locale, "Not connected to WhatsApp"),
        _ => gettext(w.locale, "Could not post the status"),
    };
    w.ui.emit(Event::StatusFailed {
        attempt,
        error: error.into_owned(),
    });
}
