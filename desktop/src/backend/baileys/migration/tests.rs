use super::*;
use crate::backend::DakImportRequest;
use base64::Engine as _;
use std::fs::{self, OpenOptions};
use tempfile::TempDir;
use whatsapp_rust::waproto::protobuf::MessageField;

const OWNER: &str = "10000001@s.whatsapp.net";
const OTHER: &str = "10000002@s.whatsapp.net";
const CHAT: &str = "10000003@s.whatsapp.net";
const UNKNOWN_CHAT: &str = "10000004@s.whatsapp.net";
const STORE: &str = "preview-fixture-store";
const LOCK_PROOF: &str =
    "00112233445566778899aabbccddeeff$00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
const OTHER_PROOF: &str =
    "ffeeddccbbaa99887766554433221100$ffeeddccbbaa99887766554433221100ffeeddccbbaa99887766554433221100";

fn consent() -> DakImportRequest {
    DakImportRequest::new(Some(LOCK_PROOF))
}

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
            chat_lock_proof: Some(LOCK_PROOF),
        }
    }

    fn snapshot(&self) -> Snapshot {
        prepare(
            &self.source,
            &self.backups,
            |_| Ok(backup::RecoveryKey::fixture(&[31; 32])),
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
    let consent = consent();
    let counts = import(&snapshot, &archive, &fixture.proof(), &consent).unwrap();
    assert_eq!(
        (counts.imported, counts.already_present, counts.withheld),
        (1, 1, 7)
    );
    assert_eq!(counts.raw.len(), 1);
    assert_eq!(
        (
            counts.raw[0].chat.as_str(),
            counts.raw[0].id.as_str(),
            counts.raw[0].timestamp
        ),
        (CHAT, "eligible", 123)
    );
    let stored_raw: Vec<u8> = fixture
        .bridge
        .query_row(
            "SELECT body FROM raw WHERE chat=?1 AND id='eligible'",
            [CHAT],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(counts.raw[0].body, stored_raw);
    assert!(archive.chat(CHAT).unwrap().unwrap().locked);
    assert!(archive.chat(UNKNOWN_CHAT).unwrap().is_none());
    let row = archive.message(CHAT, "eligible").unwrap().unwrap();
    assert!(
        matches!(row.content, Content::Text { ref text, preview: None } if text == "synthetic conversation")
    );
    assert!(row.quoted.is_none());
    assert!(row.thumbnail.is_none());
    let retry = import(&snapshot, &archive, &fixture.proof(), &consent).unwrap();
    assert_eq!((retry.imported, retry.already_present), (0, 2));
    assert!(retry.raw.is_empty(), "already present rows are not seeded again");
}

#[test]
fn raw_seed_batches_stay_within_count_and_byte_bounds_and_encode_exact_bytes() {
    let row = |index: usize, len: usize| ImportedRaw {
        chat: CHAT.into(),
        id: format!("seed-{index}"),
        timestamp: 123 + index as i64,
        body: vec![index as u8; len],
    };
    let many: Vec<_> = (0..130).map(|index| row(index, 8)).collect();
    let first = next_seed_batch(&many, 0);
    let second = next_seed_batch(&many, first);
    let third = next_seed_batch(&many, second);
    assert_eq!((first, second, third), (64, 128, 130));
    assert_eq!(next_seed_batch(&many, third), 130);

    let large: Vec<_> = (0..6).map(|index| row(index, 200 * 1024)).collect();
    let first = next_seed_batch(&large, 0);
    assert_eq!(first, 5, "a batch stops before exceeding one MiB");
    assert!(large[..first].iter().map(|row| row.body.len()).sum::<usize>() <= 1024 * 1024);
    assert_eq!(next_seed_batch(&large, first), 6);
    assert!(large[first..].iter().map(|row| row.body.len()).sum::<usize>() <= 1024 * 1024);

    let params = seed_params(OWNER, STORE, &many[..2]);
    assert_eq!(params["account"], OWNER);
    assert_eq!(params["store"], STORE);
    let rows = params["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["chat"], CHAT);
    assert_eq!(rows[0]["id"], "seed-0");
    assert_eq!(rows[0]["ts"], 123);
    let zero = base64::engine::general_purpose::STANDARD.encode([0u8; 8]);
    let one = base64::engine::general_purpose::STANDARD.encode([1u8; 8]);
    assert_eq!(rows[0]["body"].as_str(), Some(zero.as_str()));
    assert_eq!(rows[1]["body"].as_str(), Some(one.as_str()));
}

#[test]
fn cancelled_or_failed_import_returns_no_raw_rows() {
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
    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);
    assert!(import(&snapshot, &archive, &fixture.proof(), &consent()).is_err());
    assert!(archive.message(CHAT, "first").unwrap().is_none());

    let fixture = Fixture::new();
    fixture.message(CHAT, "eligible", Some(0));
    let snapshot = fixture.snapshot();
    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);
    let cancelled = consent();
    cancelled.cancel();
    assert!(import(&snapshot, &archive, &fixture.proof(), &cancelled).is_err());
    assert!(archive.message(CHAT, "eligible").unwrap().is_none());
}

#[test]
fn refuses_busy_ambiguous_or_unproven_sources_without_publishing_backups() {
    let fixture = Fixture::new();
    let prepare = |proof: &DestinationProof<'_>| {
        super::prepare(
            &fixture.source,
            &fixture.backups,
            |_| Ok(backup::RecoveryKey::fixture(&[31; 32])),
            proof,
        )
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
            chat_lock_proof: None,
            ..fixture.proof()
        })
        .is_err()
    );
    assert!(
        prepare(&DestinationProof {
            chat_lock_proof: Some("synthetic-unhashed-proof"),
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
    assert!(
        import(&snapshot, &archive, &fixture.proof(), &consent()).is_err()
    );
    assert!(!archive.in_batch());
    assert!(archive.message(CHAT, "first").unwrap().is_none());
    drop(archive);
    let reopened = Archive::open_encrypted_for_test(&archive_path, &archive_key).unwrap();
    assert!(reopened.message(CHAT, "first").unwrap().is_none());
    assert!(reopened.chat(CHAT).unwrap().unwrap().locked);
    assert!(snapshot.directory.join("dak.db").is_file());
}

#[test]
fn revocation_and_stale_lock_or_destination_proof_do_not_import() {
    let fixture = Fixture::new();
    fixture.message(CHAT, "eligible", Some(0));
    let snapshot = fixture.snapshot();
    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);

    let revoked_consent = consent();
    assert_eq!(
        revoked_consent.chat_lock_proof().as_deref(),
        Some(LOCK_PROOF)
    );
    revoked_consent.cancel();
    assert!(revoked_consent.chat_lock_proof().is_none());
    assert!(import(&snapshot, &archive, &fixture.proof(), &revoked_consent).is_err());
    assert!(!archive.in_batch());
    assert!(archive.message(CHAT, "eligible").unwrap().is_none());
    let fresh_consent = consent();
    let no_live_locks = DestinationProof {
        locked_chats: &HashSet::new(),
        ..fixture.proof()
    };
    assert_eq!(
        import(&snapshot, &archive, &no_live_locks, &fresh_consent)
            .unwrap()
            .withheld,
        1
    );
    archive.set_meta(STORE_KEY, "replacement-store").unwrap();
    assert!(import(&snapshot, &archive, &fixture.proof(), &fresh_consent).is_err());
    assert!(!archive.in_batch());
    assert!(archive.message(CHAT, "eligible").unwrap().is_none());
}

#[test]
fn imports_from_older_bridge_stores_without_optional_privacy_tables() {
    let fixture = Fixture::new();
    fixture.message(CHAT, "eligible", Some(0));
    fixture
        .bridge
        .execute_batch("DROP TABLE expired_messages; DROP TABLE blocked_quotes;")
        .unwrap();
    let snapshot = fixture.snapshot();
    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);
    let counts = import(&snapshot, &archive, &fixture.proof(), &consent()).unwrap();
    assert_eq!(counts.imported, 1);
    assert!(archive.message(CHAT, "eligible").unwrap().is_some());
}

