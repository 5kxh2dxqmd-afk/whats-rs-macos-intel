use std::collections::HashSet;
use std::path::PathBuf;

use serde_json::Value;
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use super::{
    ACCOUNT_KEY, Counts, DestinationProof, ImportedRaw, STORE_KEY, Snapshot, backup, direct_phone,
    import, next_seed_batch, prepare, seed_params,
};
use crate::backend::baileys::{Bridge, Request, Ui, Worker, privacy};
use crate::backend::{
    Command, DakImportFailure, DakImportReport, DakImportRequest, DakImportStep, Event,
};
use crate::i18n::{Locale, gettext};

const STOPPED: &str =
    "Dak history import stopped because the preview connection or authorization changed.";
const MAX_SEED_ATTEMPTS: u8 = 2;

/// The supervisor dispatches these phases over its connection-local command
/// channel. Dropping a phase also completes the UI request.
pub(in crate::backend) struct Step {
    job: Job,
    snapshot: Snapshot,
    locked_chats: Option<HashSet<String>>,
}

struct Job {
    request: Option<DakImportRequest>,
    ui: Ui,
    locale: Locale,
    sender: UnboundedSender<Command>,
    owner: String,
    store: String,
    chat_lock_proof: String,
    backup: Option<PathBuf>,
}

/// Pending bridge raw-seeding batch after the archive transaction committed.
pub(in crate::backend) struct SeedPending {
    job: Job,
    directory: PathBuf,
    rows: Vec<ImportedRaw>,
    next: usize,
    batch_end: usize,
    imported: u64,
    already_present: u64,
    withheld: u64,
    inserted: u64,
    skipped: u64,
    attempts: u8,
}

fn finish_report(
    w: &mut Worker<'_>,
    job: Job,
    report: DakImportReport,
) -> crate::archive::Result<()> {
    let refresh = report.imported != 0;
    job.finish(Ok(Some(report)));
    if refresh {
        // Refresh after commit; no live message event or notification.
        w.ui.emit(Event::Chats(w.archive.chats()?));
    }
    Ok(())
}

fn committed_target(job: &Job, w: &Worker<'_>) -> crate::archive::Result<bool> {
    let consented = job
        .request
        .as_ref()
        .is_some_and(|request| !request.is_cancelled());
    Ok(consented
        && w.me.as_deref() == Some(job.owner.as_str())
        && w.archive.meta(ACCOUNT_KEY)?.as_deref() == Some(job.owner.as_str())
        && w.archive.meta(STORE_KEY)?.as_deref() == Some(job.store.as_str()))
}

fn seed_result(value: &Value, batch_len: usize) -> Option<(u64, u64)> {
    if value.get("error").is_some() {
        return None;
    }
    let ok = value.get("ok")?;
    let inserted = ok.get("inserted")?.as_u64()?;
    let skipped = ok.get("skipped")?.as_u64()?;
    (inserted.checked_add(skipped)? == u64::try_from(batch_len).ok()?).then_some((inserted, skipped))
}

impl Job {
    fn active(&self) -> bool {
        !self.sender.is_closed()
            && self
                .request
                .as_ref()
                .is_some_and(|request| !request.is_cancelled())
    }

    fn same_target(&self, w: &Worker<'_>, bridge: &Bridge) -> crate::archive::Result<bool> {
        Ok(self.active()
            && w.deferred
                .as_ref()
                .is_some_and(|sender| sender.same_channel(&self.sender))
            && w.me.as_deref() == Some(self.owner.as_str())
            && live(w, bridge, &self.owner)
            && w.archive.meta(ACCOUNT_KEY)?.as_deref() == Some(self.owner.as_str())
            && w.archive.meta(STORE_KEY)?.as_deref() == Some(self.store.as_str()))
    }

    fn finish(mut self, result: Result<Option<DakImportReport>, DakImportFailure>) {
        if let Some(request) = self.request.take() {
            self.ui.emit(Event::DakImportFinished { request, result });
        }
    }

    fn fail(self, message: &'static str) {
        let failure = self.failure(message);
        self.finish(Err(failure));
    }

    fn failure(&self, message: &'static str) -> DakImportFailure {
        DakImportFailure {
            message: gettext(self.locale, message).into_owned(),
            backup: self.backup.clone(),
        }
    }

