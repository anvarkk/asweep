//! Claude Code adapter (§9.2): `CLAUDE_CONFIG_DIR` ?? `~/.claude`, JSONL sessions under
//! `projects/<encoded-cwd>/<uuid>.jsonl` with optional `<uuid>/subagents/agent-*.jsonl`.

use std::path::{Path, PathBuf};

use super::{
    open_session_reader, time_from_json, AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities,
    HarnessAdapter, ListOptions, TraceBuilder, WindowTrack,
};
use crate::core::jsonl::parse_json;
use crate::model::{CommandHint, FileOp, FileOpKind, OpConfidence, SessionSummary, SessionTrace};

pub struct ClaudeCodeAdapter;

const ID: &str = "claude-code";

fn config_root(ctx: &AdapterContext) -> PathBuf {
    if let Some(v) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return PathBuf::from(v);
    }
    ctx.home_dir.join(".claude")
}

/// Peek at the first lines of a session file for `sessionId`/`cwd`/first timestamp and an
/// optional summary title (§9.2 lenient header scan). Bounded: at most 8 lines.
fn peek_session_file(path: &Path) -> (Option<String>, Option<PathBuf>, i64, Option<String>) {
    let mut session_id = None;
    let mut cwd = None;
    let mut first_ts = 0i64;
    let mut title = None;
    let reader = match open_session_reader(path) {
        Ok(r) => r,
        Err(_) => return (None, None, 0, None),
    };
    let mut lines = reader;
    for _ in 0..8 {
        let Ok(Some(line)) = lines.next_line() else { break };
        let Some(v) = parse_json(&line) else { continue };
        if session_id.is_none() {
            session_id = v.get("sessionId").and_then(|x| x.as_str()).map(str::to_string);
        }
        if cwd.is_none() {
            cwd = v.get("cwd").and_then(|x| x.as_str()).map(PathBuf::from);
        }
        if first_ts == 0 {
            first_ts = v.get("timestamp").map(time_from_json).unwrap_or(0);
        }
        if title.is_none() && v.get("type").and_then(|t| t.as_str()) == Some("summary") {
            title = v.get("summary").and_then(|x| x.as_str()).map(str::to_string);
        }
    }
    (session_id, cwd, first_ts, title)
}

fn mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|md| md.modified())
        .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
        .unwrap_or(0)
}

fn summary_for_file(path: &Path, parent_session_id: Option<String>) -> SessionSummary {
    let (peeked_id, cwd, first_ts, title) = peek_session_file(path);
    let session_id = peeked_id.unwrap_or_else(|| {
        path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string())
    });
    let updated = mtime_ms(path).max(first_ts);
    SessionSummary {
        harness_id: ID.to_string(),
        session_id,
        title,
        cwd,
        created_at_ms: first_ts.max(0),
        updated_at_ms: updated,
        storage_ref: path.display().to_string(),
        parent_session_id,
        message_count: None,
        archived: false,
    }
}

/// Map a Claude Code `tool_use` block (§9.2 table).
fn map_tool_use(tb: &mut TraceBuilder, window: &mut WindowTrack, name: &str, input: &serde_json::Value, time_ms: i64) {
    window.touch(time_ms);
    tb.tool_call_count += 1;
    tb.reset_text();
    let s = |k: &str| input.get(k).and_then(|x| x.as_str()).map(str::to_string);
    match name {
        "Write" => match s("file_path") {
            Some(p) => tb.add_file_op(FileOp {
                path: PathBuf::from(&p),
                op: FileOpKind::Create,
                time_ms,
                tool: "claude-code.Write".into(),
                confidence: OpConfidence::Explicit,
            }),
            None => tb.warn("tool-no-path"),
        },
        "Edit" | "MultiEdit" => match s("file_path") {
            Some(p) => tb.add_file_op(FileOp {
                path: PathBuf::from(&p),
                op: FileOpKind::Edit,
                time_ms,
                tool: format!("claude-code.{name}"),
                confidence: OpConfidence::Explicit,
            }),
            None => tb.warn("tool-no-path"),
        },
        "NotebookEdit" => match s("notebook_path") {
            Some(p) => tb.add_file_op(FileOp {
                path: PathBuf::from(&p),
                op: FileOpKind::Edit,
                time_ms,
                tool: "claude-code.NotebookEdit".into(),
                confidence: OpConfidence::Explicit,
            }),
            None => tb.warn("tool-no-path"),
        },
        "Bash" => match s("command") {
            Some(cmd) if !cmd.is_empty() => {
                let background = input.get("run_in_background").and_then(|b| b.as_bool()).unwrap_or(false);
                tb.add_command(CommandHint {
                    time_ms,
                    command: cmd,
                    cwd: None,
                    background,
                    tool: "claude-code.Bash".into(),
                });
            }
            _ => tb.warn("tool-no-command"),
        },
        // Agent/Task spawn subagents (listed separately); Read/Glob/Grep/WebFetch/TodoWrite/MCP
        // are non-file operations (§9.2).
        _ => {}
    }
}

