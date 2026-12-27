//! The preview rejects upstream update helper flags before touching state.

use std::path::Path;
use std::process::{Command, Output};

/// Runs the built executable with every per-user location inside `home`.
fn zapfast(home: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_zapfast"));
    command
        .args(arguments)
        .current_dir(home)
        .env("DAK_DATA", home)
        .env_remove("RUST_LOG");
    for variable in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "XDG_RUNTIME_DIR",
    ] {
        command.env(variable, home);
    }
    command.output().expect("the zapfast executable runs")
}

fn entries(directory: &Path) -> Vec<String> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn upstream_update_flags_are_rejected_before_startup() {
    let home = tempfile::tempdir().unwrap();
    let job = home.path().join("missing").join("handoff.json");
    for flag in ["--apply-update", "--update-receipt", "--update-error"] {
        let output = zapfast(home.path(), &[flag, job.to_str().unwrap()]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "stderr: {stderr}");
        assert!(stderr.contains(flag), "stderr: {stderr}");
        assert!(entries(home.path()).is_empty());
    }
}
