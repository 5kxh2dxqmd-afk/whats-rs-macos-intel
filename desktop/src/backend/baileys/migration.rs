//! Explicit Dak history import. This module never opens the legacy auth store.
//! The caller supplies proof from the current preview connection and resumes
//! publishing the preview archive only after `import` commits.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use crate::archive::Archive;
use crate::model::{Content, Delivery, Message};
use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use whatsapp_rust::waproto::protobuf::Message as _;
use whatsapp_rust::waproto::whatsapp as wa;

#[path = "migration/backup.rs"]
mod backup;
#[path = "migration/workflow.rs"]
mod workflow;
pub(in crate::backend) use workflow::Step;
pub(super) use workflow::{SeedPending, command, reject, seed_interrupted, seed_response};

const ACCOUNT_KEY: &str = "baileys_account";
const STORE_KEY: &str = "baileys_store";
const CHAT_LOCK_PREFIX: &str = "baileys_chat_lock:";
const MAX_TEXT_BYTES: usize = 128 * 1024;
const MAX_RAW_BYTES: usize = 256 * 1024;
// Keep both bounds aligned with bridge/src/protocol.ts.
const MAX_SEED_ROWS: usize = 64;
const MAX_SEED_BYTES: usize = 1024 * 1024;

/// Populate from a live, verified preview connection and settings, never
/// from user-supplied IDs, a local hello alone, or the legacy profile.
pub(super) struct DestinationProof<'a> {
    pub owner: &'a str,
    pub bridge_store: &'a str,
    pub locked_chats: &'a HashSet<String>,
    pub chat_lock_proof: Option<&'a str>,
}

pub(super) struct Snapshot {
    dak: Connection,
    bridge: Connection,
    pub directory: PathBuf,
    owner: String,
    store: String,
    chat_lock_proof: String,
}

#[derive(Default)]
pub(super) struct Counts {
    pub imported: u64,
    pub already_present: u64,
    pub withheld: u64,
    pub raw: Vec<ImportedRaw>,
}

#[derive(Clone)]
pub(super) struct ImportedRaw {
    pub chat: String,
    pub id: String,
    pub timestamp: i64,
    pub body: Vec<u8>,
}

/// One bounded batch of verified raw rows, starting at `start`.
fn next_seed_batch(rows: &[ImportedRaw], start: usize) -> usize {
    let mut end = start;
    let mut bytes = 0usize;
    while end < rows.len() && end - start < MAX_SEED_ROWS {
        let len = rows[end].body.len();
        if end > start && bytes.saturating_add(len) > MAX_SEED_BYTES {
            break;
        }
        bytes = bytes.saturating_add(len);
        end += 1;
    }
    end
}

fn seed_params(account: &str, store: &str, rows: &[ImportedRaw]) -> Value {
    json!({
        "account": account,
        "store": store,
        "rows": rows.iter().map(|row| json!({
            "chat": &row.chat,
            "id": &row.id,
            "ts": row.timestamp,
            "body": STANDARD.encode(&row.body),
        })).collect::<Vec<_>>(),
    })
}

/// Save a verified, encrypted pair of SQLite snapshots under an explicitly
/// chosen backup parent outside the source. No plaintext copy or key is
/// written. The legacy directory stays authoritative.
fn prepare(
    source: &Path,
    backup_parent: &Path,
    recovery_key: impl FnOnce(&Path) -> Result<backup::RecoveryKey>,
    proof: &DestinationProof<'_>,
) -> Result<Snapshot> {
    check_destination_proof(proof)?;
    let chat_lock_proof = proof
        .chat_lock_proof
        .ok_or_else(|| anyhow::anyhow!("A preview chat-lock proof is required"))?;
    let prepared = backup::copy(source, backup_parent, recovery_key, |dak, bridge| {
        verify_source(dak, bridge, proof.owner)
    })?;
    Ok(Snapshot {
        dak: prepared.dak,
        bridge: prepared.bridge,
        directory: prepared.directory,
        owner: proof.owner.into(),
        store: proof.bridge_store.into(),
        chat_lock_proof: chat_lock_proof.into(),
    })
}

