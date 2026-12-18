use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::session::SessionSummary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileOpKind {
    Create,
    Write,
    Edit,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpConfidence {
    Explicit,
    Inferred,
}

/// A normalized file operation extracted from a session trace (§7.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileOp {
    pub path: PathBuf,
    pub op: FileOpKind,
    pub time_ms: i64,
    pub tool: String,
    pub confidence: OpConfidence,
}

/// A shell-ish command hint from a session trace.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandHint {
    pub time_ms: i64,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub background: bool,
    #[serde(default)]
    pub tool: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeWindow {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Compact normalized session representation; no message bodies (§7.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTrace {
    pub summary: SessionSummary,
    pub window: TimeWindow,
    #[serde(default)]
    pub file_ops: Vec<FileOp>,
    #[serde(default)]
    pub commands: Vec<CommandHint>,
    #[serde(default)]
    pub final_text: String,
    #[serde(default)]
    pub message_count: u32,
    #[serde(default)]
    pub tool_call_count: u32,
    #[serde(default)]
    pub warnings: Vec<String>,
}

impl SessionTrace {
    /// `true` when any non-delete file op references `path` or one of its ancestor dirs (§7.5).
    pub fn trace_references(&self, path: &std::path::Path) -> bool {
        let target = crate::core::fsx::norm_path(path);
        for op in &self.file_ops {
            if op.op == FileOpKind::Delete {
                continue;
            }
            let p = crate::core::fsx::norm_path(&op.path);
            if p == target || p.starts_with(&(target.clone() + "/")) {
                return true;
            }
        }
        false
    }

    /// `true` when a command plausibly references `path` (§7.5): absolute path token or a
    /// short name resolvable from the command/session cwd.
    pub fn commands_reference(&self, path: &std::path::Path, workspace_root: Option<&std::path::Path>) -> bool {
        let target = crate::core::fsx::norm_path(path);
        for cmd in &self.commands {
            if command_text_references(&cmd.command, &target, cmd.cwd.as_deref(), workspace_root) {
                return true;
            }
        }
        false
    }

    /// `mentioned_in_final` (§7.5): basename / relative / absolute path occurs in final text.
    pub fn mentions_in_final(&self, path: &std::path::Path, workspace_root: Option<&std::path::Path>) -> bool {
        crate::core::mentions::mentioned_in_final(path, &self.final_text, workspace_root)
    }
}

/// Check whether `command` text references normalized-path `target`.
fn command_text_references(
    command: &str,
    target: &str,
    cmd_cwd: Option<&std::path::Path>,
    session_cwd: Option<&std::path::Path>,
) -> bool {
    let norm_cmd = crate::core::fsx::norm_str(command);
    // Absolute path appears in the command text (normalized).
    if norm_cmd.contains(target) {
        return true;
    }
    // Resolve relative path-like tokens (must contain '/') from command cwd / session cwd.
    let bases: Vec<&std::path::Path> = [cmd_cwd, session_cwd].into_iter().flatten().collect();
    for base in &bases {
        for tok in norm_cmd.split(|c: char| c.is_whitespace() || "'\";|&()<>()".contains(c)) {
            if !tok.contains('/') {
                continue;
            }
            let joined_tok = crate::core::fsx::norm_str(&base.join(tok).to_string_lossy());
            if joined_tok == target || joined_tok.starts_with(&(target.to_owned() + "/")) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(ops: Vec<FileOp>, cmds: Vec<CommandHint>) -> SessionTrace {
        SessionTrace {
            summary: SessionSummary {
                harness_id: "t".into(),
                session_id: "s".into(),
                title: None,
                cwd: Some(r"C:\proj".into()),
                created_at_ms: 0,
                updated_at_ms: 100,
                storage_ref: String::new(),
                parent_session_id: None,
                message_count: None,
                archived: false,
            },
            window: TimeWindow { start_ms: 0, end_ms: 100 },
            file_ops: ops,
            commands: cmds,
            final_text: String::new(),
            message_count: 0,
            tool_call_count: 0,
            warnings: Vec::new(),
        }
    }

    fn op(path: &str) -> FileOp {
        FileOp {
            path: path.into(),
            op: FileOpKind::Write,
            time_ms: 1,
            tool: "write".into(),
            confidence: OpConfidence::Explicit,
        }
    }

    #[test]
    fn trace_reference_ancestor_dir() {
        let t = trace(vec![op(r"C:\proj\scratch\a.txt")], vec![]);
        assert!(t.trace_references(std::path::Path::new(r"C:\proj\scratch")));
        assert!(!t.trace_references(std::path::Path::new(r"C:\proj\other")));
    }

    #[test]
    fn command_reference_token_boundary() {
        let t = trace(
            vec![],
            vec![CommandHint {
                time_ms: 1,
                command: "node tmpx/server.js".into(),
                cwd: Some(r"C:\proj".into()),
                background: false,
                tool: "shell".into(),
            }],
        );
        assert!(t.commands_reference(std::path::Path::new(r"C:\proj\tmpx"), None));
        // substring false positive must not match
        let t2 = trace(
            vec![],
            vec![CommandHint {
                time_ms: 1,
                command: "echo tmp".into(),
                cwd: Some(r"C:\proj".into()),
                background: false,
                tool: "shell".into(),
            }],
        );
        assert!(!t2.commands_reference(std::path::Path::new(r"C:\proj\tmp"), None));
    }

    #[test]
    fn delete_ops_do_not_count_as_reference() {
        let t = trace(
            vec![FileOp {
                path: r"C:\proj\x.txt".into(),
                op: FileOpKind::Delete,
                time_ms: 1,
                tool: "edit".into(),
                confidence: OpConfidence::Explicit,
            }],
            vec![],
        );
        assert!(!t.trace_references(std::path::Path::new(r"C:\proj\x.txt")));
    }
}