impl HarnessAdapter for ClaudeCodeAdapter {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "Claude Code"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { subagents: true, archive: false }
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let root = config_root(ctx);
        let projects = root.join("projects");
        if root.is_dir() || projects.is_dir() {
            AdapterDetection { installed: true, data_roots: vec![root], notes: Vec::new() }
        } else {
            AdapterDetection {
                installed: false,
                data_roots: Vec::new(),
                notes: vec!["каталог ~/.claude не найден".into()],
            }
        }
    }

    fn list_sessions(&self, ctx: &AdapterContext, opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let projects = config_root(ctx).join("projects");
        if !projects.is_dir() {
            return Err(AdapterError::other(format!("нет каталога проектов: {}", projects.display())));
        }
        let mut out = Vec::new();
        let project_dirs = match std::fs::read_dir(&projects) {
            Ok(rd) => rd.collect::<Result<Vec<_>, _>>().unwrap_or_default(),
            Err(_) => return Ok(out),
        };
        for pd in project_dirs {
            if !pd.path().is_dir() {
                continue;
            }
            let entries = match std::fs::read_dir(pd.path()) {
                Ok(rd) => rd.collect::<Result<Vec<_>, _>>().unwrap_or_default(),
                Err(_) => continue,
            };
            for e in entries {
                let path = e.path();
                if path.is_file() && path.extension().and_then(|x| x.to_str()) == Some("jsonl") {
                    out.push(summary_for_file(&path, None));
                } else if opts.include_archived && path.is_dir() {
                    // `<uuid>/subagents/agent-*.jsonl` (§9.2).
                    let sub_dir = path.join("subagents");
                    if let Ok(rd) = std::fs::read_dir(&sub_dir) {
                        for se in rd.flatten() {
                            let sp = se.path();
                            if sp.is_file() && sp.extension().and_then(|x| x.to_str()) == Some("jsonl") {
                                out.push(summary_for_file(
                                    &sp,
                                    Some(path.file_name().unwrap_or_default().to_string_lossy().to_string()),
                                ));
                            }
                        }
                    }
                }
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
        Ok(out)
    }

    fn read_session(&self, ctx: &AdapterContext, summary: &SessionSummary) -> AdapterResult<SessionTrace> {
        let _ = ctx;
        let path = PathBuf::from(&summary.storage_ref);
        if !path.is_file() {
            return Err(AdapterError::other(format!("файл сессии не найден: {}", path.display())));
        }
        let mut tb = TraceBuilder::new();
        let mut window = WindowTrack::default();
        let reader = open_session_reader(&path)?;
        let mut lines = reader;
        while let Ok(Some(line)) = lines.next_line() {
            let Some(v) = parse_json(&line) else {
                tb.warn("broken-json");
                continue;
            };
            let rec_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let ts = v.get("timestamp").map(time_from_json).unwrap_or(0);
            match rec_type {
                "user" | "assistant" => {
                    window.touch(ts);
                    tb.message_count += 1;
                    if let Some(content) = v.get("message").and_then(|m| m.get("content")) {
                        match content {
                            serde_json::Value::Array(blocks) => {
                                for block in blocks {
                                    match block.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                                        "text" if rec_type == "assistant" => {
                                            if let Some(text) = block.get("text").and_then(|x| x.as_str()) {
                                                tb.push_text(text, ts);
                                            }
                                        }
                                        "tool_use" => {
                                            let name = block.get("name").and_then(|x| x.as_str()).unwrap_or("");
                                            let input = block.get("input").cloned().unwrap_or(serde_json::Value::Null);
                                            map_tool_use(&mut tb, &mut window, name, &input, ts);
                                        }
                                        "tool_result" => {
                                            // Counts toward the window only (§7.1).
                                            window.touch(ts);
                                        }
                                        "thinking" => {}
                                        other => tb.warn(format!("unknown-block:{other}")),
                                    }
                                }
                            }
                            serde_json::Value::String(text) if rec_type == "assistant" => {
                                tb.push_text(text, ts);
                            }
                            _ => {}
                        }
                    }
                }
                "summary" | "system" => {} // service records (§7.1: not significant).
                other => {
                    if !other.is_empty() {
                        tb.warn(format!("unknown-event:{other}"));
                    }
                }
            }
        }
        let created = summary.created_at_ms;
        let updated = summary.updated_at_ms.max(created);
        Ok(tb.finish(summary.clone(), window.resolve(created, updated)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_fixture(root: &Path) -> PathBuf {
        let proj = root.join("projects").join("-E-asweep-proj");
        std::fs::create_dir_all(proj.join("sess/subagents")).unwrap();
        let main = proj.join("11111111-2222-3333-4444-555555555555.jsonl");
        std::fs::write(
            &main,
            concat!(
                r#"{"type":"user","sessionId":"11111111-2222-3333-4444-555555555555","cwd":"/asweep/proj","timestamp":"2025-06-01T10:00:00Z","message":{"content":[{"type":"text","text":"do it"}]}}"#,
                "\n",
                r#"{"type":"assistant","sessionId":"s","cwd":"/asweep/proj","timestamp":"2025-06-01T10:00:05Z","message":{"content":[{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"/asweep/proj/scratch.txt","content":"x"}}]}}"#,
                "\n",
                r#"{"type":"assistant","sessionId":"s","cwd":"/asweep/proj","timestamp":"2025-06-01T10:00:06Z","message":{"content":[{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"npm run build","run_in_background":true}}]}}"#,
                "\n",
                r#"{"type":"user","sessionId":"s","timestamp":"2025-06-01T10:00:07Z","message":{"content":[{"type":"tool_result","tool_use_id":"t1"}]}}"#,
                "\n",
                "{broken",
                "\n",
                r#"{"type":"assistant","sessionId":"s","timestamp":"2025-06-01T10:00:10Z","message":{"content":[{"type":"text","text":"Finished, scratch.txt created."}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let sub = proj.join("sess").join("subagents").join("agent-abc.jsonl");
        std::fs::write(
            &sub,
            r#"{"type":"user","sessionId":"agent-abc","cwd":"/asweep/proj","timestamp":"2025-06-01T10:00:02Z","message":{"content":[{"type":"text","text":"sub"}]}}"#,
        )
        .unwrap();
        main
    }

    /// Both tests mutate `CLAUDE_CONFIG_DIR`; serialize them so they cannot race.
    fn env_lock() -> &'static std::sync::Mutex<()> {
        static M: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        M.get_or_init(|| std::sync::Mutex::new(()))
    }

    #[test]
    fn list_and_read() {
        let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        write_fixture(tmp.path());
        std::env::set_var("CLAUDE_CONFIG_DIR", tmp.path().to_str().unwrap());
        let ctx = AdapterContext::new(tmp.path().join("home"), tmp.path().join("data"), tmp.path().join("config"));
        let ad = ClaudeCodeAdapter;
        assert!(ad.detect(&ctx).installed);

        let plain = ad.list_sessions(&ctx, &ListOptions { include_archived: false }).unwrap();
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].session_id, "11111111-2222-3333-4444-555555555555");
        assert_eq!(plain[0].cwd.as_deref(), Some(Path::new("/asweep/proj")));

        let all = ad.list_sessions(&ctx, &ListOptions { include_archived: true }).unwrap();
        assert_eq!(all.len(), 2);
        let sub = all.iter().find(|s| s.session_id == "agent-abc").unwrap();
        assert_eq!(sub.parent_session_id.as_deref(), Some("sess"));

        let trace = ad.read_session(&ctx, &plain[0]).unwrap();
        assert_eq!(trace.file_ops.len(), 1);
        assert_eq!(trace.commands.len(), 1);
        assert!(trace.commands[0].background);
        assert!(trace.final_text.contains("Finished"));
        assert!(trace.warnings.iter().any(|w| w.starts_with("broken-json")));
        std::env::remove_var("CLAUDE_CONFIG_DIR");
    }

    #[test]
    fn missing_root_not_installed() {
        let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
        let tmp = tempfile::tempdir().unwrap();
        std::env::set_var("CLAUDE_CONFIG_DIR", tmp.path().join("nope").to_str().unwrap());
        let ctx = AdapterContext::new(tmp.path().join("home"), tmp.path().join("data"), tmp.path().join("config"));
        assert!(!ClaudeCodeAdapter.detect(&ctx).installed);
        std::env::remove_var("CLAUDE_CONFIG_DIR");
    }
}
