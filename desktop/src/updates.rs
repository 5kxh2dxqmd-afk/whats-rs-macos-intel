//! Self-update from GitHub releases, through fastframe-update.
//!
//! The crate checks for a newer release, refuses package-managed copies,
//! downloads and verifies the update against the publisher signature, and
//! hands it to a helper that installs it and rolls back if it does not start.

pub use fastframe_update::{
    CHECK_INTERVAL, DownloadState, Installation, Kind, Prepared, Release, Source, Unsupported,
    Updater,
};
use fastframe_update::{Prereleases, ReqwestTransport, UpdateConfig};

/// Whether the desktop preview offers in-app updates.
pub(crate) const ENABLED: bool = true;
/// Reported by paths that do not carry update work, such as the legacy worker.
pub(crate) const DISABLED: &str = "In-app updates are unavailable in this build.";

/// How the last check for a newer release went. A release it found is
/// `App::update`, which outlives later checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
    /// No check has finished since the app started.
    #[default]
    Unchecked,
    Checking,
    /// GitHub answered.
    Checked,
    /// GitHub could not be asked, and why.
    Failed(String),
}

/// whats-rs's releases and the names its installations have had.
pub const CONFIG: UpdateConfig = UpdateConfig {
    // Preview builds before the rename ran as zapfast. Those copies, their
    // marker files and older `zapfast <version>` answers stay recognised.
    legacy_names: &["zapfast"],
    // The Inno Setup installer's per-user default folder. It sits beside the
    // always-checked default `Programs/whats-rs/whats-rs.exe` location.
    legacy_windows_installs: &["Programs/whats-rs Preview/whats-rs.exe"],
    publisher_key: Some(include_str!("../assets/update-public-key.hex")),
    // Additional release-signing keys trusted during a rotation. None while
    // the preview uses its first dedicated key.
    additional_publisher_keys: &[],
    // The preview ships as a beta: consider published pre-releases while
    // running one, and stable releases as before.
    prereleases: Prereleases::WhenRunningPrerelease,
    ..UpdateConfig::new(
        "parthkhxndelwal/whats-rs",
        "whats-rs",
        "whats-rs",
        env!("CARGO_PKG_VERSION"),
    )
};

/// An updater on the proxy-aware reqwest client.
///
/// In proxy mode every request uses the configured HTTP CONNECT proxy. A
/// blocked preview proxy configuration refuses updates instead of leaking a
/// direct request; a direct preview may still use a proxy from the
/// environment, just as downloads do.
pub fn updater() -> anyhow::Result<Updater> {
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder();
    match crate::proxy::preview_proxy() {
        Err(reason) => anyhow::bail!("{reason}"),
        Ok(Some(_)) => {
            let Some(proxy) = crate::proxy::reqwest_proxy().map_err(anyhow::Error::msg)? else {
                anyhow::bail!("The configured update proxy is unavailable.");
            };
            builder = builder.proxy(proxy);
        }
        Ok(None) => {
            if let Some(proxy) = crate::proxy::reqwest_proxy().map_err(anyhow::Error::msg)? {
                builder = builder.proxy(proxy);
            }
        }
    }
    Ok(Updater::new(CONFIG, ReqwestTransport::new(builder)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_config_is_valid() {
        CONFIG.validate().unwrap();
        assert_eq!(CONFIG.current_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(CONFIG.repository, "parthkhxndelwal/whats-rs");
        assert_eq!(CONFIG.app_name, "whats-rs");
        assert_eq!(CONFIG.slug, "whats-rs");
        assert_eq!(CONFIG.prereleases, Prereleases::WhenRunningPrerelease);
        assert!(CONFIG.additional_publisher_keys.is_empty());
        let key = CONFIG.publisher_key.expect("a publisher key");
        let key = key.trim();
        assert_eq!(key.len(), 64);
        assert!(
            key.bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        );
    }

    #[test]
    fn the_updater_starts_on_github() {
        let _lock = crate::proxy::PREVIEW_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert!(updater().unwrap().source().is_github());
    }

    #[test]
    fn a_blocked_proxy_does_not_let_updates_go_direct() {
        let _lock = crate::proxy::PREVIEW_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        struct ResetProxy;
        impl Drop for ResetProxy {
            fn drop(&mut self) {
                crate::proxy::configure("");
            }
        }
        let _reset = ResetProxy;
        crate::proxy::configure("https://unsupported.invalid:8443");
        assert!(updater().is_err());
    }

    #[test]
    fn an_http_connect_proxy_is_used_for_updates() {
        let _lock = crate::proxy::PREVIEW_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        struct ResetProxy;
        impl Drop for ResetProxy {
            fn drop(&mut self) {
                crate::proxy::configure("");
            }
        }
        let _reset = ResetProxy;
        crate::proxy::configure("http://127.0.0.1:3128");
        assert!(updater().unwrap().source().is_github());
    }

    #[test]
    fn in_app_updates_are_enabled() {
        assert!(ENABLED);
        assert!(!DISABLED.contains("disabled for the whats-rs preview"));
    }
}
