//! The Rust side of bridge/src/protocol.ts. Unknown fields are ignored and
//! unknown events are skipped, so a newer bridge keeps working with this app.
use serde::Deserialize;

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub store: String,
    pub baileys: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Media {
    pub mime: Option<String>,
    pub name: Option<String>,
    pub size: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub seconds: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Quote {
    pub id: String,
    pub sender: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub chat: String,
    pub sender: Option<String>,
    pub sender_name: Option<String>,
    pub from_me: bool,
    pub ts: i64,
    pub kind: String,
    pub text: String,
    pub status: u8,
    pub quote: Option<Quote>,
    pub media: Option<Media>,
    pub forwarded: Option<i64>,
    pub album: Option<String>,
    pub thumb: Option<String>,
    pub link: Option<LinkCard>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LinkCard {
    pub url: String,
    pub title: String,
    pub text: Option<String>,
}

/// What a stored message shows before its file or page is here.
#[derive(Debug, Clone, Deserialize)]
pub struct Preview {
    pub chat: String,
    pub id: String,
    pub thumb: Option<String>,
    pub link: Option<LinkCard>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub name: Option<String>,
    pub ts: Option<i64>,
    pub unread: Option<i64>,
    pub pinned: Option<bool>,
    pub muted_until: Option<i64>,
    pub archived: Option<bool>,
    pub disappearing: Option<i64>,
    pub blocked: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MessageId {
    pub chat: String,
    pub id: String,
}

/// A stored message that belongs to an album, or is one.
#[derive(Debug, Clone, Deserialize)]
pub struct AlbumLink {
    pub chat: String,
    pub id: String,
    pub album: Option<String>,
}

/// How often a message that is already stored was forwarded.
#[derive(Debug, Clone, Deserialize)]
pub struct Forwarded {
    pub chat: String,
    pub id: String,
    pub count: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Contact {
    pub id: String,
    pub name: Option<String>,
    pub notify: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StatusUpdate {
    pub chat: String,
    pub id: String,
    pub status: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Origin {
    History,
    Offline,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Link {
    Connecting,
    Pairing,
    Open,
    Offline,
    Unlinked,
    Replaced,
}

#[derive(Debug, Clone, Deserialize)]
pub struct User {
    pub id: String,
    pub name: Option<String>,
    pub username: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum Event {
    Chats { chats: Vec<Chat> },
    Contacts { contacts: Vec<Contact> },
    Messages { messages: Vec<Message>, origin: Origin },
    Status { updates: Vec<StatusUpdate> },
    Edit { chat: String, id: String, text: String },
    Delete { chat: String, id: String },
    Reaction { chat: String, id: String, sender: String, emoji: String },
    ChatGone { chat: String },
    ChatCleared { chat: String },
    Blocklist { chats: Vec<String> },
    Forwarded {
        messages: Vec<Forwarded>,
        #[serde(default, rename = "viewOnce")]
        view_once: Vec<MessageId>,
        #[serde(default)]
        albums: Vec<AlbumLink>,
        #[serde(default)]
        previews: Vec<Preview>,
    },
    Members { chat: String, people: Vec<String> },
    Mark { chat: String, id: String, starred: Option<bool>, pinned: Option<bool>, #[serde(default)] gone: bool },
    Merge { from: String, to: String },
    Connection { state: Link, qr: Option<String>, user: Option<User> },
    History { progress: f64 },
    Typing { chat: String, active: bool },
    #[serde(other)]
    Unknown,
}

/// One line from the bridge.
#[derive(Debug)]
pub enum Line {
    Reply { id: u64, result: Result<serde_json::Value, String> },
    Event { seq: Option<i64>, event: Event },
}

pub fn parse(line: &str) -> Result<Line, serde_json::Error> {
    #[derive(Deserialize)]
    struct Head {
        id: Option<serde_json::Value>,
        seq: Option<i64>,
        ok: Option<serde_json::Value>,
        error: Option<String>,
        event: Option<serde::de::IgnoredAny>,
    }
    let head: Head = serde_json::from_str(line)?;
    // Some events carry an `id` of their own, so `event` decides.
    if head.event.is_some() {
        return Ok(Line::Event { seq: head.seq, event: serde_json::from_str(line)? });
    }
    let result = match head.error {
        Some(e) => Err(e),
        None => Ok(head.ok.unwrap_or_default()),
    };
    Ok(Line::Reply { id: head.id.and_then(|v| v.as_u64()).unwrap_or(0), result })
}
