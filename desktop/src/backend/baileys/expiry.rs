//! Per-message expiry evidence carried by the bridge.
use serde_json::Value;

use crate::archive::{Archive, Result};
use crate::backend::Event;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::backend) enum State {
    Unknown,
    Permanent,
    Disappearing(Option<i64>),
    Kept,
}

impl State {
    pub(in crate::backend) fn from_row(row: &Value) -> Self {
        let value = &row["ephemeral"];
        match value["kind"].as_str() {
            Some("permanent") if value.get("expiresAt").is_none() => Self::Permanent,
            Some("disappearing") => {
                Self::Disappearing(value["expiresAt"].as_i64().filter(|at| *at > 0))
            }
            Some("kept") if value.get("expiresAt").is_none() => Self::Kept,
            _ => Self::Unknown,
        }
    }

    pub(in crate::backend) fn expired_at(self, now: i64) -> bool {
        matches!(self, Self::Disappearing(Some(at)) if at <= now)
    }
}

/// Use the archive's replay barrier and recompute the chat preview after
/// physically removing the message. Collect cache paths before calling this;
/// they can only be removed after the archive commit.
pub(in crate::backend) fn remove(archive: &Archive, chat: &str, id: &str) -> Result<Vec<Event>> {
    archive.delete_message(chat, id)?;
    let mut events = vec![
        Event::MessageDeleted {
            chat: chat.into(),
            id: id.into(),
        },
        Event::ChatSharedChanged(chat.into()),
    ];
    if let Some(row) = archive.chat(chat)? {
        events.push(Event::ChatUpdated(Box::new(row)));
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn missing_or_ambiguous_wire_state_never_confirms_permanence() {
        for row in [
            json!({}),
            json!({"ephemeral": null, "disappearing": 0}),
            json!({"ephemeral": {"kind": "unknown"}}),
            json!({"ephemeral": {"kind": "permanent", "expiresAt": 1}}),
        ] {
            assert_eq!(State::from_row(&row), State::Unknown);
        }
        assert_eq!(
            State::from_row(&json!({"ephemeral": {"kind": "permanent"}})),
            State::Permanent
        );
        assert_ne!(
            State::from_row(&json!({"ephemeral": {"kind": "kept"}})),
            State::Permanent
        );
    }

    #[test]
    fn only_an_exact_valid_deadline_expires() {
        let state = State::from_row(&json!({"ephemeral": {"kind": "disappearing", "expiresAt": 10}}));
        assert!(!state.expired_at(9));
        assert!(state.expired_at(10));
        assert!(
            !State::from_row(&json!({"ephemeral": {"kind": "disappearing", "expiresAt": -1}}))
                .expired_at(10)
        );
    }
}