    fn queue(self, snapshot: Snapshot, locked_chats: Option<HashSet<String>>) {
        if !self.active() {
            // Dropping the job completes the request with the retained backup.
            return;
        }
        let sender = self.sender.clone();
        // A failed send drops the step and its job, completing the UI request.
        let _ = sender.send(Command::DakImportStep(DakImportStep(Step {
            job: self,
            snapshot,
            locked_chats,
        })));
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(request) = self.request.take() {
            self.ui.emit(Event::DakImportFinished {
                request,
                result: Err(self.failure(STOPPED)),
            });
        }
    }
}

pub(in crate::backend::baileys) fn command(
    w: &mut Worker<'_>,
    bridge: Option<&mut Bridge>,
    cmd: Command,
) -> crate::archive::Result<Option<Command>> {
    match cmd {
        Command::ImportDakHistory(request) => {
            if let Some(bridge) = bridge {
                start(w, bridge, request)?;
            } else {
                reject(w.ui, w.locale, request);
            }
        }
        Command::DakImportStep(DakImportStep(step)) => {
            if let Some(bridge) = bridge {
                advance(w, bridge, step)?;
            }
        }
        cmd => return Ok(Some(cmd)),
    }
    Ok(None)
}

pub(in crate::backend::baileys) fn reject(ui: &Ui, locale: Locale, request: DakImportRequest) {
    reject_with(
        ui,
        locale,
        request,
        "Connect the preview to the same WhatsApp account before importing Dak history.",
    );
}

fn reject_proof(ui: &Ui, locale: Locale, request: DakImportRequest) {
    reject_with(
        ui,
        locale,
        request,
        "Set up the preview's Locked chats code before importing Dak history.",
    );
}

fn reject_with(
    ui: &Ui,
    locale: Locale,
    request: DakImportRequest,
    message: &'static str,
) {
    ui.emit(Event::DakImportFinished {
        request,
        result: Err(DakImportFailure {
            message: gettext(locale, message).into_owned(),
            backup: None,
        }),
    });
}

fn live(w: &Worker<'_>, bridge: &Bridge, owner: &str) -> bool {
    w.link.is_connected()
        && direct_phone(owner)
        && bridge.account_ids.iter().any(|id| id == owner)
        && !bridge
            .pending
            .values()
            .any(|(request, _)| matches!(request, Request::Logout { .. }))
}

fn start(w: &Worker<'_>, bridge: &Bridge, request: DakImportRequest) -> crate::archive::Result<()> {
    if request.is_cancelled() {
        reject(w.ui, w.locale, request);
        return Ok(());
    }
    let Some(chat_lock_proof) = request
        .chat_lock_proof()
        .filter(|proof| crate::backend::valid_chat_lock_proof(proof))
    else {
        reject_proof(w.ui, w.locale, request);
        return Ok(());
    };
    let (Some(owner), Some(sender), Some(store)) = (&w.me, &w.deferred, w.archive.meta(STORE_KEY)?)
    else {
        reject(w.ui, w.locale, request);
        return Ok(());
    };
    if !live(w, bridge, owner)
        || w.archive.meta(ACCOUNT_KEY)?.as_deref() != Some(owner.as_str())
        || store.trim().is_empty()
    {
        reject(w.ui, w.locale, request);
        return Ok(());
    }

    let mut job = Job {
        request: Some(request),
        ui: Ui {
            events: w.ui.events.clone(),
            waker: w.ui.waker.clone(),
        },
        locale: w.locale,
        sender: sender.clone(),
        owner: owner.clone(),
        store,
        chat_lock_proof,
        backup: None,
    };
    tokio::task::spawn_blocking(move || {
        let Some((source, backup_parent)) = select_folders(job.locale, || job.active()) else {
            if job.active() {
                job.finish(Ok(None));
            }
            return;
        };
        if !job.active() {
            return;
        }
        let proof = DestinationProof {
            owner: &job.owner,
            bridge_store: &job.store,
            locked_chats: &HashSet::new(),
            chat_lock_proof: Some(&job.chat_lock_proof),
        };
        match prepare(&source, &backup_parent, backup::RecoveryKey::new, &proof) {
            Ok(snapshot) => {
                job.backup = Some(snapshot.directory.clone());
                job.queue(snapshot, None);
            }
            Err(_) => job.fail("Could not verify the Dak profile or create its encrypted backup. Close Dak and its bridge, confirm the accounts match, and choose a separate writable backup folder with the OS keyring unlocked."),
        }
    });
    Ok(())
}

