//! OpenCode adapter (§9.2): SQLite storage at `~/.local/share/opencode/opencode.db`.
//! Read-only (`SQLITE_OPEN_READ_ONLY` + busy_timeout), targeted queries only, V2 schema with a
//! lenient V1 fallback.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use super::{
    normalize_epoch_ms, time_from_json, AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities,
    HarnessAdapter, ListOptions, TraceBuilder, WindowTrack,
};
use crate::model::{CommandHint, FileOp, FileOpKind, OpConfidence, SessionSummary, SessionTrace};

pub struct OpencodeAdapter;

const ID: &str = "opencode";

/// Candidate DB locations (§9.2): `OPENCODE_DB` env (name or path) wins; then the standard root
/// on every OS plus platform-specific alternates seen in the wild.
fn db_candidates(ctx: &AdapterContext) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(v) = std::env::var_os("OPENCODE_DB") {
        let p = PathBuf::from(&v);
        if p.is_absolute() || v.to_string_lossy().contains('.') {
            out.push(p);
        } else {
            // A bare filename: interpret relative to the standard data root.
            out.push(ctx.home_dir.join(".local").join("share").join("opencode").join(&p));
        }
    }
    let mut roots = vec![ctx.home_dir.join(".local").join("share").join("opencode")];
    if ctx.platform == super::Platform::Windows {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            roots.push(PathBuf::from(&appdata).join("opencode"));
        }
    } else {
        roots.push(ctx.home_dir.join(".config").join("opencode"));
    }
    for r in roots {
        out.push(r.join("opencode.db"));
    }
    out
}

fn open_read_only(path: &Path) -> AdapterResult<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| {
            // WAL databases opened read-only need writable `-shm`/`-wal`; surface a clear hint.
            AdapterError::Other(format!(
                "не удалось открыть БД read-only: {} (если БД в WAL — проверьте права на -shm/-wal)",
                e
            ))
        })?;
    conn.busy_timeout(Duration::from_millis(3_000)).map_err(|e| AdapterError::Other(e.to_string()))?;
    Ok(conn)
}

fn table_names(conn: &Connection) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    if let Ok(mut stmt) = conn.prepare("SELECT name FROM sqlite_master WHERE type='table'") {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
            for name in rows.flatten() {
                out.insert(name);
            }
        }
    }
    out
}

fn column_names(conn: &Connection, table: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info({table})")) {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1)) {
            for name in rows.flatten() {
                out.push(name);
            }
        }
    }
    out
}

fn summary_from_row(
    id: String,
    parent_id: Option<String>,
    directory: Option<String>,
    title: Option<String>,
    created: i64,
    updated: i64,
    db_path: &Path,
) -> SessionSummary {
    SessionSummary {
        harness_id: ID.to_string(),
        session_id: id.clone(),
        title: title.filter(|t| !t.is_empty()),
        cwd: directory.filter(|d| !d.is_empty()).map(PathBuf::from),
        created_at_ms: normalize_epoch_ms(created),
        updated_at_ms: normalize_epoch_ms(updated),
        storage_ref: format!("{}#{id}", db_path.display()),
        parent_session_id: parent_id.filter(|p| !p.is_empty() && p != "null"),
        message_count: None,
        archived: false,
    }
}

