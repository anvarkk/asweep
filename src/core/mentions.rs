use std::path::Path;

/// `mentioned_in_final` (§7.5): the basename, workspace-relative path or absolute normalized
/// path of `path` occurs in `final_text`. Case-insensitive on Windows. The signal marks
/// "agent's result", never garbage.
pub fn mentioned_in_final(path: &Path, final_text: &str, workspace_root: Option<&Path>) -> bool {
    if final_text.is_empty() {
        return false;
    }
    let hay = lower(final_text);

    // Absolute normalized path.
    let abs_norm = crate::core::fsx::norm_path(path);
    if abs_norm.len() > 2 && hay.contains(&lower(&abs_norm)) {
        return true;
    }

    // Workspace-relative path (forward slashes).
    if let Some(root) = workspace_root {
        if crate::core::fsx::is_inside_or_same(root, path) {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_norm = rel.to_string_lossy().replace('\\', "/");
                if rel_norm.len() > 2 && hay.contains(&lower(&rel_norm)) {
                    return true;
                }
            }
        }
    }

    // Basename with token boundaries to avoid silly false positives inside longer words.
    if let Some(bn) = path.file_name().map(|s| s.to_string_lossy().to_string()) {
        let bn_lower = lower(&bn);
        if !bn_lower.is_empty() && contains_token(&hay, &bn_lower) {
            return true;
        }
    }
    false
}

fn lower(s: &str) -> String {
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s.to_string()
    }
}

/// Substring check with non-alphanumeric boundaries (paths contain dots/slashes; a bare `x`
/// inside `axb` should not count, but `a.txt` inside `see a.txt ok` must).
fn contains_token(hay: &str, needle: &str) -> bool {
    let bytes_h = hay.as_bytes();
    let bytes_n = needle.as_bytes();
    if bytes_n.len() > bytes_h.len() {
        return false;
    }
    let mut start = 0usize;
    while let Some(pos) = find(&bytes_h[start..], bytes_n).map(|p| p + start) {
        let before_ok = pos == 0 || !bytes_h[pos - 1].is_ascii_alphanumeric();
        let end = pos + bytes_n.len();
        let after_ok = end >= bytes_h.len() || !bytes_h[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = pos + 1;
    }
    false
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basename_mention() {
        let p = Path::new("/proj/scratch/dbg.js");
        assert!(mentioned_in_final(p, "Готово: переписал scratch/dbg.js", None));
        // Case-insensitive matching is Windows-only (§7.5).
        assert_eq!(mentioned_in_final(p, "обновил DBG.JS", Some(Path::new("/proj"))), cfg!(windows));
    }

    #[test]
    fn relative_path_mention() {
        let p = Path::new("/proj/src/main.rs");
        assert!(mentioned_in_final(p, "правки в src/main.rs", Some(Path::new("/proj"))));
    }

    #[test]
    fn no_false_positive_substring() {
        let p = Path::new("/proj/x.txt");
        assert!(!mentioned_in_final(p, "axxb xxttx", None));
        assert!(mentioned_in_final(p, "see x.txt ok", None));
    }

    #[test]
    fn empty_final_text() {
        assert!(!mentioned_in_final(Path::new("/a/b"), "", None));
    }
}
