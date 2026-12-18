//! Journal: atomic JSON writes, transaction manifests and crash reconciliation (§8.2).

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use serde::Serialize;

use crate::error::{AsweepError, Result};
use crate::model::transaction::{ItemStatus, TxnManifest};

/// Atomic JSON write: serialize to `<path>.<pid>.tmp`, fsync, rename over the target.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = format!("{}.{}.tmp", path.to_string_lossy(), std::process::id());
    let tmp_path = path.with_file_name(tmp);
    let mut file = fs::File::create(&tmp_path)?;
    let data = serde_json::to_vec_pretty(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp_path, path)?;
    Ok(())
}

/// `<journalDir>/<txnId>.json`.
pub fn manifest_path(journal_dir: &Path, txn_id: &str) -> std::path::PathBuf {
    journal_dir.join(format!("{}.json", txn_id))
}

pub fn save_manifest(journal_dir: &Path, manifest: &TxnManifest) -> io::Result<()> {
    write_json_atomic(&manifest_path(journal_dir, &manifest.txn_id), manifest)
}

/// Load a manifest by exact id.
pub fn load_manifest(journal_dir: &Path, txn_id: &str) -> Result<TxnManifest> {
    let path = manifest_path(journal_dir, txn_id);
    let raw = fs::read_to_string(&path)
        .map_err(|e| AsweepError::Other(format!("транзакция `{}` не найдена: {}", txn_id, e)))?;
    Ok(serde_json::from_str(&raw)?)
}

/// All manifests sorted newest-first (RFC3339 `created_at` sorts lexicographically).
pub fn list_txns(journal_dir: &Path) -> io::Result<Vec<TxnManifest>> {
    let mut out = Vec::new();
    let entries = match fs::read_dir(journal_dir) {
        Ok(e) => e,
        Err(ref e) if e.kind() == io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(m) = serde_json::from_str::<TxnManifest>(&raw) {
                out.push(m);
            }
        }
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.txn_id.cmp(&a.txn_id)));
    Ok(out)
}

/// Resolve a txn id or unique prefix to the full id (§5.2-style prefix matching).
pub fn resolve_txn_id(journal_dir: &Path, id_or_prefix: &str) -> Result<String> {
    let txns = list_txns(journal_dir)?;
    if let Some(m) = txns.iter().find(|m| m.txn_id == id_or_prefix) {
        return Ok(m.txn_id.clone());
    }
    let matches: Vec<&str> = txns.iter().map(|m| m.txn_id.as_str()).filter(|id| id.starts_with(id_or_prefix)).collect();
    match matches.len() {
        0 => Err(AsweepError::other(format!("транзакция `{}` не найдена", id_or_prefix))),
        1 => Ok(matches[0].to_string()),
        n => Err(AsweepError::other(format!(
            "префикс `{}` неоднозначен ({} транзакций): {}",
            id_or_prefix,
            n,
            matches.join(", ")
        ))),
    }
}

/// Crash recovery (§8.2 `reconcile`): pending items whose quarantine file exists are marked
/// `quarantined`; pending items with no quarantine file never moved and become `failed`.
/// Returns manifests that were modified (already saved).
pub fn reconcile(data_dir: &Path, journal_dir: &Path) -> io::Result<Vec<TxnManifest>> {
    let txns = list_txns(journal_dir)?;
    let mut changed = Vec::new();
    for mut m in txns {
        let has_pending = m.items.iter().any(|i| i.status == ItemStatus::Pending);
        if !has_pending {
            continue;
        }
        for item in &mut m.items {
            if item.status != ItemStatus::Pending {
                continue;
            }
            if fs::metadata(&item.quarantine_path).is_ok() {
                item.status = ItemStatus::Quarantined;
            } else {
                item.status = ItemStatus::Failed;
                item.error = Some("interrupted-before-move".to_string());
            }
        }
        save_manifest(journal_dir, &m)?;
        let _ = data_dir; // reserved for future quarantine-side reconciliation
        changed.push(m);
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::transaction::{TxnItem, TxnStats};

    fn manifest(txn_id: &str, items: Vec<TxnItem>) -> TxnManifest {
        TxnManifest {
            version: 1,
            txn_id: txn_id.into(),
            created_at: "2026-01-01T00:00:00.000Z".into(),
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

    fn item(seq: u32, qpath: &std::path::Path) -> TxnItem {
        TxnItem {
            seq,
            category: "project".into(),
            kind: "file".into(),
            confidence: "obvious".into(),
            original_path: std::path::PathBuf::from("x"),
            quarantine_path: qpath.to_path_buf(),
            size_bytes: 1,
            mtime_ms: 0,
            file_count: 1,
            status: ItemStatus::Pending,
            error: None,
            restored_at: None,
            purged_at: None,
        }
    }

    #[test]
    fn atomic_write_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = manifest_path(dir.path(), "txn_a");
        write_json_atomic(&path, &manifest("txn_a", vec![])).unwrap();
        assert!(path.exists());
        // No leftover temp files: exactly one entry in the target directory.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().filter_map(|e| e.ok()).collect();
        assert_eq!(leftovers.len(), 1);
        let m = load_manifest(dir.path(), "txn_a").unwrap();
        assert_eq!(m.txn_id, "txn_a");
    }

    #[test]
    fn list_sorted_and_prefix_resolution() {
        let dir = tempfile::tempdir().unwrap();
        save_manifest(dir.path(), &manifest("txn_20260101-000000_aaa", vec![])).unwrap();
        let mut older = manifest("txn_20250101-000000_bbb", vec![]);
        older.created_at = "2025-01-01T00:00:00.000Z".into();
        save_manifest(dir.path(), &older).unwrap();
        let txns = list_txns(dir.path()).unwrap();
        assert_eq!(txns[0].txn_id, "txn_20260101-000000_aaa");
        assert_eq!(resolve_txn_id(dir.path(), "txn_2025").unwrap(), "txn_20250101-000000_bbb");
        assert!(resolve_txn_id(dir.path(), "zzz").is_err());
    }

    #[test]
    fn reconcile_fixes_statuses() {
        let dir = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let qfile = data.path().join("1-dbg.js");
        std::fs::write(&qfile, b"x").unwrap();
        let m = manifest("txn_r", vec![item(1, &qfile), item(2, &data.path().join("2-missing"))]);
        save_manifest(dir.path(), &m).unwrap();

        let changed = reconcile(data.path(), dir.path()).unwrap();
        assert_eq!(changed.len(), 1);
        let m2 = load_manifest(dir.path(), "txn_r").unwrap();
        assert_eq!(m2.items[0].status, ItemStatus::Quarantined);
        assert_eq!(m2.items[1].status, ItemStatus::Failed);
        // Second reconcile is a no-op.
        assert!(reconcile(data.path(), dir.path()).unwrap().is_empty());
    }
}
