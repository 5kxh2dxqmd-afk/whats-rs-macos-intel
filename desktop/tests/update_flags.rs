//! The preview handles update-helper flags before Clap parses the command
//! line and before startup touches any per-user state.

use std::path::Path;
use std::process::{Command, Output};

/// Runs the built executable with every per-user location inside `home`.
fn whats_rs(home: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_whats-rs"));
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
    command.output().expect("the whats-rs executable runs")
}

fn entries(directory: &Path) -> Vec<String> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

fn expected_version() -> String {
    format!("whats-rs {}", env!("CARGO_PKG_VERSION"))
}

#[test]
fn version_and_help_name_the_preview_binary() {
    let home = tempfile::tempdir().unwrap();
    let output = whats_rs(home.path(), &["--version"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert_eq!(stdout.trim_end(), expected_version());
    assert!(entries(home.path()).is_empty());

    let output = whats_rs(home.path(), &["--help"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stderr: {stderr}");
    assert!(stdout.contains("Usage: whats-rs"), "{stdout}");
    assert!(entries(home.path()).is_empty());
}

#[test]
fn the_apply_update_helper_runs_before_app_startup() {
    let home = tempfile::tempdir().unwrap();
    let job = home.path().join("missing").join("handoff.json");
    let output = whats_rs(home.path(), &["--apply-update", job.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "stderr: {stderr}");
    assert!(!stderr.trim().is_empty());
    assert!(entries(home.path()).is_empty());
}

#[test]
fn update_relaunch_flags_are_stripped_before_clap_parses() {
    let home = tempfile::tempdir().unwrap();
    for arguments in [
        vec!["--version", "--update-receipt", "missing-job"],
        vec!["--update-receipt=missing-job", "--version"],
        vec!["--update-error", "restored", "--version"],
        vec!["--update-failure", "failure detail", "--version"],
    ] {
        let output = whats_rs(home.path(), &arguments);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{arguments:?} stderr: {stderr}");
        assert_eq!(stdout.trim_end(), expected_version(), "{arguments:?}");
        assert_eq!(stderr, "", "{arguments:?}");
        assert!(entries(home.path()).is_empty(), "{arguments:?}");
    }
}
