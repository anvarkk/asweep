use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Project,
    Temp,
    Home,
    Processes,
}

impl Category {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Temp => "temp",
            Self::Home => "home",
            Self::Processes => "processes",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "project" => Some(Self::Project),
            "temp" => Some(Self::Temp),
            "home" => Some(Self::Home),
            "processes" => Some(Self::Processes),
            _ => None,
        }
    }
}

/// Scope of a file candidate (§7.2). Processes have no scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project,
    Temp,
    Home,
}

impl Scope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Temp => "temp",
            Self::Home => "home",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Obvious,
    Review,
}

impl Confidence {
    /// Lowercase label for CLI output.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Obvious => "obvious",
            Self::Review => "review",
        }
    }
}

/// Where a candidate came from (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Tracked,
    Preexisting,
    Session,
    #[default]
    Unknown,
}

/// Evidence sources merged into an `Evidence` (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Baseline,
    Trace,
    GitUntracked,
    Mtime,
    CommandRef,
}

/// Pattern class per Appendix A.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatternClass {
    Garbage,
    Cache,
    Build,
    Dep,
    #[default]
    None,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Evidence {
    pub origin: Origin,
    #[serde(default)]
    pub sources: Vec<Source>,
    #[serde(default)]
    pub trace_referenced: bool,
    #[serde(default)]
    pub mentioned_in_final: bool,
    #[serde(default)]
    pub pattern: PatternClass,
    #[serde(default)]
    pub pattern_detail: Option<String>,
    #[serde(default)]
    pub in_window: bool,
    #[serde(default)]
    pub baseline_created: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateKind {
    File,
    Dir,
    Process,
}

/// Snapshot entry for a directory candidate (revalidation, §7.2/§8.3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirSnapshotEntry {
    pub rel_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub mtime_ms: i64,
}

/// A file or directory candidate.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileCandidate {
    pub id: String,
    pub kind: CandidateKind,
    pub category: Scope,
    pub confidence: Confidence,
    pub selected_by_default: bool,
    pub path: PathBuf,
    pub display_path: String,
    pub size_bytes: u64,
    /// mtime recorded at scan time; used for `changed-since-scan` revalidation (§8.3).
    #[serde(default)]
    pub mtime_ms: i64,
    pub evidence: Evidence,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub dir_snapshot: Option<Vec<DirSnapshotEntry>>,
}

/// A process candidate (§7.8).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessCandidate {
    pub id: String,
    pub kind: CandidateKind,
    pub confidence: Confidence,
    pub selected_by_default: bool,
    pub pid: u32,
    pub start_time_ms: i64,
    pub name: String,
    pub cmdline: String,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProtectedKind {
    TrackedModified,
    TrackedDeleted,
    PreexistingUntracked,
    ProtectedLocation,
}

/// Work of the agent that must not be touched (§7.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtectedWorkItem {
    pub kind: ProtectedKind,
    pub path: PathBuf,
    #[serde(default)]
    pub note: Option<String>,
}
