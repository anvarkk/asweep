//! DeepSeek Harness adapter (§9.2): `DSH_HOME` ?? `~/.dsh`, sessions stored as
//! `sessions/<encoded-cwd>/<session-id>/session.vN.jsonl[.zstd]`. The highest existing `vN` is
//! picked; plain legacy `session.jsonl[.zstd]` is supported. zstd decoding (multi-frame) uses the
//! shared decoder, which also passes plain files through unchanged.

use std::path::{Path, PathBuf};

use super::{
    open_session_reader, time_from_json, AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities,
    HarnessAdapter, ListOptions, TraceBuilder, WindowTrack,
};
use crate::core::jsonl::parse_json;
use crate::model::{CommandHint, FileOp, FileOpKind, OpConfidence, SessionSummary, SessionTrace};

pub struct DeepSeekHarnessAdapter;

const ID: &str = "deepseek-harness";

fn dsh_root(ctx: &AdapterContext) -> PathBuf {
    if let Some(v) = std::env::var_os("DSH_HOME") {
        return PathBuf::from(v);
    }
    ctx.home_dir.join(".dsh")
}

/// Pick the session file in a session directory: highest `session.vN.jsonl[.zstd]`, else legacy
/// `session.jsonl[.zstd]` (§9.2).
pub fn pick_session_file(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<(i64, PathBuf)> = None;
    let Ok(rd) = std::fs::read_dir(dir) else { return None };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        let stem = name.strip_suffix(".zstd").unwrap_or(&name);
        for base in [stem, &name] {
            if let Some(rest) = base.strip_prefix("session.v") {
                // rest is like "3.jsonl"
                if let Some(num_part) = rest.split('.').next() {
                    if let Ok(n) = num_part.parse::<i64>() {
                        if best.as_ref().map(|(bn, _)| n > *bn).unwrap_or(true) {
                            best = Some((n, p.clone()));
                        }
                    }
                }
            } else if base == "session.jsonl" && best.is_none() {
                best = Some((0, p.clone()));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|md| md.modified())
        .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
        .unwrap_or(0)
}

/// Lenient header read: first physical record carries `id`, `cwd`, time-ish fields (§9.2).
fn read_header(path: &Path) -> (Option<String>, Option<PathBuf>, i64, Option<String>) {
    let reader = match open_session_reader(path) {
        Ok(r) => r,
        Err(_) => return (None, None, 0, None),
    };
    let mut lines = reader;
    let line = match lines.next_line() {
        Ok(Some(l)) => l,
        _ => return (None, None, 0, None),
    };
    let Some(v) = parse_json(&line) else {
        return (None, None, 0, None);
    };
    let id =
        ["id", "sessionId", "session_id"].iter().find_map(|k| v.get(*k).and_then(|x| x.as_str())).map(str::to_string);
    let cwd =
        ["cwd", "workdir", "workspace"].iter().find_map(|k| v.get(*k).and_then(|x| x.as_str())).map(PathBuf::from);
    let ts = ["time", "createdAt", "created_at", "timestamp"]
        .iter()
        .find_map(|k| v.get(*k))
        .map(time_from_json)
        .unwrap_or(0);
    let title = v.get("title").and_then(|x| x.as_str()).map(str::to_string);
    (id, cwd, ts, title)
}

fn summary_for_file(path: &Path) -> SessionSummary {
    let (header_id, cwd, first_ts, title) = read_header(path);
    let session_id = header_id.unwrap_or_else(|| {
        path.parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
    });
    SessionSummary {
        harness_id: ID.to_string(),
        session_id,
        title,
        cwd,
        created_at_ms: first_ts.max(0),
        updated_at_ms: mtime_ms(path).max(first_ts),
        storage_ref: path.display().to_string(),
        parent_session_id: None,
        message_count: None,
        archived: false,
    }
}

const SHELL_TOOLS: &[&str] = &["shell", "bash", "exec", "powershell", "pwsh", "cmd"];
const WRITE_TOOLS: &[&str] = &["write", "create_file", "write_file"];
const EDIT_TOOLS: &[&str] = &["edit", "apply_patch", "str_replace", "str_replace_editor", "patch"];

fn map_tool_call(tb: &mut TraceBuilder, window: &mut WindowTrack, name: &str, data: &serde_json::Value, time_ms: i64) {
    window.touch(time_ms);
    tb.tool_call_count += 1;
    tb.reset_text();
    // `arguments` is a JSON string (§9.2).
    let args: serde_json::Value = match data.get("arguments") {
        Some(serde_json::Value::String(s)) => serde_json::from_str(s).unwrap_or(serde_json::Value::Null),
        Some(other) => other.clone(),
        None => serde_json::Value::Null,
    };
    let s = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|k| args.get(*k).and_then(|x| x.as_str())).map(str::to_string)
    };
    let lower = name.to_lowercase();
    if SHELL_TOOLS.iter().any(|t| lower.contains(t)) {
        match s(&["command", "cmd"]) {
            Some(cmd) if !cmd.is_empty() => {
                let background = cmd.trim_end().ends_with('&');
                tb.add_command(CommandHint {
                    time_ms,
                    command: cmd,
                    cwd: s(&["cwd", "workdir"]).map(PathBuf::from),
                    background,
                    tool: format!("dsh.{name}"),
                });
            }
            _ => tb.warn("tool-no-command"),
        }
    } else if WRITE_TOOLS.iter().any(|t| lower == *t) {
        match s(&["path", "file_path"]) {
            Some(p) => tb.add_file_op(FileOp {
                path: PathBuf::from(&p),
                op: FileOpKind::Create,
                time_ms,
                tool: format!("dsh.{name}"),
                confidence: OpConfidence::Explicit,
            }),
            None => tb.warn("tool-no-path"),
        }
    } else if EDIT_TOOLS.iter().any(|t| lower == *t || lower.contains(t)) {
        match s(&["path", "file_path"]) {
            Some(p) => tb.add_file_op(FileOp {
                path: PathBuf::from(&p),
                op: FileOpKind::Edit,
                time_ms,
                tool: format!("dsh.{name}"),
                confidence: OpConfidence::Explicit,
            }),
            None if s(&["patch"]).is_some() => {} // patch without a named file: skip safely.
            None => tb.warn("tool-no-path"),
        }
    } else {
        tb.warn(format!("unknown-tool:{name}"));
    }
}