/// Map an OpenCode tool name + input JSON to file ops / command hints (§9.2 table).
fn map_tool_part(tb: &mut TraceBuilder, window: &mut WindowTrack, name: &str, data: &serde_json::Value, time_ms: i64) {
    window.touch(time_ms);
    tb.tool_call_count += 1;
    tb.reset_text(); // a tool call ends the trailing final text (§9.1).
    let input = data.get("state").and_then(|s| s.get("input")).cloned().unwrap_or(serde_json::Value::Null);
    let str_field = |v: &serde_json::Value, keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
                return Some(s.to_string());
            }
        }
        None
    };
    match name {
        "write" | "create_file" => {
            if let Some(p) = str_field(&input, &["path", "filePath", "file_path"]) {
                tb.add_file_op(FileOp {
                    path: PathBuf::from(&p),
                    op: FileOpKind::Write,
                    time_ms,
                    tool: format!("opencode.{name}"),
                    confidence: OpConfidence::Explicit,
                });
            } else {
                tb.warn("tool-no-path");
            }
        }
        "edit" | "multiedit" => {
            if let Some(p) = str_field(&input, &["path", "filePath", "file_path"]) {
                tb.add_file_op(FileOp {
                    path: PathBuf::from(&p),
                    op: FileOpKind::Edit,
                    time_ms,
                    tool: format!("opencode.{name}"),
                    confidence: OpConfidence::Explicit,
                });
            } else if let Some(files) = input.get("metadata").and_then(|m| m.get("files")).and_then(|f| f.as_array()) {
                for f in files {
                    if let Some(p) = f.get("path").or_else(|| f.get("filePath")).and_then(|x| x.as_str()) {
                        tb.add_file_op(FileOp {
                            path: PathBuf::from(p),
                            op: FileOpKind::Edit,
                            time_ms,
                            tool: format!("opencode.{name}"),
                            confidence: OpConfidence::Explicit,
                        });
                    }
                }
            } else {
                tb.warn("tool-no-path");
            }
        }
        "shell" | "bash" => {
            let command = str_field(&input, &["command", "cmd"]).unwrap_or_default();
            if command.is_empty() {
                tb.warn("tool-no-command");
            } else {
                let background = command.trim_end().ends_with('&')
                    || input.get("run_in_background").and_then(|b| b.as_bool()).unwrap_or(false);
                tb.add_command(CommandHint {
                    time_ms,
                    command,
                    cwd: str_field(&input, &["cwd", "workdir"]).map(PathBuf::from),
                    background,
                    tool: format!("opencode.{name}"),
                });
            }
        }
        // `task`/subsessions are represented by parent_id in list_sessions; read/grep/glob/
        // webfetch/websearch/skill/question/execute are non-file (§9.2).
        _ => {}
    }
}

