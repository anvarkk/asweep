//! Kimi adapter (§9.2): `KIMI_SHARE_DIR` ?? `~/.kimi`, sessions stored as
//! `sessions/<md5(cwd)>/<session-id>/{context.jsonl, wire.jsonl, state.json}` with optional
//! `subagents/` and an `imported_sessions/` archive. Tool names are mapped leniently by the
//! actual `input` fields (`command`, `path`/`file_path`).

use std::path::{Path, PathBuf};

use super::{
    open_session_reader, time_from_json, AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities,
    HarnessAdapter, ListOptions, TraceBuilder, WindowTrack,
};
use crate::core::jsonl::parse_json;
use crate::model::{CommandHint, FileOp, FileOpKind, OpConfidence, SessionSummary, SessionTrace};

pub struct KimiAdapter;

const ID: &str = "kimi";

fn kimi_root(ctx: &AdapterContext) -> PathBuf {
    if let Some(v) = std::env::var_os("KIMI_SHARE_DIR") {
        return PathBuf::from(v);
    }
    ctx.home_dir.join(".kimi")
}

fn mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|md| md.modified())
        .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
        .unwrap_or(0)
}

/// Lenient `state.json` read: title + work_dirs (§9.2 cwd recovery).
fn read_state(dir: &Path) -> (Option<String>, Option<PathBuf>) {
    for name in ["state.json", "kimi.json"] {
        let path = dir.join(name);
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                let title = v.get("title").and_then(|x| x.as_str()).map(str::to_string);
                let cwd = v
                    .get("work_dirs")
                    .and_then(|w| w.as_array())
                    .and_then(|a| a.first())
                    .and_then(|x| x.as_str())
                    .or_else(|| v.get("cwd").and_then(|x| x.as_str()))
                    .map(PathBuf::from);
                return (title, cwd);
            }
        }
    }
    (None, None)
}

fn summary_for_session_dir(dir: &Path, parent: Option<String>, archived: bool) -> SessionSummary {
    let session_id = dir.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let (title, cwd) = read_state(dir);
    let context = dir.join("context.jsonl");
    let created = mtime_ms(dir).max(0);
    SessionSummary {
        harness_id: ID.to_string(),
        session_id,
        title,
        cwd,
        created_at_ms: created,
        updated_at_ms: std::fs::metadata(dir)
            .and_then(|md| md.modified())
            .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
            .unwrap_or(created),
        storage_ref: context.display().to_string(),
        parent_session_id: parent,
        message_count: None,
        archived,
    }
}

/// Lenient tool mapping by input fields (§9.2): shell-ish names or `command`-carrying inputs.
fn map_tool(tb: &mut TraceBuilder, window: &mut WindowTrack, name: &str, input: &serde_json::Value, time_ms: i64) {
    window.touch(time_ms);
    tb.tool_call_count += 1;
    tb.reset_text();
    let s = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|k| input.get(*k).and_then(|x| x.as_str())).map(str::to_string)
    };
    let lower = name.to_lowercase();
    let shell_like = ["shell", "exec", "bash", "terminal", "run_command"].iter().any(|t| lower.contains(t));
    if let Some(cmd) = s(&["command", "cmd"]) {
        if !cmd.is_empty() && (shell_like || input.get("path").is_none()) {
            let background = cmd.trim_end().ends_with('&');
            tb.add_command(CommandHint {
                time_ms,
                command: cmd,
                cwd: s(&["cwd", "workdir"]).map(PathBuf::from),
                background,
                tool: format!("kimi.{name}"),
            });
            return;
        }
    }
    if let Some(p) = s(&["path", "file_path"]) {
        let op =
            if lower.contains("create") || lower.contains("write") { FileOpKind::Create } else { FileOpKind::Edit };
        tb.add_file_op(FileOp {
            path: PathBuf::from(&p),
            op,
            time_ms,
            tool: format!("kimi.{name}"),
            confidence: OpConfidence::Explicit,
        });
        return;
    }
    tb.warn(format!("unknown-tool:{name}"));
}

