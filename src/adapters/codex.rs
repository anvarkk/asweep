//! Codex CLI adapter (§9.2): `CODEX_HOME` ?? `~/.codex`, rollout JSONL under `sessions/` and
//! `archived_sessions/`. Handles both classic `response_item` payloads and the newer paginated
//! `event_msg`/`item_completed` variant; parses `apply_patch` patches into file ops.

use std::path::{Path, PathBuf};

use super::{
    open_session_reader, time_from_json, AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities,
    HarnessAdapter, ListOptions, TraceBuilder, WindowTrack,
};
use crate::core::jsonl::parse_json;
use crate::model::{CommandHint, FileOp, FileOpKind, OpConfidence, SessionSummary, SessionTrace};

pub struct CodexAdapter;

const ID: &str = "codex";

fn codex_root(ctx: &AdapterContext) -> PathBuf {
    if let Some(v) = std::env::var_os("CODEX_HOME") {
        return PathBuf::from(v);
    }
    ctx.home_dir.join(".codex")
}

/// Recursively collect `*.jsonl` rollout files under a directory, skipping heavy dirs.
fn collect_rollouts(dir: &Path, out: &mut Vec<PathBuf>, archived: bool) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if !crate::core::is_heavy_dir(&p.file_name().unwrap_or_default().to_string_lossy()) {
                collect_rollouts(&p, out, archived);
            }
        } else if p.extension().and_then(|x| x.to_str()) == Some("jsonl") {
            let _ = archived;
            out.push(p);
        }
    }
}

fn mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|md| md.modified())
        .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
        .unwrap_or(0)
}

/// Read the `session_meta` header (first line) for id/cwd/timestamp (§9.2).
fn read_session_meta(path: &Path) -> (Option<String>, Option<PathBuf>, i64) {
    let reader = match open_session_reader(path) {
        Ok(r) => r,
        Err(_) => return (None, None, 0),
    };
    let mut lines = reader;
    let line = match lines.next_line() {
        Ok(Some(l)) => l,
        _ => return (None, None, 0),
    };
    if let Some(v) = parse_json(&line) {
        let payload = v.get("payload").unwrap_or(&v);
        if payload.get("type").and_then(|t| t.as_str()) == Some("session_meta") || payload.get("cwd").is_some() {
            let id = payload.get("id").and_then(|x| x.as_str()).map(str::to_string);
            let cwd = payload.get("cwd").and_then(|x| x.as_str()).map(PathBuf::from);
            let ts = v.get("timestamp").or_else(|| payload.get("timestamp")).map(time_from_json).unwrap_or(0);
            return (id, cwd, ts);
        }
    }
    (None, None, 0)
}

fn summary_for_file(path: &Path, archived: bool) -> SessionSummary {
    let (meta_id, cwd, first_ts) = read_session_meta(path);
    let session_id = meta_id.unwrap_or_else(|| {
        path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string())
    });
    SessionSummary {
        harness_id: ID.to_string(),
        session_id,
        title: None,
        cwd,
        created_at_ms: first_ts.max(0),
        updated_at_ms: mtime_ms(path).max(first_ts),
        storage_ref: path.display().to_string(),
        parent_session_id: None,
        message_count: None,
        archived,
    }
}

/// Parse an `apply_patch` patch into `(path, op)` pairs (§9.2): Add/Update/Delete File, Move to.
pub fn parse_apply_patch(patch: &str) -> Vec<(PathBuf, FileOpKind)> {
    let mut out = Vec::new();
    let mut last_path: Option<PathBuf> = None;
    for line in patch.lines() {
        if let Some(p) = line.strip_prefix("*** Add File: ") {
            let p = PathBuf::from(p.trim());
            out.push((p.clone(), FileOpKind::Create));
            last_path = Some(p);
        } else if let Some(p) = line.strip_prefix("*** Update File: ") {
            let p = PathBuf::from(p.trim());
            out.push((p.clone(), FileOpKind::Edit));
            last_path = Some(p);
        } else if let Some(p) = line.strip_prefix("*** Delete File: ") {
            let p = PathBuf::from(p.trim());
            out.push((p, FileOpKind::Delete));
            last_path = None;
        } else if let Some(p) = line.strip_prefix("*** Move to: ") {
            // A move renames the previously touched file to this path (§9.2).
            let p = PathBuf::from(p.trim());
            out.push((p.clone(), FileOpKind::Edit));
            last_path = Some(p);
        } else {
            // Content/hunk lines: ignore; `*** End Patch` closes.
            let _ = &last_path;
        }
    }
    out
}

