//! Antigravity adapter (§9.2): three surfaces `~/.gemini/antigravity{,-cli,-ide}`; transcripts at
//! `brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl` with fallbacks to
//! `transcript.jsonl`, `chunks/transcript_full/*.jsonl`, `chunks/transcript/*.jsonl`. Optional
//! `conversation_summaries.db` (SQLite, read-only) supplies titles and workspaces; its absence
//! must not break anything.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use super::{
    time_from_json, AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities, HarnessAdapter,
    ListOptions, TraceBuilder, WindowTrack,
};
use crate::core::jsonl::parse_json;
use crate::model::{CommandHint, FileOp, FileOpKind, OpConfidence, SessionSummary, SessionTrace};

pub struct AntigravityAdapter;

const ID: &str = "antigravity";

fn antigravity_roots(ctx: &AdapterContext) -> Vec<PathBuf> {
    let gemini = ctx.home_dir.join(".gemini");
    vec![gemini.join("antigravity"), gemini.join("antigravity-cli"), gemini.join("antigravity-ide")]
}

/// Transcript fallback chain for one conversation directory (§9.2). Returns the first file that
/// exists; `chunks/*` variants return every matching file (sorted) so callers can concatenate.
fn transcript_candidates(brain_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let logs = brain_dir.join(".system_generated").join("logs");
    for name in ["transcript_full.jsonl", "transcript.jsonl"] {
        let p = logs.join(name);
        if p.is_file() {
            out.push(p);
            return out;
        }
    }
    for sub in ["chunks/transcript_full", "chunks/transcript"] {
        let dir = brain_dir.join(sub);
        if dir.is_dir() {
            let mut files: Vec<PathBuf> = crate::adapters::list_dir_entries(&dir)
                .into_iter()
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("jsonl"))
                .collect();
            if !files.is_empty() {
                files.sort();
                out.extend(files);
                return out;
            }
        }
    }
    // Also check the conversation dir itself for a bare transcript.jsonl.
    let direct = brain_dir.join("transcript.jsonl");
    if direct.is_file() {
        out.push(direct);
    }
    out
}

/// Optional metadata DB: titles and workspace URIs per conversation id (§9.2). Read-only; any
/// failure yields an empty map (absence must not break the adapter).
fn read_summaries_db(root: &Path) -> std::collections::HashMap<String, (Option<String>, Option<PathBuf>)> {
    let mut out = std::collections::HashMap::new();
    for name in ["conversation_summaries.db", "summaries.db"] {
        let db_path = root.join(name);
        if !db_path.is_file() {
            continue;
        }
        let Ok(conn) =
            Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        else {
            continue;
        };
        let _ = conn.busy_timeout(Duration::from_millis(2_000));
        // Find a table that looks like conversation summaries.
        let mut tables: Vec<String> = Vec::new();
        if let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'") {
            if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
                for t in rows.flatten() {
                    tables.push(t);
                }
            }
        }
        for table in tables {
            let cols: Vec<String> = {
                let mut c = Vec::new();
                if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) {
                    if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) {
                        for n in rows.flatten() {
                            c.push(n);
                        }
                    }
                }
                c
            };
            let id_col = ["id", "conversation_id"].iter().copied().find(|k| cols.contains(&k.to_string()));
            let Some(id_col) = id_col else { continue };
            let title_col = ["title", "summary"].iter().copied().find(|k| cols.contains(&k.to_string()));
            let ws_col = ["workspace", "workspace_uri", "cwd", "directory"]
                .iter()
                .copied()
                .find(|k| cols.contains(&k.to_string()));
            let mut sel = format!("COALESCE({id_col},'')");
            if title_col.is_some() {
                sel.push_str(",title");
            }
            if let Some(w) = ws_col.filter(|w| !w.is_empty()) {
                sel.push(',');
                sel.push_str(w);
            } else {
                sel.push_str(",'')");
            }
            if let Ok(mut stmt) = conn.prepare(&format!("SELECT {sel} FROM {table}")) {
                if let Ok(rows) = stmt.query_map([], |row| {
                    let id: String = row.get(0)?;
                    let title: Option<String> = if title_col.is_some() { row.get(1).ok() } else { None };
                    let ws: Option<String> =
                        if ws_col.is_some() { row.get(if title_col.is_some() { 2 } else { 1 }).ok() } else { None };
                    Ok((id, title, ws))
                }) {
                    for r in rows.flatten() {
                        if !r.0.is_empty() && !out.contains_key(&r.0) {
                            let ws_path = r.2.map(|w| {
                                // `file:///c:/x` URIs → plain paths (best-effort).
                                let s = w.trim_start_matches("file://").replace('/', "\\");
                                PathBuf::from(s)
                            });
                            out.insert(r.0, (r.1.filter(|t| !t.is_empty()), ws_path));
                        }
                    }
                }
            }
        }
    }
    out
}

