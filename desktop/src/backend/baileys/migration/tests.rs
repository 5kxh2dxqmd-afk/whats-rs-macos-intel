use super::*;
use std::fs::{self, OpenOptions};
use tempfile::TempDir;
use whatsapp_rust::waproto::protobuf::MessageField;

const OWNER: &str = "10000001@s.whatsapp.net";
const OTHER: &str = "10000002@s.whatsapp.net";
const CHAT: &str = "10000003@s.whatsapp.net";
const UNKNOWN_CHAT: &str = "10000004@s.whatsapp.net";
const STORE: &str = "preview-fixture-store";

struct Fixture {
    _root: TempDir,
    source: PathBuf,
    backups: PathBuf,
    dak: Connection,
    bridge: Connection,
    locked: HashSet<String>,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("chosen-dak");
        let backups = root.path().join("private-backups");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&backups).unwrap();
        fs::write(source.join("lock"), b"").unwrap();
        // An auth-shaped file that is deliberately not a database.
        fs::write(source.join("session.db"), b"never opened or copied").unwrap();
        let dak = Connection::open(source.join("dak.db")).unwrap();
        dak.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             PRAGMA user_version=7;
             CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE messages (n INTEGER PRIMARY KEY, chat TEXT, id TEXT, from_me INTEGER, ts INTEGER,
                                     kind TEXT, text TEXT, status INTEGER, edited INTEGER);
             INSERT INTO meta VALUES ('bridge','fixture-legacy-store'),('seq','0');",
        ).unwrap();
        dak.execute("INSERT INTO meta VALUES ('me',?1)", [OWNER])
            .unwrap();
        let bridge = Connection::open(source.join("bridge.db")).unwrap();
        bridge
            .execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             CREATE TABLE identity (id TEXT);
             INSERT INTO identity VALUES ('fixture-legacy-store');
             CREATE TABLE outbox (seq INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT);
             CREATE TABLE raw (chat TEXT, id TEXT, body BLOB, PRIMARY KEY(chat,id));
             CREATE TABLE alias (lid TEXT PRIMARY KEY,pn TEXT);
             CREATE TABLE deadlines (chat TEXT,id TEXT,due INTEGER);
             CREATE TABLE expired_messages (chat TEXT,id TEXT);
             CREATE TABLE blocked_quotes (chat TEXT,id TEXT);",
            )
            .unwrap();
        Self {
            _root: root,
            source,
            backups,
            dak,
            bridge,
            locked: HashSet::from([CHAT.into()]),
        }
    }

    fn proof(&self) -> DestinationProof<'_> {
        DestinationProof {
            owner: OWNER,
            bridge_store: STORE,
            locked_chats: &self.locked,
            has_chat_lock_code: true,
        }
    }

    fn snapshot(&self) -> Snapshot {
        prepare(
            &self.source,
            &self.backups,
            &Zeroizing::new([31; 32]),
            &self.proof(),
        )
        .unwrap()
    }

    fn message(&self, chat: &str, id: &str, expiry: Option<u32>) {
        self.dak
            .execute(
                "INSERT INTO messages (chat,id,from_me,ts,kind,text,status,edited)
             VALUES (?1,?2,0,123,'text','synthetic conversation',2,0)",
                params![chat, id],
            )
            .unwrap();
        let mut envelope = wa::WebMessageInfo::default();
        let mut key = wa::MessageKey::default();
        key.remote_jid = Some(chat.into());
        key.id = Some(id.into());
        key.from_me = Some(false);
        envelope.key = MessageField::some(key);
        let mut body = wa::Message::default();
        body.conversation = Some("synthetic conversation".into());
        envelope.message = MessageField::some(body);
        envelope.message_timestamp = Some(123);
        envelope.ephemeral_duration = expiry;
        self.bridge
            .execute(
                "INSERT INTO raw VALUES (?1,?2,?3)",
                params![chat, id, envelope.encode_to_vec()],
            )
            .unwrap();
    }
}

fn seed_archive(archive: &Archive) {
    archive.set_meta(ACCOUNT_KEY, OWNER).unwrap();
    archive.set_meta(STORE_KEY, STORE).unwrap();
    archive.ensure_chat(CHAT, "Destination chat").unwrap();
    archive.set_locked_snapshot(CHAT, true).unwrap();
    archive
        .set_meta(&format!("{CHAT_LOCK_PREFIX}{CHAT}"), "1")
        .unwrap();
}

