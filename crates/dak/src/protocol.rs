//! The Rust side of bridge/src/protocol.ts. Unknown fields are ignored and
//! unknown events are skipped, so a newer bridge keeps working with this app.
use serde::{Deserialize, Serialize};

pub const VERSION: u32 = 1;

fn clear_scope<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Vec<String>>, D::Error> {
    Vec::<String>::deserialize(input).map(Some)
}

/// Optional `send` / `sendFile` key scoped to account and destination.
/// The legacy client omits it; preview sends reuse the wire message ID.
pub const CLIENT_SEND_ID: &str = "clientId";

#[derive(Debug, Clone, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub store: String,
    pub baileys: String,
    pub proxy: Option<PreviewProxyMode>,
    #[serde(rename = "lockedChats")]
    pub locked_chats: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum PreviewProxyMode {
    #[serde(rename = "http-connect-v1")]
    HttpConnectV1,
}

#[derive(Serialize)]
pub struct PreviewProxy<'a> {
    pub mode: PreviewProxyMode,
    pub endpoint: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatLockState {
    Unknown,
    Locked,
    Unlocked,
}

#[derive(Debug, Serialize)]
pub struct SetChatFavorite<'a> {
    pub account: &'a str,
    pub chat: &'a str,
    pub favorite: bool,
}

/// Bounds shared with the desktop migration when seeding verified raw rows.
pub const MAX_RAW_BODY_BYTES: usize = 256 * 1024;
pub const MAX_RAW_BATCH_ROWS: usize = 64;
pub const MAX_RAW_BATCH_BYTES: usize = 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct SeedRawRow<'a> {
    pub chat: &'a str,
    pub id: &'a str,
    pub ts: i64,
    /// Base64 of the exact verified WebMessageInfo bytes.
    pub body: &'a str,
}

#[derive(Debug, Serialize)]
pub struct SeedRaw<'a> {
    pub account: &'a str,
    pub store: &'a str,
    pub rows: Vec<SeedRawRow<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct SeedRawResult {
    pub inserted: u64,
    pub skipped: u64,
}

/// The advanced sendFile form for a document, including files that could
/// otherwise be sent inline. A bridge that accepts only string paths rejects
/// this form before it opens the file.
#[derive(Debug, Serialize)]
pub struct SendDocumentMedia<'a> {
    pub path: DocumentUploadPath<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quote: Option<&'a str>,
}

