pub mod baseline;
pub mod classify;
pub mod descendants;
pub mod engine;
pub mod fsx;
pub mod git;
pub mod ids;
pub mod ignore_rules_impl;
pub mod journal;
pub mod jsonl;
pub mod mentions;
pub mod processes;
pub mod purge;
pub mod quarantine;
pub mod restore;
pub mod revalidate;
pub mod rules;
pub mod session_match;
pub mod time;
pub mod walk;
pub mod wrapper;
pub mod zstd_decode;

/// Activity-window slack constants (§7.1).
pub const FS_TIME_SLACK_MS: i64 = 10_000;
pub const RUN_SESSION_MATCH_SLACK_MS: i64 = 30_000;
pub const PROCESS_GRACE_MS: u64 = 3_000;
pub const DESCENDANT_POLL_MS: u64 = 1_000;
pub const MAX_JSONL_LINE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_FINAL_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_COMMAND_BYTES: usize = 32 * 1024;
pub const MAX_FILE_OPS: usize = 20_000;
pub const MAX_COMMANDS: usize = 5_000;
pub const MAX_DIR_SNAPSHOT_ENTRIES: usize = 50_000;

/// Heavy directories that are never descended into (§7.3).
pub const HEAVY_DIRS: &[&str] = &[
    "node_modules",
    ".venv",
    "venv",
    "dist",
    "build",
    "target",
    "coverage",
    ".next",
    ".nuxt",
    ".turbo",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".cache",
];

pub fn is_heavy_dir(name: &str) -> bool {
    HEAVY_DIRS.contains(&name)
}
