//! Everything the app shows lives here, so it opens with full chats before the
//! network is up.
use crate::protocol::{Event, Origin};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use std::path::Path;

pub type Result<T> = rusqlite::Result<T>;

const SCHEMA: &str = "
CREATE TABLE chats (
  id TEXT PRIMARY KEY, name TEXT, ts INTEGER NOT NULL DEFAULT 0, unread INTEGER NOT NULL DEFAULT 0,
  pinned INTEGER NOT NULL DEFAULT 0, muted_until INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0,
  draft TEXT NOT NULL DEFAULT ''
) WITHOUT ROWID;
CREATE TABLE contacts (id TEXT PRIMARY KEY, name TEXT, notify TEXT) WITHOUT ROWID;
CREATE TABLE messages (
  n INTEGER PRIMARY KEY, chat TEXT NOT NULL, id TEXT NOT NULL, sender TEXT, from_me INTEGER NOT NULL, ts INTEGER NOT NULL,
  kind TEXT NOT NULL, text TEXT NOT NULL, status INTEGER NOT NULL, quote_id TEXT, quote_sender TEXT, quote_text TEXT,
  mime TEXT, file_name TEXT, size INTEGER, width INTEGER, height INTEGER, seconds INTEGER,
  path TEXT, edited INTEGER NOT NULL DEFAULT 0, UNIQUE (chat, id)
);
CREATE INDEX messages_time ON messages (chat, ts, n);
CREATE INDEX messages_waiting ON messages (status) WHERE status = 1;
CREATE TABLE reactions (chat TEXT NOT NULL, id TEXT NOT NULL, sender TEXT NOT NULL, emoji TEXT NOT NULL, PRIMARY KEY (chat, id, sender)) WITHOUT ROWID;
CREATE TABLE receipts (chat TEXT NOT NULL, id TEXT NOT NULL, PRIMARY KEY (chat, id)) WITHOUT ROWID;
CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
";

pub struct Store {
    db: Connection,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChatRow {
    pub id: String,
    pub name: String,
    pub ts: i64,
    pub unread: i64,
    pub pinned: bool,
    pub muted: bool,
    pub archived: bool,
    pub draft: String,
    pub last: Option<Last>,
}

impl ChatRow {
    pub fn is_group(&self) -> bool {
        self.id.ends_with("@g.us")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Last {
    pub from_me: bool,
    pub kind: String,
    pub text: String,
    pub status: u8,
    pub sender: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessageRow {
    pub n: i64,
    pub id: String,
    pub sender: Option<String>,
    pub sender_name: String,
    pub from_me: bool,
    pub ts: i64,
    pub kind: String,
    pub text: String,
    pub status: u8,
    pub quote: Option<(String, Option<String>, String, String)>,
    pub mime: Option<String>,
    pub file_name: Option<String>,
    pub size: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub seconds: Option<i64>,
    pub path: Option<String>,
    pub edited: bool,
    pub reactions: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    pub chat: String,
    pub id: String,
    pub text: String,
    pub quote: Option<String>,
    pub path: Option<String>,
}

/// What changed, for the interface and for notifications.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    pub chats: bool,
    pub in_chats: Vec<String>,
    pub merged: Vec<(String, String)>,
    /// (chat, message) for new incoming live messages in chats that are not muted.
    pub notify: Vec<(String, String)>,
}

impl Changes {
    fn touch(&mut self, chat: &str) {
        self.chats = true;
        if !self.in_chats.iter().any(|c| c == chat) {
            self.in_chats.push(chat.to_owned());
        }
    }
    pub fn absorb(&mut self, other: Changes) {
        self.chats |= other.chats;
        for c in other.in_chats {
            self.touch(&c);
        }
        self.merged.extend(other.merged);
        self.notify.extend(other.notify);
    }
}

/// +91 98765 43210 for a person nobody has named yet.
pub fn number(id: &str) -> String {
    let (user, server) = id.split_once('@').unwrap_or((id, ""));
    match server {
        "s.whatsapp.net" if user.len() == 12 && user.starts_with("91") => format!("+91 {} {}", &user[2..7], &user[7..]),
        "s.whatsapp.net" => format!("+{user}"),
        "g.us" => "Group".into(),
        _ => "Unknown contact".into(),
    }
}

const NAME: &str = "coalesce(k.name, c.name, k.notify)";

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000; PRAGMA cache_size = -2048; PRAGMA temp_store = MEMORY;")?;
        let mut store = Self { db };
        let tx = store.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: i64 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version == 0 {
            tx.execute_batch(SCHEMA)?;
            tx.execute_batch("PRAGMA user_version = 1")?;
        }
        tx.commit()?;
        Ok(store)
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        self.db.query_row("SELECT value FROM meta WHERE key = ?", [key], |r| r.get(0)).optional()
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute("INSERT INTO meta VALUES (?, ?) ON CONFLICT DO UPDATE SET value = excluded.value", [key, value]).map(drop)
    }

