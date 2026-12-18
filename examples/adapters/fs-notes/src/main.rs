//! Example external adapter (sidecar) for asweep (§9.3): `fsnotes`.
//!
//! Storage model: one JSONL file per "note session" under `<dataDir>/fs-notes/`,
//! each line a JSON object with fields `type` (`user` | `assistant` | `tool_call`),
//! optional `time` (epoch ms or s), and payload fields as described in the trace mapping.
//!
//! Protocol: one-shot child processes.
//!   * `asweep-adapter-fsnotes --describe` → prints DescribeInfo JSON on stdout, exits 0.
//!   * stdin `{ "op": "list", ... }` → `{ "ok": true, "sessions": [...] }`.
//!   * stdin `{ "op": "read", "sessionId": "...", ... }` → SessionTrace JSON (§7.2).
//!
//! No threads, no async: read files synchronously and print one JSON document.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

const API_VERSION: u32 = 1;
const ADAPTER_ID: &str = "fsnotes";
const DISPLAY_NAME: &str = "FS Notes";

fn describe() -> Value {
    json!({
        "apiVersion": API_VERSION,
        "id": ADAPTER_ID,
        "displayName": DISPLAY_NAME,
        "capabilities": { "subagents": false, "archive": false }
    })
}

/// Resolve the store directory: `roots.data_dir/fs-notes`, falling back to a sibling of the
/// executable (`<exe dir>/fs-notes-store`) when no roots are provided.
fn store_dir(roots: &Value) -> PathBuf {
    if let Some(dir) = roots.get("data_dir").and_then(|d| d.as_str()) {
        return Path::new(dir).join("fs-notes");
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            return parent.join("fs-notes-store");
        }
    }
    PathBuf::from("fs-notes-store")
}

fn list_sessions(dir: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let path = e.path();
        if !path.is_file() || path.extension().and_then(|x| x.to_str()) != Some("jsonl") {
            continue;
        }
        let session_id = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
        let mtime_ms = std::fs::metadata(&path)
            .ok()
            .and_then(|md| md.modified().ok())
            .map(|t| t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0))
            .unwrap_or(0);
        out.push(json!({
            "sessionId": session_id,
            "title": Some(session_id.clone()),
            "cwd": null,
            "createdAtMs": mtime_ms,
            "updatedAtMs": mtime_ms,
            "storageRef": path.display().to_string(),
            "parentSessionId": null,
            "messageCount": null,
            "archived": false
        }));
    }
    out.sort_by(|a, b| b.get("updatedAtMs").and_then(Value::as_i64).cmp(&a.get("updatedAtMs").and_then(Value::as_i64)));
    out
}

fn normalize_epoch_ms(v: &Value) -> i64 {
    match v.as_f64() {
        Some(f) if f >= 1e15 => (f / 1000.0) as i64, // ns → ms
        Some(f) if f < 1e11 => (f * 1000.0) as i64,  // s → ms
        Some(f) => f as i64,
        None => 0,
    }
}

fn read_trace(path: &Path) -> Value {
    let mut text_acc = String::new();
    let mut file_ops = Vec::new();
    let mut commands = Vec::new();
    let mut warnings: BTreeMap<String, u64> = BTreeMap::new();
    let mut message_count = 0u64;
    let mut tool_call_count = 0u64;
    let mut first_ts: i64 = 0;
    let mut last_ts: i64 = 0;

    let content = std::fs::read_to_string(path).unwrap_or_default();
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            *warnings.entry("broken-json".to_string()).or_insert(0) += 1;
            continue;
        };
        let ts = ["time", "timestamp", "createdAt"].iter().find_map(|k| v.get(*k)).map(normalize_epoch_ms).unwrap_or(0);
        if first_ts == 0 && ts > 0 {
            first_ts = ts;
        }
        if ts > last_ts {
            last_ts = ts;
        }
        match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "user" | "assistant" => {
                message_count += 1;
                if let Some(text) = v.get("text").and_then(|t| t.as_str()) {
                    text_acc.push_str(text);
                    text_acc.push('\n');
                }
            }
            "tool_call" => {
                tool_call_count += 1;
                text_acc.clear();
                let name = v.get("name").and_then(|t| t.as_str()).unwrap_or("");
                if ["shell", "exec", "bash"].iter().any(|s| name.contains(s)) {
                    if let Some(cmd) = v.get("command").and_then(|c| c.as_str()) {
                        commands.push(json!({
                            "timeMs": ts,
                            "command": cmd,
                            "cwd": null,
                            "background": false,
                            "tool": format!("fsnotes.{name}")
                        }));
                    }
                } else if let Some(p) = v.get("path").and_then(|p| p.as_str()) {
                    file_ops.push(json!({
                        "path": p,
                        "op": if name.contains("write") || name.contains("create") { "create" } else { "edit" },
                        "timeMs": ts,
                        "tool": format!("fsnotes.{name}"),
                        "confidence": "explicit"
                    }));
                }
            }
            other => {
                *warnings.entry(format!("unknown-type:{other}")).or_insert(0) += 1;
            }
        }
    }

    let session_id = path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    json!({
        "sessionId": session_id,
        "harnessId": ADAPTER_ID,
        "windowStartMs": first_ts,
        "windowEndMs": last_ts.max(first_ts),
        "fileOps": file_ops,
        "commands": commands,
        "messageCount": message_count,
        "toolCallCount": tool_call_count,
        "finalText": text_acc.trim().to_string(),
        "warnings": warnings
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--describe" || a == "-d") {
        println!("{}", describe());
        return;
    }
    // One-shot protocol (§9.3): read the whole stdin request, answer once, exit.
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let req: Value = serde_json::from_str(&input).unwrap_or_else(|_| json!({}));
    let roots = req.get("roots").cloned().unwrap_or_else(|| json!({}));
    let dir = store_dir(&roots);

    match req.get("op").and_then(|o| o.as_str()).unwrap_or("") {
        "list" => {
            println!("{}", json!({ "ok": true, "sessions": list_sessions(&dir) }));
        }
        "read" => {
            let session_id = req.get("sessionId").and_then(|s| s.as_str()).unwrap_or("");
            let path = dir.join(format!("{session_id}.jsonl"));
            if !path.is_file() {
                println!(
                    "{}",
                    json!({ "ok": false, "error": { "code": "not-found",
                        "message": format!("сессия не найдена: {session_id}") } })
                );
                std::process::exit(1);
            }
            let mut trace = read_trace(&path);
            trace["ok"] = json!(true);
            println!("{trace}");
        }
        other => {
            println!(
                "{}",
                json!({ "ok": false, "error": { "code": "bad-request",
                    "message": format!("неизвестная операция: {other}") } })
            );
            std::process::exit(2);
        }
    }
    let _ = std::io::stdout().flush();
}