/// Map a shell-ish tool call by name (§9.2): command from `command`/`cmd`, workdir, background.
fn map_shell(tb: &mut TraceBuilder, window: &mut WindowTrack, name: &str, args: &serde_json::Value, time_ms: i64) {
    window.touch(time_ms);
    tb.tool_call_count += 1;
    tb.reset_text();
    let command =
        ["command", "cmd"].iter().find_map(|k| args.get(*k).and_then(|x| x.as_str())).unwrap_or("").to_string();
    if command.is_empty() {
        // Some harnesses pass `argv` arrays.
        if let Some(argv) = args.get("argv").and_then(|a| a.as_array()) {
            let parts: Vec<String> = argv.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
            if !parts.is_empty() {
                tb.add_command(CommandHint {
                    time_ms,
                    command: parts.join(" "),
                    cwd: None,
                    background: false,
                    tool: format!("codex.{name}"),
                });
                return;
            }
        }
        tb.warn("tool-no-command");
        return;
    }
    let background =
        args.get("run_in_background").and_then(|b| b.as_bool()).unwrap_or(false) || command.trim_end().ends_with('&');
    tb.add_command(CommandHint {
        time_ms,
        command,
        cwd: ["workdir", "cwd"].iter().find_map(|k| args.get(*k).and_then(|x| x.as_str())).map(PathBuf::from),
        background,
        tool: format!("codex.{name}"),
    });
}

const SHELL_TOOLS: &[&str] = &["shell", "exec_command", "local_shell", "container.exec"];

/// Handle one payload item (`response_item.payload` or `event_msg.item_completed.item`).
fn map_payload(tb: &mut TraceBuilder, window: &mut WindowTrack, item: &serde_json::Value, time_ms: i64) {
    let ptype = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
    match ptype {
        "function_call" | "custom_tool_call" => {
            let name = item.get("name").and_then(|x| x.as_str()).unwrap_or("");
            // `arguments` is a JSON string in codex (§9.2).
            let args: serde_json::Value = match item.get("arguments") {
                Some(serde_json::Value::String(s)) => serde_json::from_str(s).unwrap_or(serde_json::Value::Null),
                Some(other) => other.clone(),
                None => serde_json::Value::Null,
            };
            window.touch(time_ms);
            tb.tool_call_count += 1;
            tb.reset_text();
            if SHELL_TOOLS.contains(&name) {
                map_shell(tb, window, name, &args, time_ms);
            } else if name == "apply_patch" || name == "container.apply_patch" {
                let patch = ["input", "patch"].iter().find_map(|k| args.get(*k).and_then(|x| x.as_str())).unwrap_or("");
                for (p, op) in parse_apply_patch(patch) {
                    tb.add_file_op(FileOp {
                        path: p,
                        op,
                        time_ms,
                        tool: "codex.apply_patch".into(),
                        confidence: OpConfidence::Explicit,
                    });
                }
            } else if name == "write_stdin" {
                // ignored (§9.2).
            } else {
                tb.warn(format!("unknown-tool:{name}"));
            }
        }
        "message" | "agent_message" => {
            window.touch(time_ms);
            tb.message_count += 1;
            if let Some(text) = item.get("text").and_then(|x| x.as_str()) {
                tb.push_text(text, time_ms);
            } else if let Some(content) = item.get("content").and_then(|c| c.as_array()) {
                for block in content {
                    if block.get("type").and_then(|t| t.as_str()) == Some("output_text")
                        || block.get("type").and_then(|t| t.as_str()) == Some("text")
                    {
                        if let Some(text) = block.get("text").and_then(|x| x.as_str()) {
                            tb.push_text(text, time_ms);
                        }
                    }
                }
            }
        }
        "reasoning" | "function_call_output" | "custom_tool_call_output" => {} // non-significant (§7.1).
        other if !other.is_empty() => tb.warn(format!("unknown-event:{other}")),
        _ => {}
    }
}

