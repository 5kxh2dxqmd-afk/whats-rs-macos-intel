//! GIPHY picker work belongs to the account, independently of its phone link.
use super::super::media::{picker_gif_is_ready, picker_gif_path};
use super::*;
use crate::backend::worker::{
    GIF_MP4_LIMIT, download_giphy_mp4, fetch_gif, gif_path, giphy_media_uri, safe_giphy_id,
    search_gifs, store_gif, valid_gif_cache,
};
use crate::model::{Gif, GifError, GifPage};
use std::fs;
use std::io::Read;
use std::sync::Weak;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Default)]
pub(super) struct Session {
    cancelled: AtomicBool,
    results: Mutex<SearchResults>,
    pending_sends: Mutex<Vec<PendingSend>>,
    cache_jobs: Mutex<HashMap<String, Weak<Mutex<()>>>>,
}

struct PendingSend {
    chat: String,
    id: String,
    quoting: Option<ReplyTarget>,
    allocation: usize,
    sender: UnboundedSender<Command>,
    forwarded: bool,
}

#[derive(Default)]
struct SearchResults {
    request: u64,
    renditions: HashMap<String, Renditions>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Renditions {
    preview_url: String,
    preview_extension: String,
    send_url: String,
    dimensions: (u32, u32),
}

impl Session {
    pub(super) fn cancel(&self) {
        let mut pending = self.pending_sends.lock().unwrap();
        self.cancelled.store(true, Ordering::Release);
        pending.clear();
    }

    fn active(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
    }

    fn begin_search(&self, request: u64, offset: usize) {
        let mut results = self.results.lock().unwrap();
        results.request = request;
        if offset == 0 {
            results.renditions.clear();
        }
    }

    fn remember(&self, request: u64, page: &GifPage) {
        let mut results = self.results.lock().unwrap();
        if self.active() && results.request == request {
            for gif in &page.gifs {
                if let Some((url, extension)) = &gif.animated_source {
                    results
                        .renditions
                        .entry(gif.id.clone())
                        .or_insert(Renditions {
                            preview_url: url.clone(),
                            preview_extension: extension.clone(),
                            send_url: gif.mp4.clone(),
                            dimensions: (gif.width, gif.height),
                        });
                }
            }
        }
    }

    fn rendition(&self, id: &str, url: &str, extension: &str) -> Option<Renditions> {
        let results = self.results.lock().unwrap();
        let entry = results.renditions.get(id)?;
        (self.active() && entry.preview_url == url && entry.preview_extension == extension)
            .then(|| entry.clone())
    }

    fn send_rendition(&self, gif: &Gif) -> Option<Renditions> {
        let results = self.results.lock().unwrap();
        let entry = results.renditions.get(&gif.id)?;
        let (url, extension) = gif.animated_source.as_ref()?;
        (self.active()
            && entry.send_url == gif.mp4
            && entry.preview_url == *url
            && entry.preview_extension == *extension
            && entry.dimensions == (gif.width, gif.height)
            && giphy_media_uri(&entry.send_url).is_some())
        .then(|| entry.clone())
    }

