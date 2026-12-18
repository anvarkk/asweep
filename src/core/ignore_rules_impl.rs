use std::path::Path;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// `.asweepignore` support (§10): gitignore syntax, protection-only. Matched paths are never
/// candidates; negation lines cannot un-deny the deny-list (enforced by callers ordering).
pub struct IgnoreRules {
    inner: Gitignore,
}

impl IgnoreRules {
    /// Load `<root>/.asweepignore` when present. Returns `None` when there is no file.
    pub fn load(root: &Path) -> std::io::Result<Option<Self>> {
        let path = root.join(".asweepignore");
        match std::fs::metadata(&path) {
            Ok(md) if md.is_file() => {}
            _ => return Ok(None),
        }
        let mut builder = GitignoreBuilder::new(root);
        if let Some(e) = builder.add(&path) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string()));
        }
        let inner = builder.build().map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        Ok(Some(Self { inner }))
    }

    /// `true` when the path (relative to the ignore root), any of its ancestor directories or
    /// its basename is ignored.
    pub fn is_ignored(&self, abs_path: &Path, rel_hint: Option<&str>) -> bool {
        if let Some(rel) = rel_hint {
            // Match the full path and every ancestor prefix (directory patterns like `build_out/`
            // only match when the component is treated as a directory).
            let comps: Vec<&str> = rel.split('/').collect();
            for i in 0..comps.len() {
                let prefix = comps[..=i].join("/");
                let is_last = i + 1 == comps.len();
                if self.inner.matched(&prefix, !is_last).is_ignore() {
                    return true;
                }
            }
        }
        // Fall back to basename matching against the ignore file's root.
        if let Some(name) = abs_path.file_name() {
            if self.inner.matched(name, false).is_ignore() {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_and_matches() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join(".asweepignore"), "*.log\nbuild_out/\n").unwrap();
        let rules = IgnoreRules::load(tmp.path()).unwrap().unwrap();
        assert!(rules.is_ignored(&tmp.path().join("a.log"), Some("a.log")));
        assert!(rules.is_ignored(&tmp.path().join("build_out/x.bin"), Some("build_out/x.bin")));
        assert!(!rules.is_ignored(&tmp.path().join("src/main.rs"), Some("src/main.rs")));
    }

    #[test]
    fn missing_file_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(IgnoreRules::load(tmp.path()).unwrap().is_none());
    }
}