    /// Event numbers only mean something within one bridge store.
    pub fn bind_bridge(&self, store: &str) -> Result<()> {
        if self.meta("bridge")?.as_deref() != Some(store) {
            self.set_meta("seq", "0")?;
            self.set_meta("bridge", store)?;
        }
        Ok(())
    }

    /// Applies one event exactly once: its number is saved with its effects.
    pub fn apply(&mut self, seq: i64, event: &Event, now: i64) -> Result<Changes> {
        let mut changes = Changes::default();
        let tx = self.db.transaction()?;
        let done: i64 = tx.query_row("SELECT value FROM meta WHERE key = 'seq'", [], |r| r.get::<_, String>(0)).optional()?.and_then(|s| s.parse().ok()).unwrap_or(0);
        if seq <= done {
            return Ok(changes);
        }
        effects(&tx, event, now, &mut changes)?;
        tx.execute("INSERT INTO meta VALUES ('seq', ?) ON CONFLICT DO UPDATE SET value = excluded.value", [seq.to_string()])?;
        tx.commit()?;
        Ok(changes)
    }

    pub fn chats(&self, now: i64) -> Result<Vec<ChatRow>> {
        let mut q = self.db.prepare_cached(&format!(
            "SELECT c.id, {NAME}, c.ts, c.unread, c.pinned, c.muted_until > ?1, c.archived, c.draft,
                    m.from_me, m.kind, substr(m.text, 1, 160), m.status, coalesce(s.name, s.notify), m.sender
             FROM chats c LEFT JOIN contacts k ON k.id = c.id
             LEFT JOIN messages m ON m.n = (SELECT n FROM messages WHERE chat = c.id ORDER BY ts DESC, n DESC LIMIT 1)
             LEFT JOIN contacts s ON s.id = m.sender
             WHERE c.ts > 0 OR m.n IS NOT NULL OR c.pinned
             ORDER BY c.pinned DESC, max(c.ts, coalesce(m.ts, 0)) DESC, c.id"
        ))?;
        q.query_map([now], |r| {
            let id: String = r.get(0)?;
            let group = id.ends_with("@g.us");
            let last = match r.get::<_, Option<bool>>(8)? {
                Some(from_me) => Some(Last {
                    from_me,
                    kind: r.get(9)?,
                    text: r.get(10)?,
                    status: r.get(11)?,
                    sender: if group && !from_me { r.get::<_, Option<String>>(12)?.or(r.get::<_, Option<String>>(13)?.map(|s| number(&s))) } else { None },
                }),
                None => None,
            };
            Ok(ChatRow { name: r.get::<_, Option<String>>(1)?.unwrap_or_else(|| number(&id)), id, ts: r.get(2)?, unread: r.get(3)?, pinned: r.get(4)?, muted: r.get(5)?, archived: r.get(6)?, draft: r.get(7)?, last })
        })?
        .collect()
    }

