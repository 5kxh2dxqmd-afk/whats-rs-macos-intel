//! Local helpers used by the Baileys backend and the legacy regression suite.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::LinkStatus;
use crate::model::{Gif, GifError, GifPage};

#[path = "link_preview.rs"]
mod link_preview;

pub(super) async fn fetch_link_preview(url: String) -> Option<crate::model::ComposedPreview> {
    link_preview::fetch(url).await
}

pub(super) fn link_preview_host_allowed(url: &reqwest::Url) -> bool {
    link_preview::literal_host_allowed(url)
}

/// The link state for an archive that could not be opened: whether its key is
/// lost is read from the reason as written, before it is translated.
pub(super) fn archive_status(locale: crate::i18n::Locale, error: &anyhow::Error) -> LinkStatus {
    let said = archive_failure(locale, error);
    let key_lost = error.chain().any(|cause| {
        matches!(
            cause.to_string().as_str(),
            "The archive is encrypted but its OS keyring key is missing. Restore the original keyring; the archive has not been changed"
                | "The archive key in the OS keyring is invalid"
                | "The archive could not be unlocked with its OS keyring key"
        )
    });
    if key_lost {
        LinkStatus::KeyLost(said)
    } else {
        LinkStatus::Failed(said)
    }
}

/// Why the archive could not be opened, said in the interface's language.
/// The archive and the keyring name their reasons in English, since they
/// have no language, each link of the failure's chain on its own as the chain
/// is shown. What the system wrote stays as it came.
pub(super) fn archive_failure(locale: crate::i18n::Locale, error: &anyhow::Error) -> String {
    error
        .chain()
        .map(|cause| {
            match cause.to_string().as_str() {
                "Archive has no parent directory" => crate::i18n::gettext(
                    locale,
                    "Archive has no parent directory",
                ),
                "The OS keyring could not open whats-rs's archive key" => crate::i18n::gettext(
                    locale,
                    "The OS keyring could not open whats-rs's archive key",
                ),
                "Unlock your OS keyring and restart whats-rs" => crate::i18n::gettext(
                    locale,
                    "Unlock your OS keyring and restart whats-rs",
                ),
                "Invalid Dak backup folder name" => crate::i18n::gettext(
                    locale,
                    "Invalid Dak backup folder name",
                ),
                "The Dak backup already has a recovery key" => crate::i18n::gettext(
                    locale,
                    "The Dak backup already has a recovery key",
                ),
                "The archive key in the OS keyring is invalid" => crate::i18n::gettext(
                    locale,
                    "The archive key in the OS keyring is invalid",
                ),
                "The archive is encrypted but its OS keyring key is missing. Restore the original keyring; the archive has not been changed" => {
                    crate::i18n::gettext(
                        locale,
                        "The archive is encrypted but its OS keyring key is missing. Restore the original keyring; the archive has not been changed",
                    )
                }
                "Windows Credential Manager is full. Remove entries you no longer need in Credential Manager and try again" => {
                    crate::i18n::gettext(
                        locale,
                        "Windows Credential Manager is full. Remove entries you no longer need in Credential Manager and try again",
                    )
                }
                "Could not generate an archive key" => crate::i18n::gettext(
                    locale,
                    "Could not generate an archive key",
                ),
                "Could not save the archive key in the OS keyring" => crate::i18n::gettext(
                    locale,
                    "Could not save the archive key in the OS keyring",
                ),
                "Could not verify the saved archive key" => crate::i18n::gettext(
                    locale,
                    "Could not verify the saved archive key",
                ),
                "The OS keyring did not retain the archive key" => crate::i18n::gettext(
                    locale,
                    "The OS keyring did not retain the archive key",
                ),
                "This build does not support encrypted archives" => crate::i18n::gettext(
                    locale,
                    "This build does not support encrypted archives",
                ),
                "The archive could not be unlocked with its OS keyring key" => crate::i18n::gettext(
                    locale,
                    "The archive could not be unlocked with its OS keyring key",
                ),
                "Close other programs using the archive before migrating it" => crate::i18n::gettext(
                    locale,
                    "Close other programs using the archive before migrating it",
                ),
                "Archive path is not UTF-8" => {
                    crate::i18n::gettext(locale, "Archive path is not UTF-8")
                }
                "The encrypted archive failed its integrity check" => crate::i18n::gettext(
                    locale,
                    "The encrypted archive failed its integrity check",
                ),
                "Could not replace the archive with its encrypted copy" => crate::i18n::gettext(
                    locale,
                    "Could not replace the archive with its encrypted copy",
                ),
                "Could not verify the copied archive key" => crate::i18n::gettext(
                    locale,
                    "Could not verify the copied archive key",
                ),
                "The OS keyring did not retain the copied archive key" => crate::i18n::gettext(
                    locale,
                    "The OS keyring did not retain the copied archive key",
                ),
                written => std::borrow::Cow::Borrowed(written),
            }
            .into_owned()
        })
        .collect::<Vec<_>>()
        .join(": ")
}

