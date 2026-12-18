//! Integration tests (§14.1): quarantine apply → restore → purge cycles, revalidation skips,
//! locked files, restore conflicts and journal reconciliation — all in temp directories with
//! injected roots (no real user data touched).

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use asweep_lib::core::journal;
use asweep_lib::core::quarantine::{self, ApplyPlan};
use asweep_lib::model::evidence::{CandidateKind, Confidence, Evidence, Origin, Scope};
use asweep_lib::model::transaction::ItemStatus;
use asweep_lib::model::{Candidate, FileCandidate, TxnManifest};

/// mtime of `path` in milliseconds since epoch (same source revalidation uses).
fn mtime_ms(path: &Path) -> i64 {
    let md = std::fs::symlink_metadata(path).unwrap();
    md.modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

/// Build a revalidatable file candidate for an existing file (real size + mtime).
fn file_candidate(path: &Path) -> FileCandidate {
    let md = std::fs::symlink_metadata(path).unwrap();
    FileCandidate {
        id: format!("cand_{}", path.file_name().unwrap().to_string_lossy()),
        kind: CandidateKind::File,
        category: Scope::Project,
        confidence: Confidence::Obvious,
        selected_by_default: true,
        display_path: path.to_string_lossy().into_owned(),
        path: path.to_path_buf(),
        size_bytes: md.len(),
        mtime_ms: mtime_ms(path),
        evidence: Evidence { origin: Origin::Session, ..Default::default() },
        reasons: vec!["test".to_string()],
        dir_snapshot: None,
    }
}

fn write_file(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// Fresh isolated data/journal directories for one test.
struct Sandbox {
    _tmp: tempfile::TempDir,
    data_dir: PathBuf,
    journal_dir: PathBuf,
    proj: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let journal_dir = data_dir.join("journal");
        std::fs::create_dir_all(&journal_dir).unwrap();
        std::fs::create_dir_all(data_dir.join("quarantine")).unwrap();
        let proj = tmp.path().join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        Self { _tmp: tmp, data_dir, journal_dir, proj }
    }

    fn apply(&self, files: Vec<FileCandidate>) -> TxnManifest {
        quarantine::apply(
            &self.data_dir,
            &self.journal_dir,
            ApplyPlan {
                harness_id: "test".to_string(),
                session_ids: vec!["ses_test".to_string()],
                categories: vec!["project".to_string()],
                scan_id: "scan_integration".to_string(),
                selected: files.into_iter().map(Candidate::File).collect(),
            },
        )
        .unwrap()
    }
}

#[test]
fn apply_restore_purge_full_cycle() {
    let sb = Sandbox::new();
    let a = sb.proj.join("debug.log");
    let b = sb.proj.join("scratch").join("x.tmp");
    write_file(&a, "log line\n");
    write_file(&b, "temp data\n");

    // Apply: both files move into quarantine; manifest is complete.
    let manifest = sb.apply(vec![file_candidate(&a), file_candidate(&b)]);
    assert!(!quarantine::is_partial(&manifest));
    assert_eq!(manifest.items.len(), 2);
    assert!(manifest.items.iter().all(|i| i.status == ItemStatus::Quarantined));
    assert!(!a.exists());
    assert!(!b.exists());
    assert_eq!(manifest.stats.files, 2);

    // Restore: files come back byte-identical at their original paths.
    let outcome = asweep_lib::core::restore::restore(&sb.data_dir, &sb.journal_dir, &manifest.txn_id, None).unwrap();
    assert!(!outcome.is_partial());
    assert_eq!(outcome.restored.len(), 2);
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "log line\n");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "temp data\n");

    // Purge dry-run first: nothing deleted.
    let now = asweep_lib::core::time::now_ms();
    let dry =
        asweep_lib::core::purge::purge(&sb.data_dir, &sb.journal_dir, Some(&manifest.txn_id), now, false).unwrap();
    assert!(dry.dry_run);
    let txn_dir = sb.data_dir.join("quarantine").join(&manifest.txn_id);
    assert!(txn_dir.is_dir());

    // Purge --yes: quarantine content removed, manifest marked purged.
    let done =
        asweep_lib::core::purge::purge(&sb.data_dir, &sb.journal_dir, Some(&manifest.txn_id), now, true).unwrap();
    assert!(!done.dry_run);
    assert_eq!(done.purged_txn_ids, vec![manifest.txn_id.clone()]);
    assert!(!txn_dir.exists());
    let reloaded = journal::load_manifest(&sb.journal_dir, &manifest.txn_id).unwrap();
    assert!(reloaded.purged_at.is_some());
    assert!(reloaded.items.iter().all(|i| i.status == ItemStatus::Purged));
}

