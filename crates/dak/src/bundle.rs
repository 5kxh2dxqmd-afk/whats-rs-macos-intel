//! The runtime embedded in single-file release builds.
//!
//! Release packaging sets `WHATS_RS_BUNDLE_ZIP` before compiling, and `build.rs`
//! embeds a compressed archive of Node, the bundled bridge, its WASM helpers and
//! FFmpeg, which plays and records media.
//! On first launch the archive is unpacked under the user's data folder, so the
//! app runs without a separate installer or a system Node.
use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::ffi::OsString;
use std::sync::OnceLock;
use zip::ZipArchive;

include!(concat!(env!("OUT_DIR"), "/bundle.rs"));

pub struct Runtime {
    pub node: PathBuf,
    pub bridge: PathBuf,
}

fn node_name() -> &'static str {
    if cfg!(windows) { "node.exe" } else { "node" }
}

/// The folder with the FFmpeg programs that came with the app.
static MEDIA: OnceLock<PathBuf> = OnceLock::new();

fn exe(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() }
}

/// Where a program named in e.g. `FFMPEG_PATH`, shipped with the app, or on PATH is.
pub fn tool(name: &str) -> OsString {
    std::env::var_os(format!("{}_PATH", name.to_uppercase()))
        .filter(|p| !p.is_empty())
        .or_else(|| MEDIA.get().map(|dir| dir.join(exe(name))).filter(|p| p.is_file()).map(Into::into))
        .unwrap_or_else(|| name.into())
}

/// Deletes the runtimes of earlier versions. Only for the one running copy.
pub fn tidy(data: &Path) {
    let Ok(all) = fs::read_dir(data.join("bundles")) else { return };
    if BUNDLE_ID.is_empty() { return; }
    for old in all.flatten().filter(|d| d.file_name() != BUNDLE_ID) {
        // Without the marker a half-deleted one is never used again.
        let _ = fs::remove_file(old.path().join("bundle.ok"));
        let _ = fs::remove_dir_all(old.path());
    }
}

fn complete(root: &Path) -> bool {
    root.join("bundle.ok").is_file()
        && fs::metadata(root.join(node_name())).is_ok_and(|m| m.len() > 0)
        && root.join("bridge").join("bridge.mjs").is_file()
        && ["ffmpeg", "ffplay"].iter().all(|t| root.join("media").join(exe(t)).is_file())
}

fn extract(root: &Path) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(root)?;
    let mut archive = ZipArchive::new(Cursor::new(BUNDLE_ZIP))?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let Some(rel) = file.enclosed_name() else { continue };
        let path = root.join(&rel);
        if file.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&path)?;
        io::copy(&mut file, &mut out)?;
        #[cfg(unix)]
        if rel == Path::new(node_name()) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        }
    }
    fs::write(root.join("bundle.ok"), BUNDLE_ID)?;
    Ok(())
}

/// Unpacks the embedded runtime once per build and returns the paths to use.
/// `None` in development builds, where the bridge runs from the source tree.
pub fn materialize(data: &Path) -> Option<Runtime> {
    if BUNDLE_ZIP.is_empty() || BUNDLE_ID.is_empty() {
        return None;
    }
    let root = data.join("bundles").join(BUNDLE_ID);
    let _ = MEDIA.set(root.join("media"));
    let runtime = Runtime { node: root.join(node_name()), bridge: root.join("bridge").join("bridge.mjs") };
    if complete(&root) {
        return Some(runtime);
    }
    let bundles = data.join("bundles");
    fs::create_dir_all(&bundles).ok()?;
    let temp = bundles.join(format!(".tmp-{}-{}", BUNDLE_ID, std::process::id()));
    let _ = fs::remove_dir_all(&temp);
    if extract(&temp).is_err() {
        let _ = fs::remove_dir_all(&temp);
        return None;
    }
    if fs::rename(&temp, &root).is_err() {
        // A concurrent launch (or a partial earlier extraction) may already
        // have populated the destination. Keep it only if every file is whole.
        if complete(&root) {
            let _ = fs::remove_dir_all(&temp);
        } else {
            let _ = fs::remove_dir_all(&root);
            if fs::rename(&temp, &root).is_err() {
                let _ = fs::remove_dir_all(&temp);
                return None;
            }
        }
    }
    complete(&root).then_some(runtime)
}
