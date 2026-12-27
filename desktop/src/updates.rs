//! Update UI state. The preview has no in-app update source.

pub use fastframe_update::{
    CHECK_INTERVAL, DownloadState, Installation, Kind, Prepared, Release, Source, Unsupported,
};

pub(crate) const ENABLED: bool = false;
pub(crate) const DISABLED: &str = "In-app updates are disabled for the whats-rs preview.";

/// How the last check for a newer release went. A release it found is
/// `App::update`, which outlives later checks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CheckState {
    /// No check has finished since ZapFast started.
    #[default]
    Unchecked,
    Checking,
    /// GitHub answered.
    Checked,
    /// GitHub could not be asked, and why.
    Failed(String),
}