#[derive(Debug, Serialize)]
pub struct DocumentUploadPath<'a> {
    pub document: &'a str,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Media {
    pub mime: Option<String>,
    pub name: Option<String>,
    pub size: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub seconds: Option<i64>,
    /// The loudness of a voice message, base64.
    pub waveform: Option<String>,
    /// The sticker contains playable audio linked to the same message.
    #[serde(rename = "stickerAudio")]
    pub sticker_audio: Option<bool>,
    #[serde(rename = "motionPhoto")]
    pub motion_photo: Option<bool>,
    #[serde(rename = "stickerPack")]
    pub sticker_pack: Option<StickerPackInfo>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StickerPackInfo {
    pub name: String,
    pub publisher: String,
    pub count: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendStickerPack {
    pub dir: String,
    pub name: String,
    pub emojis: Vec<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedStickerPack {
    pub tray: Option<String>,
    pub stickers: Vec<DownloadedSticker>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadedSticker {
    pub file_name: String,
    pub emojis: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct StickerFavorite {
    pub chat: String,
    pub id: String,
    /// SHA-256 of the local WebP, verified against the bridge's stored source.
    pub hash: String,
    pub favorite: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Quote {
    pub id: String,
    pub sender: Option<String>,
    pub text: String,
}

/// A person mentioned in a message: the raw @user placeholder and their id.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Mention {
    pub id: String,
    pub user: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct InteractiveOption {
    pub title: String,
    pub section: String,
    pub description: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum InteractiveButton {
    Reply { label: String },
    Select { label: String, options: Vec<InteractiveOption> },
}

/// Optional message fields newer clients can read without changing legacy message consumers.
#[derive(Debug, Clone, Deserialize)]
pub struct InteractiveMessage {
    #[serde(flatten)]
    pub message: Message,
    pub interactive: Option<Vec<InteractiveButton>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InteractiveReply {
    pub chat: String,
    pub message: String,
    pub id: String,
    pub button: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choice: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayedReceipt {
    pub chat: String,
    pub id: String,
    pub receipts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Poll {
    pub question: String,
    pub options: Vec<String>,
    pub selectable_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PollResults {
    pub poll: Poll,
    /// Known votes per option, in poll order.
    pub counts: Vec<usize>,
    /// Our selected options, as zero-based indexes.
    pub selected: Vec<usize>,
}

/// Reply to `groupMetadata` or a confirmed public invite join.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSnapshot {
    pub chat: String,
    pub subject: String,
    pub description: String,
    pub people: Vec<String>,
    pub admins: Vec<String>,
    pub creators: Vec<String>,
    pub admin: bool,
    pub locked: bool,
    pub announce: bool,
    pub members_add: bool,
    pub approval: bool,
    pub timer: u32,
    pub parent: Option<String>,
    pub community: bool,
    pub community_announcement: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupParticipantResult {
    pub id: String,
    pub status: u16,
}

/// Reply to the participating community browse RPC.
#[derive(Debug, Clone, Deserialize)]
pub struct CommunityList {
    pub communities: Vec<CommunityOverview>,
    /// Older bridge bundles only support browsing.
    #[serde(default, rename = "subgroupJoin")]
    pub subgroup_join: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommunityOverview {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub participant_count: Option<u32>,
    /// `None` means the subgroup lookup did not produce an authoritative list.
    pub subgroups: Option<Vec<CommunitySubgroup>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommunitySubgroup {
    pub id: String,
    pub name: Option<String>,
    pub participant_count: Option<u32>,
    pub is_default_subgroup: Option<bool>,
    pub is_general_chat: Option<bool>,
    pub is_hidden_group: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommunitySubgroupTarget {
    pub parent: String,
    pub child: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommunitySubgroupJoin {
    #[serde(flatten)]
    pub target: CommunitySubgroupTarget,
    pub approval: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum CommunitySubgroupStatus {
    Ready { subject: String, approval: bool },
    Pending,
    Joined { group: GroupSnapshot },
}

#[derive(Debug, Clone, Deserialize)]
pub struct GroupInvitePreview {
    pub chat: String,
    pub subject: String,
    pub description: Option<String>,
    pub members: Option<usize>,
    pub approval: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupInviteCard {
    pub name: Option<String>,
    pub expires_at: Option<i64>,
    pub can_join: bool,
}

/// Groups RPC consumers can opt in without changing the older engine's event handling.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum GroupActionEvent {
    GroupChanged {
        chat: String,
        #[serde(default)]
        left: bool,
        #[serde(default)]
        rejoined: bool,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryRequest {
    pub request_id: String,
}

/// The timed-pin view of a `mark` frame. Legacy marks omit timing.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinMark {
    pub chat: String,
    pub id: String,
    pub pinned: bool,
    /// Unix seconds when WhatsApp filed the pin or unpin.
    pub pinned_at: Option<i64>,
    /// Pin duration in seconds: 86,400, 604,800 or 2,592,000.
    pub pin_duration: Option<i64>,
}

/// Additive events for clients supporting on-demand history and polls. The legacy
/// event parser skips these until its consumers opt in.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum ChatActionEvent {
    PollResults { chat: String, id: String, #[serde(flatten)] results: PollResults },
    HistoryPage { #[serde(rename = "requestId")] request_id: String },
}

/// Mentions recovered for a message stored before the app understood them.
#[derive(Debug, Clone, Deserialize)]
pub struct MentionUpdate {
    pub chat: String,
    pub id: String,
    pub mentions: Vec<Mention>,
}

/// Per-message state. Never infer permanence from a missing value.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MessageEphemeral {
    Permanent,
    Disappearing {
        #[serde(rename = "expiresAt")]
        expires_at: Option<i64>,
    },
    Kept,
    #[serde(other)]
    Unknown,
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
    pub ephemeral: Option<MessageEphemeral>,
    pub kind: String,
    pub text: String,
    pub status: u8,
    pub quote: Option<Quote>,
    pub media: Option<Media>,
    pub forwarded: Option<i64>,
    pub album: Option<String>,
    pub thumb: Option<String>,
    pub link: Option<LinkCard>,
    pub group_invite: Option<GroupInviteCard>,
    /// People mentioned in `text`, whose raw @number placeholders are shown as names.
    #[serde(default)]
    pub mentions: Option<Vec<Mention>>,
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

/// The registration result, with an independent save outcome when requested.
#[derive(Debug, Clone, Deserialize)]
pub struct ContactCheck {
    pub jid: Option<String>,
    pub saved: Option<bool>,
}

/// A confirmed WhatsApp contact may use a different canonical id after sync.
#[derive(Debug, Clone, Deserialize)]
pub struct SavedContact {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StatusUpdate {
    pub chat: String,
    pub id: String,
    pub status: u8,
}

/// A 24-hour status post, independent of message delivery ticks.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Story {
    pub id: String,
    pub sender: String,
    pub sender_name: Option<String>,
    pub from_me: bool,
    pub ts: i64,
    pub kind: String,
    pub text: String,
    pub media: Option<Media>,
    pub background: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum StoryEvent {
    StatusPosts { posts: Vec<Story> },
    StatusRevoked { id: String },
    StatusViewed { id: String },
}

/// When someone got, read or played one of our messages, in Unix seconds.
#[derive(Debug, Clone, Deserialize)]
pub struct Receipt {
    pub chat: String,
    pub id: String,
    pub person: String,
    pub delivered: Option<i64>,
    pub read: Option<i64>,
    pub played: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Waveform {
    pub chat: String,
    pub id: String,
    pub waveform: String,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallPhase {
    Offering,
    Ringing,
    Waiting,
    Connecting,
    Active,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CallDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CallDeviceKind {
    Microphone,
    Speaker,
    Camera,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CallDeviceChoices {
    pub microphone: Option<String>,
    pub speaker: Option<String>,
    pub camera: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CallDeviceState {
    pub selected: CallDeviceChoices,
    pub unavailable: Vec<CallDeviceKind>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CallDevice {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CallDeviceList {
    pub microphones: Vec<CallDevice>,
    pub speakers: Vec<CallDevice>,
    pub cameras: Vec<CallDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CallParticipant {
    pub id: String,
    pub joined: bool,
    pub video: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallHistoryEntry {
    pub id: String,
    pub chat: Option<String>,
    pub sender: Option<String>,
    pub from_me: bool,
    pub ts: i64,
    pub video: bool,
    pub group: bool,
    pub participants: Option<u32>,
    pub duration: u64,
    pub outcome: String,
    pub source: String,
}

/// A WhatsApp call. Live event; never stored.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallInfo {
    pub id: String,
    pub chat: Option<String>,
    pub direction: CallDirection,
    #[serde(default)]
    pub group: bool,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub video_on: bool,
    #[serde(default)]
    pub muted: bool,
    /// Whether playback is muted locally.
    pub speaker_muted: Option<bool>,
    pub remote_video: Option<bool>,
    pub caller: Option<String>,
    pub participants: Option<Vec<CallParticipant>>,
    pub devices: Option<CallDeviceState>,
    pub phase: CallPhase,
    pub name: Option<String>,
    pub since: Option<i64>,
    #[serde(default)]
    pub upgrade: bool,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeleteReason {
    Revoke,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
pub enum Event {
    CallHistory { entries: Vec<CallHistoryEntry>, backfill: bool },
    Chats { chats: Vec<Chat> },
    Contacts { contacts: Vec<Contact> },
    Messages { messages: Vec<Message>, origin: Origin },
    Status { updates: Vec<StatusUpdate> },
    Receipts { updates: Vec<Receipt> },
    Edit { chat: String, id: String, text: String, #[serde(default)] mentions: Option<Vec<Mention>> },
    Delete { chat: String, id: String, reason: Option<DeleteReason> },
    Reaction { chat: String, id: String, sender: String, emoji: String },
    ChatGone { chat: String },
    ChatCleared { chat: String },
    ChatClearRange {
        chat: String,
        through: i64,
        #[serde(rename = "keepStarred")]
        keep_starred: bool,
        #[serde(default, deserialize_with = "clear_scope")]
        scope: Option<Vec<String>>,
    },
    Blocklist { chats: Vec<String> },
    ChatLock { chat: String },
    FavoriteChats { account: String, ids: Vec<String> },
    MotionChanged { chat: String, id: String },
    Forwarded {
        messages: Vec<Forwarded>,
        #[serde(default, rename = "viewOnce")]
        view_once: Vec<MessageId>,
        #[serde(default)]
        albums: Vec<AlbumLink>,
        #[serde(default)]
        previews: Vec<Preview>,
        #[serde(default)]
        mentions: Vec<MentionUpdate>,
        #[serde(default)]
        waveforms: Vec<Waveform>,
    },
    Members { chat: String, people: Vec<String> },
    Mark { chat: String, id: String, starred: Option<bool>, pinned: Option<bool>, #[serde(default)] gone: bool },
    Merge { from: String, to: String },
    Connection { state: Link, qr: Option<String>, user: Option<User> },
    LinkPreviewsDisabled { disabled: bool },
    FavoriteChatsAvailable { account: String, available: bool },
    History { progress: Option<f64> },
    PhotoChanged { chat: String, removed: bool },
    /// Someone in the chat is online, typing, or both, plus when they were last
    /// seen (Unix seconds, when WhatsApp shares it). Live only; never stored.
    Presence {
        chat: String,
        online: bool,
        #[serde(default)]
        typing: bool,
        #[serde(default, rename = "lastSeen")]
        last_seen: Option<i64>,
        #[serde(default)]
        recording: bool,
        participant: Option<String>,
    },
    Call { call: CallInfo },
    /// `stream` is "local" for our camera's self-view, otherwise the other side's video.
    CallVideo { id: String, jpeg: String, #[serde(default)] stream: String, from: Option<String> },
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn force_document_contract_has_no_legacy_string_path() {
        let media = SendDocumentMedia {
            path: DocumentUploadPath { document: "fixture.gif" },
            quote: Some("quote-id"),
        };
        let value = serde_json::to_value(media).unwrap();
        assert_eq!(value, serde_json::json!({
            "path": {"document": "fixture.gif"}, "quote": "quote-id"
        }));
        assert!(value["path"].as_str().is_none());
    }

    #[test]
    fn link_preview_permission_is_live_and_requires_a_boolean() {
        assert!(matches!(
            parse(r#"{"event":"linkPreviewsDisabled","disabled":false}"#).unwrap(),
            Line::Event { seq: None, event: Event::LinkPreviewsDisabled { disabled: false } }
        ));
        assert!(parse(r#"{"event":"linkPreviewsDisabled"}"#).is_err());
    }

    #[test]
    fn missing_message_ephemeral_state_stays_unknown() {
        let mut row = serde_json::json!({
            "id": "fixture", "chat": "fixture-chat", "fromMe": false,
            "ts": 100, "kind": "text", "text": "synthetic", "status": 3
        });
        let legacy: Message = serde_json::from_value(row.clone()).unwrap();
        assert_eq!(legacy.ephemeral, None);
        row["ephemeral"] = serde_json::json!({"kind": "disappearing", "expiresAt": 160});
        let current: Message = serde_json::from_value(row).unwrap();
        assert_eq!(
            current.ephemeral,
            Some(MessageEphemeral::Disappearing { expires_at: Some(160) })
        );
    }

    #[test]
    fn chat_lock_evidence_and_unknown_verification_parse_separately() {
        let older: Hello = serde_json::from_str(
            r#"{"protocol":1,"store":"fixture","baileys":"7.3.1"}"#,
        ).unwrap();
        assert!(older.locked_chats.is_none());
        let current: Hello = serde_json::from_str(
            r#"{"protocol":1,"store":"fixture","baileys":"7.3.1","lockedChats":[]}"#,
        ).unwrap();
        assert_eq!(current.locked_chats, Some(Vec::new()));
        assert!(matches!(
            parse(r#"{"event":"chatLock","seq":51,"chat":"100000001@lid"}"#).unwrap(),
            Line::Event { seq: Some(51), event: Event::ChatLock { chat } } if chat == "100000001@lid"
        ));
        assert_eq!(
            serde_json::from_str::<ChatLockState>(r#""unknown""#).unwrap(),
            ChatLockState::Unknown
        );
        assert!(serde_json::from_str::<ChatLockState>("false").is_err());
    }

    #[test]
    fn favorite_snapshot_and_live_availability_have_separate_frames() {
        assert!(matches!(
            parse(r#"{"event":"favoriteChats","seq":52,"account":"100@lid","ids":[]}"#).unwrap(),
            Line::Event { seq: Some(52), event: Event::FavoriteChats { account, ids } }
                if account == "100@lid" && ids.is_empty()
        ));
        assert!(matches!(
            parse(r#"{"event":"favoriteChatsAvailable","account":"100@lid","available":false}"#).unwrap(),
            Line::Event { seq: None, event: Event::FavoriteChatsAvailable { account, available: false } }
                if account == "100@lid"
        ));
    }

    #[test]
    fn delete_reasons_keep_a_plain_delete_backward_compatible() {
        for (frame, expected) in [
            (r#"{"event":"delete","chat":"c","id":"m","reason":"revoke"}"#, "revoke"),
            (r#"{"event":"delete","chat":"c","id":"m"}"#, "plain"),
            (r#"{"event":"delete","chat":"c","id":"m","reason":"future"}"#, "plain"),
        ] {
            let Event::Delete { reason, .. } = serde_json::from_str(frame).unwrap() else {
                panic!("expected a delete frame");
            };
            let kind = match reason {
                Some(DeleteReason::Revoke) => "revoke",
                Some(DeleteReason::Unknown) | None => "plain",
            };
            assert_eq!(kind, expected);
        }
    }

    #[test]
    fn pin_timing_is_additive_to_mark_frames() {
        let timed = r#"{"event":"mark","chat":"1@s.whatsapp.net","id":"m","pinned":true,"pinnedAt":123,"pinDuration":86400}"#;
        let mark: PinMark = serde_json::from_str(timed).unwrap();
        assert_eq!(mark.pinned_at, Some(123));
        assert_eq!(mark.pin_duration, Some(86_400));
        assert!(matches!(serde_json::from_str::<Event>(timed).unwrap(), Event::Mark { pinned: Some(true), .. }));

        let legacy: PinMark = serde_json::from_str(
            r#"{"event":"mark","chat":"1@s.whatsapp.net","id":"m","pinned":true}"#,
        ).unwrap();
        assert_eq!(legacy.pinned_at, None);
        assert_eq!(legacy.pin_duration, None);
    }

    #[test]
    fn call_events_parse_with_their_optional_fields() {
        let line = r#"{"event":"call","call":{"id":"C1","chat":"1@s.whatsapp.net","direction":"incoming","group":false,"video":true,"videoOn":false,"muted":false,"phase":"ringing","name":"Meera"}}"#;
        let Ok(Line::Event { event: Event::Call { call }, .. }) = parse(line) else { panic!("call event must parse") };
        assert_eq!(call.id, "C1");
        assert_eq!(call.chat.as_deref(), Some("1@s.whatsapp.net"));
        assert_eq!(call.direction, CallDirection::Incoming);
        assert!(call.video && !call.video_on && !call.upgrade);
        assert_eq!(call.phase, CallPhase::Ringing);
        assert_eq!(call.name.as_deref(), Some("Meera"));

        let ended = r#"{"event":"call","call":{"id":"C1","direction":"outgoing","phase":"ended","upgrade":true,"reason":"remote_declined","detail":"x","since":12}}"#;
        let Ok(Line::Event { event: Event::Call { call }, .. }) = parse(ended) else { panic!("ended call event must parse") };
        assert_eq!(call.phase, CallPhase::Ended);
        assert!(call.upgrade);
        assert_eq!(call.reason.as_deref(), Some("remote_declined"));
        assert_eq!(call.since, Some(12));
    }

    #[test]
    fn call_video_events_and_unknown_events_are_separated() {
        let frame = r#"{"event":"callVideo","id":"C1","jpeg":"AQID"}"#;
        let Ok(Line::Event { event: Event::CallVideo { id, jpeg, stream, from: None }, .. }) = parse(frame) else { panic!("frame must parse") };
        assert_eq!((id.as_str(), jpeg.as_str(), stream.as_str()), ("C1", "AQID", ""));
        let local = r#"{"event":"callVideo","id":"C1","stream":"local","jpeg":"AQID"}"#;
        assert!(matches!(parse(local), Ok(Line::Event { event: Event::CallVideo { stream, .. }, .. }) if stream == "local"));
        let waiting = r#"{"event":"call","call":{"id":"L1","direction":"outgoing","phase":"waiting"}}"#;
        assert!(matches!(parse(waiting), Ok(Line::Event { event: Event::Call { call }, .. }) if call.phase == CallPhase::Waiting));
        let unknown = r#"{"event":"callSomethingNew","id":"C1"}"#;
        assert!(matches!(parse(unknown), Ok(Line::Event { event: Event::Unknown, .. })));
    }

    #[test]
    fn mentions_and_system_notices_parse_with_their_optional_fields() {
        let line = r#"{"event":"messages","origin":"live","messages":[{"id":"m","chat":"1@s.whatsapp.net","fromMe":false,"ts":1,"kind":"system","text":"pinned a message.","status":3,"mentions":[{"id":"2@s.whatsapp.net","user":"2"}]}]}"#;
        let Ok(Line::Event { event: Event::Messages { messages, .. }, .. }) = parse(line) else { panic!("message event must parse") };
        assert_eq!(messages[0].kind, "system");
        assert_eq!(messages[0].mentions.as_deref(), Some(&[Mention { id: "2@s.whatsapp.net".into(), user: "2".into() }][..]));
        let old = r#"{"event":"messages","origin":"live","messages":[{"id":"m","chat":"1@s.whatsapp.net","fromMe":false,"ts":1,"kind":"text","text":"hi","status":3}]}"#;
        assert!(matches!(parse(old), Ok(Line::Event { event: Event::Messages { messages, .. }, .. }) if messages[0].mentions.is_none()));

        let backfill = r#"{"event":"forwarded","messages":[],"mentions":[{"chat":"1@s.whatsapp.net","id":"m","mentions":[{"id":"2@s.whatsapp.net","user":"2"}]}]}"#;
        let Ok(Line::Event { event: Event::Forwarded { mentions, .. }, .. }) = parse(backfill) else { panic!("forwarded event must parse") };
        assert_eq!(mentions[0].id, "m");
        assert_eq!(mentions[0].mentions[0].user, "2");
        let edit = r#"{"event":"edit","chat":"1@s.whatsapp.net","id":"m","text":"new","mentions":[]}"#;
        assert!(matches!(parse(edit), Ok(Line::Event { event: Event::Edit { mentions: Some(mentions), .. }, .. }) if mentions.is_empty()));
        let old_edit = r#"{"event":"edit","chat":"1@s.whatsapp.net","id":"m","text":"new"}"#;
        assert!(matches!(parse(old_edit), Ok(Line::Event { event: Event::Edit { mentions: None, .. }, .. })));
    }

    #[test]
    fn presence_events_parse_online_typing_and_last_seen() {
        let line = r#"{"event":"presence","chat":"1@s.whatsapp.net","online":true,"typing":true}"#;
        let Ok(Line::Event { event: Event::Presence { chat, online, typing, last_seen, .. }, .. }) = parse(line) else { panic!("presence event must parse") };
        assert_eq!(chat, "1@s.whatsapp.net");
        assert!(online && typing && last_seen.is_none());
        let online_only = r#"{"event":"presence","chat":"1@s.whatsapp.net","online":true}"#;
        assert!(matches!(parse(online_only), Ok(Line::Event { event: Event::Presence { online: true, typing: false, .. }, .. })));
        let away = r#"{"event":"presence","chat":"1@s.whatsapp.net","online":false,"lastSeen":1700000000}"#;
        assert!(matches!(parse(away), Ok(Line::Event { event: Event::Presence { online: false, typing: false, last_seen: Some(1700000000), .. }, .. })));
    }

    #[test]
    fn poll_results_and_history_page_parse() {
        let poll = r#"{"event":"pollResults","seq":42,"chat":"1@s.whatsapp.net","id":"P","poll":{"question":"When?","options":["Monday","Friday"],"selectableCount":1},"counts":[2,1],"selected":[0]}"#;
        let Ok(ChatActionEvent::PollResults { chat, id, results }) = serde_json::from_str(poll) else {
            panic!("poll results must parse");
        };
        assert_eq!((chat.as_str(), id.as_str()), ("1@s.whatsapp.net", "P"));
        assert_eq!(results.poll.selectable_count, 1);
        assert_eq!(results.counts, [2, 1]);
        assert_eq!(results.selected, [0]);
        assert!(matches!(parse(poll), Ok(Line::Event { seq: Some(42), event: Event::Unknown })));
        let page = r#"{"event":"historyPage","requestId":"H"}"#;
        assert!(matches!(serde_json::from_str(page), Ok(ChatActionEvent::HistoryPage { request_id }) if request_id == "H"));
        let request: HistoryRequest = serde_json::from_str(r#"{"requestId":"H"}"#).unwrap();
        assert_eq!(request.request_id, "H");
    }

    #[test]
    fn history_progress_may_be_indeterminate() {
        let progress = r#"{"event":"history","progress":42}"#;
        assert!(matches!(parse(progress), Ok(Line::Event { event: Event::History { progress: Some(value) }, .. }) if value == 42.0));
        let indeterminate = r#"{"event":"history","progress":null}"#;
        assert!(matches!(parse(indeterminate), Ok(Line::Event { event: Event::History { progress: None }, .. })));
    }
}