impl HarnessAdapter for CodexAdapter {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "Codex CLI"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let root = codex_root(ctx);
        if root.join("sessions").is_dir() || root.is_dir() {
            AdapterDetection { installed: root.is_dir(), data_roots: vec![root], notes: Vec::new() }
        } else {
            AdapterDetection {
                installed: false,
                data_roots: Vec::new(),
                notes: vec!["каталог ~/.codex не найден".into()],
            }
        }
    }

    fn list_sessions(&self, ctx: &AdapterContext, _opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let root = codex_root(ctx);
        if !root.is_dir() {
            return Err(AdapterError::other(format!("каталог не найден: {}", root.display())));
        }
        let mut files = Vec::new();
        collect_rollouts(&root.join("sessions"), &mut files, false);
        collect_rollouts(&root.join("archived_sessions"), &mut files, true);
        let mut out: Vec<SessionSummary> = files.iter().map(|p| summary_for_file(p, false)).collect();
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
        // First line may be session_meta (already consumed by list); skip it here.
        while let Ok(Some(line)) = lines.next_line() {
            let Some(v) = parse_json(&line) else {
                tb.warn("broken-json");
                continue;
            };
            let ts = v.get("timestamp").map(time_from_json).unwrap_or(0);
            let rtype = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match rtype {
                "session_meta" => continue,
                "response_item" => {
                    if let Some(payload) = v.get("payload") {
                        map_payload(&mut tb, &mut window, payload, ts);
                    } else {
                        map_payload(&mut tb, &mut window, &v, ts);
                    }
                }
                // Paginated variant (§9.2): event_msg → item_completed carries the same items.
                "event_msg" => {
                    if let Some(payload) = v.get("payload") {
                        if payload.get("type").and_then(|t| t.as_str()) == Some("item_completed") {
                            if let Some(item) = payload.get("item") {
                                map_payload(&mut tb, &mut window, item, ts);
                            }
                        } else {
                            tb.warn("unknown-event:event_msg");
                        }
                    }
                }
                "turn_context" | "compacted" => {} // service records.
                other if !other.is_empty() => tb.warn(format!("unknown-event:{other}")),
                _ => {}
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

    #[test]
    fn apply_patch_parsing() {
        let patch = "*** Begin Patch\n\
             *** Add File: new.txt\n\
             +hello\n\
             *** Update File: old.txt\n\
             @@\n\
             -a\n\
             +b\n\
             *** Delete File: gone.txt\n\
             *** End Patch";
        let ops = parse_apply_patch(patch);
        assert_eq!(ops.len(), 3);
        assert_eq!((ops[0].0.to_str().unwrap(), ops[0].1), ("new.txt", FileOpKind::Create));
        assert_eq!((ops[1].0.to_str().unwrap(), ops[1].1), ("old.txt", FileOpKind::Edit));
        assert_eq!((ops[2].0.to_str().unwrap(), ops[2].1), ("gone.txt", FileOpKind::Delete));

        let moved =
            parse_apply_patch("*** Begin Patch\n*** Update File: a.txt\n@@\n-x\n+y\n*** Move to: b.txt\n*** End Patch");
        assert_eq!(moved.len(), 2);
        assert_eq!(moved[1].0.to_str().unwrap(), "b.txt");
    }

    #[test]
    fn list_and_read_rollout() {
        let tmp = tempfile::tempdir().unwrap();
        let sess = tmp.path().join("sessions").join("2025").join("06").join("01");
        std::fs::create_dir_all(&sess).unwrap();
        let roll = sess.join("rollout-2025-06-01T10-00-00-abc.jsonl");
        std::fs::write(
            &roll,
            concat!(
                r#"{"timestamp":"2025-06-01T10:00:00Z","type":"session_meta","payload":{"id":"rollout-abc","cwd":"/proj/x","timestamp":"2025-06-01T10:00:00Z"}}"#,
                "\n",
                r#"{"timestamp":"2025-06-01T10:00:01Z","type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c1","arguments":"{\"command\":\"node gen.js\",\"workdir\":\"/proj/x\"}"}}"#,
                "\n",
                r#"{"timestamp":"2025-06-01T10:00:02Z","type":"response_item","payload":{"type":"function_call","name":"apply_patch","call_id":"c2","arguments":"{\"input\":\"*** Begin Patch\\n*** Add File: /proj/x/tmp/a.txt\\n+z\\n*** End Patch\"}"}}"#,
                "\n",
                r#"{"timestamp":"2025-06-01T10:00:03Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"agent_message","text":"Done with tmp/a.txt"}}}"#,
                "\n",
                "{broken\n",
            ),
        )
        .unwrap();

        std::env::set_var("CODEX_HOME", tmp.path().to_str().unwrap());
        let ctx = AdapterContext::new(tmp.path().join("home"), tmp.path().join("data"), tmp.path().join("config"));
        let ad = CodexAdapter;
        assert!(ad.detect(&ctx).installed);
        let sessions = ad.list_sessions(&ctx, &ListOptions::default()).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "rollout-abc");
        assert_eq!(sessions[0].cwd.as_deref(), Some(Path::new("/proj/x")));

        let trace = ad.read_session(&ctx, &sessions[0]).unwrap();
        assert_eq!(trace.commands.len(), 1);
        assert_eq!(trace.commands[0].command, "node gen.js");
        assert_eq!(trace.file_ops.len(), 1);
        assert!(trace.file_ops[0].path.to_string_lossy().ends_with("tmp/a.txt"));
        assert!(trace.final_text.contains("Done with tmp/a.txt"));
        assert!(trace.warnings.iter().any(|w| w.starts_with("broken-json")));
        std::env::remove_var("CODEX_HOME");
    }
}
