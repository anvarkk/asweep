pub mod antigravity;
pub mod claude_code;
pub mod codex;
pub mod deepseek_harness;
pub mod kimi;
pub mod lm_studio;
pub mod opencode;
pub mod registry;
pub mod sidecar;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    Linux,
}

impl Platform {
    pub fn current() -> Self {
        match std::env::consts::OS {
            "windows" => Self::Windows,
            "macos" => Self::MacOs,
            _ => Self::Linux,
        }
    }
}

/// Everything an adapter needs; roots are injected and overridable in tests (§9.1).
#[derive(Clone)]
pub struct AdapterContext {
    pub home_dir: PathBuf,
    pub temp_dirs: Vec<PathBuf>,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub platform: Platform,
}

impl AdapterContext {
    pub fn new(home_dir: PathBuf, data_dir: PathBuf, config_dir: PathBuf) -> Self {
        Self { home_dir, temp_dirs: crate::paths::temp_dirs(), data_dir, config_dir, platform: Platform::current() }
    }
}

/// Adapter feature flags (§9.1).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Capabilities {
    pub subagents: bool,
    pub archive: bool,
}

/// List options; `include_archived` also enables subagent/subsession listings (§5.2 `--all`).
#[derive(Debug, Clone, Copy, Default)]
pub struct ListOptions {
    pub include_archived: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

impl AdapterError {
    pub fn other(msg: impl Into<String>) -> Self {
        Self::Other(msg.into())
    }
}

pub type AdapterResult<T> = Result<T, AdapterError>;

#[derive(Debug, Clone)]
pub struct AdapterDetection {
    pub installed: bool,
    pub data_roots: Vec<PathBuf>,
    pub notes: Vec<String>,
}

/// The built-in adapter contract (§9.1). Read-only, streaming, tolerant of unknown events.
pub trait HarnessAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection;
    fn list_sessions(
        &self,
        ctx: &AdapterContext,
        opts: &ListOptions,
    ) -> AdapterResult<Vec<crate::model::SessionSummary>>;
    fn read_session(
        &self,
        ctx: &AdapterContext,
        summary: &crate::model::SessionSummary,
    ) -> AdapterResult<crate::model::SessionTrace>;
}

/// Adapter status for `adapters list` / doctor (§9.1).
#[derive(Debug, Clone, Serialize)]
pub struct AdapterStatus {
    pub id: String,
    pub display_name: String,
    pub source: AdapterSourceKind,
    pub installed: bool,
    #[serde(default)]
    pub data_roots: Vec<PathBuf>,
    #[serde(default)]
    pub session_count: Option<u32>,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterSourceKind {
    Builtin,
    External,
}

/// Shared trace-building helper used by several adapters (§9.1 limits).
pub struct TraceBuilder {
    pub file_ops: Vec<crate::model::FileOp>,
    pub commands: Vec<crate::model::CommandHint>,
    pub message_count: u32,
    pub tool_call_count: u32,
    pub warnings: std::collections::HashMap<String, u64>,
    // final-text tracking
    current_text: String,
    last_final_ms: i64,
}

impl TraceBuilder {
    pub fn new() -> Self {
        Self {
            file_ops: Vec::new(),
            commands: Vec::new(),
            message_count: 0,
            tool_call_count: 0,
            warnings: Default::default(),
            current_text: String::new(),
            last_final_ms: 0,
        }
    }

    /// Feed assistant text; a subsequent non-text event (tool call) resets the buffer so only
    /// the trailing final answer survives (§9.1 `final_text`).
    pub fn push_text(&mut self, text: &str, time_ms: i64) {
        if !self.current_text.is_empty() {
            self.current_text.push('\n');
        }
        self.current_text.push_str(text);
        // Keep only the tail (≤ MAX_FINAL_TEXT_BYTES).
        let bytes = self.current_text.len();
        if bytes > crate::core::MAX_FINAL_TEXT_BYTES * 2 {
            let cut = bytes - crate::core::MAX_FINAL_TEXT_BYTES;
            self.current_text.drain(..cut);
        }
        self.last_final_ms = time_ms.max(self.last_final_ms);
    }

    pub fn reset_text(&mut self) {
        self.current_text.clear();
    }