/// Import only into already-protected chats, without re-emitting history,
/// re-sending anything or filling the preview outbox. All archive writes
/// roll back on error or revoked consent, retaining the verified backup.
fn import(
    snapshot: &Snapshot,
    archive: &Archive,
    proof: &DestinationProof<'_>,
    consent: &crate::backend::DakImportRequest,
) -> Result<Counts> {
    check_destination_proof(proof)?;
    ensure!(!consent.is_cancelled(), "Dak history import was cancelled");
    let Some(chat_lock_proof) = proof.chat_lock_proof else {
        bail!("A preview chat-lock proof is required");
    };
    ensure!(
        consent
            .chat_lock_proof()
            .is_some_and(|proof| proof.as_str() == chat_lock_proof),
        "The preview chat-lock proof does not match the import consent"
    );
    ensure!(
        snapshot.chat_lock_proof == chat_lock_proof,
        "The preview chat-lock proof changed while preparing the import"
    );
    ensure!(
        snapshot.owner == proof.owner
            && snapshot.store == proof.bridge_store
            && archive.meta(ACCOUNT_KEY)?.as_deref() == Some(proof.owner)
            && archive.meta(STORE_KEY)?.as_deref() == Some(proof.bridge_store),
        "The destination account or bridge store changed"
    );
    ensure!(
        !archive.in_batch(),
        "The destination archive has pending writes"
    );

    let mut counts = Counts::default();
    let mut rows = snapshot.dak.prepare(
        "SELECT chat,id,from_me,ts,text,status,n FROM messages
         WHERE kind='text' AND edited=0 AND status BETWEEN 2 AND 5
           AND ts > 0 AND length(CAST(text AS BLOB)) BETWEEN 1 AND ?1
         ORDER BY chat,ts,n",
    )?;
    let selected = rows.query_map([MAX_TEXT_BYTES as i64], |row| {
        Ok(LegacyText {
            chat: row.get(0)?,
            id: row.get(1)?,
            from_me: match row.get::<_, i64>(2)? {
                0 => false,
                1 => true,
                _ => return Err(rusqlite::Error::InvalidQuery),
            },
            timestamp: row.get(3)?,
            text: row.get(4)?,
            status: row.get(5)?,
            order: row.get(6)?,
        })
    })?;
    let total: i64 = snapshot
        .dak
        .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))?;
    let evidence = Evidence::new(&snapshot.bridge)?;
    let destination_aliases: HashSet<_> = archive.lids()?.into_iter().map(|(_, pn)| pn).collect();
    let pending_removals: HashSet<_> = archive
        .pending_message_removals(proof.owner)?
        .into_iter()
        .collect();

    let batch = archive.batch()?;
    for row in selected {
        let row = row?;
        if !direct_phone(&row.chat)
            || !proof.locked_chats.contains(&row.chat)
            || archive
                .meta(&format!("{CHAT_LOCK_PREFIX}{}", row.chat))?
                .as_deref()
                != Some("1")
            || !archive.chat(&row.chat)?.is_some_and(|chat| chat.locked)
            || row.chat.strip_suffix("@s.whatsapp.net").is_some_and(|pn| {
                destination_aliases.contains(pn) || destination_aliases.contains(&row.chat)
            })
        {
            continue;
        }
        if archive.message(&row.chat, &row.id)?.is_some()
            || archive.message_removed(&row.chat, &row.id)?
            || archive
                .removal_point(&row.chat)?
                .is_some_and(|through| row.timestamp <= through)
            || pending_removals.contains(&(row.chat.clone(), row.id.clone()))
        {
            counts.already_present += 1;
            continue;
        }
        if let Some(raw) = evidence.permitted_raw(&row)? {
            let seed = ImportedRaw {
                chat: row.chat.clone(),
                id: row.id.clone(),
                timestamp: row.timestamp,
                body: raw,
            };
            archive.insert_message(&row.into_message(proof.owner), None)?;
            counts.imported += 1;
            counts.raw.push(seed);
        }
    }
    counts.withheld = u64::try_from(total)?
        .checked_sub(counts.imported + counts.already_present)
        .ok_or_else(|| anyhow::anyhow!("The Dak archive changed during import"))?;
    let import_state = consent.guard();
    ensure!(
        !import_state.cancelled(),
        "Dak history import was cancelled"
    );
    batch.commit()?;
    Ok(counts)
}