impl HarnessAdapter for DeepSeekHarnessAdapter {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "DeepSeek Harness"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let root = dsh_root(ctx);
        if root.join("sessions").is_dir() || root.is_dir() {
            AdapterDetection { installed: root.is_dir(), data_roots: vec![root], notes: Vec::new() }
        } else {
            AdapterDetection {
                installed: false,
                data_roots: Vec::new(),
                notes: vec!["каталог ~/.dsh не найден".into()],
            }
        }
    }

    fn list_sessions(&self, ctx: &AdapterContext, _opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let sessions_root = dsh_root(ctx).join("sessions");
        if !sessions_root.is_dir() {
            return Err(AdapterError::other(format!("нет каталога сессий: {}", sessions_root.display())));
        }
        let mut out = Vec::new();
        // sessions/<encoded-cwd>/<session-id>/…
        let cwds = match std::fs::read_dir(&sessions_root) {
            Ok(rd) => rd.collect::<Result<Vec<_>, _>>().unwrap_or_default(),
            Err(_) => return Ok(out),
        };
        for cwd in cwds {
            if !cwd.path().is_dir() {
                continue;
            }
            let sessions = match std::fs::read_dir(cwd.path()) {
                Ok(rd) => rd.collect::<Result<Vec<_>, _>>().unwrap_or_default(),
                Err(_) => continue,
            };
            for s in sessions {
                if !s.path().is_dir() {
                    continue;
                }
                if let Some(file) = pick_session_file(&s.path()) {
                    out.push(summary_for_file(&file));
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
        let mut first = true;
        while let Ok(Some(line)) = lines.next_line() {
            let Some(v) = parse_json(&line) else {
                tb.warn("broken-json");
                continue;
            };
            if first {
                first = false;
                // Header record (§9.2): not an event.
                continue;
            }
            let rtype = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            let ts = v.get("time").map(time_from_json).or_else(|| v.get("timestamp").map(time_from_json)).unwrap_or(0);
            match rtype {
                "user/message" | "assistant/message" => {
                    window.touch(ts);
                    tb.message_count += 1;
                    if let Some(data) = v.get("data") {
                        extract_text(&mut tb, &mut window, data, ts, rtype.starts_with("assistant"));
                    }
                }
                "tool/call" => {
                    let name = v.get("data").and_then(|d| d.get("name")).and_then(|x| x.as_str()).unwrap_or("");
                    if let Some(data) = v.get("data") {
                        map_tool_call(&mut tb, &mut window, name, data, ts);
                    } else {
                        tb.warn("tool-call-no-data");
                    }
                }
                "session/title" => {
                    // Titles do not affect the window (§7.1 service records).
                }
                "turn/start" | "turn/end" | "workspace/changes" => {}
                other if !other.is_empty() && (other.starts_with("compaction/") || other.starts_with("request/")) => {}
                other if !other.is_empty() => tb.warn(format!("unknown-event:{other}")),
                _ => {}
            }
        }
        let created = summary.created_at_ms;
        let updated = summary.updated_at_ms.max(created);
        Ok(tb.finish(summary.clone(), window.resolve(created, updated)))
    }
}

/// Extract assistant text from a message `data` payload (lenient across shapes).
fn extract_text(
    tb: &mut TraceBuilder,
    window: &mut WindowTrack,
    data: &serde_json::Value,
    time_ms: i64,
    is_assistant: bool,
) {
    if !is_assistant {
        return;
    }
    if let Some(text) = data.get("text").and_then(|x| x.as_str()) {
        tb.push_text(text, time_ms);
        window.touch(time_ms);
        return;
    }
    if let Some(content) = data.get("content").and_then(|c| c.as_array()) {
        for block in content {
            if block.get("type").and_then(|t| t.as_str()) == Some("text") || block.get("type").is_none() {
                if let Some(text) = block.get("text").and_then(|x| x.as_str()) {
                    tb.push_text(text, time_ms);
                    window.touch(time_ms);
                }
            }
        }
    } else if let Some(content) = data.get("content").and_then(|c| c.as_str()) {
        tb.push_text(content, time_ms);
        window.touch(time_ms);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_highest_version() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("s1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.v2.jsonl"), "{}").unwrap();
        assert_eq!(pick_session_file(&dir).unwrap().file_name().unwrap(), "session.v2.jsonl");
        std::fs::write(dir.join("session.v10.zstd"), "{}").unwrap();
        // Numeric compare: v10 > v2.
        assert_eq!(pick_session_file(&dir).unwrap().file_name().unwrap(), "session.v10.zstd");
        std::fs::remove_dir_all(&dir).unwrap();
        // Legacy fallback.
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("session.jsonl"), "{}").unwrap();
        assert_eq!(pick_session_file(&dir).unwrap().file_name().unwrap(), "session.jsonl");
    }

    #[test]
    fn read_multi_frame_zstd_session() {
        // Committed multi-frame zstd fixture (ruzstd is decode-only; fixtures are pre-compressed).
        let tmp = tempfile::tempdir().unwrap();
        let sess_dir = tmp.path().join("sessions").join("-proj-z");
        std::fs::create_dir_all(sess_dir.join("sid-zst")).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dsh/session_multi_frame.jsonl.zstd");
        std::fs::copy(&fixture, sess_dir.join("sid-zst").join("session.v1.jsonl.zstd")).unwrap();

        std::env::set_var("DSH_HOME", tmp.path().to_str().unwrap());
        let ctx = AdapterContext::new(tmp.path().join("home"), tmp.path().join("data"), tmp.path().join("config"));
        let ad = DeepSeekHarnessAdapter;
        assert!(ad.detect(&ctx).installed);
        let sessions = ad.list_sessions(&ctx, &ListOptions::default()).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "sid-zst");

        let trace = ad.read_session(&ctx, &sessions[0]).unwrap();
        assert_eq!(trace.file_ops.len(), 1);
        assert!(trace.file_ops[0].path.to_string_lossy().ends_with("tmp/y.txt"));
        assert!(trace.final_text.contains("Wrote tmp/y.txt"));
        assert!(trace.warnings.iter().any(|w| w.starts_with("broken-json")));
        std::env::remove_var("DSH_HOME");
    }
}
