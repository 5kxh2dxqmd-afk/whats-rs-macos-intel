//! What each operating system does differently.
use std::path::{Path, PathBuf};

/// Where chats and the login are kept.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("DAK_DATA") {
        return d.into();
    }
    let var = |k| std::env::var_os(k).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Application Support"))
    } else {
        var("XDG_DATA_HOME").or_else(|| var("HOME").map(|h| h.join(".local/share")))
    };
    base.unwrap_or_else(|| PathBuf::from(".")).join("Dak")
}

/// Types that show something. Anything else could run something, and came from
/// someone else, so it is only pointed at in its folder.
fn harmless(path: &Path) -> bool {
    const TYPES: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "mp4", "mp3", "ogg", "m4a", "wav", "pdf", "txt", "csv", "docx", "xlsx", "pptx"];
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| TYPES.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn open(path: &str) -> std::io::Result<()> {
    use std::process::Command;
    let path = Path::new(path);
    let folder = path.parent().unwrap_or(path);
    let target = if harmless(path) { path } else { folder };
    let mut c = if cfg!(windows) {
        let mut c = Command::new("explorer.exe");
        if target == folder {
            c.arg(format!("/select,{}", path.display()));
        } else {
            c.arg(target);
        }
        c
    } else {
        let mut c = Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" });
        c.arg(target);
        c
    };
    c.spawn().map(drop)
}

/// Opens a web page in the browser. Anything else a message links to is ignored.
pub fn browse(url: &str) -> std::io::Result<()> {
    let url = if url.starts_with("www.") { format!("https://{url}") } else { url.to_owned() };
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) || url.chars().any(|c| c.is_control() || c.is_whitespace() || c == '"') {
        return Ok(());
    }
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" })
    };
    c.arg(url).spawn().map(drop)
}

#[cfg(windows)]
const APP_ID: &str = "dev.dak.Dak";

/// Windows shows the name of a registered app on notifications.
pub fn register() {
    #[cfg(windows)]
    if let Ok(k) = windows_registry::CURRENT_USER.create(format!("Software\\Classes\\AppUserModelId\\{APP_ID}")) {
        let _ = k.set_string("DisplayName", "Dak");
    }
}

/// `photo` is shown round beside the words, where the system can.
pub fn notify(title: String, body: String, sound: bool, photo: Option<PathBuf>) {
    let body: String = body.chars().take(200).collect();
    std::thread::spawn(move || {
        #[cfg(windows)]
        {
            use tauri_winrt_notification::{IconCrop, Sound, Toast};
            let mut toast = Toast::new(APP_ID).title(&title).text1(&body).sound(sound.then_some(Sound::Default));
            if let Some(photo) = photo.filter(|p| p.is_file()) { toast = toast.icon(&photo, IconCrop::Circular, &title); }
            let _ = toast.show();
        }
        #[cfg(not(windows))]
        let _ = (sound, photo);
        #[cfg(target_os = "linux")]
        let _ = std::process::Command::new("notify-send").args(["--app-name=Dak", "--", &title, &body]).status();
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("osascript")
            .args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", "--", &title, &body])
            .status();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn received_programs_are_never_run() {
        for bad in ["a.exe", "a.bat", "a.js", "a.lnk", "a.pdf.exe", "a", "a.docm", "a.html", "a.scr", "a.svg"] {
            assert!(!harmless(Path::new(bad)), "{bad}");
        }
        assert!(harmless(Path::new("a.PDF")));
    }
}