#[test]
fn changed_since_scan_is_skipped() {
    let sb = Sandbox::new();
    let a = sb.proj.join("dbg.js");
    write_file(&a, "original\n");
    let cand = file_candidate(&a);

    // File changes after the scan (size differs) → revalidation refuses to move it.
    std::fs::write(&a, "changed and longer than before\n").unwrap();

    let manifest = sb.apply(vec![cand]);
    assert!(quarantine::is_partial(&manifest));
    let item = &manifest.items[0];
    assert_eq!(item.status, ItemStatus::Failed);
    assert_eq!(manifest.skipped.len(), 1);
    assert_eq!(manifest.skipped[0].reason, "changed-since-scan");
    // The original file stays untouched on disk.
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "changed and longer than before\n");
}

#[cfg(windows)]
mod locked {
    use super::*;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            name: *const u16,
            access: u32,
            share: u32,
            sa: *mut core::ffi::c_void,
            how: u32,
            attrs: u32,
            template: isize,
        ) -> isize;
        fn CloseHandle(handle: isize) -> i32;
    }

    /// Exclusive handle (share mode 0): any rename/move attempt fails with ERROR_SHARING_VIOLATION.
    struct ExclusiveLock {
        handle: isize,
    }

    impl ExclusiveLock {
        fn new(path: &Path) -> Self {
            let mut wide: Vec<u16> = path.as_os_str().as_encoded_bytes().iter().map(|b| *b as u16).collect();
            // tempdir paths are ASCII; fall back to proper UTF-16 encoding for safety.
            if wide.iter().any(|c| *c > 127) {
                wide = path.as_os_str().encode_wide().collect();
            }
            wide.push(0);
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    0x8000_0000, /* GENERIC_READ */
                    0,           /* no sharing */
                    core::ptr::null_mut(),
                    3, /* OPEN_EXISTING */
                    0x80,
                    -1,
                )
            };
            assert_ne!(handle, -1, "CreateFileW failed");
            Self { handle }
        }
    }

    impl Drop for ExclusiveLock {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.handle) };
        }
    }

    #[test]
    fn locked_file_is_skipped_and_others_still_move() {
        let sb = Sandbox::new();
        let busy = sb.proj.join("busy.log");
        let free = sb.proj.join("free.tmp");
        write_file(&busy, "occupied\n");
        write_file(&free, "movable\n");

        let _lock = ExclusiveLock::new(&busy);
        let manifest = sb.apply(vec![file_candidate(&busy), file_candidate(&free)]);

        assert!(quarantine::is_partial(&manifest));
        let skipped: Vec<&str> = manifest.skipped.iter().map(|s| s.reason.as_str()).collect();
        assert!(skipped.contains(&"locked"), "expected a locked skip, got {skipped:?}");
        // The free file still moved despite the sibling failure.
        assert!(!free.exists());
        assert_eq!(manifest.stats.files, 1);
    }

    #[test]
    fn lock_release_does_not_break_journal() {
        let sb = Sandbox::new();
        let busy = sb.proj.join("busy.log");
        write_file(&busy, "occupied\n");
        let cand = file_candidate(&busy);
        {
            let _lock = ExclusiveLock::new(&busy);
            let manifest = sb.apply(vec![cand]);
            assert!(quarantine::is_partial(&manifest));
        }
        // After release the file is still exactly where it was.
        assert_eq!(std::fs::read_to_string(&busy).unwrap(), "occupied\n");
    }
}

#[test]
fn restore_conflict_keeps_item_quarantined() {
    let sb = Sandbox::new();
    let a = sb.proj.join("a.log");
    let b = sb.proj.join("b.tmp");
    write_file(&a, "A\n");
    write_file(&b, "B\n");
    let manifest = sb.apply(vec![file_candidate(&a), file_candidate(&b)]);

    // Recreate `a` at its original path → restore must conflict, not overwrite.
    write_file(&a, "new occupant\n");

    let outcome = asweep_lib::core::restore::restore(&sb.data_dir, &sb.journal_dir, &manifest.txn_id, None).unwrap();
    assert!(outcome.is_partial());
    assert_eq!(outcome.conflicts.len(), 1);
    assert_eq!(outcome.conflicts[0], a);
    assert_eq!(outcome.restored.len(), 1);
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "new occupant\n");

    // The conflicted item stays quarantined; `--only` on the free path is a no-op conflict-free run.
    let reloaded = journal::load_manifest(&sb.journal_dir, &manifest.txn_id).unwrap();
    let a_item = reloaded.items.iter().find(|i| i.original_path == a).unwrap();
    assert_eq!(a_item.status, ItemStatus::Quarantined);

    // Remove the occupant and restore just that item via --only.
    std::fs::remove_file(&a).unwrap();
    let only = asweep_lib::core::restore::restore(&sb.data_dir, &sb.journal_dir, &manifest.txn_id, Some(&a)).unwrap();
    assert!(!only.is_partial());
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "A\n");
}