#[test]
fn missing_stale_or_mismatched_chat_lock_proof_is_rejected() {
    let fixture = Fixture::new();
    fixture.message(CHAT, "eligible", Some(0));
    let snapshot = fixture.snapshot();
    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);

    let missing_destination = DestinationProof {
        chat_lock_proof: None,
        ..fixture.proof()
    };
    assert!(import(&snapshot, &archive, &missing_destination, &consent()).is_err());
    assert!(import(&snapshot, &archive, &fixture.proof(), &DakImportRequest::default()).is_err());
    let malformed = DestinationProof {
        chat_lock_proof: Some("synthetic-unhashed-proof"),
        ..fixture.proof()
    };
    assert!(
        import(
            &snapshot,
            &archive,
            &malformed,
            &DakImportRequest::new(Some("synthetic-unhashed-proof"))
        )
        .is_err()
    );
    assert!(
        import(
            &snapshot,
            &archive,
            &fixture.proof(),
            &DakImportRequest::new(Some(OTHER_PROOF))
        )
        .is_err()
    );
    let stale_proof = DestinationProof {
        chat_lock_proof: Some(OTHER_PROOF),
        ..fixture.proof()
    };
    let stale_consent = DakImportRequest::new(Some(OTHER_PROOF));
    assert!(import(&snapshot, &archive, &stale_proof, &stale_consent).is_err());
    assert!(!archive.in_batch());
    assert!(archive.message(CHAT, "eligible").unwrap().is_none());

    let counts = import(&snapshot, &archive, &fixture.proof(), &consent()).unwrap();
    assert_eq!(counts.imported, 1);
    assert!(archive.message(CHAT, "eligible").unwrap().is_some());
}

