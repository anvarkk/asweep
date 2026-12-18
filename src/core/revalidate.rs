//! Pre-move revalidation (§8.3): files by size+mtime, dirs by `dir_snapshot`.

use std::path::Path;

use crate::core::fsx;
use crate::core::MAX_DIR_SNAPSHOT_ENTRIES;
use crate::model::evidence::DirSnapshotEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Revalidate {
    Ok,
    /// Path vanished since scan.
    Missing,
    /// State differs from the recorded snapshot (reason for `skipped: changed-since-scan`).
    Changed(&'static str),
}

fn mtime_ms(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// File revalidation: exists, not a symlink, size and mtime match the scan record.
pub fn file(path: &Path, size_bytes: u64, mtime_ms_expected: i64) -> Revalidate {
    let md = match std::fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Revalidate::Missing,
        Err(_) => return Revalidate::Changed("stat-failed"),
    };
    if fsx::is_symlink(&md) || !md.is_file() {
        return Revalidate::Changed("not-a-plain-file");
    }
    if md.len() != size_bytes {
        return Revalidate::Changed("size");
    }
    if mtime_ms(&md) != mtime_ms_expected {
        return Revalidate::Changed("mtime");
    }
    Revalidate::Ok
}

/// Directory revalidation. With a recorded snapshot the whole tree is compared (bounded by
/// `MAX_DIR_SNAPSHOT_ENTRIES`); without one only existence and non-symlink status are checked
/// (skip-deep dirs keep at most the top level + dir mtime, which we cannot compare deeper).
pub fn dir(path: &Path, snapshot: Option<&[DirSnapshotEntry]>) -> Revalidate {
    let md = match std::fs::symlink_metadata(path) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Revalidate::Missing,
        Err(_) => return Revalidate::Changed("stat-failed"),
    };
    if fsx::is_symlink(&md) || !md.is_dir() {
        return Revalidate::Changed("not-a-dir");
    }
    let Some(entries) = snapshot else {
        return Revalidate::Ok;
    };
    let current = snapshot_tree(path);
    if current.len() != entries.len() {
        return Revalidate::Changed("entries-count");
    }
    for (cur, rec) in current.iter().zip(entries.iter()) {
        if cur.0 != rec.rel_path || cur.1 != rec.is_dir || cur.2 != rec.size_bytes || cur.3 != rec.mtime_ms {
            return Revalidate::Changed("tree");
        }
    }
    Revalidate::Ok
}

/// Build the same `(rel_path, is_dir, size, mtime)` snapshot format the engine records:
/// root entry (`rel_path == ""`) first, heavy dirs not descended, sorted by rel_path.
pub fn snapshot_tree(root: &Path) -> Vec<(String, bool, u64, i64)> {
    let mut out: Vec<(String, bool, u64, i64)> = Vec::new();
    if let Ok(md) = std::fs::symlink_metadata(root) {
        out.push((String::new(), true, 0, mtime_ms(&md)));
    }
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = stack.pop() {
        if out.len() >= MAX_DIR_SNAPSHOT_ENTRIES {
            break;
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let rel_child = if rel.is_empty() { name.clone() } else { format!("{}/{}", rel, name) };
            let md = match std::fs::symlink_metadata(entry.path()) {
                Ok(md) => md,
                Err(_) => continue,
            };
            let is_dir = md.is_dir();
            out.push((rel_child.clone(), is_dir, md.len(), mtime_ms(&md)));
            if is_dir && !crate::core::is_heavy_dir(&name) {
                stack.push((entry.path(), rel_child));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_revalidate_detects_changes() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.txt");
        std::fs::write(&f, b"hello").unwrap();
        let md = std::fs::metadata(&f).unwrap();
        let size = md.len();
        let mtime = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;

        assert_eq!(file(&f, size, mtime), Revalidate::Ok);
        assert_eq!(file(&f, size + 1, mtime), Revalidate::Changed("size"));
        assert_eq!(file(&f, size, mtime - 5000), Revalidate::Changed("mtime"));
        let missing = dir.path().join("gone");
        assert_eq!(file(&missing, 0, 0), Revalidate::Missing);
    }

    #[test]
    fn dir_snapshot_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("sub").join("b.txt"), b"12345").unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"x").unwrap();

        let snap = snapshot_tree(tmp.path());
        // root entry + a.txt + sub + sub/b.txt
        assert_eq!(snap.len(), 4);
        assert_eq!(snap[0].0, "");
        assert!(snap[0].1);
        assert_eq!(snap[1].0, "a.txt");
        assert!(!snap[1].1);
        assert_eq!(snap[1].2, 1);
        assert_eq!(snap[2].0, "sub");
        assert!(snap[2].1);

        let entries: Vec<DirSnapshotEntry> = snap
            .iter()
            .map(|(rel, is_dir, size, mtime)| DirSnapshotEntry {
                rel_path: rel.clone(),
                is_dir: *is_dir,
                size_bytes: *size,
                mtime_ms: *mtime,
            })
            .collect();
        assert_eq!(dir(tmp.path(), Some(&entries)), Revalidate::Ok);

        // Mutating the tree changes it.
        std::fs::write(tmp.path().join("new.txt"), b"n").unwrap();
        assert_ne!(dir(tmp.path(), Some(&entries)), Revalidate::Ok);
    }
}
