use std::fmt::Write as _;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags, params};
use zeroize::Zeroizing;

pub(super) struct Pair {
    pub dak: Connection,
    pub bridge: Connection,
    pub directory: PathBuf,
}

enum Cleanup {
    Keyring(keyring_core::Entry),
    #[cfg(test)]
    Hook(Box<dyn FnOnce()>),
}

pub(super) struct RecoveryKey {
    secret: Zeroizing<[u8; 32]>,
    cleanup: Option<Cleanup>,
}

impl RecoveryKey {
    pub(super) fn new(directory: &Path) -> Result<Self> {
        let (entry, secret) = crate::archive::history_backup_key(directory)?;
        Ok(Self {
            secret,
            cleanup: Some(Cleanup::Keyring(entry)),
        })
    }

    #[cfg(test)]
    pub(super) fn fixture(secret: &[u8; 32]) -> Self {
        Self {
            secret: Zeroizing::new(*secret),
            cleanup: None,
        }
    }

    #[cfg(test)]
    pub(super) fn fixture_with_cleanup(
        secret: &[u8; 32],
        cleanup: impl FnOnce() + 'static,
    ) -> Self {
        Self {
            secret: Zeroizing::new(*secret),
            cleanup: Some(Cleanup::Hook(Box::new(cleanup))),
        }
    }
}

impl Drop for RecoveryKey {
    fn drop(&mut self) {
        match self.cleanup.take() {
            Some(Cleanup::Keyring(entry)) => {
                // Deleting also goes through the blocking secret-service
                // API, which panics on a runtime thread (see encryption.rs).
                std::thread::spawn(move || {
                    let _ = entry.delete_credential();
                });
            }
            #[cfg(test)]
            Some(Cleanup::Hook(hook)) => hook(),
            None => {}
        }
    }
}

pub(super) fn copy(
    source: &Path,
    backup_parent: &Path,
    recovery_key: impl FnOnce(&Path) -> Result<RecoveryKey>,
    verify: impl Fn(&Connection, &Connection) -> Result<()>,
) -> Result<Pair> {
    ensure!(
        source.is_absolute() && backup_parent.is_absolute(),
        "Choose explicit absolute source and backup directories"
    );
    let source = source.canonicalize()?;
    let backup_parent = backup_parent.canonicalize()?;
    ensure!(
        !backup_parent.starts_with(&source) && !source.starts_with(&backup_parent),
        "Choose a backup directory separate from the Dak source"
    );
    let lock = source_file(&source, "lock")?;
    let lock = OpenOptions::new().read(true).write(true).open(lock)?;
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("Close Dak and its bridge before importing"))?;

    let dak = source_file(&source, "dak.db")?;
    let bridge = source_file(&source, "bridge.db")?;
    for sidecar in [
        "dak.db-wal",
        "dak.db-shm",
        "dak.db-journal",
        "bridge.db-wal",
        "bridge.db-shm",
        "bridge.db-journal",
    ] {
        check_sidecar(&source, sidecar)?;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY;
    let source_dak = Connection::open_with_flags(&dak, flags)?;
    let source_bridge = Connection::open_with_flags(&bridge, flags)?;
    source_dak.pragma_update(None, "trusted_schema", "OFF")?;
    source_bridge.pragma_update(None, "trusted_schema", "OFF")?;
    verify(&source_dak, &source_bridge)?;
    drop((source_dak, source_bridge));

    // The shared legacy lock covers both copies, including uncheckpointed WAL.
    // No SQLite journal mode is changed on the source.
    let staging = tempfile::Builder::new()
        .prefix("dak-history-")
        .tempdir_in(backup_parent)?;
    let mut key = recovery_key(staging.path())?;
    let dak_backup = staging.path().join("dak.db");
    let bridge_backup = staging.path().join("bridge.db");
    encrypted_copy(&dak, &dak_backup, &key.secret)?;
    encrypted_copy(&bridge, &bridge_backup, &key.secret)?;
    let dak = open_backup(&dak_backup, &key.secret)?;
    let bridge = open_backup(&bridge_backup, &key.secret)?;
    verify(&dak, &bridge)?;
    #[cfg(unix)]
    {
        fs::File::open(staging.path())?.sync_all()?;
        fs::File::open(
            staging
                .path()
                .parent()
                .context("Missing backup directory")?,
        )?
        .sync_all()?;
    }
    let directory = staging.keep();
    key.cleanup = None;
    drop(lock);
    Ok(Pair {
        dak,
        bridge,
        directory,
    })
}

fn source_file(parent: &Path, name: &str) -> Result<PathBuf> {
    let path = parent.join(name);
    let metadata = fs::symlink_metadata(&path)?;
    ensure!(
        regular(&metadata),
        "The selected Dak folder contains an unsafe database or lock path"
    );
    Ok(path)
}

fn check_sidecar(parent: &Path, name: &str) -> Result<()> {
    match fs::symlink_metadata(parent.join(name)) {
        Ok(metadata) => ensure!(
            regular(&metadata),
            "The selected Dak folder contains an unsafe SQLite side file"
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn regular(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & REPARSE_POINT != 0 {
            return false;
        }
    }
    metadata.is_file()
}

fn key_literal(key: &[u8; 32]) -> Zeroizing<String> {
    let mut literal = Zeroizing::new(String::with_capacity(67));
    literal.push_str("x'");
    for byte in key {
        write!(&mut *literal, "{byte:02x}").expect("writing to a String");
    }
    literal.push('\'');
    literal
}

fn unlock(connection: &Connection, key: &[u8; 32]) -> Result<()> {
    connection.pragma_update(None, "key", &*key_literal(key))?;
    let cipher: String = connection.query_row("PRAGMA cipher_version", [], |row| row.get(0))?;
    ensure!(!cipher.is_empty(), "An encrypted backup requires SQLCipher");
    connection.pragma_update(None, "temp_store", "MEMORY")?;
    connection.pragma_update(None, "trusted_schema", "OFF")?;
    Ok(())
}

fn encrypted_copy(source: &Path, destination: &Path, key: &[u8; 32]) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(destination)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI;
    let connection = Connection::open_with_flags(destination, flags)?;
    unlock(&connection, key)?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    let mut uri = reqwest::Url::from_file_path(source)
        .ok()
        .context("Invalid legacy database path")?;
    uri.set_query(Some("mode=ro"));
    connection.execute("ATTACH DATABASE ?1 AS legacy KEY ''", params![uri.as_str()])?;
    connection.query_row("SELECT sqlcipher_export('main', 'legacy')", [], |_| Ok(()))?;
    for pragma in ["user_version", "application_id"] {
        let value: i64 = connection.pragma_query_value(Some("legacy"), pragma, |row| row.get(0))?;
        connection.pragma_update(None, pragma, value)?;
    }
    connection.execute_batch("DETACH DATABASE legacy")?;
    connection.close().map_err(|(_, error)| error)?;
    file.sync_all()?;
    Ok(())
}

fn open_backup(path: &Path, key: &[u8; 32]) -> Result<Connection> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    unlock(&connection, key)?;
    let integrity: String = connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    ensure!(
        integrity == "ok",
        "The encrypted Dak backup failed verification"
    );
    Ok(connection)
}
