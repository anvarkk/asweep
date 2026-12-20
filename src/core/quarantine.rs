//! Quarantine apply (§8.3): write-ahead manifest, revalidation, rename/EXDEV-copy moves.

use std::fs;
use std::io::{self};
use std::path::{Path, PathBuf};

use crate::core::ids;
use crate::core::journal;
use crate::core::processes;
use crate::core::revalidate::{self, Revalidate};
use crate::core::time::{now_ms, rfc3339_utc};
use crate::core::MAX_DIR_SNAPSHOT_ENTRIES;
use crate::error::Result;
use crate::model::*;

/// What to apply in one transaction (§8.2).
#[derive(Clone)]
pub struct ApplyPlan {
    pub harness_id: String,
    pub session_ids: Vec<String>,
    pub categories: Vec<String>,
    pub scan_id: String,
    /// Selected candidates (already filtered by confidence/selection rules by the caller).
    pub selected: Vec<Candidate>,
}

/// Move a path into quarantine. Returns `(bytes, file_count)`; for dirs the tree stats.
pub fn move_path(src: &Path, dst: &Path) -> io::Result<(u64, u32)> {
    match fs::rename(src, dst) {
        Ok(()) => stats_of(dst),
        Err(e) if is_cross_device(&e) => {
            copy_fallback(src, dst)?;
            stats_of(dst)
        }
        Err(e) => Err(e),
    }
}

fn stats_of(p: &Path) -> io::Result<(u64, u32)> {
    let md = fs::symlink_metadata(p)?;
    if md.is_dir() {
        let (bytes, count) = crate::core::fsx::tree_stats(p, MAX_DIR_SNAPSHOT_ENTRIES);
        Ok((bytes, count))
    } else {
        Ok((md.len(), 1))
    }
}

fn is_cross_device(e: &io::Error) -> bool {
    // EXDEV on unix; ERROR_NOT_SAME_DRIVE / cross-volume on Windows.
    matches!(e.raw_os_error(), Some(18) /* EXDEV */ | Some(17) /* ERROR_NOT_SAME_DRIVE */)
}

fn is_locked(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::PermissionDenied || matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33) | Some(145))
}

/// EXDEV fallback: recursive copy preserving symlinks, then verify sizes and delete the original.
fn copy_fallback(src: &Path, dst: &Path) -> io::Result<()> {
    let md = fs::symlink_metadata(src)?;
    if crate::core::fsx::is_symlink(&md) {
        let target = fs::read_link(src)?;
        return symlink_preserving(&target, dst);
    }
    if md.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)?.flatten() {
            copy_fallback(&entry.path(), &dst.join(entry.file_name()))?;
        }
        // Verify total size before deleting the original.
        let (src_bytes, _) = crate::core::fsx::tree_stats(src, MAX_DIR_SNAPSHOT_ENTRIES);
        let (dst_bytes, _) = crate::core::fsx::tree_stats(dst, MAX_DIR_SNAPSHOT_ENTRIES);
        if src_bytes != dst_bytes {
            return Err(io::Error::other("copy-size-mismatch"));
        }
        fs::remove_dir_all(src)?;
        Ok(())
    } else {
        fs::copy(src, dst)?;
        let smd = fs::metadata(src)?;
        let dmd = fs::metadata(dst)?;
        if smd.len() != dmd.len() {
            return Err(io::Error::other("copy-size-mismatch"));
        }
        fs::remove_file(src)?;
        Ok(())
    }
}

fn symlink_preserving(target: &Path, dst: &Path) -> io::Result<()> {
    let is_dir = fs::metadata(target).map(|m| m.is_dir()).unwrap_or(false);
    #[cfg(unix)]
    if std::os::unix::fs::symlink(target, dst).is_ok() {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs as wfs;
        let r = if is_dir { wfs::symlink_dir(target, dst) } else { wfs::symlink_file(target, dst) };
        if r.is_ok() {
            return Ok(());
        }
    }
    // Privilege-limited symlink creation (Windows without dev mode): copy contents best-effort.
    if is_dir {
        fs::create_dir_all(dst)?;
        copy_fallback_dir_contents(target, dst)
    } else {
        Err(io::Error::other("symlink-failed"))
    }
}