fn select_folders(locale: Locale, active: impl Fn() -> bool) -> Option<(PathBuf, PathBuf)> {
    if !active() {
        return None;
    }
    let source = rfd::FileDialog::new()
        .set_title(gettext(locale, "Choose the Dak profile folder"))
        .pick_folder()?;
    if !active() {
        return None;
    }
    let backup = rfd::FileDialog::new()
        .set_title(gettext(
            locale,
            "Choose where to save the encrypted Dak backup",
        ))
        .pick_folder()?;
    if !active() {
        return None;
    }
    let confirmed = rfd::MessageDialog::new()
        .set_title(gettext(locale, "Import Dak history?"))
        .set_description(
            gettext(locale, "Close Dak and its bridge before continuing. An encrypted copy of both history databases will be saved in the backup folder, with its recovery key in the OS keyring. Only verified permanent text in already-locked direct chats can be added to the active preview account. No sign-in, account, or session will be moved.")
                .into_owned(),
        )
        .set_buttons(rfd::MessageButtons::YesNo)
        .show()
        == rfd::MessageDialogResult::Yes;
    (confirmed && active()).then_some((source, backup))
}

fn advance(w: &mut Worker<'_>, bridge: &mut Bridge, step: Step) -> crate::archive::Result<()> {
    let Step {
        job,
        snapshot,
        locked_chats,
    } = step;
    if !job.same_target(w, bridge)? {
        return Ok(());
    }

    if let Some(locked_chats) = locked_chats {
        let proof = DestinationProof {
            owner: &job.owner,
            bridge_store: &job.store,
            locked_chats: &locked_chats,
            chat_lock_proof: Some(&job.chat_lock_proof),
        };
        let result = import(
            &snapshot,
            &w.archive,
            &proof,
            job.request
                .as_ref()
                .expect("an unfinished import has consent"),
        );
        let counts = match result {
            Ok(counts) => counts,
            Err(_) => {
                job.fail(
                    "Dak history import did not commit. No messages were added to the preview archive.",
                );
                return Ok(());
            }
        };
        let Counts {
            imported,
            already_present,
            withheld,
            raw,
        } = counts;
        if raw.is_empty() {
            finish_report(
                w,
                job,
                DakImportReport {
                    directory: snapshot.directory,
                    imported,
                    already_present,
                    withheld,
                    raw_inserted: 0,
                    raw_skipped: 0,
                    raw_failed: 0,
                },
            )?;
            return Ok(());
        }
        let batch_end = next_seed_batch(&raw, 0);
        let params = seed_params(&job.owner, &job.store, &raw[..batch_end]);
        let pending = SeedPending {
            job,
            directory: snapshot.directory,
            rows: raw,
            next: 0,
            batch_end,
            imported,
            already_present,
            withheld,
            inserted: 0,
            skipped: 0,
            attempts: 1,
        };
        bridge.ask("seedRaw", params, Request::MigrationSeed(Box::new(pending)));
    } else {
        let mut replies = Vec::new();
        for chat in w.archive.chats()? {
            if !job.active() {
                return Ok(());
            }
            if chat.locked && direct_phone(&chat.id) {
                let (reply, receiver) = oneshot::channel();
                privacy::verify(w, bridge, &chat.id, reply);
                replies.push((chat.id, receiver));
            }
        }
        tokio::spawn(async move {
            let mut locked_chats = HashSet::new();
            for (chat, reply) in replies {
                if !job.active() {
                    return;
                }
                if matches!(reply.await, Ok(privacy::LockState::Locked)) && job.active() {
                    locked_chats.insert(chat);
                }
            }
            job.queue(snapshot, Some(locked_chats));
        });
    }
    Ok(())
}