impl HarnessAdapter for OpencodeAdapter {
    fn id(&self) -> &'static str {
        ID
    }
    fn display_name(&self) -> &'static str {
        "OpenCode"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities { subagents: true, archive: false }
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let mut notes = Vec::new();
        for cand in db_candidates(ctx) {
            if cand.is_file() {
                return AdapterDetection {
                    installed: true,
                    data_roots: vec![cand.parent().map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))],
                    notes,
                };
            }
        }
        notes.push("opencode.db не найден".into());
        AdapterDetection { installed: false, data_roots: Vec::new(), notes }
    }

    fn list_sessions(&self, ctx: &AdapterContext, opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let db_path = db_candidates(ctx)
            .into_iter()
            .find(|p| p.is_file())
            .ok_or_else(|| AdapterError::other("opencode.db не найден"))?;
        let conn = open_read_only(&db_path)?;
        let tables = table_names(&conn);

        // V2 (current) or V1 fallback (§9.2).
        if tables.contains("session_v2") {
            let cols = column_names(&conn, "session_v2");
            let has = |c: &str| cols.iter().any(|x| x == c);
            let sel_parent = if has("parent_id") { "COALESCE(parent_id,'')" } else { "''" };
            let sel_dir = if has("directory") { "COALESCE(directory,'')" } else { "''" };
            let sel_title = if has("title") { "title" } else { "NULL" };
            let sql = format!(
                "SELECT id, {sel_parent}, {sel_dir}, {sel_title}, COALESCE(time_created,0), COALESCE(time_updated,0) FROM session_v2 ORDER BY time_updated DESC"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| AdapterError::Other(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(summary_from_row(
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        &db_path,
                    ))
                })
                .map_err(|e| AdapterError::Other(e.to_string()))?;
            let mut out = Vec::new();
            for s in rows.flatten() {
                if !opts.include_archived && s.parent_session_id.is_some() {
                    continue; // sub-sessions only with --all (§5.2).
                }
                out.push(s);
            }
            return Ok(out);
        }

        if tables.contains("session") {
            let cols = column_names(&conn, "session");
            let has = |c: &str| cols.iter().any(|x| x == c);
            let sel_parent = if has("parent_id") { "COALESCE(parent_id,'')" } else { "''" };
            let sel_dir = if has("directory") || has("cwd") || has("workdir") {
                let c = if has("directory") {
                    "directory"
                } else if has("cwd") {
                    "cwd"
                } else {
                    "workdir"
                };
                format!("COALESCE({c},'')")
            } else {
                "''".to_string()
            };
            let sel_title = if has("title") || has("name") {
                let c = if has("title") { "title" } else { "name" };
                c.to_string()
            } else {
                "NULL".into()
            };
            // Only reference time columns that actually exist (SQLite fails on unknown names).
            let coalesce = |names: &[&str]| -> String {
                let existing: Vec<&str> = names.iter().copied().filter(|n| has(n)).collect();
                match existing.len() {
                    0 => "0".to_string(),
                    // SQLite COALESCE requires >=2 arguments.
                    1 => existing[0].to_string(),
                    _ => format!("COALESCE({})", existing.join(",")),
                }
            };
            let created_expr = coalesce(&["time_created", "time_created_at", "created_at"]);
            let updated_expr = coalesce(&["time_updated", "time_updated_at", "updated_at"]);
            let sql = format!(
                "SELECT id, {sel_parent}, {sel_dir}, {sel_title}, {created_expr}, {updated_expr} FROM session ORDER BY 6 DESC"
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| AdapterError::Other(e.to_string()))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(summary_from_row(
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                        &db_path,
                    ))
                })
                .map_err(|e| AdapterError::Other(e.to_string()))?;
            let mut out = Vec::new();
            for s in rows.flatten() {
                if !opts.include_archived && s.parent_session_id.is_some() {
                    continue;
                }
                out.push(s);
            }
            return Ok(out);
        }

        Err(AdapterError::other("неизвестная схема БД OpenCode (нет session_v2/session)"))
    }

    fn read_session(&self, _ctx: &AdapterContext, summary: &SessionSummary) -> AdapterResult<SessionTrace> {
        let db_path = PathBuf::from(summary.storage_ref.split('#').next().unwrap_or(""));
        if !db_path.is_file() {
            return Err(AdapterError::other(format!("БД не найдена: {}", db_path.display())));
        }
        let conn = open_read_only(&db_path)?;
        let tables = table_names(&conn);
        let v2 = tables.contains("session_v2");

        let mut tb = TraceBuilder::new();
        let mut window = WindowTrack::default();
        // Targeted query: only tool parts and text parts of the selected session (§9.2).
        let part_table = if v2 { "session_part" } else { "part" };
        let msg_table = if v2 { "session_message" } else { "message" };
        let msg_cols = column_names(&conn, msg_table);
        let has_msg_role = msg_cols.iter().any(|c| c == "role");
        let part_cols = column_names(&conn, part_table);
        let part_has_session = part_cols.iter().any(|c| c == "session_id");
        let msg_has_session = msg_cols.iter().any(|c| c == "session_id");
        // V1 `part` has no ordinal column; order by rowid instead when absent.
        let part_order = if part_cols.iter().any(|c| c == "ordinal") { "p.ordinal" } else { "m.rowid, p.rowid" };

        // Collect assistant text parts (for final_text) when role is discoverable. Schema varies:
        // V2 parts carry session_id; V1 parts only link via message_id.
        let text_query = if has_msg_role {
            format!(
                "SELECT p.type, p.data FROM {part_table} p JOIN {msg_table} m ON m.id = p.message_id \
                 WHERE {sess_pred} AND p.type IN ('tool','text') AND m.role = 'assistant' ORDER BY {part_order}",
                sess_pred = if part_has_session {
                    "p.session_id = ?1".to_string()
                } else if msg_has_session {
                    "m.session_id = ?1".to_string()
                } else {
                    // Last resort: all messages (single-session DBs are rare but stay lenient).
                    "1=1".to_string()
                }
            )
        } else if part_has_session {
            format!("SELECT type, data FROM {part_table} WHERE session_id = ?1 AND type IN ('tool','text') ORDER BY ordinal")
        } else if msg_has_session {
            format!("SELECT p.type, p.data FROM {part_table} p JOIN {msg_table} m ON m.id = p.message_id WHERE m.session_id = ?1 AND p.type IN ('tool','text') ORDER BY {part_order}")
        } else {
            format!("SELECT p.type, p.data FROM {part_table} p JOIN {msg_table} m ON m.id = p.message_id WHERE 1=1 AND p.type IN ('tool','text') ORDER BY {part_order}")
        };

        let mut stmt = conn.prepare(&text_query).map_err(|e| AdapterError::Other(e.to_string()))?;
        // `data` may be stored as TEXT or BLOB depending on schema version.
        let rows = stmt
            .query_map([&summary.session_id], |row| {
                let ptype: String = row.get(0)?;
                let raw: Vec<u8> = match row.get::<_, Vec<u8>>(1) {
                    Ok(b) => b,
                    Err(_) => row.get::<_, String>(1).map(String::into_bytes)?,
                };
                Ok((ptype, raw))
            })
            .map_err(|e| AdapterError::Other(e.to_string()))?;

        for row in rows {
            let (ptype, raw) = match row {
                Ok(r) => r,
                Err(_) => continue,
            };
            tb.message_count += 1;
            let data: serde_json::Value = match serde_json::from_slice(&raw) {
                Ok(v) => v,
                Err(_) => {
                    tb.warn("part-broken-json");
                    continue;
                }
            };
            // Part time: prefer embedded time fields.
            let t = data
                .get("time")
                .map(time_from_json)
                .filter(|x| *x > 0)
                .or_else(|| {
                    ["created", "completed", "timestamp"]
                        .iter()
                        .find_map(|k| data.get(*k).map(time_from_json))
                        .filter(|x| *x > 0)
                })
                .unwrap_or(0);

            if ptype == "tool" {
                let name = v1_tool_name(&data)
                    .unwrap_or_else(|| data.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string());
                map_tool_part(&mut tb, &mut window, &name, &data, t);
            } else if ptype == "text" {
                let text = data.get("text").and_then(|x| x.as_str()).unwrap_or("");
                if !text.is_empty() {
                    tb.push_text(text, t);
                    window.touch(t);
                }
            } else {
                tb.warn(format!("unknown-part-type:{ptype}"));
            }
        }

        let created = summary.created_at_ms;
        let updated = summary.updated_at_ms.max(created);
        Ok(tb.finish(summary.clone(), window.resolve(created, updated)))
    }
}

