use std::path::{Path, PathBuf};

use crate::core::fsx;
use crate::core::time::now_ms;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
}

/// One filesystem entry discovered by the bounded walk (§7.3).
#[derive(Debug, Clone)]
pub struct WalkEntry {
    pub rel_path: String,
    pub kind: EntryKind,
    pub size_bytes: u64,
    pub mtime_ms: i64,
}

/// Walk limits from config (§7.3): `scan.max_walk_entries`, `scan.max_walk_ms`.
#[derive(Debug, Clone)]
pub struct WalkLimits {
    pub max_entries: usize,
    pub deadline_ms: i64,
}

impl Default for WalkLimits {
    fn default() -> Self {
        Self { max_entries: 150_000, deadline_ms: now_ms() + 8_000 }
    }
}

/// Single-pass bounded walk of `root`: no symlink/junction following, `.git` skipped,
/// heavy directories recorded but not descended (§7.3). Returns entries and warnings.
pub fn walk(root: &Path, limits: WalkLimits) -> (Vec<WalkEntry>, Vec<String>) {
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    if !root.is_dir() {
        return (out, warnings);
    }
    let root_canon = fsx::canonicalize(root).unwrap_or_else(|| root.to_path_buf());

    // Stack of (absolute dir path, relative prefix)
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel_prefix)) = stack.pop() {
        if out.len() >= limits.max_entries {
            warnings.push("walk-limit-entries".to_string());
            break;
        }
        if now_ms() > limits.deadline_ms {
            warnings.push("walk-limit-time".to_string());
            break;
        }
        let rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for entry in rd.flatten() {
            if out.len() >= limits.max_entries {
                warnings.push("walk-limit-entries".to_string());
                break;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" {
                continue;
            }
            let rel = if rel_prefix.is_empty() { name.clone() } else { format!("{}/{}", rel_prefix, name) };
            let abs = dir.join(&name);

            let md = match std::fs::symlink_metadata(&abs) {
                Ok(md) => md,
                Err(_) => continue,
            };
            let ft = md.file_type();
            if fsx::is_symlink(&md) || (!ft.is_dir() && !ft.is_file()) {
                out.push(WalkEntry { rel_path: rel, kind: EntryKind::Symlink, size_bytes: 0, mtime_ms: mtime_of(&md) });
                continue;
            }
            if ft.is_dir() {
                // Junction detection via canonical mismatch (no winapi crate).
                let is_link = fsx::dir_is_link(&dir, &name);
                if is_link {
                    out.push(WalkEntry {
                        rel_path: rel,
                        kind: EntryKind::Symlink,
                        size_bytes: 0,
                        mtime_ms: mtime_of(&md),
                    });
                    continue;
                }
                let heavy = crate::core::is_heavy_dir(&name);
                out.push(WalkEntry {
                    rel_path: rel.clone(),
                    kind: EntryKind::Dir,
                    size_bytes: 0,
                    mtime_ms: mtime_of(&md),
                });
                if !heavy {
                    stack.push((fsx::canonicalize(&abs).unwrap_or(abs), rel));
                }
                continue;
            }
            out.push(WalkEntry { rel_path: rel, kind: EntryKind::File, size_bytes: md.len(), mtime_ms: mtime_of(&md) });
        }
    }
    let _ = root_canon;
    (out, warnings)
}

fn mtime_of(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walks_tree_with_limits_and_skips_git() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"hello").unwrap();
        std::fs::write(tmp.path().join("sub/b.txt"), b"x").unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        std::fs::write(tmp.path().join(".git/config"), b"g").unwrap();
        std::fs::create_dir(tmp.path().join("node_modules")).unwrap();
        std::fs::write(tmp.path().join("node_modules/pkg.js"), b"p").unwrap();

        let (entries, warnings) = walk(tmp.path(), WalkLimits { max_entries: 1000, deadline_ms: now_ms() + 5_000 });
        assert!(warnings.is_empty());
        let rels: Vec<&str> = entries.iter().map(|e| e.rel_path.as_str()).collect();
        assert!(rels.contains(&"a.txt"));
        assert!(rels.contains(&"sub"));
        assert!(rels.contains(&"sub/b.txt"));
        assert!(!rels.contains(&".git"));
        // heavy dir recorded, not descended
        assert!(rels.contains(&"node_modules"));
        assert!(!rels.contains(&"node_modules/pkg.js"));

        let (entries2, warnings2) = walk(tmp.path(), WalkLimits { max_entries: 1, deadline_ms: now_ms() + 5_000 });
        assert_eq!(warnings2, vec!["walk-limit-entries".to_string()]);
        assert_eq!(entries2.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_recorded_not_followed() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("real")).unwrap();
        std::fs::write(tmp.path().join("real/x.txt"), b"x").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("real"), tmp.path().join("link")).unwrap();
        let (entries, _w) = walk(tmp.path(), WalkLimits { max_entries: 100, deadline_ms: now_ms() + 5_000 });
        let link = entries.iter().find(|e| e.rel_path == "link").unwrap();
        assert_eq!(link.kind, EntryKind::Symlink);
        assert!(!entries.iter().any(|e| e.rel_path.starts_with("link/")));
    }
}
