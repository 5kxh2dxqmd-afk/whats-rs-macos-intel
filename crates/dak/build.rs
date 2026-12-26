//! Embeds the Windows icon and, when packaging a release, a compressed archive
//! of the runtime (Node + built bridge) into the executable.
use std::env;
use std::fs;
use std::path::PathBuf;

fn digest(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn embed_bundle() {
    println!("cargo:rerun-if-env-changed=WHATS_RS_BUNDLE_ZIP");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let mut code = String::new();
    let zip = env::var_os("WHATS_RS_BUNDLE_ZIP").map(PathBuf::from).filter(|p| p.is_file());
    if let Some(zip) = zip {
        let zip = fs::canonicalize(&zip).expect("resolve WHATS_RS_BUNDLE_ZIP");
        println!("cargo:rerun-if-changed={}", zip.display());
        let bytes = fs::read(&zip).expect("read bundle archive");
        code.push_str(&format!("pub const BUNDLE_ID: &str = {:?};\n", digest(&bytes)));
        code.push_str(&format!("pub static BUNDLE_ZIP: &[u8] = include_bytes!({:?});\n", zip.to_string_lossy()));
    }
    if code.is_empty() {
        code.push_str("pub const BUNDLE_ID: &str = \"\";\npub static BUNDLE_ZIP: &[u8] = &[];\n");
    }
    fs::write(out.join("bundle.rs"), code).expect("write bundle.rs");
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon.svg");
    embed_bundle();

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "whats-rs");
        res.set("FileDescription", "whats-rs - a native desktop client for WhatsApp");
        res.set("OriginalFilename", "whats-rs.exe");
        res.set("LegalCopyright", "Copyright (c) 2026 Parth Khandelwal");
        let version = env::var("CARGO_PKG_VERSION").unwrap_or_default();
        res.set("FileVersion", &version);
        res.set("ProductVersion", &version);
        res.compile().expect("compile Windows resources");
    }
}