fn check_destination_proof(proof: &DestinationProof<'_>) -> Result<()> {
    ensure!(
        direct_phone(proof.owner) && !proof.bridge_store.trim().is_empty(),
        "A verified preview account and bridge store are required"
    );
    ensure!(
        proof
            .chat_lock_proof
            .is_some_and(crate::backend::valid_chat_lock_proof),
        "Set up the preview's Locked chats code before importing"
    );
    Ok(())
}

fn verify_source(dak: &Connection, bridge: &Connection, owner: &str) -> Result<()> {
    let version: i64 = dak.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        (3..=7).contains(&version),
        "Unsupported Dak database version"
    );
    let meta = |key| -> rusqlite::Result<Option<String>> {
        dak.query_row("SELECT value FROM meta WHERE key=?1", [key], |row| {
            row.get(0)
        })
        .optional()
    };
    ensure!(
        meta("me")?.as_deref() == Some(owner),
        "The Dak account does not match the verified preview account"
    );
    ensure!(
        meta("lock")?.is_none_or(|lock| lock.is_empty()),
        "This importer cannot carry over a legacy app lock"
    );
    let mut ids = bridge.prepare("SELECT id FROM identity")?;
    let ids = ids
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let bound_store = meta("bridge")?;
    ensure!(
        matches!(ids.as_slice(), [id] if !id.trim().is_empty() && bound_store.as_deref() == Some(id.as_str())),
        "The Dak archive and bridge store do not match"
    );
    let Some(sequence) = meta("seq")?
        .and_then(|seq| seq.parse::<i64>().ok())
        .filter(|&seq| seq >= 0)
    else {
        bail!("The Dak archive has no valid bridge cursor");
    };
    let generated: i64 = bridge.query_row(
        "SELECT coalesce((SELECT seq FROM sqlite_sequence WHERE name='outbox'),0)",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        sequence <= generated,
        "The Dak bridge cursor exceeds the source outbox"
    );
    let pending: bool = bridge.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox WHERE seq > ?1)",
        [sequence],
        |row| row.get(0),
    )?;
    ensure!(
        !pending,
        "The Dak bridge has unapplied events; close Dak cleanly and try again"
    );
    Ok(())
}

fn direct_phone(jid: &str) -> bool {
    jid.strip_suffix("@s.whatsapp.net")
        .is_some_and(|user| !user.is_empty() && user.bytes().all(|byte| byte.is_ascii_digit()))
}

struct LegacyText {
    chat: String,
    id: String,
    from_me: bool,
    timestamp: i64,
    text: String,
    status: u8,
    order: i64,
}

impl LegacyText {
    fn into_message(self, owner: &str) -> Message {
        let sender = if self.from_me {
            owner.into()
        } else {
            self.chat.clone()
        };
        let status = match (self.from_me, self.status) {
            (false, _) => Delivery::None,
            (true, 3) => Delivery::Delivered,
            (true, 4) => Delivery::Read,
            (true, 5) => Delivery::Played,
            _ => Delivery::Sent,
        };
        Message {
            id: self.id,
            chat: self.chat,
            sender,
            sender_name: None,
            from_me: self.from_me,
            timestamp: self.timestamp,
            history_order: Some(self.order),
            content: Content::Text {
                text: self.text,
                preview: None,
            },
            status,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }
}

struct Evidence<'a> {
    bridge: &'a Connection,
    expired: bool,
    blocked_quotes: bool,
}

