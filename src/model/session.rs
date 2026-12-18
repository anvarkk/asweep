use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// A session as reported by a harness adapter. `storage_ref` is opaque to the core (§9.1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub harness_id: String,
    pub session_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    pub storage_ref: String,
    #[serde(default)]
    pub parent_session_id: Option<String>,
    #[serde(default)]
    pub message_count: Option<u32>,
    #[serde(default)]
    pub archived: bool,
}

impl SessionSummary {
    /// Short id prefix matching used by `--session <prefix>` (§5.2).
    pub fn matches_prefix(&self, prefix: &str) -> bool {
        self.session_id.starts_with(prefix)
    }
}