    fn cache_job(&self, id: &str) -> Arc<Mutex<()>> {
        let mut jobs = self.cache_jobs.lock().unwrap();
        jobs.retain(|_, job| job.strong_count() != 0);
        if let Some(job) = jobs.get(id).and_then(Weak::upgrade) {
            return job;
        }
        let job = Arc::new(Mutex::new(()));
        jobs.insert(id.to_owned(), Arc::downgrade(&job));
        job
    }
}

pub(super) fn send(
    w: &Worker<'_>,
    chat: String,
    gif: Gif,
    quoting: Option<ReplyTarget>,
) -> Option<Command> {
    send_with(w, chat, gif, quoting, download_giphy_mp4)
}

fn send_with(
    w: &Worker<'_>,
    chat: String,
    gif: Gif,
    quoting: Option<ReplyTarget>,
    download: impl FnOnce(&str) -> Option<Vec<u8>> + Send + 'static,
) -> Option<Command> {
    let session = Arc::clone(&w.local.gif_session);
    let allocation = gif.id.as_ptr() as usize;
    let mut pending = session.pending_sends.lock().unwrap();
    if let Some(index) = pending.iter().position(|send| {
        send.forwarded
            && send.allocation == allocation
            && send.chat == chat
            && send.id == gif.id
            && send.quoting == quoting
    }) {
        // The deferred channel moves the original command, so its nonempty
        // GIF id keeps the same allocation. A new click (even with identical
        // fields) has a different live allocation. Consume this callback
        // once, even if its cache file disappeared before media handles it.
        let previous = pending.swap_remove(index);
        if w.link.is_connected()
            && !previous.sender.is_closed()
            && w.deferred
                .as_ref()
                .is_some_and(|sender| sender.same_channel(&previous.sender))
        {
            return Some(Command::SendGif { chat, gif, quoting });
        }
        refuse_gif(w.ui, chat, quoting, Refusal::Offline);
        return None;
    }
    pending.retain(|send| !send.forwarded || !send.sender.is_closed());
    if !w.link.is_connected() {
        refuse_gif(w.ui, chat, quoting, Refusal::Offline);
        return None;
    }
    if pending.iter().any(|send| {
        !send.sender.is_closed()
            && send.chat == chat
            && send.id == gif.id
            && send.quoting == quoting
    }) {
        // The original click is still being handled, including when its
        // finished command is queued but not yet consumed.
        return None;
    }
    let Some((dirs, rendition)) = w.dirs.as_ref().zip(session.send_rendition(&gif)) else {
        refuse_gif(w.ui, chat, quoting, Refusal::Unavailable);
        return None;
    };
    if picker_gif_is_ready(dirs, &gif) {
        return Some(Command::SendGif { chat, gif, quoting });
    }
    let Some(sender) = w.deferred.clone().filter(|sender| !sender.is_closed()) else {
        refuse_gif(w.ui, chat, quoting, Refusal::Offline);
        return None;
    };
    let Some(path) = picker_gif_path(dirs, &gif.id) else {
        refuse_gif(w.ui, chat, quoting, Refusal::Unavailable);
        return None;
    };
    pending.push(PendingSend {
        chat: chat.clone(),
        id: gif.id.clone(),
        quoting: quoting.clone(),
        allocation,
        sender: sender.clone(),
        forwarded: false,
    });
    drop(pending);
    let dirs = dirs.clone();
    let ui = owned_ui(w);
    let locale = w.locale;
    tokio::task::spawn_blocking(move || {
        let preview = path.parent().map(|root| gif_path(root, &gif.id, "mp4"));
        let eligible = || {
            session.active()
                && !sender.is_closed()
                && picker_gif_path(&dirs, &gif.id).as_ref() == Some(&path)
        };
        let ready = prepare_send(
            &session,
            &gif.id,
            &path,
            &rendition,
            preview.as_deref(),
            eligible,
            download,
        );
        let command = Command::SendGif { chat, gif, quoting };
        finish_send(&session, &sender, allocation, command, ready, &ui, locale);
    });
    None
}

fn finish_send(
    session: &Session,
    sender: &UnboundedSender<Command>,
    allocation: usize,
    command: Command,
    ready: bool,
    ui: &Ui,
    locale: Locale,
) {
    let mut pending = session.pending_sends.lock().unwrap();
    let Some(index) = pending
        .iter()
        .position(|send| send.allocation == allocation)
    else {
        return;
    };
    let command = if ready && session.active() {
        match sender.send(command) {
            Ok(()) => {
                pending[index].forwarded = true;
                return;
            }
            Err(error) => error.0,
        }
    } else {
        command
    };
    pending.swap_remove(index);
    if session.active()
        && let Command::SendGif { chat, quoting, .. } = command
    {
        let reason = if sender.is_closed() {
            Refusal::Offline
        } else {
            Refusal::Unavailable
        };
        refuse_gif(ui, chat, quoting, reason);
        if reason == Refusal::Unavailable {
            let error = gettext(locale, "Could not download the attachment");
            ui.emit(Event::Error(
                gettext(locale, "Could not send the GIF: {error}").replace("{error}", &error),
            ));
        }
    }
}

fn refuse_gif(ui: &Ui, chat: String, quoting: Option<ReplyTarget>, reason: Refusal) {
    ui.emit(Event::SendRefused {
        chat,
        quoting,
        unsent: Unsent::Gif,
        reason,
    });
}

pub(super) fn search(w: &Worker<'_>, query: String, key: String, offset: usize, request: u64) {
    let session = Arc::clone(&w.local.gif_session);
    session.begin_search(request, offset);
    if key.trim().is_empty() {
        w.ui.emit(Event::Gifs {
            query,
            offset,
            request,
            results: Err(GifError {
                message: gettext(w.locale, "GIF search needs a GIPHY API key.").into_owned(),
                bad_key: true,
            }),
        });
        return;
    }
    let Some((dirs, dir)) = w
        .dirs
        .as_ref()
        .and_then(|dirs| Some((dirs.clone(), cache(dirs).ok()?)))
    else {
        w.ui.emit(Event::Gifs {
            query,
            offset,
            request,
            results: Err(GifError {
                message: gettext(w.locale, "The archive is unavailable").into_owned(),
                bad_key: false,
            }),
        });
        return;
    };
    let ui = owned_ui(w);
    let locale = w.locale;
    tokio::task::spawn_blocking(move || {
        if !session.active() {
            return;
        }
        let mut results = search_gifs(locale, &query, &key, &dir, offset);
        if let Ok(page) = &mut results {
            session.remember(request, page);
            for gif in &mut page.gifs {
                if gif.animated.is_some()
                    && !picker_gif_path(&dirs, &gif.id)
                        .is_some_and(|path| valid_gif_cache(&path, "mp4"))
                {
                    // The visible tile needs to request preparation even when
                    // its animation is already cached but the send file isn't.
                    gif.animated = None;
                }
            }
        }
        if session.active() {
            ui.emit(Event::Gifs {
                query,
                offset,
                request,
                results,
            });
        }
    });
}

pub(super) fn animation(w: &Worker<'_>, id: String, url: String, extension: String) {
    let session = Arc::clone(&w.local.gif_session);
    let Some(rendition) = session.rendition(&id, &url, &extension) else {
        w.ui.emit(Event::GifAnimated { id, path: None });
        return;
    };
    let paths = w.dirs.as_ref().and_then(|dirs| {
        if !safe_giphy_id(&id) || !matches!(extension.as_str(), "webp" | "mp4") {
            return None;
        }
        giphy_media_uri(&url)?;
        let preview = gif_path(&cache(dirs).ok()?, &id, &extension);
        Some((preview, picker_gif_path(dirs, &id), dirs.clone()))
    });
    let Some((path, send_path, dirs)) = paths else {
        w.ui.emit(Event::GifAnimated { id, path: None });
        return;
    };
    let selected = send_path.filter(|path| !valid_gif_cache(path, "mp4"));
    let preview_cached = valid_gif_cache(&path, &extension);
    if preview_cached && selected.is_none() {
        w.ui.emit(Event::GifAnimated {
            id,
            path: Some(path),
        });
        return;
    }
    let ui = owned_ui(w);
    tokio::task::spawn_blocking(move || {
        let current = || session.rendition(&id, &url, &extension).as_ref() == Some(&rendition);
        if !current() {
            return;
        }
        let path = if preview_cached {
            Some(path)
        } else {
            fetch_gif(&url, &path)
        };
        if let Some(send_path) = selected
            && current()
        {
            let eligible = || current() && picker_gif_path(&dirs, &id).as_ref() == Some(&send_path);
            prepare_send(
                &session,
                &id,
                &send_path,
                &rendition,
                path.as_deref(),
                eligible,
                download_giphy_mp4,
            );
        }
        if current() {
            ui.emit(Event::GifAnimated { id, path });
        }
    });
}

fn prepare_send(
    session: &Session,
    id: &str,
    send_path: &Path,
    rendition: &Renditions,
    preview: Option<&Path>,
    eligible: impl Fn() -> bool,
    download: impl FnOnce(&str) -> Option<Vec<u8>>,
) -> bool {
    let job = session.cache_job(id);
    let _in_progress = job.lock().unwrap();
    if !eligible() {
        return false;
    }
    if valid_gif_cache(send_path, "mp4") {
        return true;
    }
    let cached = if rendition.preview_extension == "mp4"
        && rendition.preview_url == rendition.send_url
        && let Some(preview) = preview
        && valid_gif_cache(preview, "mp4")
    {
        let mut bytes = Vec::new();
        fs::File::open(preview)
            .and_then(|file| file.take(GIF_MP4_LIMIT + 1).read_to_end(&mut bytes))
            .ok()
            .filter(|&size| size as u64 <= GIF_MP4_LIMIT && bytes.get(4..8) == Some(b"ftyp"))
            .map(|_| bytes)
    } else {
        None
    };
    let Some(bytes) = cached.or_else(|| download(&rendition.send_url)) else {
        return false;
    };
    bytes.len() as u64 <= GIF_MP4_LIMIT
        && bytes.get(4..8) == Some(b"ftyp")
        && eligible()
        && store_gif(send_path, &bytes).is_some()
        && valid_gif_cache(send_path, "mp4")
}

fn cache(dirs: &AccountDirs) -> io::Result<PathBuf> {
    let mut dir = dirs.cache.clone();
    if !plain_metadata(&dir)?.is_dir() {
        return Err(io::Error::other("Invalid account cache directory"));
    }
    for part in ["gifs", "baileys"] {
        dir.push(part);
        match fs::create_dir(&dir) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        if !plain_metadata(&dir)?.is_dir() {
            return Err(io::Error::other("Invalid GIF cache directory"));
        }
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANIMATION: &str = "https://media2.giphy.com/media/sample/200w.webp";
    const MAIN: &str = "https://media2.giphy.com/media/sample/200w.mp4";
    const MP4_HEADER: &[u8] = b"\x00\x00\x00\x0cftypisom";
    const CHAT: &str = "10000001@s.whatsapp.net";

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

    fn approved_picker(
        w: &mut Worker<'_>,
        root: &Path,
    ) -> (Gif, tokio::sync::mpsc::UnboundedReceiver<Command>) {
        let dirs = crate::paths::AppDirs::under(root).as_account();
        dirs.ensure().unwrap();
        cache(&dirs).unwrap();
        w.dirs = Some(dirs);
        w.link = LinkStatus::Connected;
        let (deferred, commands) = tokio::sync::mpsc::unbounded_channel();
        w.deferred = Some(deferred);
        let gif = Gif {
            id: "fixture".into(),
            still: None,
            animated: None,
            animated_source: Some((ANIMATION.into(), "webp".into())),
            mp4: MAIN.into(),
            width: 320,
            height: 160,
        };
        w.local.gif_session.begin_search(1, 0);
        w.local.gif_session.remember(
            1,
            &GifPage {
                gifs: vec![gif.clone()],
                next_offset: None,
            },
        );
        (gif, commands)
    }

    #[tokio::test]
    async fn early_click_forwards_its_exact_command_once_even_if_the_cache_then_disappears() {
        let directory = tempfile::tempdir().unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let (gif, mut commands) = approved_picker(&mut w, directory.path());
        let quote = Some(ReplyTarget {
            id: "quoted".into(),
            chat: Some("source@g.us".into()),
        });
        let (started, entered) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        assert!(
            send_with(&w, CHAT.into(), gif.clone(), quote.clone(), move |url| {
                assert_eq!(url, MAIN);
                started.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                Some(MP4_HEADER.to_vec())
            })
            .is_none()
        );
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(
            send_with(&w, CHAT.into(), gif.clone(), quote.clone(), |_| {
                panic!("duplicate click while preparing");
            })
            .is_none()
        );
        release.send(()).unwrap();
        let replay = timeout(Duration::from_secs(3), commands.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(
            send_with(&w, CHAT.into(), gif.clone(), quote.clone(), |_| {
                panic!("new command must not consume the queued callback");
            })
            .is_none()
        );
        let cached = picker_gif_path(w.dirs.as_ref().unwrap(), &gif.id).unwrap();
        assert_eq!(fs::read(&cached).unwrap(), MP4_HEADER);
        fs::remove_file(cached).unwrap();
        w.local.gif_session.begin_search(2, 0);
        assert!(matches!(
            super::super::command(&mut w, replay).unwrap(),
            Some(Command::SendGif { chat, gif: original, quoting })
                if chat == CHAT && original == gif && quoting == quote
        ));
        assert!(commands.try_recv().is_err());
        assert!(received.try_recv().is_err());
    }

    #[tokio::test]
    async fn preparation_failure_is_visible_and_never_queues_a_send() {
        let directory = tempfile::tempdir().unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let (gif, mut commands) = approved_picker(&mut w, directory.path());
        let quote = Some(ReplyTarget::from("original"));
        assert!(send_with(&w, CHAT.into(), gif, quote.clone(), |_| None).is_none());
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::SendRefused { chat, quoting, unsent: Unsent::Gif, reason: Refusal::Unavailable }
                if chat == CHAT && quoting == quote
        ));
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::Error(message) if message.contains("Could not send the GIF")
        ));
        assert!(commands.try_recv().is_err());
        assert!(w.local.gif_session.pending_sends.lock().unwrap().is_empty());
    }

    #[test]
    fn a_different_url_on_an_approved_host_does_not_authorize_a_send() {
        let directory = tempfile::tempdir().unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let (mut gif, mut commands) = approved_picker(&mut w, directory.path());
        gif.mp4 = "https://media2.giphy.com/media/another-id/200w.mp4".into();
        assert!(
            send_with(&w, CHAT.into(), gif, None, |_| {
                panic!("unapproved rendition must not be fetched");
            })
            .is_none()
        );
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::SendRefused {
                unsent: Unsent::Gif,
                reason: Refusal::Unavailable,
                ..
            }
        ));
        assert!(commands.try_recv().is_err());
    }

    #[tokio::test]
    async fn a_closed_connection_cannot_forward_its_preparation_into_a_new_channel() {
        let directory = tempfile::tempdir().unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let (gif, mut old_commands) = approved_picker(&mut w, directory.path());
        let (started, entered) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        assert!(
            send_with(&w, CHAT.into(), gif.clone(), None, move |_| {
                started.send(()).unwrap();
                blocked.recv_timeout(Duration::from_secs(3)).unwrap();
                Some(MP4_HEADER.to_vec())
            })
            .is_none()
        );
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        old_commands.close();
        let (replacement, mut new_commands) = tokio::sync::mpsc::unbounded_channel();
        w.deferred = Some(replacement);
        release.send(()).unwrap();
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::SendRefused {
                unsent: Unsent::Gif,
                reason: Refusal::Offline,
                ..
            }
        ));
        assert!(old_commands.try_recv().is_err());
        assert!(new_commands.try_recv().is_err());
        assert!(
            !picker_gif_path(w.dirs.as_ref().unwrap(), &gif.id)
                .unwrap()
                .exists()
        );
    }

    #[test]
    fn missing_key_returns_the_matching_request_without_network() {
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let result = super::super::command(
            &mut w,
            Command::SearchGifs {
                query: "fixture".into(),
                key: " ".into(),
                offset: 24,
                request: 7,
            },
        )
        .unwrap();
        assert!(result.is_none());
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::Gifs { query, offset: 24, request: 7, results: Err(GifError { bad_key: true, .. }) }
                if query == "fixture"
        ));
    }

    #[test]
    fn gallery_urls_reject_non_cdn_hosts_userinfo_and_nonstandard_ports() {
        assert!(giphy_media_uri(ANIMATION).is_some());
        assert!(giphy_media_uri("https://I.GIPHY.COM:443/media/a.mp4").is_some());
        for url in [
            "http://media2.giphy.com/media/a.mp4",
            "https://media2.giphy.com.example.invalid/media/a.mp4",
            "https://media2.giphy.com@example.invalid/media/a.mp4",
            "https://user@media2.giphy.com/media/a.mp4",
            "https://media2.giphy.com:8443/media/a.mp4",
            "https://api.giphy.com/media/a.mp4",
            "https://127.0.0.1/a.mp4",
            "file:///tmp/a.mp4",
        ] {
            assert!(giphy_media_uri(url).is_none(), "{url}");
        }
    }

    #[test]
    fn a_cached_preview_is_account_local_and_bad_inputs_return_no_file() {
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path()).as_account();
        dirs.ensure().unwrap();
        let other = crate::paths::AppDirs::under(&directory.path().join("other")).as_account();
        other.ensure().unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        let (gif, _deferred) = approved_picker(&mut w, directory.path());
        let cached = gif_path(&cache(&dirs).unwrap(), "fixture", "webp");
        assert_ne!(cached, gif_path(&cache(&other).unwrap(), "fixture", "webp"));
        // Only file recognition is under test; no decoder or network is invoked.
        fs::write(&cached, b"RIFF\x04\x00\x00\x00WEBP").unwrap();
        fs::write(picker_gif_path(&dirs, &gif.id).unwrap(), MP4_HEADER).unwrap();
        animation(&w, "fixture".into(), ANIMATION.into(), "webp".into());
        assert!(matches!(
            received.try_recv().unwrap(),
            Event::GifAnimated { id, path: Some(path) } if id == "fixture" && path == cached
        ));
        for (id, url, extension) in [
            ("../fixture", ANIMATION, "webp"),
            ("NUL", ANIMATION, "webp"),
            ("fixture", ANIMATION, "../webp"),
            ("fixture", MAIN, "mp4"),
            ("fixture", "https://example.invalid/media/200w.webp", "webp"),
        ] {
            animation(&w, id.into(), url.into(), extension.into());
            assert!(matches!(
                received.try_recv().unwrap(),
                Event::GifAnimated { path: None, .. }
            ));
        }
    }

    #[test]
    fn oversized_or_wrong_format_cached_previews_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("preview.webp");
        fs::write(&file, b"RIFF\x04\x00\x00\x00WEBP").unwrap();
        assert!(!valid_gif_cache(&file, "mp4"));
        assert!(valid_gif_cache(&file, "webp"));
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .unwrap()
            .set_len(8 * 1024 * 1024 + 1)
            .unwrap();
        assert!(!valid_gif_cache(&file, "webp"));
    }

    #[tokio::test]
    async fn requested_mp4_preview_populates_the_approved_send_path_without_refetching() {
        use crate::model::Gif;

        const URL: &str = "https://media2.giphy.com/media/fixture/200w.mp4";
        const MP4_HEADER: &[u8] = b"\x00\x00\x00\x0cftypisom";
        let directory = tempfile::tempdir().unwrap();
        let dirs = crate::paths::AppDirs::under(directory.path()).as_account();
        dirs.ensure().unwrap();
        let (ui, received) = ui();
        let mut w = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        w.dirs = Some(dirs.clone());
        let preview = gif_path(&cache(&dirs).unwrap(), "fixture", "mp4");
        fs::write(&preview, MP4_HEADER).unwrap();
        let send = picker_gif_path(&dirs, "fixture").unwrap();
        let page = GifPage {
            gifs: vec![Gif {
                id: "fixture".into(),
                still: None,
                animated: None,
                animated_source: Some((URL.into(), "mp4".into())),
                mp4: URL.into(),
                width: 200,
                height: 100,
            }],
            next_offset: None,
        };
        let session = &w.local.gif_session;
        session.begin_search(7, 0);
        session.remember(6, &page);
        assert!(session.rendition("fixture", URL, "mp4").is_none());
        session.remember(7, &page);
        assert!(!send.exists(), "search does not populate send files");
        assert!(session.rendition("fixture", ANIMATION, "mp4").is_none());

        animation(&w, "fixture".into(), URL.into(), "mp4".into());
        assert!(matches!(
            received.recv_timeout(Duration::from_secs(3)).unwrap(),
            Event::GifAnimated { id, path: Some(path) } if id == "fixture" && path == preview
        ));
        assert_eq!(fs::read(send).unwrap(), MP4_HEADER);
    }
}