#[test]
fn copies_committed_wal_into_encrypted_backup_and_imports_only_protected_permanent_text() {
    let fixture = Fixture::new();
    fixture.message(CHAT, "eligible", Some(0));
    fixture.message(CHAT, "unknown-expiry", None);
    fixture.message(CHAT, "disappearing", Some(86400));
    fixture.message(CHAT, "deadline", Some(0));
    fixture.message(CHAT, "tombstone", Some(0));
    fixture.message(CHAT, "quote-blocked", Some(0));
    fixture.message(CHAT, "edited", Some(0));
    fixture.message(CHAT, "removed-in-preview", Some(0));
    fixture.message(UNKNOWN_CHAT, "unknown-lock", Some(0));
    fixture
        .dak
        .execute("UPDATE messages SET edited=1 WHERE id='edited'", [])
        .unwrap();
    fixture
        .bridge
        .execute(
            "INSERT INTO deadlines VALUES (?1,'deadline',999999)",
            [CHAT],
        )
        .unwrap();
    fixture
        .bridge
        .execute(
            "INSERT INTO expired_messages VALUES (?1,'tombstone')",
            [CHAT],
        )
        .unwrap();
    fixture
        .bridge
        .execute(
            "INSERT INTO blocked_quotes VALUES (?1,'quote-blocked')",
            [CHAT],
        )
        .unwrap();
    assert!(fixture.source.join("dak.db-wal").is_file());
    assert!(fixture.source.join("bridge.db-wal").is_file());
    let original = ["dak.db", "dak.db-wal", "bridge.db", "bridge.db-wal"]
        .map(|name| fs::read(fixture.source.join(name)).unwrap());

    let snapshot = fixture.snapshot();
    assert!(!snapshot.directory.join("session.db").exists());
    for name in ["dak.db", "bridge.db"] {
        let backup = fs::read(snapshot.directory.join(name)).unwrap();
        assert!(!backup.starts_with(b"SQLite format 3\0"));
        assert!(
            !backup
                .windows(b"synthetic conversation".len())
                .any(|w| w == b"synthetic conversation")
        );
    }
    for (index, name) in ["dak.db", "dak.db-wal", "bridge.db", "bridge.db-wal"]
        .iter()
        .enumerate()
    {
        assert_eq!(
            fs::read(fixture.source.join(name)).unwrap(),
            original[index]
        );
    }

    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);
    archive.delete_message(CHAT, "removed-in-preview").unwrap();
    let (archive, counts) = import(&snapshot, archive, &fixture.proof()).unwrap();
    assert_eq!(
        (counts.imported, counts.already_present, counts.withheld),
        (1, 1, 7)
    );
    assert!(archive.chat(CHAT).unwrap().unwrap().locked);
    assert!(archive.chat(UNKNOWN_CHAT).unwrap().is_none());
    let row = archive.message(CHAT, "eligible").unwrap().unwrap();
    assert!(
        matches!(row.content, Content::Text { ref text, preview: None } if text == "synthetic conversation")
    );
    assert!(row.quoted.is_none());
    assert!(row.thumbnail.is_none());
    let (_, retry) = import(&snapshot, archive, &fixture.proof()).unwrap();
    assert_eq!((retry.imported, retry.already_present), (0, 2));
}

#[test]
fn refuses_busy_ambiguous_or_unproven_sources_without_publishing_backups() {
    let fixture = Fixture::new();
    let key = Zeroizing::new([31; 32]);
    let prepare = |proof: &DestinationProof<'_>| {
        super::prepare(&fixture.source, &fixture.backups, &key, proof)
    };
    let busy = OpenOptions::new()
        .read(true)
        .write(true)
        .open(fixture.source.join("lock"))
        .unwrap();
    busy.try_lock().unwrap();
    assert!(prepare(&fixture.proof()).is_err());
    drop(busy);
    assert!(
        prepare(&DestinationProof {
            owner: OTHER,
            ..fixture.proof()
        })
        .is_err()
    );
    assert!(
        prepare(&DestinationProof {
            has_chat_lock_code: false,
            ..fixture.proof()
        })
        .is_err()
    );

    fixture
        .dak
        .execute("INSERT INTO meta VALUES ('lock','synthetic-verifier')", [])
        .unwrap();
    assert!(prepare(&fixture.proof()).is_err());
    fixture
        .dak
        .execute("DELETE FROM meta WHERE key='lock'", [])
        .unwrap();
    fixture
        .bridge
        .execute("UPDATE identity SET id='wrong-store'", [])
        .unwrap();
    assert!(prepare(&fixture.proof()).is_err());
    fixture
        .bridge
        .execute("UPDATE identity SET id='fixture-legacy-store'", [])
        .unwrap();
    fixture
        .bridge
        .execute("INSERT INTO outbox(body) VALUES ('{}')", [])
        .unwrap();
    assert!(prepare(&fixture.proof()).is_err());
    assert_eq!(fs::read_dir(&fixture.backups).unwrap().count(), 0);
}

#[test]
fn a_row_failure_rolls_back_the_whole_import_and_leaves_the_encrypted_backup() {
    let fixture = Fixture::new();
    fixture.message(CHAT, "first", Some(0));
    fixture.message(CHAT, "broken", Some(0));
    fixture
        .dak
        .execute(
            "UPDATE messages SET from_me='not an integer' WHERE id='broken'",
            [],
        )
        .unwrap();
    let snapshot = fixture.snapshot();
    let archive_path = fixture._root.path().join("preview.db");
    let archive_key = [64; 32];
    let archive = Archive::open_encrypted_for_test(&archive_path, &archive_key).unwrap();
    seed_archive(&archive);
    assert!(import(&snapshot, archive, &fixture.proof()).is_err());
    let reopened = Archive::open_encrypted_for_test(&archive_path, &archive_key).unwrap();
    assert!(reopened.message(CHAT, "first").unwrap().is_none());
    assert!(reopened.chat(CHAT).unwrap().unwrap().locked);
    assert!(snapshot.directory.join("dak.db").is_file());
}