#[test]
fn reconcile_fixes_interrupted_transaction() {
    let sb = Sandbox::new();
    let items_dir = sb.data_dir.join("quarantine").join("txn_20261218-000000_test1").join("items");
    std::fs::create_dir_all(&items_dir).unwrap();

    // Write-ahead manifest with two pending items; only the first was actually moved.
    let mut manifest = TxnManifest {
        version: 1,
        txn_id: "txn_20261218-000000_test1".to_string(),
        created_at: "2026-12-18T00:00:00.000Z".to_string(),
        finished_at: None,
        harness_id: "test".to_string(),
        session_ids: vec![],
        categories: vec!["project".to_string()],
        scan_id: "scan_x".to_string(),
        items: (1..=2)
            .map(|seq| asweep_lib::model::transaction::TxnItem {
                seq,
                category: "project".to_string(),
                kind: "file".to_string(),
                confidence: "obvious".to_string(),
                original_path: sb.proj.join(format!("f{seq}.log")),
                quarantine_path: items_dir.join(format!("{seq}-f{seq}.log")),
                size_bytes: 3,
                mtime_ms: 0,
                file_count: 1,
                status: ItemStatus::Pending,
                error: None,
                restored_at: None,
                purged_at: None,
            })
            .collect(),
        processes: vec![],
        skipped: vec![],
        stats: asweep_lib::model::transaction::TxnStats::default(),
        restored_at: None,
        purged_at: None,
    };
    journal::save_manifest(&sb.journal_dir, &manifest).unwrap();
    std::fs::write(items_dir.join("1-f1.log"), "abc").unwrap();

    let changed = journal::reconcile(&sb.data_dir, &sb.journal_dir).unwrap();
    assert_eq!(changed.len(), 1);
    manifest = journal::load_manifest(&sb.journal_dir, &manifest.txn_id).unwrap();
    assert_eq!(manifest.items[0].status, ItemStatus::Quarantined);
    assert_eq!(manifest.items[1].status, ItemStatus::Failed);
    assert_eq!(manifest.items[1].error.as_deref(), Some("interrupted-before-move"));

    // Reconcile is idempotent: a second pass changes nothing.
    assert!(journal::reconcile(&sb.data_dir, &sb.journal_dir).unwrap().is_empty());
}

#[test]
fn active_run_guard_detects_running_record() {
    let sb = Sandbox::new();
    let run_dir = sb.data_dir.join("runs").join("run_20261218-000000_x");
    std::fs::create_dir_all(&run_dir).unwrap();
    assert_eq!(quarantine::find_active_run(&sb.data_dir.join("runs")), None);

    journal::write_json_atomic(
        &run_dir.join("run.json"),
        &serde_json::json!({ "run_id": "run_20261218-000000_x", "status": "running" }),
    )
    .unwrap();
    assert_eq!(quarantine::find_active_run(&sb.data_dir.join("runs")).as_deref(), Some("run_20261218-000000_x"));

    journal::write_json_atomic(
        &run_dir.join("run.json"),
        &serde_json::json!({ "run_id": "run_20261218-000000_x", "status": "completed" }),
    )
    .unwrap();
    assert_eq!(quarantine::find_active_run(&sb.data_dir.join("runs")), None);
}

#[test]
fn dir_candidate_moves_whole_tree_and_restores() {
    let sb = Sandbox::new();
    let scratch = sb.proj.join("scratch");
    write_file(&scratch.join("a.txt"), "aaa\n");
    write_file(&scratch.join("sub").join("b.txt"), "bbb\n");

    let cand = FileCandidate {
        id: "cand_scratch".to_string(),
        kind: CandidateKind::Dir,
        category: Scope::Project,
        confidence: Confidence::Obvious,
        selected_by_default: true,
        display_path: "scratch".to_string(),
        path: scratch.clone(),
        size_bytes: 0,
        mtime_ms: mtime_ms(&scratch),
        evidence: Evidence { origin: Origin::Session, ..Default::default() },
        reasons: vec![],
        dir_snapshot: None, // revalidate::dir without a snapshot only checks existence
    };
    let manifest = sb.apply(vec![cand]);
    assert_eq!(manifest.items[0].status, ItemStatus::Quarantined);
    assert_eq!(manifest.items[0].file_count, 2);
    assert!(!scratch.exists());

    let outcome = asweep_lib::core::restore::restore(&sb.data_dir, &sb.journal_dir, &manifest.txn_id, None).unwrap();
    assert!(!outcome.is_partial());
    assert_eq!(std::fs::read_to_string(scratch.join("a.txt")).unwrap(), "aaa\n");
    assert_eq!(std::fs::read_to_string(scratch.join("sub").join("b.txt")).unwrap(), "bbb\n");
}
