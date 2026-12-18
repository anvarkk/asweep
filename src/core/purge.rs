//! Purge: permanent removal of old transactions from quarantine (§8.5).

use std::fs;
use std::path::Path;

use crate::core::journal;
use crate::core::time::{now_ms, rfc3339_utc};
use crate::error::Result;
use crate::model::transaction::{ItemStatus, TxnManifest};

#[derive(Debug)]
pub struct PurgeOutcome {
    pub purged_txn_ids: Vec<String>,
    pub freed_bytes: u64,
    pub dry_run: bool,
}

/// Which transactions to purge (§8.5): explicit `--txn`, or everything older than the cutoff.
fn select(txns: &[TxnManifest], txn_id: Option<&str>, cutoff_ms: i64) -> Vec<TxnManifest> {
    txns.iter()
        .filter(|m| m.purged_at.is_none())
        .filter(|m| match txn_id {
            Some(id) => m.txn_id == id,
            None => is_older(m, cutoff_ms),
        })
        .cloned()
        .collect()
}

fn created_at_ms(m: &TxnManifest) -> Option<i64> {
    crate::core::time::parse_rfc3339_to_ms(&m.created_at)
}

fn is_older(m: &TxnManifest, cutoff_ms: i64) -> bool {
    match created_at_ms(m) {
        Some(t) => t < cutoff_ms,
        None => false,
    }
}

/// Purge selected transactions. Without `yes` this is a dry-run (§8.5): nothing is deleted.
pub fn purge(
    data_dir: &Path,
    journal_dir: &Path,
    txn_id: Option<&str>,
    cutoff_ms: i64,
    yes: bool,
) -> Result<PurgeOutcome> {
    let txns = journal::list_txns(journal_dir)?;
    let selected = select(&txns, txn_id, cutoff_ms);

    if !yes {
        return Ok(PurgeOutcome {
            purged_txn_ids: selected.iter().map(|m| m.txn_id.clone()).collect(),
            freed_bytes: 0,
            dry_run: true,
        });
    }

    let mut outcome = PurgeOutcome { purged_txn_ids: Vec::new(), freed_bytes: 0, dry_run: false };
    for mut m in selected {
        let txn_dir = data_dir.join("quarantine").join(&m.txn_id);
        // Compute freed bytes before deletion.
        let (bytes, _) = if txn_dir.is_dir() { crate::core::fsx::tree_stats(&txn_dir, usize::MAX) } else { (0, 0) };
        fs::remove_dir_all(&txn_dir).ok();

        for item in &mut m.items {
            if item.status != ItemStatus::Purged {
                item.status = ItemStatus::Purged;
                item.purged_at = Some(rfc3339_utc(now_ms()));
            }
        }
        m.purged_at = Some(rfc3339_utc(now_ms()));
        journal::save_manifest(journal_dir, &m)?;

        outcome.freed_bytes = outcome.freed_bytes.saturating_add(bytes);
        outcome.purged_txn_ids.push(m.txn_id.clone());
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::transaction::{TxnItem, TxnStats};

    fn manifest(id: &str, created_at: &str, qpaths: Vec<std::path::PathBuf>) -> TxnManifest {
        let items = qpaths
            .into_iter()
            .enumerate()
            .map(|(i, qp)| TxnItem {
                seq: (i + 1) as u32,
                category: "project".into(),
                kind: "file".into(),
                confidence: "obvious".into(),
                original_path: std::path::PathBuf::from("orig"),
                quarantine_path: qp,
                size_bytes: 4,
                mtime_ms: 0,
                file_count: 1,
                status: ItemStatus::Quarantined,
                error: None,
                restored_at: None,
                purged_at: None,
            })
            .collect();
        TxnManifest {
            version: 1,
            txn_id: id.into(),
            created_at: created_at.into(),
            finished_at: None,
            harness_id: "test".into(),
            session_ids: vec![],
            categories: vec![],
            scan_id: "scan_x".into(),
            items,
            processes: vec![],
            skipped: vec![],
            stats: TxnStats::default(),
            restored_at: None,
            purged_at: None,
        }
    }

    #[test]
    fn purge_dry_run_then_yes() {
        let data = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();
        let txn_dir = data.path().join("quarantine").join("txn_old");
        fs::create_dir_all(txn_dir.join("items")).unwrap();
        let q1 = txn_dir.join("items").join("1-a.txt");
        fs::write(&q1, b"aaaa").unwrap();

        journal::save_manifest(journal_dir.path(), &manifest("txn_old", "2020-01-01T00:00:00.000Z", vec![q1.clone()]))
            .unwrap();

        // Dry-run (no --yes): nothing deleted.
        let out = purge(data.path(), journal_dir.path(), None, now_ms() - 86_400_000, false).unwrap();
        assert!(out.dry_run);
        assert_eq!(out.purged_txn_ids, vec!["txn_old".to_string()]);
        assert!(q1.exists());

        // With --yes: deleted and manifest stamped.
        let out = purge(data.path(), journal_dir.path(), None, now_ms() - 86_400_000, true).unwrap();
        assert!(!out.dry_run);
        assert_eq!(out.freed_bytes, 4);
        assert!(!q1.exists());
        let m = journal::load_manifest(journal_dir.path(), "txn_old").unwrap();
        assert!(m.purged_at.is_some());
        assert_eq!(m.items[0].status, ItemStatus::Purged);

        // Second purge selects nothing (already purged).
        let out2 = purge(data.path(), journal_dir.path(), None, now_ms() - 86_400_000, true).unwrap();
        assert!(out2.purged_txn_ids.is_empty());
    }

    #[test]
    fn purge_by_txn_id() {
        let data = tempfile::tempdir().unwrap();
        let journal_dir = tempfile::tempdir().unwrap();
        let mk = |id: &str| {
            let d = data.path().join("quarantine").join(id);
            fs::create_dir_all(&d).unwrap();
            let qp = d.join("1-x.txt");
            fs::write(&qp, b"xx").unwrap();
            journal::save_manifest(journal_dir.path(), &manifest(id, "2026-06-01T00:00:00.000Z", vec![qp])).unwrap();
        };
        mk("txn_a");
        mk("txn_b");
        // Cutoff far in the future would match both; select only txn_a explicitly.
        let out = purge(data.path(), journal_dir.path(), Some("txn_a"), now_ms() + 10 * 86_400_000, true).unwrap();
        assert_eq!(out.purged_txn_ids, vec!["txn_a".to_string()]);
        assert!(journal::load_manifest(journal_dir.path(), "txn_b").unwrap().purged_at.is_none());
    }
}