fn summary_for_conversation(root: &Path, conv_id: &str) -> Option<SessionSummary> {
    let brain = root.join("brain").join(conv_id);
    if !brain.is_dir() {
        return None;
    }
    let transcripts = transcript_candidates(&brain);
    let summaries = read_summaries_db(root);
    let (title, ws) = summaries.get(conv_id).cloned().unwrap_or((None, None));
    let mtime = std::fs::metadata(&brain)
        .ok()
        .and_then(|md| md.modified().ok())
        .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
        .unwrap_or(0);
    Some(SessionSummary {
        harness_id: ID.to_string(),
        session_id: conv_id.to_string(),
        title,
        cwd: ws,
        created_at_ms: mtime.max(0),
        updated_at_ms: mtime,
        storage_ref: transcripts.first().map(|p| p.display().to_string()).unwrap_or_default(),
        parent_session_id: None,
        message_count: None,
        archived: false,
    })
}

/// Map an Antigravity planner tool call by name/args (§9.2).
fn map_tool_call(tb: &mut TraceBuilder, window: &mut WindowTrack, name: &str, args: &serde_json::Value, time_ms: i64) {
    window.touch(time_ms);
    tb.tool_call_count += 1;
    tb.reset_text();
    let s = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|k| args.get(*k).and_then(|x| x.as_str())).map(str::to_string)
    };
    let lower = name.to_lowercase();
    if ["run_command", "shell", "exec", "terminal"].iter().any(|t| lower.contains(t)) {
        match s(&["CommandLine", "command"]) {
            Some(cmd) if !cmd.is_empty() => {
                tb.add_command(CommandHint {
                    time_ms,
                    command: cmd,
                    cwd: None,
                    background: false,
                    tool: format!("antigravity.{name}"),
                });
            }
            _ => tb.warn("tool-no-command"),
        }
    } else {
        let path = s(&["Path", "path", "TargetFile", "target_file"]);
        match path {
            Some(p) if !p.is_empty() => {
                let op = if ["write", "create"].iter().any(|t| lower.contains(t)) {
                    FileOpKind::Create
                } else {
                    FileOpKind::Edit
                };
                tb.add_file_op(FileOp {
                    path: PathBuf::from(&p),
                    op,
                    time_ms,
                    tool: format!("antigravity.{name}"),
                    confidence: OpConfidence::Explicit,
                });
            }
            _ => tb.warn(format!("unknown-tool:{name}")),
        }
    }
}

