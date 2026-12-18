use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Item status inside a transaction manifest (§8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Pending,
    Quarantined,
    Restored,
    Purged,
    Failed,
}

/// One file/dir moved into quarantine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxnItem {
    pub seq: u32,
    pub category: String,
    pub kind: String,
    pub confidence: String,
    pub original_path: PathBuf,
    pub quarantine_path: PathBuf,
    pub size_bytes: u64,
    pub mtime_ms: i64,
    #[serde(default)]
    pub file_count: u32,
    pub status: ItemStatus,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub restored_at: Option<String>,
    #[serde(default)]
    pub purged_at: Option<String>,
}

/// A process killed during the transaction (§8.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxnProcess {
    pub pid: u32,
    pub start_time_ms: i64,
    pub name: String,
    #[serde(default)]
    pub cmdline: String,
    pub confidence: String,
    pub killed: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

/// A skipped candidate with a machine-readable reason (§8.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkippedItem {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TxnStats {
    pub files: u32,
    pub dirs: u32,
    pub bytes: u64,
    #[serde(default)]
    pub processes_killed: u32,
}

/// Transaction manifest: write-ahead journal record (§8.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TxnManifest {
    pub version: u32,
    pub txn_id: String,
    pub created_at: String,
    #[serde(default)]
    pub finished_at: Option<String>,
    pub harness_id: String,
    #[serde(default)]
    pub session_ids: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    pub scan_id: String,
    #[serde(default)]
    pub items: Vec<TxnItem>,
    #[serde(default)]
    pub processes: Vec<TxnProcess>,
    #[serde(default)]
    pub skipped: Vec<SkippedItem>,
    #[serde(default)]
    pub stats: TxnStats,
    #[serde(default)]
    pub restored_at: Option<String>,
    #[serde(default)]
    pub purged_at: Option<String>,
}

/// Compact transaction summary for `history` (§5.4).
#[derive(Debug, Clone, Serialize)]
pub struct TxnSummary {
    pub txn_id: String,
    pub created_at: String,
    pub harness_id: String,
    pub items_total: usize,
    pub items_quarantined: usize,
    pub bytes: u64,
    pub processes_killed: u32,
    pub purged: bool,
    pub restored: bool,
}

impl TxnManifest {
    pub fn is_fully_purged(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|i| i.status == ItemStatus::Purged)
    }

    pub fn quarantined_items(&self) -> Vec<&TxnItem> {
        self.items.iter().filter(|i| i.status == ItemStatus::Quarantined).collect()
    }
}