/// V1 parts store the tool name in `data.tool` instead of `data.name` (§9.2 fallback).
fn v1_tool_name(data: &serde_json::Value) -> Option<String> {
    data.get("tool").and_then(|t| t.as_str()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_db(dir: &Path, v2: bool) -> PathBuf {
        let db = dir.join("opencode.db");
        let conn = Connection::open(&db).unwrap();
        if v2 {
            conn.execute_batch(
                "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_created INTEGER, time_updated INTEGER);
                 CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, role TEXT);
                 CREATE TABLE session_part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT, data TEXT);"
            ).unwrap();
        } else {
            conn.execute_batch(
                "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_created INTEGER, time_updated INTEGER);
                 CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, role TEXT);
                 CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, type TEXT, data TEXT);"
            ).unwrap();
        }
        if conn
            .execute(
                "INSERT INTO session_v2 VALUES ('s1', NULL, '/proj/a', 'Task one', 1700000000000, 1700000900000)",
                [],
            )
            .is_err()
        {
            conn.execute(
                "INSERT INTO session VALUES ('s1', NULL, '/proj/a', 'Task one', 1700000000000, 1700000900000)",
                [],
            )
            .unwrap();
        }
        if v2 {
            conn.execute(
                "INSERT INTO session_v2 VALUES ('sub1', 's1', '/proj/a', NULL, 1700000100000, 1700000500000)",
                [],
            )
            .unwrap();
            conn.execute("INSERT INTO session_message VALUES ('m1','s1','assistant')", []).unwrap();
            // tool part: write + shell; text part after it (final answer).
            let tool_write = r#"{"type":"tool","name":"write","state":{"status":"completed","input":{"path":"/proj/a/scratch.txt"}},"time":{"created":1700000200000,"completed":1700000201000}}"#;
            let tool_shell = r#"{"type":"tool","name":"shell","state":{"input":{"command":"node tmp/server.js &"}},"time":{"created":1700000300000,"completed":1700000305000}}"#;
            let text = r#"{"type":"text","text":"Done. Created scratch.txt and started the server."}"#;
            let broken = "{broken json";
            conn.execute("INSERT INTO session_part VALUES ('p1','m1','s1',1,'tool',?)", [tool_write]).unwrap();
            conn.execute("INSERT INTO session_part VALUES ('p2','m1','s1',2,'tool',?)", [tool_shell]).unwrap();
            conn.execute("INSERT INTO session_part VALUES ('p3','m1','s1',3,'text',?)", [broken]).unwrap();
            conn.execute("INSERT INTO session_part VALUES ('p4','m1','s1',4,'text',?)", [text]).unwrap();
        } else {
            let tool = r#"{"tool":"write","state":{"input":{"path":"/proj/a/scratch.txt"}}}"#;
            conn.execute("INSERT INTO message VALUES ('m1','s1','assistant')", []).unwrap();
            conn.execute("INSERT INTO part VALUES ('p1','m1','tool',?)", [tool]).unwrap();
        }
        db
    }

    fn ctx_for(dir: &Path) -> AdapterContext {
        // Point the standard root at the temp home.
        AdapterContext::new(dir.to_path_buf(), dir.join("data"), dir.join("config"))
    }

    /// Both DB tests share the `OPENCODE_DB` env var; serialize them.
    fn env_lock() -> &'static std::sync::Mutex<()> {
        static M: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        M.get_or_init(|| std::sync::Mutex::new(()))
    }

    #[test]
    fn list_and_read_v2() {
        let _guard = env_lock().lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".local/share/opencode")).unwrap();
        let db = fixture_db(&tmp.path().join(".local/share/opencode"), true);
        let before_md = std::fs::metadata(&db).unwrap();

        let ctx = ctx_for(tmp.path());
        // Override env so the adapter finds our temp DB.
        std::env::set_var("OPENCODE_DB", db.to_str().unwrap());
        let ad = OpencodeAdapter;
        assert!(ad.detect(&ctx).installed);

        let all = ad.list_sessions(&ctx, &ListOptions { include_archived: false }).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].session_id, "s1");
        assert_eq!(all[0].title.as_deref(), Some("Task one"));

        let with_subs = ad.list_sessions(&ctx, &ListOptions { include_archived: true }).unwrap();
        assert_eq!(with_subs.len(), 2);
        let sub = with_subs.iter().find(|s| s.session_id == "sub1").unwrap();
        assert_eq!(sub.parent_session_id.as_deref(), Some("s1"));

        let trace = ad.read_session(&ctx, &all[0]).unwrap();
        assert_eq!(trace.file_ops.len(), 1);
        assert!(trace.file_ops[0].path.to_string_lossy().contains("scratch.txt"));
        assert_eq!(trace.commands.len(), 1);
        assert!(trace.commands[0].background);
        assert!(trace.final_text.contains("Created scratch.txt"));
        // broken JSON tolerated, aggregated warning present.
        assert!(trace.warnings.iter().any(|w| w.starts_with("part-broken-json")));
        assert!(trace.window.end_ms >= trace.window.start_ms);

        // DB unmodified (read-only).
        let after_md = std::fs::metadata(&db).unwrap();
        assert_eq!(before_md.len(), after_md.len());
        std::env::remove_var("OPENCODE_DB");
    }

    #[test]
    fn list_v1_fallback() {
        let _guard = env_lock().lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let db = fixture_db(tmp.path(), false);
        std::env::set_var("OPENCODE_DB", db.to_str().unwrap());
        let ctx = ctx_for(tmp.path());
        let ad = OpencodeAdapter;
        let all = ad.list_sessions(&ctx, &ListOptions::default()).unwrap();
        assert_eq!(all.len(), 1);
        let trace = ad.read_session(&ctx, &all[0]).unwrap();
        // V1 `tool` field mapping still produces the file op.
        assert!(!trace.file_ops.is_empty());
        std::env::remove_var("OPENCODE_DB");
    }

    #[test]
    fn normalize_epoch_units() {
        assert_eq!(normalize_epoch_ms(1_700_000_000), 1_700_000_000_000); // s → ms
        assert_eq!(normalize_epoch_ms(1_700_000_000_000), 1_700_000_000_000); // ms stays
        assert_eq!(normalize_epoch_ms(1_700_000_000_000_000), 1_700_000_000_000);
        // µs → ms
    }
}