fn copy_fallback_dir_contents(target: &Path, dst: &Path) -> io::Result<()> {
    for entry in fs::read_dir(target)?.flatten() {
        let md = fs::symlink_metadata(entry.path())?;
        if md.is_dir() {
            fs::create_dir_all(dst)?;
            copy_fallback(&entry.path(), &dst.join(entry.file_name()))?;
        } else if !crate::core::fsx::is_symlink(&md) {
            fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

fn depth(p: &Path) -> usize {
    p.components().count()
}

/// Apply the plan into a new transaction (§8.2/§8.3). Returns the finished manifest.
pub fn apply(data_dir: &Path, journal_dir: &Path, plan: ApplyPlan) -> Result<TxnManifest> {
    let txn_id = ids::new_txn_id();
    let now = now_ms();

    // Processes first (stop writers before moving files).
    let mut proc_records: Vec<TxnProcess> = Vec::new();
    for cand in &plan.selected {
        if let Candidate::Process(p) = cand {
            match processes::kill_process(p.pid, p.start_time_ms) {
                Ok(()) => proc_records.push(TxnProcess {
                    pid: p.pid,
                    start_time_ms: p.start_time_ms,
                    name: p.name.clone(),
                    cmdline: p.cmdline.clone(),
                    confidence: "obvious".into(),
                    killed: true,
                    reason: None,
                }),
                Err(reason) => proc_records.push(TxnProcess {
                    pid: p.pid,
                    start_time_ms: p.start_time_ms,
                    name: p.name.clone(),
                    cmdline: p.cmdline.clone(),
                    confidence: if p.confidence == Confidence::Obvious { "obvious" } else { "review" }.into(),
                    killed: false,
                    reason: Some(reason),
                }),
            }
        }
    }

    // File/dir items sorted: files before dirs, deeper paths first (§8.3).
    let mut file_cands: Vec<&FileCandidate> = plan
        .selected
        .iter()
        .filter_map(|c| match c {
            Candidate::File(f) => Some(f),
            Candidate::Process(_) => None,
        })
        .collect();
    file_cands.sort_by(|a, b| {
        let af = a.kind == CandidateKind::File;
        let bf = b.kind == CandidateKind::File;
        bf.cmp(&af).then(depth(&b.path).cmp(&depth(&a.path))).then(a.id.cmp(&b.id))
    });

    let items_dir = data_dir.join("quarantine").join(&txn_id).join("items");
    fs::create_dir_all(&items_dir)?;

    // Write-ahead manifest with pending items.
    let mut manifest = TxnManifest {
        version: 1,
        txn_id: txn_id.clone(),
        created_at: rfc3339_utc(now),
        finished_at: None,
        harness_id: plan.harness_id.clone(),
        session_ids: plan.session_ids.clone(),
        categories: plan.categories.clone(),
        scan_id: plan.scan_id.clone(),
        items: file_cands
            .iter()
            .enumerate()
            .map(|(i, f)| TxnItem {
                seq: (i + 1) as u32,
                category: f.category.as_str().to_string(),
                kind: if f.kind == CandidateKind::Dir { "dir" } else { "file" }.to_string(),
                confidence: if f.confidence == Confidence::Obvious { "obvious" } else { "review" }.to_string(),
                original_path: f.path.clone(),
                quarantine_path: items_dir.join(format!("{}-{}", i + 1, file_base_name(&f.path))),
                size_bytes: f.size_bytes,
                mtime_ms: f.mtime_ms,
                file_count: if f.kind == CandidateKind::Dir { u32::MAX } else { 1 }, // filled after move
                status: ItemStatus::Pending,
                error: None,
                restored_at: None,
                purged_at: None,
            })
            .collect(),
        processes: proc_records.clone(),
        skipped: Vec::new(),
        stats: TxnStats {
            files: 0,
            dirs: 0,
            bytes: 0,
            processes_killed: proc_records.iter().filter(|p| p.killed).count() as u32,
        },
        restored_at: None,
        purged_at: None,
    };
    if !manifest.items.is_empty() || !manifest.processes.is_empty() {
        journal::save_manifest(journal_dir, &manifest)?;
    }

    // Move items with revalidation (§8.3 TOCTOU guard).
    for (idx, cand) in file_cands.iter().enumerate() {
        let item = &mut manifest.items[idx];
        let verdict = if cand.kind == CandidateKind::Dir {
            revalidate::dir(&cand.path, cand.dir_snapshot.as_deref())
        } else {
            revalidate::file(&cand.path, cand.size_bytes, cand.mtime_ms)
        };
        match verdict {
            Revalidate::Ok => {}
            Revalidate::Missing => {
                item.status = ItemStatus::Failed;
                item.error = Some("gone".to_string());
                manifest.skipped.push(SkippedItem { path: cand.path.clone(), reason: "changed-since-scan".into() });
                journal::save_manifest(journal_dir, &manifest)?;
                continue;
            }
            Revalidate::Changed(_) => {
                item.status = ItemStatus::Failed;
                item.error = Some("changed-since-scan".to_string());
                manifest.skipped.push(SkippedItem { path: cand.path.clone(), reason: "changed-since-scan".into() });
                journal::save_manifest(journal_dir, &manifest)?;
                continue;
            }
        }
        match move_path(&cand.path, &item.quarantine_path) {
            Ok((bytes, count)) => {
                item.status = ItemStatus::Quarantined;
                if cand.kind == CandidateKind::Dir {
                    manifest.stats.dirs += 1;
                    item.file_count = count;
                } else {
                    manifest.stats.files += 1;
                }
                manifest.stats.bytes = manifest.stats.bytes.saturating_add(bytes);
            }
            Err(e) => {
                let reason = if is_locked(&e) { "locked" } else { "move-failed" };
                item.status = ItemStatus::Failed;
                item.error = Some(format!("{}:{}", reason, e));
                manifest.skipped.push(SkippedItem { path: cand.path.clone(), reason: reason.into() });
            }
        }
        journal::save_manifest(journal_dir, &manifest)?;
    }

    manifest.finished_at = Some(rfc3339_utc(now_ms()));
    if !manifest.items.is_empty() || !manifest.processes.is_empty() {
        journal::save_manifest(journal_dir, &manifest)?;
    } else {
        // Nothing applied: remove the empty txn dir.
        let _ = fs::remove_dir_all(items_dir);
    }
    Ok(manifest)
}

fn file_base_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "item".to_string())
}

/// `true` when the manifest ended with skips/failures (exit code 3, §5.5).
pub fn is_partial(manifest: &TxnManifest) -> bool {
    !manifest.skipped.is_empty() || manifest.items.iter().any(|i| i.status == ItemStatus::Failed)
}

/// `true` when any run record in `runs/` still has status `running` (§13 active-run guard).
pub fn find_active_run(runs_dir: &Path) -> Option<String> {
    let entries = fs::read_dir(runs_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path().join("run.json");
        if let Ok(raw) = fs::read_to_string(&path) {
            #[derive(serde::Deserialize)]
            struct RunJson {
                run_id: String,
                status: String,
            }
            if let Ok(r) = serde_json::from_str::<RunJson>(&raw) {
                if r.status == "running" {
                    return Some(r.run_id);
                }
            }
        }
    }
    None
}

pub fn quarantine_txn_dir(data_dir: &Path, txn_id: &str) -> PathBuf {
    data_dir.join("quarantine").join(txn_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_path_file_and_dir() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("dbg.js");
        fs::write(&src, b"console.log(1)").unwrap();
        let dst = dir.path().join("items").join("1-dbg.js");
        fs::create_dir_all(dst.parent().unwrap()).unwrap();
        let (bytes, count) = move_path(&src, &dst).unwrap();
        assert_eq!(bytes, 14);
        assert_eq!(count, 1);
        assert!(!src.exists());

        // Directory with nested content.
        let dsrc = dir.path().join("scratch");
        fs::create_dir_all(dsrc.join("sub")).unwrap();
        fs::write(dsrc.join("a.txt"), b"aaa").unwrap();
        fs::write(dsrc.join("sub").join("b.txt"), b"bb").unwrap();
        let ddst = dir.path().join("items").join("2-scratch");
        let (bytes, count) = move_path(&dsrc, &ddst).unwrap();
        assert_eq!(bytes, 5);
        assert_eq!(count, 2); // tree_stats counts files only: a.txt + b.txt
    }

    #[test]
    fn locked_file_detection() {
        let e = io::Error::from_raw_os_error(32);
        assert!(is_locked(&e));
        let e2 = io::Error::from_raw_os_error(5);
        assert!(is_locked(&e2));
    }
}
