use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::evidence::{FileCandidate, ProcessCandidate, ProtectedWorkItem};
use super::trace::TimeWindow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanMode {
    /// `asweep run -- <agent>`: baseline before/after.
    Wrapper,
    /// Post-hoc scan of a finished session without baseline.
    PostHoc,
    /// Baseline-only (no session found after a run).
    BaselineOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanStats {
    pub obvious: usize,
    pub review: usize,
    pub processes: usize,
    pub bytes: u64,
}

/// A scan candidate; serialized tagged (§7.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Candidate {
    File(FileCandidate),
    Process(ProcessCandidate),
}

impl Candidate {
    pub fn confidence(&self) -> super::evidence::Confidence {
        match self {
            Self::File(c) => c.confidence,
            Self::Process(c) => c.confidence,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::File(c) => &c.id,
            Self::Process(c) => &c.id,
        }
    }

    pub fn selected_by_default(&self) -> bool {
        match self {
            Self::File(c) => c.selected_by_default,
            Self::Process(c) => c.selected_by_default,
        }
    }

    pub fn size_bytes(&self) -> u64 {
        match self {
            Self::File(c) => c.size_bytes,
            Self::Process(_) => 0,
        }
    }
}

/// Full scan report persisted to `<dataDir>/scans/<scanId>.json` (§7.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanReport {
    pub version: u32,
    pub scan_id: String,
    pub harness_id: String,
    #[serde(default)]
    pub session_id: Option<String>,
    /// All sessions covered by the report: one for a normal scan, several for a merged
    /// multi-session scan (TUI multi-select or `--session a,b`).
    #[serde(default)]
    pub session_ids: Vec<String>,
    #[serde(default)]
    pub workspace_root: Option<PathBuf>,
    #[serde(default)]
    pub categories: Vec<super::evidence::Category>,
    pub mode: ScanMode,
    #[serde(default)]
    pub window: Option<TimeWindow>,
    #[serde(default)]
    pub candidates: Vec<Candidate>,
    #[serde(default)]
    pub protected_work: Vec<ProtectedWorkItem>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub stats: ScanStats,
    pub created_at: String,
}

impl ScanReport {
    pub fn compute_stats(&mut self) {
        let mut stats = ScanStats { obvious: 0, review: 0, processes: 0, bytes: 0 };
        for c in &self.candidates {
            match c.confidence() {
                super::evidence::Confidence::Obvious => stats.obvious += 1,
                super::evidence::Confidence::Review => stats.review += 1,
            }
            if matches!(c, Candidate::Process(_)) {
                stats.processes += 1;
            }
            stats.bytes = stats.bytes.saturating_add(c.size_bytes());
        }
        self.stats = stats;
    }

    pub fn candidates_by_confidence(&self, conf: super::evidence::Confidence) -> Vec<&Candidate> {
        self.candidates.iter().filter(|c| c.confidence() == conf).collect()
    }
}