pub(in crate::backend) fn seed_response(
    w: &mut Worker<'_>,
    bridge: &mut Bridge,
    pending: SeedPending,
    value: &Value,
) -> crate::archive::Result<()> {
    let SeedPending {
        job,
        directory,
        rows,
        next,
        batch_end,
        imported,
        already_present,
        withheld,
        inserted,
        skipped,
        attempts,
    } = pending;
    if !committed_target(&job, w)? {
        return Ok(());
    }
    let remaining = u64::try_from(rows.len().saturating_sub(next)).unwrap_or(0);
    let same_target = job.same_target(w, bridge)?;
    let Some((added, ignored)) = seed_result(value, batch_end.saturating_sub(next)) else {
        if same_target && attempts < MAX_SEED_ATTEMPTS {
            // The bridge uses INSERT OR IGNORE, so replaying the same batch is idempotent.
            let params = seed_params(&job.owner, &job.store, &rows[next..batch_end]);
            let pending = SeedPending {
                job,
                directory,
                rows,
                next,
                batch_end,
                imported,
                already_present,
                withheld,
                inserted,
                skipped,
                attempts: attempts + 1,
            };
            bridge.ask("seedRaw", params, Request::MigrationSeed(Box::new(pending)));
            return Ok(());
        }
        return finish_report(w, job, DakImportReport {
            directory,
            imported,
            already_present,
            withheld,
            raw_inserted: inserted,
            raw_skipped: skipped,
            raw_failed: remaining,
        });
    };
    if !same_target {
        return finish_report(w, job, DakImportReport {
            directory,
            imported,
            already_present,
            withheld,
            raw_inserted: inserted,
            raw_skipped: skipped,
            raw_failed: remaining,
        });
    }
    let inserted = inserted.saturating_add(added);
    let skipped = skipped.saturating_add(ignored);
    if batch_end < rows.len() {
        let next_end = next_seed_batch(&rows, batch_end);
        let params = seed_params(&job.owner, &job.store, &rows[batch_end..next_end]);
        let pending = SeedPending {
            job,
            directory,
            rows,
            next: batch_end,
            batch_end: next_end,
            imported,
            already_present,
            withheld,
            inserted,
            skipped,
            attempts: 1,
        };
        bridge.ask("seedRaw", params, Request::MigrationSeed(Box::new(pending)));
        return Ok(());
    }
    finish_report(w, job, DakImportReport {
        directory,
        imported,
        already_present,
        withheld,
        raw_inserted: inserted,
        raw_skipped: skipped,
        raw_failed: 0,
    })
}