    pub fn add_file_op(&mut self, op: crate::model::FileOp) {
        if self.file_ops.len() >= crate::core::MAX_FILE_OPS {
            self.warn("file-ops-limit");
            return;
        }
        self.file_ops.push(op);
    }

    pub fn add_command(&mut self, cmd: crate::model::CommandHint) {
        if self.commands.len() >= crate::core::MAX_COMMANDS {
            self.warn("commands-limit");
            return;
        }
        let mut c = cmd;
        if c.command.len() > crate::core::MAX_COMMAND_BYTES {
            c.command.truncate(crate::core::MAX_COMMAND_BYTES);
            self.warn("command-truncated");
        }
        self.commands.push(c);
    }

    pub fn warn(&mut self, key: impl Into<String>) {
        *self.warnings.entry(key.into()).or_insert(0) += 1;
    }

    /// Finalize into a `SessionTrace` (§7.2).
    pub fn finish(
        self,
        summary: crate::model::SessionSummary,
        window: crate::model::TimeWindow,
    ) -> crate::model::SessionTrace {
        let mut warnings: Vec<String> = self.warnings.into_iter().map(|(k, n)| format!("{}:{}", k, n)).collect();
        warnings.sort();
        crate::model::SessionTrace {
            summary,
            window,
            file_ops: self.file_ops,
            commands: self.commands,
            final_text: self.current_text,
            message_count: self.message_count,
            tool_call_count: self.tool_call_count,
            warnings,
        }
    }
}

impl Default for TraceBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Normalize a harness cwd-encoded directory name back to nothing useful (informational only).
pub fn encode_cwd(path_str: &str) -> String {
    path_str.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Tracks `[min, max]` of significant event timestamps for the activity window (§7.1).
#[derive(Debug, Default)]
pub struct WindowTrack {
    min: Option<i64>,
    max: Option<i64>,
}

impl WindowTrack {
    pub fn touch(&mut self, ms: i64) {
        if ms <= 0 {
            return;
        }
        match self.min {
            Some(m) if ms < m => self.min = Some(ms),
            None => self.min = Some(ms),
            _ => {}
        }
        match self.max {
            Some(m) if ms > m => self.max = Some(ms),
            None => self.max = Some(ms),
            _ => {}
        }
    }

    /// Resolve the window; when no significant events were seen, fall back to `[created, updated]`.
    pub fn resolve(self, fallback_start: i64, fallback_end: i64) -> crate::model::TimeWindow {
        crate::model::TimeWindow {
            start_ms: self.min.unwrap_or(fallback_start),
            end_ms: self.max.unwrap_or(fallback_end),
        }
    }
}

/// List directory entries leniently (missing dir or IO error → empty vec).
pub fn list_dir_entries(dir: &std::path::Path) -> Vec<std::fs::DirEntry> {
    match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(Result::ok).collect(),
        Err(_) => Vec::new(),
    }
}

/// Open a session file for streaming line reads. Transparently handles zstd (single or multi
/// frame) via the shared decoder; plain files pass through unchanged (§9.2 zstd note).
pub fn open_session_reader(
    path: &std::path::Path,
) -> AdapterResult<crate::core::jsonl::JsonlReader<Box<dyn std::io::BufRead>>> {
    let bytes = std::fs::read(path)?;
    let data = if bytes.len() >= 4 && bytes[..2] == [0x28, 0xB5] {
        crate::core::zstd_decode::decode_zstd_to_vec(std::io::Cursor::new(&bytes))?
    } else {
        bytes
    };
    Ok(crate::core::jsonl::JsonlReader::new(Box::new(std::io::BufReader::new(std::io::Cursor::new(data)))))
}

/// Normalize an integer timestamp of unknown unit (seconds / ms / µs) to epoch milliseconds.
pub fn normalize_epoch_ms(v: i64) -> i64 {
    let a = v.unsigned_abs();
    if a == 0 {
        0
    } else if a >= 1_000_000_000_000_000 {
        // microseconds
        v / 1_000
    } else if a < 100_000_000_000 {
        // seconds (below ~year 5138)
        v * 1_000
    } else {
        v
    }
}

/// Best-effort extraction of an epoch-ms timestamp from a JSON value/string/number (§9.2).
pub fn time_from_json(v: &serde_json::Value) -> i64 {
    crate::core::time::parse_time_flexible(v).map(normalize_epoch_ms).unwrap_or(0)
}
