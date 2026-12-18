//! Restore from quarantine (§8.4): reverse-order moves back, conflicts stay quarantined.

use std::fs;
use std::path::{Path, PathBuf};

use crate::core::journal;
use crate::core::quarantine::move_path;
use crate::core::time::{now_ms, rfc3339_utc};
use crate::error::Result;
use crate::model::transaction::ItemStatus;

#[derive(Debug, Default)]
pub struct RestoreOutcome {
    pub restored: Vec<PathBuf>,
    pub skipped: Vec<(PathBuf, String)>,
    pub conflicts: Vec<PathBuf>,
}

impl RestoreOutcome {
    /// Exit code 3 when anything did not come back (§5.5).
    pub fn is_partial(&self) -> bool {
        !self.skipped.is_empty() || !self.conflicts.is_empty()
    }
}

/// Restore quarantined items of a transaction in reverse `seq` order.
pub fn restore(data_dir: &Path, journal_dir: &Path, txn_id: &str, only: Option<&Path>) -> Result<RestoreOutcome> {
    let mut manifest = journal::load_manifest(journal_dir, txn_id)?;
    let mut outcome = RestoreOutcome::default();

    // Reverse order (§8.4), filtered by `--only` (exact original_path match).
    let mut indices: Vec<usize> = manifest
        .items
        .iter()
        .enumerate()
        .filter(|(_, i)| i.status == ItemStatus::Quarantined)
        .filter(|(_, i)| match only {
            Some(p) => crate::core::fsx::paths_equal(&i.original_path, p),
            None => true,
        })
        .map(|(idx, _)| idx)
        .collect();
    indices.sort_by_key(|&idx| std::cmp::Reverse(manifest.items[idx].seq));

    for idx in indices {
        let item = &mut manifest.items[idx];
        if item.original_path.exists() || fs::symlink_metadata(&item.original_path).is_ok() {
            outcome.conflicts.push(item.original_path.clone());
            continue; // conflict: stays quarantined, no auto-rename (§8.4)
        }
        if let Some(parent) = item.original_path.parent() {
            fs::create_dir_all(parent)?;
        }
        match move_path(&item.quarantine_path, &item.original_path) {
            Ok(_) => {
                item.status = ItemStatus::Restored;
                item.restored_at = Some(rfc3339_utc(now_ms()));
                outcome.restored.push(item.original_path.clone());
            }
            Err(e) => {
                outcome.skipped.push((item.original_path.clone(), format!("restore-failed:{}", e)));
            }
        }
        journal::save_manifest(journal_dir, &manifest)?;
    }

    // If everything quarantined is restored now, stamp the manifest and clean empty dirs.
    let all_restored = manifest
        .items
        .iter()
        .all(|i| matches!(i.status, ItemStatus::Restored | ItemStatus::Purged | ItemStatus::Failed));
    if all_restored && !manifest.items.is_empty() {
        manifest.restored_at = Some(rfc3339_utc(now_ms()));
        journal::save_manifest(journal_dir, &manifest)?;
        let txn_dir = data_dir.join("quarantine").join(txn_id);
        if fs::read_dir(&txn_dir).map(|mut d| d.next().is_none()).unwrap_or(false) {
            let _ = fs::remove_dir(&txn_dir);
        }
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::transaction::{TxnItem, TxnManifest, TxnStats};

    fn setup() -> (PathBuf, PathBuf, PathBuf) {
        let data = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        (data.keep(), journal_dir.keep(), work.keep())
    }

    fn manifest_with(items: Vec<TxnItem>) -> TxnManifest {
        TxnManifest {
            version: 1,
            txn_id: "txn_test".into(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
            finished_at: None,
            harness_id: "test".into(),
            session_ids: vec![],
            categories: vec!["project".into()],
            scan_id: "scan_x".into(),
            items,
            processes: vec![],
            skipped: vec![],
            stats: TxnStats::default(),
            restored_at: None,
            purged_at: None,
        }
    }

    fn quarantined_item(seq: u32, dir: &Path, name: &str) -> (TxnItem, PathBuf) {
        let original = dir.join(name);
        fs::write(&original, b"data").unwrap();
        let qpath = dir.join(format!("q-{}.bin", seq));
        move_path(&original, &qpath).unwrap();
        let item = TxnItem {
            seq,
            category: "project".into(),
            kind: "file".into(),
            confidence: "obvious".into(),
            original_path: original.clone(),
            quarantine_path: qpath.clone(),
            size_bytes: 4,
            mtime_ms: 0,
            file_count: 1,
            status: ItemStatus::Quarantined,
            error: None,
            restored_at: None,
            purged_at: None,
        };
        (item, original)
    }

    #[test]
    fn restore_full_and_conflict() {
        let (data, journal_dir, work) = setup();
        let (i1, orig1) = quarantined_item(1, &work, "a.txt");
        let (i2, _) = quarantined_item(2, &work, "b.txt");
        // b.txt original occupied → conflict.
        fs::write(work.join("b.txt"), b"other").unwrap();

        journal::save_manifest(&journal_dir, &manifest_with(vec![i1.clone(), i2])).unwrap();
        let out = restore(&data, &journal_dir, "txn_test", None).unwrap();
        assert_eq!(out.restored.len(), 1);
        assert_eq!(out.conflicts.len(), 1);
        assert!(out.is_partial());
        assert!(orig1.exists());

        // Manifest reflects it.
        let m = journal::load_manifest(&journal_dir, "txn_test").unwrap();
        assert_eq!(m.items[0].status, ItemStatus::Restored);
        assert_eq!(m.items[1].status, ItemStatus::Quarantined);
    }

    #[test]
    fn restore_only_filters() {
        let (data, journal_dir, work) = setup();
        let (i1, orig1) = quarantined_item(1, &work, "a.txt");
        let (i2, orig2) = quarantined_item(2, &work, "b.txt");
        journal::save_manifest(&journal_dir, &manifest_with(vec![i1, i2])).unwrap();

        let out = restore(&data, &journal_dir, "txn_test", Some(&orig1)).unwrap();
        assert_eq!(out.restored, vec![orig1.clone()]);
        assert!(!orig2.exists()); // b.txt stays in quarantine
        let m = journal::load_manifest(&journal_dir, "txn_test").unwrap();
        assert_eq!(m.items[0].status, ItemStatus::Restored);
        assert_eq!(m.items[1].status, ItemStatus::Quarantined);
    }
}
