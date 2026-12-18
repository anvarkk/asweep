use std::path::{Component, Path, PathBuf};

/// Normalize a path string for comparisons: forward slashes; on Windows also lowercase (§13).
pub fn norm_str(s: &str) -> String {
    let replaced = s.replace('\\', "/");
    if cfg!(windows) {
        replaced.to_lowercase()
    } else {
        replaced
    }
}

/// Normalize a path for comparisons.
pub fn norm_path(p: &Path) -> String {
    norm_str(&p.to_string_lossy())
}

/// `true` when both paths denote the same directory/file (normalized comparison).
pub fn paths_equal(a: &Path, b: &Path) -> bool {
    let na = norm_path(a);
    let nb = norm_path(b);
    na == nb || strip_trailing_sep(&na) == strip_trailing_sep(&nb)
}

fn strip_trailing_sep(s: &str) -> String {
    s.trim_end_matches('/').to_string()
}

/// `is_inside(root, p)` (§13): normalized prefix check at component boundaries.
/// The root itself is NOT inside itself.
pub fn is_inside(root: &Path, p: &Path) -> bool {
    let r = strip_trailing_sep(&norm_path(root));
    let c = norm_path(p);
    if c == r {
        return false;
    }
    if let Some(rest) = c.strip_prefix(&format!("{}/", r)) {
        return !rest.is_empty() && !rest.split('/').any(|seg| seg == "..");
    }
    false
}

/// `true` when `p` equals root or is inside it.
pub fn is_inside_or_same(root: &Path, p: &Path) -> bool {
    paths_equal(root, p) || is_inside(root, p)
}

/// Resolve symlinks/junctions best-effort; returns the canonical path when possible.
/// On Windows `std` answers with extended-length (`\\?\`, `\\?\UNC\`) paths — they are
/// stripped so results stay comparable with ordinary user-visible paths (§13).
pub fn canonicalize(p: &Path) -> Option<PathBuf> {
    let c = p.canonicalize().ok()?;
    #[cfg(windows)]
    if let Some(s) = c.to_str() {
        if let Some(rest) = s.strip_prefix("\\\\?\\UNC\\") {
            return Some(PathBuf::from(format!("//{rest}")));
        }
        if let Some(rest) = s.strip_prefix("\\\\?\\") {
            return Some(PathBuf::from(rest));
        }
    }
    Some(c)
}

/// Canonical form when resolvable, otherwise the path unchanged (best-effort).
pub fn canonical_or_self(p: &Path) -> PathBuf {
    canonicalize(p).unwrap_or_else(|| p.to_path_buf())
}

/// `true` when the entry itself is a symlink (from `symlink_metadata`).
pub fn is_symlink(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Detect links/junctions for a directory by comparing its canonical form against the
/// parent's canonical form joined with the entry name (§13). Cheap enough for dirs only.
pub fn dir_is_link(parent: &Path, name: &str) -> bool {
    let direct = parent.join(name);
    match (canonicalize(parent), canonicalize(&direct)) {
        (Some(pc), Some(dc)) => !paths_equal(&pc.join(name), &dc) && norm_path(&pc.join(name)) != norm_path(&dc),
        _ => false,
    }
}

/// Remove a directory tree best-effort; returns number of removed entries.
pub fn remove_tree(root: &Path) -> std::io::Result<u64> {
    let md = std::fs::symlink_metadata(root)?;
    if md.file_type().is_symlink() || !md.is_dir() {
        std::fs::remove_file(root)?;
        return Ok(1);
    }
    let mut count = 0u64;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        count += remove_tree(&entry.path())?;
    }
    std::fs::remove_dir(root)?;
    Ok(count + 1)
}

/// Total size and file count of a tree (no content reads), following the given root.
pub fn tree_stats(root: &Path, limit: usize) -> (u64, u32) {
    let mut bytes = 0u64;
    let mut files = 0u32;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let Ok(md) = entry.metadata() else { continue };
            if md.is_dir() {
                stack.push(entry.path());
            } else if !md.file_type().is_symlink() {
                bytes += md.len();
                files += 1;
                if files as usize >= limit {
                    return (bytes, files);
                }
            }
        }
    }
    (bytes, files)
}

/// Best-effort display path relative to a base (for `display_path`).
pub fn display_relative(p: &Path, base: Option<&Path>) -> String {
    if let Some(b) = base {
        if is_inside_or_same(b, p) {
            if let Ok(rel) = p.strip_prefix(b) {
                return rel.to_string_lossy().to_string();
            }
        }
    }
    p.to_string_lossy().to_string()
}

/// Join path components safely (skips `..` at the start of relative joins is not needed here).
pub fn join_all(base: &Path, parts: &[&str]) -> PathBuf {
    let mut out = base.to_path_buf();
    for p in parts {
        out.push(p);
    }
    out
}

/// `true` when path has no `..` components and is absolute.
pub fn clean_absolute(p: &Path) -> Option<PathBuf> {
    if !p.is_absolute() {
        return None;
    }
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::Normal(s) => out.push(s),
            Component::Prefix(pr) => out.push(pr.as_os_str()),
            Component::RootDir => {}
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_checks() {
        let root = Path::new("/home/u/proj");
        assert!(is_inside(root, Path::new("/home/u/proj/a/b")));
        assert!(!is_inside(root, root));
        assert!(!is_inside(root, Path::new("/home/u/other")));
        assert!(!is_inside(root, Path::new("/home/u/projx")));
    }

    #[test]
    fn windows_normalization_case_and_separators() {
        if cfg!(windows) {
            let root = Path::new(r"C:\Proj");
            assert!(is_inside(root, Path::new(r"c:\proj\sub\x.txt")));
            assert!(!is_inside(Path::new(r"C:\a"), Path::new(r"C:\ab")));
        }
    }

    #[test]
    fn equal_paths() {
        assert!(paths_equal(Path::new("/a/b/"), Path::new("/a/b")));
        assert!(!paths_equal(Path::new("/a/b"), Path::new("/a/c")));
    }
}