#[test]
fn excludes_messages_with_source_or_destination_alias_evidence() {
    let pn = CHAT.strip_suffix("@s.whatsapp.net").unwrap();
    let fixture = Fixture::new();
    fixture.message(CHAT, "aliased-source", Some(0));
    fixture
        .bridge
        .execute("INSERT INTO alias VALUES ('900000001', ?1)", [pn])
        .unwrap();
    let snapshot = fixture.snapshot();
    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);
    let counts = import(&snapshot, &archive, &fixture.proof(), &consent()).unwrap();
    assert_eq!(counts.imported, 0);
    assert!(archive.message(CHAT, "aliased-source").unwrap().is_none());

    let fixture = Fixture::new();
    fixture.message(CHAT, "aliased-destination", Some(0));
    let snapshot = fixture.snapshot();
    let archive = Archive::in_memory().unwrap();
    seed_archive(&archive);
    archive.put_lid("900000002", pn).unwrap();
    let counts = import(&snapshot, &archive, &fixture.proof(), &consent()).unwrap();
    assert_eq!(counts.imported, 0);
    assert!(archive.message(CHAT, "aliased-destination").unwrap().is_none());
}

#[test]
fn failed_backup_removes_staging_and_recovery_key_but_success_keeps_both() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let fixture = Fixture::new();
    let cleanup = Arc::new(AtomicBool::new(false));
    let flag = cleanup.clone();
    let pair = backup::copy(
        &fixture.source,
        &fixture.backups,
        |_| {
            Ok(backup::RecoveryKey::fixture_with_cleanup(
                &[31; 32],
                move || flag.store(true, Ordering::SeqCst),
            ))
        },
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(!cleanup.load(Ordering::SeqCst));
    assert!(pair.directory.join("dak.db").is_file());
    assert!(pair.directory.join("bridge.db").is_file());
    drop(pair);
    let published = fs::read_dir(&fixture.backups).unwrap().count();
    assert_eq!(published, 1);

    let cleanup = Arc::new(AtomicBool::new(false));
    let flag = cleanup.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let failed = backup::copy(
        &fixture.source,
        &fixture.backups,
        |_| {
            Ok(backup::RecoveryKey::fixture_with_cleanup(
                &[31; 32],
                move || flag.store(true, Ordering::SeqCst),
            ))
        },
        move |_, _| {
            if seen.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                anyhow::bail!("synthetic post-copy verification failure")
            }
            Ok(())
        },
    );
    assert!(failed.is_err());
    assert!(cleanup.load(Ordering::SeqCst));
    assert_eq!(fs::read_dir(&fixture.backups).unwrap().count(), published);

    let failed_key = backup::copy(
        &fixture.source,
        &fixture.backups,
        |_| anyhow::bail!("synthetic unavailable keyring"),
        |_, _| Ok(()),
    );
    assert!(failed_key.is_err());
    assert_eq!(fs::read_dir(&fixture.backups).unwrap().count(), published);
}