impl HarnessAdapter for KimiAdapter {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "Kimi"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { subagents: true, archive: true }
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let root = kimi_root(ctx);
        if root.join("sessions").is_dir() || root.is_dir() {
            AdapterDetection { installed: root.is_dir(), data_roots: vec![root], notes: Vec::new() }
        } else {
            AdapterDetection {
                installed: false,
                data_roots: Vec::new(),
                notes: vec!["каталог ~/.kimi не найден".into()],
            }
        }
    }

    fn list_sessions(&self, ctx: &AdapterContext, opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let root = kimi_root(ctx);
        if !root.is_dir() {
            return Err(AdapterError::other(format!("каталог не найден: {}", root.display())));
        }
        let mut out = Vec::new();
        for base in [root.join("sessions"), root.join("imported_sessions")] {
            if !base.is_dir() {
                continue;
            }
            let archived = base.file_name().map(|n| n == "imported_sessions").unwrap_or(false);
            // sessions/<md5(cwd)>/<session-id>/
            for cwd_dir in crate::adapters::list_dir_entries(&base) {
                if !cwd_dir.path().is_dir() {
                    continue;
                }
                for sdir in crate::adapters::list_dir_entries(&cwd_dir.path()) {
                    let sp = sdir.path();
                    if !sp.is_dir()
                        || !sp.join("context.jsonl").is_file()
                            && !sp.join("state.json").is_file()
                            && !sp.join("kimi.json").is_file()
                    {
                        continue;
                    }
                    out.push(summary_for_session_dir(&sp, None, archived));
                    if opts.include_archived {
                        // subagents/<agent_id>/ (§9.2).
                        let subs = sp.join("subagents");
                        if subs.is_dir() {
                            for agent in crate::adapters::list_dir_entries(&subs) {
                                if agent.path().is_dir() {
                                    out.push(summary_for_session_dir(
                                        &agent.path(),
                                        Some(sp.file_name().unwrap_or_default().to_string_lossy().to_string()),
                                        archived,
                                    ));
                                }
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
            return Err(AdapterError::other(format!("контекст сессии не найден: {}", path.display())));
        }
        let mut tb = TraceBuilder::new();
        let mut window = WindowTrack::default();
        let reader = open_session_reader(&path)?;
        let mut lines = reader;
        let mut first = true;
        while let Ok(Some(line)) = lines.next_line() {
            let Some(v) = parse_json(&line) else {
                tb.warn("broken-json");
                continue;
            };
            if first {
                first = false;
                // First line is the system prompt record (§9.2): not an event.
                continue;
            }
            let ts = v
                .get("time")
                .or_else(|| v.get("timestamp"))
                .or_else(|| v.get("created_at"))
                .map(time_from_json)
                .unwrap_or(0);
            let role = v.get("role").and_then(|x| x.as_str()).unwrap_or("");
            match role {
                "user" | "assistant" => {
                    window.touch(ts);
                    tb.message_count += 1;
                    if role == "assistant" {
                        // Text content for final_text (lenient across shapes).
                        if let Some(text) = v.get("content").and_then(|c| c.as_str()) {
                            tb.push_text(text, ts);
                        } else if let Some(blocks) = v.get("content").and_then(|c| c.as_array()) {
                            for b in blocks {
                                if b.get("type").and_then(|t| t.as_str()) == Some("text") {
                                    if let Some(text) = b.get("text").and_then(|x| x.as_str()) {
                                        tb.push_text(text, ts);
                                    }
                                } else if b.get("type").and_then(|t| t.as_str()) == Some("tool_use")
                                    || b.get("name").is_some()
                                {
                                    let name = b.get("name").and_then(|x| x.as_str()).unwrap_or("");
                                    let input = b.get("input").cloned().unwrap_or(serde_json::Value::Null);
                                    map_tool(&mut tb, &mut window, name, &input, ts);
                                }
                            }
                        } else if let Some(name) = v.get("name").and_then(|x| x.as_str()) {
                            // Top-level tool-call record shape.
                            let input = v.get("input").cloned().unwrap_or(serde_json::Value::Null);
                            map_tool(&mut tb, &mut window, name, &input, ts);
                        } else if let Some(text) = v.get("text").and_then(|x| x.as_str()) {
                            tb.push_text(text, ts);
                        }
                    }
                }
                "tool" | "tool_result" => {
                    window.touch(ts);
                }
                other if !other.is_empty() => tb.warn(format!("unknown-role:{other}")),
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
    fn list_and_read_kimi_session() {
        let tmp = tempfile::tempdir().unwrap();
        // sessions/<md5-like>/<id>/…
        let sess = tmp.path().join("sessions").join("abc123md5").join("sess-1");
        std::fs::create_dir_all(sess.join("subagents").join("agent-x")).unwrap();
        std::fs::write(sess.join("state.json"), r#"{"title":"Kimi task","work_dirs":["/proj/k"]}"#).unwrap();
        std::fs::write(
            sess.join("context.jsonl"),
            concat!(
                r#"{"role":"system","content":"you are kimi"}"#, "\n",
                r#"{"role":"user","timestamp":1700000000000,"content":[{"type":"text","text":"do"}]}"#, "\n",
                r#"{"role":"assistant","timestamp":1700000001000,"name":"shell_exec","input":{"command":"python gen.py"}}"#, "\n",
                r#"{"role":"assistant","timestamp":1700000002000,"content":[{"type":"tool_use","name":"create_file","input":{"path":"/proj/k/tmp/z.txt"}}]}"#, "\n",
                r#"{"role":"assistant","timestamp":1700000003000,"content":[{"type":"text","text":"Created tmp/z.txt"}]}"#, "\n",
                "{broken\n",
            ),
        )
        .unwrap();
        std::fs::write(
            sess.join("subagents").join("agent-x").join("context.jsonl"),
            concat!(
                r#"{"role":"system","content":"sub"}"#,
                "\n",
                r#"{"role":"user","timestamp":1700000000500,"content":"sub task"}"#,
                "\n"
            ),
        )
        .unwrap();

        std::env::set_var("KIMI_SHARE_DIR", tmp.path().to_str().unwrap());
        let ctx = AdapterContext::new(tmp.path().join("home"), tmp.path().join("data"), tmp.path().join("config"));
        let ad = KimiAdapter;
        assert!(ad.detect(&ctx).installed);

        let plain = ad.list_sessions(&ctx, &ListOptions { include_archived: false }).unwrap();
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].title.as_deref(), Some("Kimi task"));
        assert_eq!(plain[0].cwd.as_deref(), Some(Path::new("/proj/k")));

        let all = ad.list_sessions(&ctx, &ListOptions { include_archived: true }).unwrap();
        assert_eq!(all.len(), 2);
        let sub = all.iter().find(|s| s.session_id == "agent-x").unwrap();
        assert_eq!(sub.parent_session_id.as_deref(), Some("sess-1"));

        let trace = ad.read_session(&ctx, &plain[0]).unwrap();
        assert_eq!(trace.commands.len(), 1);
        assert_eq!(trace.file_ops.len(), 1);
        assert!(trace.final_text.contains("Created tmp/z.txt"));
        assert!(trace.warnings.iter().any(|w| w.starts_with("broken-json")));
        std::env::remove_var("KIMI_SHARE_DIR");
    }
}