    /// The newest `limit` messages, oldest first.
    pub fn messages(&self, chat: &str, limit: usize) -> Result<Vec<MessageRow>> {
        let mut q = self.db.prepare_cached(
            "SELECT m.n, m.id, m.sender, coalesce(k.name, k.notify), m.from_me, m.ts, m.kind, m.text, m.status,
                    m.quote_id, m.quote_sender, coalesce(q.name, q.notify), m.quote_text,
                    m.mime, m.file_name, m.size, m.width, m.height, m.seconds, m.path, m.edited,
                    (SELECT group_concat(emoji, '') FROM (SELECT DISTINCT emoji FROM reactions r WHERE r.chat = m.chat AND r.id = m.id LIMIT 4))
             FROM messages m LEFT JOIN contacts k ON k.id = m.sender LEFT JOIN contacts q ON q.id = m.quote_sender
             WHERE m.chat = ? ORDER BY m.ts DESC, m.n DESC LIMIT ?",
        )?;
        let mut rows: Vec<MessageRow> = q.query_map(params![chat, limit as i64], message_row)?.collect::<Result<_>>()?;
        rows.reverse();
        Ok(rows)
    }

    pub fn message_text(&self, chat: &str, id: &str) -> Result<Option<(String, String, String)>> {
        self.db
            .query_row(
                &format!("SELECT m.kind, m.text, coalesce({NAME}, '') FROM messages m JOIN chats c ON c.id = m.chat LEFT JOIN contacts k ON k.id = c.id WHERE m.chat = ? AND m.id = ?"),
                [chat, id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
    }

    /// Saves a message before it is sent, so quitting or losing the network cannot lose it.
    pub fn queue(&mut self, w: &Waiting, kind: &str, now: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        let me: Option<String> = tx.query_row("SELECT value FROM meta WHERE key = 'me'", [], |r| r.get(0)).optional()?;
        let quote: Option<(Option<String>, String, String)> = match &w.quote {
            Some(q) => tx.query_row("SELECT sender, text, kind FROM messages WHERE chat = ? AND id = ?", [&w.chat, q], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional()?,
            None => None,
        };
        let (quote_sender, quote_text) = match quote {
            Some((s, t, k)) => (s, Some(if t.is_empty() { label(&k).to_owned() } else { t })),
            None => (None, None),
        };
        let file = w.path.as_ref().map(|p| Path::new(p).file_name().unwrap_or_default().to_string_lossy().into_owned());
        let size = w.path.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len() as i64);
        // Clocks differ between phones; a new message still belongs at the end.
        let ts: i64 = tx.query_row("SELECT max(?1, coalesce((SELECT max(ts) FROM messages WHERE chat = ?2), 0))", params![now, w.chat], |r| r.get(0))?;
        tx.execute(
            "INSERT INTO messages (chat, id, sender, from_me, ts, kind, text, status, quote_id, quote_sender, quote_text, file_name, size, path) VALUES (?, ?, ?, 1, ?, ?, ?, 1, ?, ?, ?, ?, ?, ?)",
            params![w.chat, w.id, me, ts, kind, w.text, w.quote, quote_sender, quote_text, file, size, w.path],
        )?;
        tx.execute("INSERT INTO chats (id, ts) VALUES (?, ?) ON CONFLICT DO UPDATE SET ts = excluded.ts, draft = '', archived = 0", params![w.chat, ts])?;
        tx.commit()
    }

    pub fn waiting(&self) -> Result<Vec<Waiting>> {
        self.db
            .prepare_cached("SELECT chat, id, text, quote_id, path FROM messages WHERE status = 1 AND from_me ORDER BY n")?
            .query_map([], |r| Ok(Waiting { chat: r.get(0)?, id: r.get(1)?, text: r.get(2)?, quote: r.get(3)?, path: r.get(4)? }))?
            .collect()
    }

    pub fn set_status(&self, chat: &str, id: &str, status: u8) -> Result<()> {
        self.db.execute("UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND (status < ?3 OR ?3 <= 1)", params![chat, id, status]).map(drop)
    }

    pub fn set_path(&self, chat: &str, id: &str, path: &str) -> Result<()> {
        self.db.execute("UPDATE messages SET path = ? WHERE chat = ? AND id = ?", [path, chat, id]).map(drop)
    }

    pub fn set_draft(&self, chat: &str, draft: &str) -> Result<()> {
        self.db.execute("UPDATE chats SET draft = ? WHERE id = ?", [draft, chat]).map(drop)
    }

    pub fn set_flag(&self, chat: &str, flag: Flag) -> Result<()> {
        let (column, value) = match flag {
            Flag::Pinned(v) => ("pinned", v as i64),
            Flag::Archived(v) => ("archived", v as i64),
            Flag::MutedUntil(v) => ("muted_until", v),
        };
        self.db.execute(&format!("UPDATE chats SET {column} = ? WHERE id = ?"), params![value, chat]).map(drop)
    }

    /// Clears the count and remembers which receipts are owed. False when nothing was unread.
    pub fn mark_read(&mut self, chat: &str) -> Result<bool> {
        let tx = self.db.transaction()?;
        let unread: i64 = tx.query_row("SELECT unread FROM chats WHERE id = ?", [chat], |r| r.get(0)).optional()?.unwrap_or(0);
        if unread == 0 {
            return Ok(false);
        }
        tx.execute("INSERT OR IGNORE INTO receipts SELECT chat, id FROM messages WHERE chat = ? AND NOT from_me ORDER BY ts DESC, n DESC LIMIT ?", params![chat, unread])?;
        tx.execute("UPDATE chats SET unread = 0 WHERE id = ?", [chat])?;
        tx.commit()?;
        Ok(true)
    }

    pub fn receipts(&self) -> Result<Vec<(String, Vec<String>)>> {
        let mut out: Vec<(String, Vec<String>)> = Vec::new();
        let mut q = self.db.prepare_cached("SELECT chat, id FROM receipts ORDER BY chat")?;
        for row in q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (chat, id) = row?;
            match out.last_mut() {
                Some((c, ids)) if *c == chat => ids.push(id),
                _ => out.push((chat, vec![id])),
            }
        }
        Ok(out)
    }

    pub fn receipts_sent(&self, chat: &str, ids: &[String]) -> Result<()> {
        let mut q = self.db.prepare_cached("DELETE FROM receipts WHERE chat = ? AND id = ?")?;
        ids.iter().try_for_each(|id| q.execute([chat, id]).map(drop))
    }

    /// After unlinking: the account's data goes, preferences stay.
    pub fn wipe(&self) -> Result<()> {
        self.db.execute_batch("BEGIN; DELETE FROM chats; DELETE FROM contacts; DELETE FROM messages; DELETE FROM reactions; DELETE FROM receipts; DELETE FROM meta WHERE key IN ('me', 'me_name'); COMMIT; VACUUM;")
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Flag {
    Pinned(bool),
    Archived(bool),
    MutedUntil(i64),
}

fn message_row(r: &Row) -> Result<MessageRow> {
    let sender: Option<String> = r.get(2)?;
    let quote_sender: Option<String> = r.get(10)?;
    let quote = match r.get::<_, Option<String>>(9)? {
        Some(id) => {
            let name = r.get::<_, Option<String>>(11)?.or(quote_sender.as_deref().map(number)).unwrap_or_default();
            Some((id, quote_sender, name, r.get::<_, Option<String>>(12)?.unwrap_or_default()))
        }
        None => None,
    };
    Ok(MessageRow {
        n: r.get(0)?,
        id: r.get(1)?,
        sender_name: r.get::<_, Option<String>>(3)?.or(sender.as_deref().map(number)).unwrap_or_default(),
        sender,
        from_me: r.get(4)?,
        ts: r.get(5)?,
        kind: r.get(6)?,
        text: r.get(7)?,
        status: r.get(8)?,
        quote,
        mime: r.get(13)?,
        file_name: r.get(14)?,
        size: r.get(15)?,
        width: r.get(16)?,
        height: r.get(17)?,
        seconds: r.get(18)?,
        path: r.get(19)?,
        edited: r.get(20)?,
        reactions: r.get::<_, Option<String>>(21)?.unwrap_or_default(),
    })
}

pub fn label(kind: &str) -> &'static str {
    match kind {
        "image" => "Photo",
        "video" => "Video",
        "audio" => "Audio",
        "voice" => "Voice message",
        "document" => "Document",
        "sticker" => "Sticker",
        "location" => "Location",
        "contact" => "Contact",
        "poll" => "Poll",
        "deleted" => "This message was deleted",
        _ => "Open WhatsApp on your phone to see this message",
    }
}

fn effects(tx: &Transaction, event: &Event, now: i64, out: &mut Changes) -> Result<()> {
    match event {
        Event::Chats { chats } => {
            let mut q = tx.prepare_cached(
                "INSERT INTO chats (id, name, ts, unread, pinned, muted_until, archived) VALUES (?1, ?2, coalesce(?3, 0), coalesce(?4, 0), coalesce(?5, 0), coalesce(?6, 0), coalesce(?7, 0))
                 ON CONFLICT DO UPDATE SET name = coalesce(?2, name), ts = max(ts, coalesce(?3, 0)), unread = coalesce(?4, unread),
                   pinned = coalesce(?5, pinned), muted_until = coalesce(?6, muted_until), archived = coalesce(?7, archived)",
            )?;
            for c in chats {
                q.execute(params![c.id, c.name, c.ts, c.unread, c.pinned, c.muted_until, c.archived])?;
            }
            out.chats = true;
        }
        Event::Contacts { contacts } => {
            let mut q = tx.prepare_cached("INSERT INTO contacts VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET name = coalesce(?2, name), notify = coalesce(?3, notify)")?;
            for c in contacts {
                q.execute([Some(&c.id), c.name.as_ref(), c.notify.as_ref()])?;
            }
            out.chats = true;
        }
        Event::Messages { messages, origin } => {
            let mut insert = tx.prepare_cached(
                "INSERT INTO messages (chat, id, sender, from_me, ts, kind, text, status, quote_id, quote_sender, quote_text, mime, file_name, size, width, height, seconds)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT DO NOTHING",
            )?;
            let mut refresh = tx.prepare_cached(
                "UPDATE messages SET status = max(status, ?3), mime = coalesce(mime, ?4), width = coalesce(width, ?5), height = coalesce(height, ?6), size = coalesce(size, ?7),
                   kind = iif(kind = 'unsupported', ?8, kind), text = iif(kind = 'unsupported', ?9, text) WHERE chat = ?1 AND id = ?2 AND kind <> 'deleted'",
            )?;
            let mut chat = tx.prepare_cached("INSERT INTO chats (id, ts, unread) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET ts = max(ts, ?2), unread = unread + ?3")?;
            let mut notify = tx.prepare_cached("INSERT INTO contacts (id, notify) VALUES (?, ?) ON CONFLICT DO UPDATE SET notify = excluded.notify")?;
            for m in messages {
                let q = m.quote.as_ref();
                let f = m.media.clone().unwrap_or_default();
                let new = insert.execute(params![
                    m.chat, m.id, m.sender, m.from_me, m.ts, m.kind, m.text, m.status, q.map(|q| &q.id), q.and_then(|q| q.sender.as_ref()), q.map(|q| &q.text),
                    f.mime, f.name, f.size, f.width, f.height, f.seconds
                ])? > 0;
                if !new {
                    refresh.execute(params![m.chat, m.id, m.status, f.mime, f.width, f.height, f.size, m.kind, m.text])?;
                }
                let counts = new && !m.from_me && *origin != Origin::History && m.kind != "deleted";
                chat.execute(params![m.chat, m.ts, counts as i64])?;
                if let (Some(sender), Some(name)) = (&m.sender, &m.sender_name) {
                    notify.execute([sender, name])?;
                }
                out.touch(&m.chat);
                if counts && *origin == Origin::Live {
                    let muted: bool = tx.query_row("SELECT muted_until > ? OR archived FROM chats WHERE id = ?", params![now, m.chat], |r| r.get(0))?;
                    if !muted {
                        out.notify.push((m.chat.clone(), m.id.clone()));
                    }
                }
            }
        }
        Event::Status { updates } => {
            // Ticks only move forward; a late "delivered" must not undo "read".
            let mut q = tx.prepare_cached("UPDATE messages SET status = ?3 WHERE chat = ?1 AND id = ?2 AND from_me AND ((?3 = 0 AND status <= 1) OR ?3 > status)")?;
            for u in updates {
                if q.execute(params![u.chat, u.id, u.status])? > 0 {
                    out.touch(&u.chat);
                }
            }
        }
        Event::Edit { chat, id, text } => {
            tx.execute("UPDATE messages SET text = ?, edited = 1 WHERE chat = ? AND id = ?", [text, chat, id])?;
            out.touch(chat);
        }
        Event::Delete { chat, id } => {
            tx.execute("UPDATE messages SET kind = 'deleted', text = '', quote_id = NULL, path = NULL, mime = NULL, file_name = NULL WHERE chat = ? AND id = ?", [chat, id])?;
            tx.execute("DELETE FROM reactions WHERE chat = ? AND id = ?", [chat, id])?;
            out.touch(chat);
        }
        Event::Reaction { chat, id, sender, emoji } => {
            if emoji.is_empty() {
                tx.execute("DELETE FROM reactions WHERE chat = ? AND id = ? AND sender = ?", [chat, id, sender])?;
            } else {
                tx.execute("INSERT INTO reactions VALUES (?, ?, ?, ?) ON CONFLICT DO UPDATE SET emoji = excluded.emoji", [chat, id, sender, emoji])?;
            }
            out.touch(chat);
        }
        Event::ChatGone { chat } => {
            for table in ["messages", "reactions", "receipts"] {
                tx.execute(&format!("DELETE FROM {table} WHERE chat = ?"), [chat])?;
            }
            tx.execute("DELETE FROM chats WHERE id = ?", [chat])?;
            out.touch(chat);
        }
        Event::Merge { from, to } => {
            tx.execute(
                "INSERT INTO chats SELECT ?2, name, ts, unread, pinned, muted_until, archived, draft FROM chats WHERE id = ?1
                 ON CONFLICT DO UPDATE SET name = coalesce(name, excluded.name), ts = max(ts, excluded.ts), unread = unread + excluded.unread,
                   pinned = max(pinned, excluded.pinned), muted_until = max(muted_until, excluded.muted_until), draft = iif(draft = '', excluded.draft, draft)",
                [from, to],
            )?;
            tx.execute("DELETE FROM chats WHERE id = ?", [from])?;
            tx.execute(
                "INSERT INTO contacts SELECT ?2, name, notify FROM contacts WHERE id = ?1 ON CONFLICT DO UPDATE SET name = coalesce(name, excluded.name), notify = coalesce(notify, excluded.notify)",
                [from, to],
            )?;
            tx.execute("DELETE FROM contacts WHERE id = ?", [from])?;
            for table in ["messages", "reactions", "receipts"] {
                tx.execute(&format!("UPDATE OR REPLACE {table} SET chat = ?2 WHERE chat = ?1"), [from, to])?;
            }
            tx.execute("UPDATE messages SET sender = ?2 WHERE sender = ?1", [from, to])?;
            tx.execute("UPDATE messages SET quote_sender = ?2 WHERE quote_sender = ?1", [from, to])?;
            tx.execute("UPDATE OR REPLACE reactions SET sender = ?2 WHERE sender = ?1", [from, to])?;
            out.merged.push((from.clone(), to.clone()));
            out.touch(to);
        }
        Event::Connection { .. } | Event::History { .. } | Event::Typing { .. } | Event::Unknown => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Line, parse};

    const A: &str = "919876543210@s.whatsapp.net";
    const G: &str = "1203@g.us";

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("t.db")).unwrap();
        (dir, s)
    }
    fn event(json: &str) -> Event {
        match parse(json).unwrap() {
            Line::Event { event, .. } => event,
            l => panic!("{l:?}"),
        }
    }
    fn msg(id: &str, ts: i64, origin: &str, rest: &str) -> Event {
        event(&format!(r#"{{"event":"messages","origin":"{origin}","messages":[{{"id":"{id}","chat":"{A}","sender":"{A}","senderName":"Meera","fromMe":false,"ts":{ts},"kind":"text","text":"t{id}","status":3{rest}}}]}}"#))
    }
    fn only(s: &Store) -> ChatRow {
        let mut c = s.chats(0).unwrap();
        assert_eq!(c.len(), 1, "{c:?}");
        c.remove(0)
    }

    #[test]
    fn an_event_is_applied_once_even_if_repeated() {
        let (_d, mut s) = store();
        let m = msg("1", 10, "live", "");
        assert_eq!(s.apply(5, &m, 0).unwrap().notify, [(A.to_owned(), "1".to_owned())]);
        assert_eq!(s.apply(5, &m, 0).unwrap(), Changes::default());
        assert_eq!(only(&s).unread, 1);
        // The same message in a later event is not counted or announced again either.
        assert!(s.apply(6, &m, 0).unwrap().notify.is_empty());
        assert_eq!(only(&s).unread, 1);
    }

    #[test]
    fn numbering_restarts_with_a_new_bridge_store() {
        let (_d, mut s) = store();
        s.bind_bridge("one").unwrap();
        s.apply(900, &msg("1", 10, "live", ""), 0).unwrap();
        s.bind_bridge("one").unwrap();
        s.apply(1, &msg("2", 11, "live", ""), 0).unwrap();
        assert_eq!(s.messages(A, 9).unwrap().len(), 1);
        s.bind_bridge("two").unwrap();
        s.apply(1, &msg("2", 11, "live", ""), 0).unwrap();
        assert_eq!(s.messages(A, 9).unwrap().len(), 2);
    }

    #[test]
    fn only_new_live_messages_notify_and_history_is_not_unread() {
        let (_d, mut s) = store();
        assert!(s.apply(1, &msg("1", 10, "history", ""), 0).unwrap().notify.is_empty());
        assert_eq!(only(&s).unread, 0);
        assert!(s.apply(2, &msg("2", 11, "offline", ""), 0).unwrap().notify.is_empty());
        assert_eq!(only(&s).unread, 1);
        s.set_flag(A, Flag::MutedUntil(100)).unwrap();
        assert!(s.apply(3, &msg("3", 12, "live", ""), 50).unwrap().notify.is_empty());
        assert_eq!(s.apply(4, &msg("4", 13, "live", ""), 150).unwrap().notify.len(), 1);
    }

    #[test]
    fn reading_owes_a_receipt_until_it_is_sent() {
        let (_d, mut s) = store();
        for i in 1..=3 {
            s.apply(i, &msg(&i.to_string(), i, if i == 1 { "history" } else { "live" }, ""), 0).unwrap();
        }
        assert!(s.mark_read(A).unwrap());
        assert!(!s.mark_read(A).unwrap());
        let owed = s.receipts().unwrap();
        assert_eq!(owed, [(A.to_owned(), vec!["2".to_owned(), "3".to_owned()])]);
        s.receipts_sent(A, &owed[0].1).unwrap();
        assert!(s.receipts().unwrap().is_empty());
    }

    #[test]
    fn a_queued_message_waits_then_ticks_only_move_forward() {
        let (_d, mut s) = store();
        s.apply(1, &msg("1", 1000, "live", ""), 0).unwrap();
        let w = Waiting { chat: A.into(), id: "OUT".into(), text: "yo".into(), quote: Some("1".into()), path: None };
        s.queue(&w, "text", 500).unwrap();
        assert_eq!(s.waiting().unwrap(), [w]);
        let last = s.messages(A, 1).unwrap().remove(0);
        assert_eq!((last.id.as_str(), last.ts, last.quote.unwrap().3.as_str()), ("OUT", 1000, "t1"));
        let tick = |n: u8| event(&format!(r#"{{"event":"status","updates":[{{"chat":"{A}","id":"OUT","status":{n}}}]}}"#));
        s.set_status(A, "OUT", 2).unwrap();
        assert!(s.waiting().unwrap().is_empty());
        s.apply(2, &tick(4), 0).unwrap();
        s.apply(3, &tick(3), 0).unwrap();
        s.apply(4, &tick(0), 0).unwrap();
        assert_eq!(s.messages(A, 1).unwrap()[0].status, 4);
    }

    #[test]
    fn merging_ids_keeps_messages_names_and_counts() {
        let (_d, mut s) = store();
        let lid = msg("1", 10, "live", "");
        let Event::Messages { mut messages, origin } = lid else { unreachable!() };
        messages[0].chat = "9@lid".into();
        messages[0].sender = Some("9@lid".into());
        s.apply(1, &Event::Messages { messages, origin }, 0).unwrap();
        s.apply(2, &msg("2", 11, "live", ""), 0).unwrap();
        s.apply(3, &event(&format!(r#"{{"event":"merge","from":"9@lid","to":"{A}"}}"#)), 0).unwrap();
        let c = only(&s);
        assert_eq!((c.id.as_str(), c.unread, c.name.as_str()), (A, 2, "Meera"));
        assert_eq!(s.messages(A, 9).unwrap().len(), 2);
    }

    #[test]
    fn edits_deletes_and_reactions() {
        let (_d, mut s) = store();
        s.apply(1, &msg("1", 10, "live", ""), 0).unwrap();
        s.apply(2, &event(&format!(r#"{{"event":"edit","chat":"{A}","id":"1","text":"new"}}"#)), 0).unwrap();
        let react = |e: &str| event(&format!(r#"{{"event":"reaction","chat":"{A}","id":"1","sender":"x","emoji":"{e}"}}"#));
        s.apply(3, &react("👍"), 0).unwrap();
        s.apply(4, &react("❤️"), 0).unwrap();
        let m = s.messages(A, 1).unwrap().remove(0);
        assert_eq!((m.text.as_str(), m.edited, m.reactions.as_str()), ("new", true, "❤️"));
        s.apply(5, &react(""), 0).unwrap();
        assert_eq!(s.messages(A, 1).unwrap()[0].reactions, "");
        s.apply(6, &event(&format!(r#"{{"event":"delete","chat":"{A}","id":"1"}}"#)), 0).unwrap();
        let m = s.messages(A, 1).unwrap().remove(0);
        assert_eq!((m.kind.as_str(), m.text.as_str()), ("deleted", ""));
    }

    #[test]
    fn names_fall_back_sensibly_and_pins_come_first() {
        let (_d, mut s) = store();
        s.apply(1, &event(&format!(r#"{{"event":"chats","chats":[{{"id":"{A}","ts":9}},{{"id":"{G}","ts":5,"name":"Football","pinned":true}}]}}"#)), 0).unwrap();
        let c = s.chats(0).unwrap();
        assert_eq!([c[0].name.as_str(), c[1].name.as_str()], ["Football", "+91 98765 43210"]);
        s.apply(2, &event(&format!(r#"{{"event":"contacts","contacts":[{{"id":"{A}","notify":"mk"}}]}}"#)), 0).unwrap();
        s.apply(3, &event(&format!(r#"{{"event":"contacts","contacts":[{{"id":"{A}","name":"Meera K"}}]}}"#)), 0).unwrap();
        assert_eq!(s.chats(0).unwrap()[1].name, "Meera K");
    }

    #[test]
    fn an_unreadable_message_is_filled_in_when_it_arrives() {
        let (_d, mut s) = store();
        let Event::Messages { mut messages, origin } = msg("1", 10, "live", "") else { unreachable!() };
        messages[0].kind = "unsupported".into();
        messages[0].text = String::new();
        s.apply(1, &Event::Messages { messages, origin }, 0).unwrap();
        s.apply(2, &msg("1", 10, "offline", ""), 0).unwrap();
        let m = s.messages(A, 1).unwrap().remove(0);
        assert_eq!((m.kind.as_str(), m.text.as_str(), only(&s).unread), ("text", "t1", 1));
    }

    #[test]
    fn events_from_a_newer_bridge_are_skipped_but_counted() {
        let (_d, mut s) = store();
        assert_eq!(s.apply(7, &event(r#"{"event":"hologram","seq":7,"x":1}"#), 0).unwrap(), Changes::default());
        assert_eq!(s.meta("seq").unwrap().as_deref(), Some("7"));
    }

    #[test]
    fn unlinking_removes_everything_personal() {
        let (_d, mut s) = store();
        s.set_meta("theme", "dark").unwrap();
        s.apply(1, &msg("1", 10, "live", ""), 0).unwrap();
        s.wipe().unwrap();
        assert!(s.chats(0).unwrap().is_empty() && s.messages(A, 9).unwrap().is_empty());
        assert_eq!(s.meta("theme").unwrap().as_deref(), Some("dark"));
    }
}