/// A hidden, per-attempt path in the destination directory, so a verified
/// download can replace the cache file atomically.
pub(super) fn temporary_attachment_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("media");
    path.with_file_name(format!(".{name}.{:016x}.part", rand::random::<u64>()))
}

/// Creates an exclusive temporary file, retrying a vanishingly unlikely name
/// collision without ever opening another download's staging file.
pub(super) fn temporary_attachment_file(path: &Path) -> Result<(PathBuf, std::fs::File), String> {
    for _ in 0..8 {
        let temporary = temporary_attachment_path(path);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => return Ok((temporary, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    Err("Could not create a unique attachment staging file".to_owned())
}

/// Removes a download's staging file when it ends, whichever way that is:
/// published away (the removal then finds nothing), failed, or cancelled by
/// its deadline, which drops the download without running its error path.
/// The download's writer is dropped first, closing the file, so the removal
/// also works on Windows.
pub(super) struct Staged(pub(super) PathBuf);

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Adds up the files under `dir`, the account's media cache. Downloads still
/// being written (hidden `.part` files) are left out.
pub(super) fn measure_media(dir: &Path) -> io::Result<crate::model::StorageStats> {
    let mut stats = crate::model::StorageStats::default();
    walk_media(dir, &mut |path, metadata| {
        stats.add(path, metadata.len());
        Ok(())
    })?;
    Ok(stats)
}

/// Visits every finished file under `dir`, an absent folder being empty.
pub(super) fn walk_media(
    dir: &Path,
    visit: &mut dyn FnMut(&Path, &std::fs::Metadata) -> io::Result<()>,
) -> io::Result<()> {
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries {
            let entry = entry?;
            let metadata = entry.metadata()?;
            let path = entry.path();
            if metadata.is_dir() {
                folders.push(path);
            } else if metadata.is_file() && !is_staging(&path) {
                visit(&path, &metadata)?;
            }
        }
    }
    Ok(())
}

/// Whether `path` is a download still being written.
fn is_staging(path: &Path) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    name.starts_with('.') && name.ends_with(".part")
}

pub(super) fn sanitize(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Reject the whole extension instead of repairing path syntax or truncating it.
/// This alphabet is safe on both Unix and Windows, regardless of the host OS.
pub(super) fn safe_extension(extension: &str) -> String {
    if extension.is_empty()
        || extension.len() > 16
        || !extension
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return "bin".to_owned();
    }
    extension.to_ascii_lowercase()
}

/// A GIPHY request or GIF thumbnail download must finish within this time.
const GIF_TIMEOUT: Duration = Duration::from_secs(30);

fn percent_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// A search result with its still and animated renditions.
type GifResult = (Gif, Option<String>, Option<(String, &'static str)>);

/// Searches GIPHY and downloads result stills. Animated previews are fetched
/// when their tiles first show. Empty queries list trending GIFs.
pub(super) fn search_gifs(
    locale: crate::i18n::Locale,
    query: &str,
    key: &str,
    dir: &Path,
    offset: usize,
) -> Result<GifPage, GifError> {
    let plain = |message: String| GifError {
        message,
        bad_key: false,
    };
    if key.trim().is_empty() {
        return Err(GifError {
            message: crate::i18n::gettext(locale, "GIF search needs a GIPHY API key.").into_owned(),
            bad_key: true,
        });
    }
    if crate::proxy::preview_proxy_blocks_direct() {
        return Err(GifError {
            message: crate::i18n::gettext(
                locale,
                "GIF search is disabled while using a preview proxy.",
            )
            .into_owned(),
            bad_key: false,
        });
    }
    let key = percent_encode(key.trim());
    let url = if query.trim().is_empty() {
        format!(
            "https://api.giphy.com/v1/gifs/trending?api_key={key}&limit=24&offset={offset}&rating=pg-13"
        )
    } else {
        format!(
            "https://api.giphy.com/v1/gifs/search?api_key={key}&q={}&limit=24&offset={offset}&rating=pg-13",
            percent_encode(query.trim())
        )
    };
    let failure = |reason: &str| {
        plain(
            crate::i18n::gettext(locale, "GIPHY request failed: {error}")
                .replace("{error}", reason),
        )
    };
    let body = match crate::proxy::agent()
        .get(&url)
        .config()
        .timeout_global(Some(GIF_TIMEOUT))
        .max_redirects(0)
        .build()
        .call()
    {
        Ok(mut response) if response.status().is_success() => response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| failure("unreadable or oversized response"))?,
        Ok(response) => return Err(failure(&response.status().as_u16().to_string())),
        // Treat 401 and 403 as API-key failures for the picker.
        Err(ureq::Error::StatusCode(code @ (401 | 403))) => {
            return Err(GifError {
                message: crate::i18n::gettext(locale, "GIPHY rejected the API key (error {code}).")
                    .replace("{code}", &code.to_string()),
                bad_key: true,
            });
        }
        Err(ureq::Error::StatusCode(code)) => return Err(failure(&code.to_string())),
        // Errors may contain the request URI and its API key.
        Err(_) => return Err(failure("could not connect")),
    };
    let json: serde_json::Value = serde_json::from_slice(&body).map_err(|error| {
        plain(
            crate::i18n::gettext(locale, "Invalid GIPHY response: {error}")
                .replace("{error}", &error.to_string()),
        )
    })?;
    if let Some(status) = json["meta"]["status"]
        .as_u64()
        .filter(|status| *status >= 400)
    {
        return Err(GifError {
            message: failure(&status.to_string()).message,
            bad_key: status == 401 || status == 403,
        });
    }
    let data = json["data"]
        .as_array()
        .ok_or_else(|| plain("GIPHY response contained no results".to_owned()))?;
    let mut gifs: Vec<GifResult> = data
        .iter()
        .take(24)
        .filter_map(|item| {
            let id = item["id"]
                .as_str()
                .filter(|id| safe_giphy_id(id))?
                .to_owned();
            let images = &item["images"];
            let pick = |names: &[&str], field: &str| {
                names.iter().find_map(|name| {
                    images[*name][field]
                        .as_str()
                        .filter(|url| giphy_media_uri(url).is_some())
                        .map(str::to_owned)
                })
            };
            let mp4 = pick(&["fixed_width", "downsized_small", "original"], "mp4")?;
            let still = pick(
                &[
                    "fixed_width_small_still",
                    "fixed_width_still",
                    "original_still",
                ],
                "url",
            );
            // A small WebP preview decodes in-process; an MP4 is the fallback.
            let animated = gif_rendition(images)
                .filter(|(url, _)| giphy_media_uri(url).is_some())
                .or_else(|| Some((mp4.clone(), "mp4")));
            let animated_source = animated
                .as_ref()
                .map(|(url, extension)| (url.clone(), (*extension).to_owned()));
            let number = |name: &str| {
                images["fixed_width"][name]
                    .as_str()
                    .and_then(|value| value.parse::<u32>().ok())
                    .unwrap_or(200)
            };
            Some((
                Gif {
                    id,
                    still: None,
                    animated: None,
                    animated_source,
                    mp4,
                    width: number("width"),
                    height: number("height"),
                },
                still,
                animated,
            ))
        })
        .collect();
    std::thread::scope(|scope| {
        for (gif, still, animated) in &mut gifs {
            let still_path = still.as_ref().map(|_| gif_path(dir, &gif.id, "jpg"));
            if let Some(path) = &still_path
                && valid_gif_cache(path, "jpg")
            {
                gif.still = Some(path.clone());
            }
            if let Some((_, extension)) = animated.as_ref() {
                let path = gif_path(dir, &gif.id, extension);
                if valid_gif_cache(&path, extension) {
                    gif.animated = Some(path);
                }
            }
            if still.is_none() || gif.still.is_some() {
                continue;
            }
            let still = still.take();
            let still_slot = &mut gif.still;
            scope.spawn(move || {
                if let Some(url) = still
                    && let Some(path) = still_path
                {
                    *still_slot = fetch_gif(&url, &path);
                }
            });
        }
    });
    Ok(GifPage {
        gifs: gifs.into_iter().map(|(gif, _, _)| gif).collect(),
        next_offset: gif_next_offset(
            query,
            offset,
            data.len(),
            json["pagination"]["total_count"].as_u64(),
        ),
    })
}

/// Where one GIF result's rendition lives in the search cache.
pub(super) fn gif_path(dir: &Path, id: &str, extension: &str) -> PathBuf {
    dir.join(format!("{}.{}", sanitize(id), safe_extension(extension)))
}

pub(super) fn safe_giphy_id(id: &str) -> bool {
    if !(1..=128).contains(&id.len())
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return false;
    }
    let device = id.to_ascii_uppercase();
    !matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !matches!(
            device.as_bytes(),
            [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
        )
}

/// The animated rendition for a result tile: a small WebP, else an MP4.
pub(super) fn gif_rendition(images: &serde_json::Value) -> Option<(String, &'static str)> {
    let pick = |names: &[&str], field: &str| {
        names
            .iter()
            .find_map(|name| images[*name][field].as_str().map(str::to_owned))
    };
    pick(&["fixed_width_small", "fixed_width"], "webp")
        .map(|url| (url, "webp"))
        .or_else(|| pick(&["fixed_width_small", "fixed_width"], "mp4").map(|url| (url, "mp4")))
}

/// Downloads one GIF thumbnail, returning its path once written.
pub(super) fn fetch_gif(url: &str, path: &Path) -> Option<PathBuf> {
    let extension = path.extension()?.to_str()?;
    let bytes = download_giphy(url, gif_cache_limit(extension)?)?;
    if !gif_signature(&bytes, extension) {
        return None;
    }
    store_gif(path, &bytes).filter(|path| valid_gif_cache(path, extension))
}

/// Downloads the picker selection for upload through the usual media pipeline.
pub(super) fn download_giphy_mp4(url: &str) -> Option<Vec<u8>> {
    let bytes = download_giphy(url, GIF_MP4_LIMIT)?;
    gif_signature(&bytes, "mp4").then_some(bytes)
}

pub(super) const GIF_MP4_LIMIT: u64 = 8 * 1024 * 1024;

pub(super) fn giphy_media_uri(url: &str) -> Option<ureq::http::Uri> {
    if url.len() > 4096 {
        return None;
    }
    let uri: ureq::http::Uri = url.parse().ok()?;
    let authority = uri.authority()?;
    if uri.scheme_str() != Some("https") || authority.as_str().contains('@') {
        return None;
    }
    let host = authority.host().to_ascii_lowercase();
    let full_authority = authority.as_str().to_ascii_lowercase();
    if full_authority != host && full_authority.strip_suffix(":443") != Some(host.as_str()) {
        return None;
    }
    let subdomain = host.strip_suffix(".giphy.com")?;
    (matches!(subdomain, "media" | "i")
        || matches!(
            subdomain.as_bytes(),
            [b'm', b'e', b'd', b'i', b'a', b'0'..=b'9']
        ))
    .then_some(uri)
}

fn download_giphy(url: &str, limit: u64) -> Option<Vec<u8>> {
    if crate::proxy::preview_proxy_blocks_direct() {
        return None;
    }
    let uri = giphy_media_uri(url)?;
    let mut response = crate::proxy::agent()
        .get(uri)
        .config()
        .timeout_global(Some(GIF_TIMEOUT))
        .max_redirects(0)
        .build()
        .call()
        .ok()?;
    if !response.status().is_success() {
        return None;
    }
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .ok()
}

fn gif_cache_limit(extension: &str) -> Option<u64> {
    match extension {
        "jpg" => Some(1024 * 1024),
        "webp" | "mp4" => Some(GIF_MP4_LIMIT),
        _ => None,
    }
}

fn gif_signature(bytes: &[u8], extension: &str) -> bool {
    let webp = bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP");
    match extension {
        "jpg" => {
            webp || bytes.starts_with(b"\xff\xd8\xff")
                || bytes.starts_with(b"GIF8")
                || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        }
        "webp" => webp,
        "mp4" => bytes.get(4..8) == Some(b"ftyp"),
        _ => false,
    }
}

pub(super) fn valid_gif_cache(path: &Path, extension: &str) -> bool {
    use std::io::Read;
    let Some(limit) = gif_cache_limit(extension) else {
        return false;
    };
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if !meta.is_file() || meta.len() > limit {
        return false;
    }
    let mut header = [0; 12];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .is_ok()
        && gif_signature(&header, extension)
}

/// Stores a downloaded GIF thumbnail only after all of its bytes are on disk.
pub(super) fn store_gif(path: &Path, bytes: &[u8]) -> Option<PathBuf> {
    let (temporary, mut file) = temporary_attachment_file(path).ok()?;
    let _staged = Staged(temporary.clone());
    let written = file.write_all(bytes);
    drop(file);
    written.ok()?;
    // Windows does not replace an existing destination during rename. A file
    // already at the cache path came from another completed fetch.
    if std::fs::rename(&temporary, path).is_err() && !path.is_file() {
        return None;
    }
    Some(path.to_path_buf())
}

/// API offsets count raw entries, including any without a playable rendition.
pub(super) fn gif_next_offset(
    query: &str,
    offset: usize,
    count: usize,
    total: Option<u64>,
) -> Option<usize> {
    let next = offset.checked_add(count)?;
    let max = if query.trim().is_empty() { 499 } else { 4999 };
    (count > 0 && next <= max && total.map_or(count >= 24, |total| (next as u64) < total))
        .then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_mode_refuses_giphy_before_network() {
        let _lock = crate::proxy::PREVIEW_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct ResetPreview;
        impl Drop for ResetPreview {
            fn drop(&mut self) {
                crate::proxy::configure("");
            }
        }
        let _reset = ResetPreview;
        crate::proxy::configure("http://proxy.invalid:8080");
        assert!(
            download_giphy_mp4("https://media2.giphy.com/media/fixture/200w.mp4").is_none()
        );
        let dir = tempfile::tempdir().unwrap();
        let error = search_gifs(
            crate::i18n::Locale::English,
            "fixture",
            "fixture-key",
            dir.path(),
            0,
        )
        .unwrap_err();
        assert!(!error.bad_key);
        assert!(error.message.contains("preview proxy"), "{}", error.message);
    }
}