impl HarnessAdapter for AntigravityAdapter {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "Antigravity"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let roots = antigravity_roots(ctx);
        let found: Vec<PathBuf> = roots.into_iter().filter(|r| r.join("brain").is_dir()).collect();
        if found.is_empty() {
            AdapterDetection {
                installed: false,
                data_roots: Vec::new(),
                notes: vec!["каталоги ~/.gemini/antigravity* не найдены".into()],
            }
        } else {
            AdapterDetection { installed: true, data_roots: found, notes: Vec::new() }
        }
    }

    fn list_sessions(&self, ctx: &AdapterContext, _opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let mut out = Vec::new();
        for root in antigravity_roots(ctx) {
            let brain_root = root.join("brain");
            if !brain_root.is_dir() {
                continue;
            }
            for conv in crate::adapters::list_dir_entries(&brain_root) {
                if !conv.path().is_dir() {
                    continue;
                }
                let id = conv.file_name().to_string_lossy().to_string();
                if let Some(s) = summary_for_conversation(&root, &id) {
                    out.push(s);
                }
            }
        }
        if out.is_empty() && !antigravity_roots(ctx).iter().any(|r| r.join("brain").is_dir()) {
            return Err(AdapterError::other("каталоги Antigravity не найдены"));
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.updated_at_ms));
        Ok(out)
    }

    fn read_session(&self, ctx: &AdapterContext, summary: &SessionSummary) -> AdapterResult<SessionTrace> {
        let _ = ctx;
        // Re-resolve the transcript (storage_ref may be empty when no transcript exists yet).
        let mut roots_with_conv: Vec<PathBuf> = Vec::new();
        for root in antigravity_roots(ctx) {
            if root.join("brain").join(&summary.session_id).is_dir() {
                roots_with_conv.push(root);
            }
        }
        let mut paths: Vec<PathBuf> = Vec::new();
        for root in &roots_with_conv {
            paths.extend(transcript_candidates(&root.join("brain").join(&summary.session_id)));
        }
        if paths.is_empty() && !summary.storage_ref.is_empty() {
            let p = PathBuf::from(&summary.storage_ref);
            if p.is_file() {
                paths.push(p);
            }
        }
        if paths.is_empty() {
            return Err(AdapterError::other(format!("транскрипт не найден для {}", summary.session_id)));
        }

        let mut tb = TraceBuilder::new();
        let mut window = WindowTrack::default();
        for path in &paths {
            let reader = super::open_session_reader(path)?;
            let mut lines = reader;
            while let Ok(Some(line)) = lines.next_line() {
                let Some(v) = parse_json(&line) else {
                    tb.warn("broken-json");
                    continue;
                };
                let ts = v.get("created_at").map(time_from_json).unwrap_or(0);
                let rtype = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                match rtype {
                    "USER_INPUT" | "SYSTEM_MESSAGE" => {
                        window.touch(ts);
                        tb.message_count += 1;
                    }
                    "PLANNER_RESPONSE" => {
                        window.touch(ts);
                        tb.message_count += 1;
                        // Tool calls: content.tool_calls[] (§9.2). Also plain assistant text.
                        if let Some(calls) =
                            v.get("content").and_then(|c| c.get("tool_calls")).and_then(|t| t.as_array())
                        {
                            for call in calls {
                                let name = call.get("name").and_then(|x| x.as_str()).unwrap_or("");
                                let args = call.get("args").cloned().unwrap_or(serde_json::Value::Null);
                                map_tool_call(&mut tb, &mut window, name, &args, ts);
                            }
                        } else if let Some(text) = v.get("content").and_then(|c| c.get("text")).and_then(|x| x.as_str())
                        {
                            tb.push_text(text, ts);
                        }
                    }
                    "GENERIC" => {} // internal steps: not significant for the window.
                    other if !other.is_empty() => tb.warn(format!("unknown-event:{other}")),
                    _ => {}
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

    #[test]
    fn transcript_fallback_chain() {
        let tmp = tempfile::tempdir().unwrap();
        let brain = tmp.path().join("brain").join("conv1");
        std::fs::create_dir_all(brain.join(".system_generated").join("logs")).unwrap();
        assert!(transcript_candidates(&brain).is_empty());

        // Fallback 2: transcript.jsonl when transcript_full is absent.
        let fallback = brain.join(".system_generated").join("logs").join("transcript.jsonl");
        std::fs::write(&fallback, "{}").unwrap();
        assert_eq!(transcript_candidates(&brain), vec![fallback]);

        // Priority: transcript_full wins when present.
        let full = brain.join(".system_generated").join("logs").join("transcript_full.jsonl");
        std::fs::write(&full, "{}").unwrap();
        assert_eq!(transcript_candidates(&brain), vec![full]);
    }

    #[test]
    fn list_and_read_conversation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(".gemini").join("antigravity");
        let brain = root.join("brain").join("conv-1");
        std::fs::create_dir_all(brain.join(".system_generated").join("logs")).unwrap();
        std::fs::write(
            brain.join(".system_generated").join("logs").join("transcript_full.jsonl"),
            concat!(
                r#"{"step_index":0,"source":"user","type":"USER_INPUT","status":"done","created_at":"2025-06-01T10:00:00Z","content":{"text":"build it"}}"#, "\n",
                r#"{"step_index":1,"source":"planner","type":"PLANNER_RESPONSE","status":"done","created_at":"2025-06-01T10:00:05Z","content":{"tool_calls":[{"name":"run_command","args":{"CommandLine":"npm test"}},{"name":"write_file","args":{"Path":"/proj/ag/scratch.txt","CodeContent":"hi"}}]}}"#, "\n",
                r#"{"step_index":2,"source":"planner","type":"PLANNER_RESPONSE","status":"done","created_at":"2025-06-01T10:00:09Z","content":{"text":"Done, scratch.txt written."}}"#, "\n",
                "{broken\n",
            ),
        )
        .unwrap();

        std::env::set_var("ASWEEP_TEST_GEMINI", "1"); // no-op; roots come from ctx.home_dir.
        let ctx = AdapterContext::new(tmp.path().to_path_buf(), tmp.path().join("data"), tmp.path().join("config"));
        let ad = AntigravityAdapter;
        assert!(ad.detect(&ctx).installed);

        let sessions = ad.list_sessions(&ctx, &ListOptions::default()).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "conv-1");

        let trace = ad.read_session(&ctx, &sessions[0]).unwrap();
        assert_eq!(trace.commands.len(), 1);
        assert_eq!(trace.commands[0].command, "npm test");
        assert_eq!(trace.file_ops.len(), 1);
        assert!(trace.file_ops[0].path.to_string_lossy().ends_with("scratch.txt"));
        assert!(trace.final_text.contains("Done, scratch.txt written."));
        assert!(trace.warnings.iter().any(|w| w.starts_with("broken-json")));
        std::env::remove_var("ASWEEP_TEST_GEMINI");
    }

    #[test]
    fn missing_db_does_not_break() {
        let tmp = tempfile::tempdir().unwrap();
        // No conversation_summaries.db at all — summaries map must be empty, no panic.
        let root = tmp.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        assert!(read_summaries_db(&root).is_empty());
    }
}
