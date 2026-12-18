use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::walk::{walk, EntryKind, WalkLimits};

/// One baseline entry stored as a compact tuple `["f"|"d"|"l", size, mtime_ms]` (§7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineEntry {
    pub kind: char, // 'f' | 'd' | 'l'
    pub size: u64,
    pub mtime_ms: i64,
}

impl Serialize for BaselineEntry {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let mut seq = s.serialize_seq(Some(3))?;
        seq.serialize_element(&self.kind.to_string())?;
        seq.serialize_element(&self.size)?;
        seq.serialize_element(&self.mtime_ms)?;
        seq.end()
    }
}

impl<'de> Deserialize<'de> for BaselineEntry {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v: Vec<serde_json::Value> = Vec::deserialize(d)?;
        if v.len() != 3 {
            return Err(serde::de::Error::custom("baseline entry must have 3 fields"));
        }
        Ok(BaselineEntry {
            kind: v[0].as_str().and_then(|s| s.chars().next()).unwrap_or('f'),
            size: v[1].as_u64().unwrap_or(0),
            mtime_ms: v[2].as_i64().unwrap_or(0),
        })
    }
}

/// Git state captured alongside the baseline (§7.3).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BaselineGit {
    #[serde(default)]
    pub head: Option<String>,
    #[serde(default)]
    pub tracked_modified: Vec<String>,
    #[serde(default)]
    pub tracked_deleted: Vec<String>,
    #[serde(default)]
    pub untracked: Vec<String>,
}

/// Baseline snapshot persisted to `runs/<runId>/baseline.json` / `after.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baseline {
    pub version: u32,
    pub root: String,
    pub captured_at: i64,
    #[serde(default)]
    pub git: Option<BaselineGit>,
    pub entries: BTreeMap<String, BaselineEntry>,
}

impl Baseline {
    /// Capture a snapshot of `root` with configured limits (§7.3).
    pub fn capture(root: &Path, limits: WalkLimits, git_state: Option<BaselineGit>) -> Self {
        let (entries, _warnings) = walk(root, limits);
        let mut map = BTreeMap::new();
        for e in entries {
            let kind = match e.kind {
                EntryKind::File => 'f',
                EntryKind::Dir => 'd',
                EntryKind::Symlink => 'l',
            };
            map.insert(e.rel_path, BaselineEntry { kind, size: e.size_bytes, mtime_ms: e.mtime_ms });
        }
        Self {
            version: 1,
            root: root.to_string_lossy().to_string(),
            captured_at: crate::core::time::now_ms(),
            git: git_state,
            entries: map,
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::core::journal::write_json_atomic(path, self)
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }
}

/// Diff result (§7.3): created entries only matter; deletions are ignored by the caller.
#[derive(Debug, Clone, Default)]
pub struct BaselineDiff {
    pub created: Vec<(String, BaselineEntry)>,
    pub deleted_count: usize,
}

pub fn diff(before: &Baseline, after: &Baseline) -> BaselineDiff {
    let mut created = Vec::new();
    for (rel, entry) in &after.entries {
        if !before.entries.contains_key(rel) {
            created.push((rel.clone(), entry.clone()));
        }
    }
    let deleted_count = before.entries.keys().filter(|k| !after.entries.contains_key(*k)).count();
    BaselineDiff { created, deleted_count }
}

/// Absolute path of a baseline entry relative to the baseline root.
pub fn entry_abs(root: &Path, rel: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for seg in rel.split('/') {
        p.push(seg);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_and_diff() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.txt"), b"a").unwrap();
        let before = Baseline::capture(tmp.path(), WalkLimits::default(), None);
        std::fs::write(tmp.path().join("b.txt"), b"bb").unwrap();
        std::fs::create_dir(tmp.path().join("newdir")).unwrap();
        std::fs::remove_file(tmp.path().join("a.txt")).unwrap();
        let after = Baseline::capture(tmp.path(), WalkLimits::default(), None);

        let d = diff(&before, &after);
        let rels: Vec<&str> = d.created.iter().map(|(r, _)| r.as_str()).collect();
        assert!(rels.contains(&"b.txt"));
        assert!(rels.contains(&"newdir"));
        assert!(!rels.contains(&"a.txt"));
        assert_eq!(d.deleted_count, 1);

        // modified-in-both is not "created"
        std::fs::write(tmp.path().join("a.txt"), b"changed").unwrap();
        let after2 = Baseline::capture(tmp.path(), WalkLimits::default(), None);
        let d2 = diff(&before, &after2);
        assert!(!d2.created.iter().any(|(r, _)| r == "a.txt"));
    }

    #[test]
    fn save_load_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("x"), b"x").unwrap();
        let b = Baseline::capture(
            tmp.path(),
            WalkLimits::default(),
            Some(BaselineGit { head: Some("abc".into()), ..Default::default() }),
        );
        let path = tmp.path().join("baseline.json");
        b.save(&path).unwrap();
        let loaded = Baseline::load(&path).unwrap();
        assert_eq!(loaded.entries.len(), b.entries.len());
        assert_eq!(loaded.git.unwrap().head.as_deref(), Some("abc"));
    }
}