pub(in crate::backend) fn seed_interrupted(
    w: &mut Worker<'_>,
    pending: SeedPending,
) -> crate::archive::Result<()> {
    let SeedPending {
        job,
        directory,
        rows,
        next,
        batch_end: _,
        imported,
        already_present,
        withheld,
        inserted,
        skipped,
        attempts: _,
    } = pending;
    if !committed_target(&job, w)? {
        return Ok(());
    }
    finish_report(w, job, DakImportReport {
        directory,
        imported,
        already_present,
        withheld,
        raw_inserted: inserted,
        raw_skipped: skipped,
        raw_failed: u64::try_from(rows.len().saturating_sub(next)).unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Archive;
    use tokio::sync::mpsc as tokio_mpsc;

    #[test]
    fn cancelled_job_does_not_queue_a_step_and_retains_the_backup_path() {
        let (commands, mut queued) = tokio_mpsc::unbounded_channel();
        let (events, received) = std::sync::mpsc::channel();
        let proof = "00112233445566778899aabbccddeeff$00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let request = DakImportRequest::new(Some(proof));
        request.cancel();
        let expected = request.clone();
        let backup = PathBuf::from("synthetic-backup");
        let job = Job {
            request: Some(request),
            ui: Ui {
                events,
                waker: crate::backend::Waker::default(),
            },
            locale: Locale::English,
            sender: commands,
            owner: "10000001@s.whatsapp.net".into(),
            store: "synthetic-store".into(),
            chat_lock_proof: proof.into(),
            backup: Some(backup.clone()),
        };
        let snapshot = Snapshot {
            dak: rusqlite::Connection::open_in_memory().unwrap(),
            bridge: rusqlite::Connection::open_in_memory().unwrap(),
            directory: backup.clone(),
            owner: "10000001@s.whatsapp.net".into(),
            store: "synthetic-store".into(),
            chat_lock_proof: proof.into(),
        };
        job.queue(snapshot, Some(HashSet::new()));
        assert!(queued.try_recv().is_err());
        match received
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
        {
            Event::DakImportFinished {
                request,
                result: Err(failure),
            } => {
                assert!(request.same(&expected));
                assert_eq!(failure.backup, Some(backup));
            }
            _ => panic!("expected a cancelled import failure"),
        }
    }

    #[test]
    fn seed_results_must_account_for_every_batched_row() {
        assert_eq!(
            seed_result(&serde_json::json!({"ok": {"inserted": 2, "skipped": 1}}), 3),
            Some((2, 1))
        );
        assert_eq!(seed_result(&serde_json::json!({"error": "refused"}), 3), None);
        assert_eq!(seed_result(&serde_json::json!({"ok": null}), 3), None);
        assert_eq!(
            seed_result(&serde_json::json!({"ok": {"inserted": 1, "skipped": 1}}), 3),
            None
        );
        assert_eq!(
            seed_result(&serde_json::json!({"ok": {"inserted": 4, "skipped": 0}}), 3),
            None
        );
    }

    fn seed_job(worker: &Worker<'_>, proof: &str, directory: PathBuf) -> Job {
        Job {
            request: Some(DakImportRequest::new(Some(proof))),
            ui: Ui {
                events: worker.ui.events.clone(),
                waker: worker.ui.waker.clone(),
            },
            locale: Locale::English,
            sender: worker.deferred.as_ref().unwrap().clone(),
            owner: "10000001@s.whatsapp.net".into(),
            store: "synthetic-store".into(),
            chat_lock_proof: proof.into(),
            backup: Some(directory.clone()),
        }
    }

    fn seed_pending(
        worker: &Worker<'_>,
        proof: &str,
        directory: PathBuf,
        rows: Vec<ImportedRaw>,
        attempts: u8,
    ) -> SeedPending {
        let batch_end = rows.len();
        SeedPending {
            job: seed_job(worker, proof, directory.clone()),
            directory,
            rows,
            next: 0,
            batch_end,
            imported: 2,
            already_present: 1,
            withheld: 3,
            inserted: 1,
            skipped: 0,
            attempts,
        }
    }

    #[tokio::test]
    async fn refused_raw_seeding_still_reports_the_committed_text_import() {
        let node = PathBuf::from(if cfg!(windows) { "node.exe" } else { "node" });
        if std::process::Command::new(&node).arg("--version").output().is_err() {
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let script = temp.path().join("seed.mjs");
        std::fs::write(
            &script,
            r#"
import { createInterface } from 'node:readline';
createInterface({ input: process.stdin }).on('line', line => {
  const request = JSON.parse(line);
  if (request.method === 'shutdown') process.exit(0);
});
"#,
        )
        .unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let mut bridge = Bridge::spawn(&crate::backend::baileys::Config {
            node,
            script,
            data,
        })
        .unwrap();
        let owner = "10000001@s.whatsapp.net";
        bridge.account_ids.push(owner.into());
        let (events, received) = std::sync::mpsc::channel();
        let ui = Ui {
            events,
            waker: crate::backend::Waker::default(),
        };
        let mut worker = Worker::new(&ui, Archive::in_memory().unwrap(), Locale::English);
        seed_archive(&worker.archive);
        worker.me = Some(owner.into());
        worker.link(crate::backend::LinkStatus::Connected);
        let proof = "00112233445566778899aabbccddeeff$00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let directory = PathBuf::from("synthetic-backup");
        let rows = vec![ImportedRaw {
            chat: "10000003@s.whatsapp.net".into(),
            id: "seed-fixture".into(),
            timestamp: 123,
            body: vec![1, 2, 3],
        }];

        let refused = seed_pending(&worker, proof, directory.clone(), rows.clone(), MAX_SEED_ATTEMPTS);
        seed_response(
            &mut worker,
            &mut bridge,
            refused,
            &serde_json::json!({"error": "refused"}),
        )
        .unwrap();
        let mut finished = None;
        while let Ok(event) = received.try_recv() {
            if let Event::DakImportFinished { result: Ok(Some(report)), .. } = event {
                finished = Some(report);
            }
        }
        let report = finished.expect("a refused seed still completes the text import");
        assert_eq!((report.imported, report.already_present, report.withheld), (2, 1, 3));
        assert_eq!((report.raw_inserted, report.raw_skipped, report.raw_failed), (1, 0, 1));
        assert_eq!(report.directory, directory);

        let accepted = seed_pending(&worker, proof, directory.clone(), rows, 1);
        seed_response(
            &mut worker,
            &mut bridge,
            accepted,
            &serde_json::json!({"ok": {"inserted": 1, "skipped": 0}}),
        )
        .unwrap();
        let mut finished = None;
        while let Ok(event) = received.try_recv() {
            if let Event::DakImportFinished { result: Ok(Some(report)), .. } = event {
                finished = Some(report);
            }
        }
        let report = finished.expect("a complete seed reports the import");
        assert_eq!((report.raw_inserted, report.raw_skipped, report.raw_failed), (2, 0, 0));
        bridge.stop().await;
    }

    fn seed_archive(archive: &Archive) {
        archive.set_meta(ACCOUNT_KEY, "10000001@s.whatsapp.net").unwrap();
        archive.set_meta(STORE_KEY, "synthetic-store").unwrap();
        archive.ensure_chat("10000003@s.whatsapp.net", "Synthetic").unwrap();
    }
}