impl<'a> Evidence<'a> {
    fn new(bridge: &'a Connection) -> Result<Self> {
        let table_exists = |table| {
            bridge.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
                [table],
                |row| row.get::<_, bool>(0),
            )
        };
        Ok(Self {
            bridge,
            expired: table_exists("expired_messages")?,
            blocked_quotes: table_exists("blocked_quotes")?,
        })
    }

    fn permitted_raw(&self, message: &LegacyText) -> Result<Option<Vec<u8>>> {
        let raw: Option<Vec<u8>> = self
            .bridge
            .query_row(
                "SELECT body FROM raw
             WHERE chat=?1 AND id=?2 AND length(body) BETWEEN 1 AND ?3
             AND NOT EXISTS(SELECT 1 FROM alias WHERE pn IN (?1,?4) OR lid IN (?1,?4))
             AND NOT EXISTS(SELECT 1 FROM deadlines WHERE chat=?1 AND id=?2)",
                params![
                    message.chat,
                    message.id,
                    MAX_RAW_BYTES as i64,
                    message.chat.strip_suffix("@s.whatsapp.net"),
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(None) };
        for (present, sql) in [
            (
                self.expired,
                "SELECT EXISTS(SELECT 1 FROM expired_messages WHERE chat=?1 AND id=?2)",
            ),
            (
                self.blocked_quotes,
                "SELECT EXISTS(SELECT 1 FROM blocked_quotes WHERE chat=?1 AND id=?2)",
            ),
        ] {
            if present
                && self
                    .bridge
                    .query_row(sql, params![message.chat, message.id], |row| {
                        row.get::<_, bool>(0)
                    })?
            {
                return Ok(None);
            }
        }
        Ok(permanent_text(&raw, message).then_some(raw))
    }
}

/// This subset only recognizes unwrapped plain text with explicit permanence.
/// Exact keys and matching content exclude reconstructed, edited or aliased rows.
fn permanent_text(raw: &[u8], row: &LegacyText) -> bool {
    let Ok(envelope) = wa::WebMessageInfo::decode_from_slice(raw) else {
        return false;
    };
    // whats-rs's codec discards unknown fields. In particular it may not know
    // newer Baileys key flags. A lossy decode cannot establish privacy.
    if envelope.encode_to_vec() != raw {
        return false;
    }
    let (Some(key), Some(body)) = (envelope.key.as_option(), envelope.message.as_option()) else {
        return false;
    };
    let mut exact_key = wa::MessageKey::default();
    exact_key.remote_jid = Some(row.chat.clone());
    exact_key.id = Some(row.id.clone());
    exact_key.from_me = Some(row.from_me);
    if key != &exact_key
        || envelope.message_timestamp != u64::try_from(row.timestamp).ok()
        || envelope.message_stub_type.is_some()
        || envelope.keep_in_chat.is_set()
        || envelope.revoke_message_timestamp.is_some()
        || envelope.ephemeral_start_timestamp.is_some()
        || envelope.ephemeral_expiration_timestamp.is_some()
        || envelope.ephemeral_out_of_sync == Some(true)
        || envelope.ephemeral_off_to_on == Some(true)
    {
        return false;
    }
    let mut exact_body = wa::Message::default();
    if let Some(extended) = body.extended_text_message.as_option() {
        let context_duration = extended
            .context_info
            .as_option()
            .and_then(|context| context.expiration);
        if extended.text.as_deref() != Some(row.text.as_str())
            || !permanent_duration(envelope.ephemeral_duration, context_duration)
        {
            return false;
        }
        exact_body.extended_text_message = body.extended_text_message.clone();
    } else {
        if !permanent_duration(envelope.ephemeral_duration, None) {
            return false;
        }
        exact_body.conversation = Some(row.text.clone());
    }
    body == &exact_body
}

fn permanent_duration(envelope: Option<u32>, context: Option<u32>) -> bool {
    (envelope == Some(0) || context == Some(0))
        && envelope.is_none_or(|seconds| seconds == 0)
        && context.is_none_or(|seconds| seconds == 0)
}

#[cfg(test)]
#[path = "migration/tests.rs"]
mod tests;
