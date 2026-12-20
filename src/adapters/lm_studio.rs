//! LM Studio Bionic adapter (§9.2): LM Studio home is `LMSTUDIO_HOME` → the path in
//! `~/.lmstudio-home-pointer` → `~/.cache/lm-studio` (Linux/Snap) → `~/.lmstudio`.
//! Bionic stores one SQLite DB per project at
//! `apps/bionic/projects/<project-uuid>/.internal/ng-sessions.sqlite`. Sessions are rebuilt by
//! walking `chat_entries.previous_id` from `sessions.committed_head_entry_id`. File operations
//! are taken from `global_checkpoint_log` (the authoritative change journal) and fall back to
//! tool-call parameters when a session has no checkpoint rows. Everything is opened read-only.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use super::{
    list_dir_entries, normalize_epoch_ms, AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities,
    HarnessAdapter, ListOptions, TraceBuilder, WindowTrack,
};
use crate::model::{CommandHint, FileOp, FileOpKind, OpConfidence, SessionSummary, SessionTrace};

pub struct LmStudioAdapter;

const ID: &str = "lm-studio";

fn lmstudio_home(ctx: &AdapterContext) -> PathBuf {
    if let Some(v) = std::env::var_os("LMSTUDIO_HOME") {
        let p = PathBuf::from(&v);
        return if p.is_absolute() { p } else { ctx.home_dir.join(p) };
    }
    if let Ok(contents) = std::fs::read_to_string(ctx.home_dir.join(".lmstudio-home-pointer")) {
        let s = contents.trim();
        if !s.is_empty() {
            let p = PathBuf::from(s);
            let resolved = if p.is_absolute() { p } else { ctx.home_dir.join(p) };
            if resolved.is_dir() {
                return resolved;
            }
        }
    }
    let cache = ctx.home_dir.join(".cache").join("lm-studio");
    if cache.is_dir() {
        return cache;
    }
    ctx.home_dir.join(".lmstudio")
}

fn bionic_root(ctx: &AdapterContext) -> PathBuf {
    lmstudio_home(ctx).join("apps").join("bionic")
}

/// All per-project Bionic session databases under `apps/bionic/projects/*/.internal/`.
fn project_dbs(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in list_dir_entries(&root.join("projects")) {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let db = dir.join(".internal").join("ng-sessions.sqlite");
        if db.is_file() {
            out.push(db);
        }
    }
    out.sort();
    out
}

fn open_read_only(path: &Path) -> AdapterResult<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| {
            AdapterError::Other(format!(
                "не удалось открыть БД read-only: {} (если БД в WAL — проверьте права на -shm/-wal)",
                e
            ))
        })?;
    conn.busy_timeout(Duration::from_millis(3_000)).map_err(|e| AdapterError::Other(e.to_string()))?;
    Ok(conn)
}

fn table_names(conn: &Connection) -> HashSet<String> {
    let mut out = HashSet::new();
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

fn parse_storage_ref(storage_ref: &str) -> AdapterResult<(PathBuf, String)> {
    let (db, session_id) = storage_ref
        .rsplit_once('#')
        .ok_or_else(|| AdapterError::other(format!("некорректная ссылка на сессию: {storage_ref}")))?;
    if db.is_empty() || session_id.is_empty() {
        return Err(AdapterError::other(format!("некорректная ссылка на сессию: {storage_ref}")));
    }
    Ok((PathBuf::from(db), session_id.to_string()))
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.trim().is_empty())
}

fn list_db(db_path: &Path, opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
    let conn = open_read_only(db_path)?;
    let tables = table_names(&conn);
    if !tables.contains("sessions") {
        return Err(AdapterError::other("неизвестная схема БД LM Studio Bionic: нет таблицы sessions"));
    }
    let cols = column_names(&conn, "sessions");
    if !cols.iter().any(|c| c == "session_id") {
        return Err(AdapterError::other("неизвестная схема БД LM Studio Bionic: нет sessions.session_id"));
    }
    let has = |name: &str| cols.iter().any(|c| c == name);
    let col = |name: &str, fallback: &str| -> String {
        if has(name) {
            name.to_string()
        } else {
            fallback.to_string()
        }
    };
    let sql = format!(
        "SELECT session_id, {}, {}, {}, {}, COALESCE({}, 0), COALESCE({}, 0), COALESCE({}, 0), {} FROM sessions",
        col("session_name", "NULL"),
        col("suggested_session_name", "NULL"),
        col("committed_head_entry_id", "NULL"),
        col("session_json", "NULL"),
        col("updated_timestamp", "0"),
        col("is_transient", "0"),
        col("is_temporary", "0"),
        col("parent_session_id", "NULL"),
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| AdapterError::Other(e.to_string()))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, Option<String>>(8)?,
            ))
        })
        .map_err(|e| AdapterError::Other(e.to_string()))?;

    let mut out = Vec::new();
    for row in rows.flatten() {
        let (session_id, name, suggested, head, session_json, updated, transient, temporary, parent) = row;
        let Some(session_id) = non_empty(session_id) else {
            continue;
        };
        if non_empty(head).is_none() {
            continue; // draft/temporary sessions without committed history
        }
        if temporary != 0 {
            continue;
        }
        let parent = non_empty(parent).filter(|p| p != "null");
        if !opts.include_archived && (transient != 0 || parent.is_some()) {
            continue; // sub-sessions only with --all (§5.2)
        }
        let parsed: Option<serde_json::Value> = session_json.as_deref().and_then(|s| serde_json::from_str(s).ok());
        let cwd = parsed
            .as_ref()
            .and_then(|v| v.pointer("/sessionParams/working_directory"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        let title = non_empty(name).or_else(|| non_empty(suggested));
        let updated_at_ms = normalize_epoch_ms(updated);
        out.push(SessionSummary {
            harness_id: ID.to_string(),
            session_id: session_id.clone(),
            title,
            cwd,
            created_at_ms: updated_at_ms,
            updated_at_ms,
            storage_ref: format!("{}#{}", db_path.display(), session_id),
            parent_session_id: parent,
            message_count: None,
            archived: false,
        });
    }
    Ok(out)
}

/// One file op: `global_checkpoint_log` row or tool-call fallback.
fn push_file_op(
    tb: &mut TraceBuilder,
    window: &mut WindowTrack,
    path: &str,
    op: FileOpKind,
    time_ms: i64,
    tool: String,
) {
    if path.is_empty() {
        return;
    }
    window.touch(time_ms);
    tb.add_file_op(FileOp { path: PathBuf::from(path), op, time_ms, tool, confidence: OpConfidence::Explicit });
}

fn checkpoint_op(kind: &str) -> Option<FileOpKind> {
    match kind.to_ascii_lowercase().as_str() {
        "created" | "create" => Some(FileOpKind::Create),
        "modified" | "edit" | "updated" => Some(FileOpKind::Edit),
        "deleted" | "delete" | "removed" => Some(FileOpKind::Delete),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn add_tool_op(
    tb: &mut TraceBuilder,
    window: &mut WindowTrack,
    path: Option<String>,
    op: FileOpKind,
    time_ms: i64,
    suffix: &str,
    checkpoints_present: bool,
) {
    match path {
        Some(p) if !checkpoints_present => {
            push_file_op(tb, window, &p, op, time_ms, format!("lm-studio.{suffix}"));
        }
        Some(_) => {}
        None => tb.warn("tool-no-path"),
    }
}

/// Map one Bionic `toolCallRequest` part to command hints and (when checkpoint logs are absent)
/// fallback file operations. Unknown tools produce an aggregated warning (§9.1).
fn map_tool_request(
    tb: &mut TraceBuilder,
    window: &mut WindowTrack,
    part: &serde_json::Value,
    time_ms: i64,
    session_cwd: Option<&Path>,
    checkpoints_present: bool,
) {
    window.touch(time_ms);
    tb.tool_call_count += 1;
    tb.reset_text();

    let resolved = part.get("resolvedToolId").and_then(|v| v.as_str()).unwrap_or("");
    let name = part.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let params = part.get("parameters").cloned().unwrap_or(serde_json::Value::Null);
    let suffix = resolved.rsplit(':').next().unwrap_or("");
    let param = |keys: &[&str]| -> Option<String> {
        keys.iter()
            .find_map(|k| params.get(*k).and_then(|v| v.as_str()))
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    };

    // Shell commands carry `command` (and usually `workdir`); identify them by parameter shape.
    if let Some(command) = param(&["command"]) {
        let cwd = param(&["workdir", "cwd"]).map(PathBuf::from).or_else(|| session_cwd.map(PathBuf::from));
        let background = command.trim_end().ends_with('&');
        let tool = if name.is_empty() { "shell_command" } else { name };
        tb.add_command(CommandHint { time_ms, command, cwd, background, tool: format!("lm-studio.{tool}") });
        return;
    }

    match suffix {
        "editFileTool" => {
            add_tool_op(tb, window, param(&["path"]), FileOpKind::Edit, time_ms, suffix, checkpoints_present)
        }
        "replaceFile" => {
            add_tool_op(tb, window, param(&["path"]), FileOpKind::Write, time_ms, suffix, checkpoints_present)
        }
        "createFolder" => {
            add_tool_op(tb, window, param(&["path"]), FileOpKind::Create, time_ms, suffix, checkpoints_present)
        }
        "deletePath" => {
            add_tool_op(tb, window, param(&["path"]), FileOpKind::Delete, time_ms, suffix, checkpoints_present)
        }
        "copyPath" => {
            add_tool_op(tb, window, param(&["new_path"]), FileOpKind::Create, time_ms, suffix, checkpoints_present)
        }
        "movePath" => {
            let old = param(&["old_path"]);
            let new = param(&["new_path"]);
            if old.is_none() && new.is_none() {
                tb.warn("tool-no-path");
            }
            add_tool_op(tb, window, old, FileOpKind::Delete, time_ms, suffix, checkpoints_present);
            add_tool_op(tb, window, new, FileOpKind::Create, time_ms, suffix, checkpoints_present);
        }
        "exportScratchpadFile" => {
            add_tool_op(tb, window, param(&["target_path"]), FileOpKind::Write, time_ms, suffix, checkpoints_present)
        }
        "loadFileAttachment" => {
            add_tool_op(tb, window, param(&["target_path"]), FileOpKind::Create, time_ms, suffix, checkpoints_present)
        }
        // Read-only or non-file tools (§9.2): represented by no FileOp/CommandHint.
        "readFileLines"
        | "readFileChars"
        | "listDir"
        | "findFiles"
        | "searchFileLine"
        | "requestReadonlyAccess"
        | "requestReadWriteAccess"
        | "viewImages"
        | "webSearch"
        | "webExtract"
        | "getMCPInfo"
        | "getMCPToolsInfo"
        | "callMCPTool"
        | "openUrlInAppBrowser"
        | "openFileInSideEditor"
        | "agenticFind"
        | "getScratchpadFolder"
        | "attachFile"
        | "runPython"
        | "bionicTool" => {}
        _ => {
            let label = if resolved.is_empty() {
                if name.is_empty() {
                    "unknown"
                } else {
                    name
                }
            } else {
                resolved
            };
            tb.warn(format!("unknown-tool:{label}"));
        }
    }
}

impl HarnessAdapter for LmStudioAdapter {
    fn id(&self) -> &'static str {
        ID
    }

    fn display_name(&self) -> &'static str {
        "LM Studio Bionic"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { subagents: true, archive: false }
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let root = bionic_root(ctx);
        if root.join("projects").is_dir() {
            AdapterDetection { installed: true, data_roots: vec![root], notes: Vec::new() }
        } else {
            AdapterDetection {
                installed: false,
                data_roots: Vec::new(),
                notes: vec![format!("каталог проектов LM Studio Bionic не найден: {}", root.display())],
            }
        }
    }

    fn list_sessions(&self, ctx: &AdapterContext, opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let root = bionic_root(ctx);
        if !root.join("projects").is_dir() {
            return Err(AdapterError::other(format!(
                "каталог проектов LM Studio Bionic не найден: {}",
                root.join("projects").display()
            )));
        }
        let mut out = Vec::new();
        for db in project_dbs(&root) {
            // One unreadable project DB must not hide sessions from the others.
            if let Ok(mut sessions) = list_db(&db, opts) {
                out.append(&mut sessions);
            }
        }
        out.sort_by(|a, b| b.updated_at_ms.cmp(&a.updated_at_ms).then_with(|| a.session_id.cmp(&b.session_id)));
        Ok(out)
    }

    fn read_session(&self, _ctx: &AdapterContext, summary: &SessionSummary) -> AdapterResult<SessionTrace> {
        let (db_path, session_id) = parse_storage_ref(&summary.storage_ref)?;
        if !db_path.is_file() {
            return Err(AdapterError::other(format!("БД не найдена: {}", db_path.display())));
        }
        let conn = open_read_only(&db_path)?;
        let tables = table_names(&conn);
        if !tables.contains("sessions") || !tables.contains("chat_entries") {
            return Err(AdapterError::other("неизвестная схема БД LM Studio Bionic: нет sessions/chat_entries"));
        }

        let mut tb = TraceBuilder::new();
        let mut window = WindowTrack::default();

        // Authoritative file changes recorded by Bionic for this session.
        let mut checkpoints: Vec<(String, String, i64)> = Vec::new();
        if tables.contains("global_checkpoint_log") {
            let cols = column_names(&conn, "global_checkpoint_log");
            let has = |c: &str| cols.iter().any(|x| x == c);
            if has("session_id") && has("path") && has("type") {
                let ts_expr = if has("created_timestamp") { "COALESCE(created_timestamp, 0)" } else { "0" };
                let sql = format!(
                    "SELECT COALESCE(type, ''), COALESCE(path, ''), {ts_expr} FROM global_checkpoint_log \
                     WHERE session_id = ?1 ORDER BY {ts_expr}"
                );
                if let Ok(mut stmt) = conn.prepare(&sql) {
                    if let Ok(rows) = stmt.query_map([&session_id], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
                    }) {
                        for row in rows.flatten() {
                            checkpoints.push(row);
                        }
                    }
                }
            }
        }
        let checkpoints_present = !checkpoints.is_empty();
        for (kind, path, ts) in &checkpoints {
            let Some(op) = checkpoint_op(kind) else {
                tb.warn(format!("unknown-checkpoint:{kind}"));
                continue;
            };
            let time_ms = normalize_epoch_ms(*ts);
            push_file_op(&mut tb, &mut window, path, op, time_ms, "lm-studio.checkpoint".to_string());
        }

        // Head of the committed entry chain.
        let sess_cols = column_names(&conn, "sessions");
        let head_expr =
            if sess_cols.iter().any(|c| c == "committed_head_entry_id") { "committed_head_entry_id" } else { "NULL" };
        let head: Option<String> = conn
            .query_row(&format!("SELECT {head_expr} FROM sessions WHERE session_id = ?1"), [&session_id], |row| {
                row.get::<_, Option<String>>(0)
            })
            .optional()
            .map_err(|e| AdapterError::Other(e.to_string()))?
            .ok_or_else(|| AdapterError::other(format!("сессия не найдена: {session_id}")))?
            .filter(|s| !s.is_empty());
        let Some(mut current) = head else {
            return Err(AdapterError::other(format!("у сессии нет истории: {session_id}")));
        };

        // Walk `previous_id` backwards from the head, tolerating cycles/broken links.
        let mut stmt = conn
            .prepare("SELECT previous_id, entry_json FROM chat_entries WHERE id = ?1")
            .map_err(|e| AdapterError::Other(e.to_string()))?;
        let mut chain: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        loop {
            if !seen.insert(current.clone()) {
                tb.warn("chain-cycle");
                break;
            }
            let row: Option<(Option<String>, String)> = stmt
                .query_row([&current], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(|e| AdapterError::Other(e.to_string()))?;
            match row {
                Some((prev, entry_json)) => {
                    chain.push(entry_json);
                    match non_empty(prev) {
                        Some(p) => current = p,
                        None => break,
                    }
                }
                None => {
                    if chain.is_empty() {
                        return Err(AdapterError::other(format!("головная запись сессии не найдена: {current}")));
                    }
                    tb.warn("chain-broken");
                    break;
                }
            }
        }
        chain.reverse(); // oldest → newest

        let summary_cwd = summary.cwd.as_deref();
        for raw in &chain {
            let Ok(entry) = serde_json::from_str::<serde_json::Value>(raw) else {
                tb.warn("broken-entry-json");
                continue;
            };
            if entry.get("type").and_then(|v| v.as_str()) != Some("message") {
                continue;
            }
            if entry.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let Some(message) = entry.get("message") else {
                continue;
            };
            let time_ms = normalize_epoch_ms(entry.get("createdTimestamp").and_then(|v| v.as_i64()).unwrap_or(0));
            let role = message.get("role").and_then(|v| v.as_str()).unwrap_or("");
            match role {
                "user" => {
                    tb.message_count += 1;
                    window.touch(time_ms);
                }
                "assistant" => {
                    tb.message_count += 1;
                    let Some(parts) = message.get("parts").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    for part in parts {
                        match part.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                            "text" => {
                                if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
                                    if !text.is_empty() {
                                        tb.push_text(text, time_ms);
                                        window.touch(time_ms);
                                    }
                                }
                            }
                            "toolCallRequest" => {
                                map_tool_request(&mut tb, &mut window, part, time_ms, summary_cwd, checkpoints_present);
                            }
                            _ => {} // reasoning, images, resources, etc.
                        }
                    }
                }
                "tool" | "system" => window.touch(time_ms),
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

    fn env_lock() -> &'static std::sync::Mutex<()> {
        static M: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
        M.get_or_init(|| std::sync::Mutex::new(()))
    }

    fn fixture_db(project_dir: &Path) -> PathBuf {
        let internal = project_dir.join(".internal");
        std::fs::create_dir_all(&internal).unwrap();
        let db = internal.join("ng-sessions.sqlite");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                session_id TEXT PRIMARY KEY,
                session_name TEXT,
                suggested_session_name TEXT,
                committed_head_entry_id TEXT,
                session_json TEXT,
                updated_timestamp INTEGER,
                is_transient INTEGER,
                is_temporary INTEGER,
                parent_session_id TEXT
            );
            CREATE TABLE chat_entries (
                id TEXT PRIMARY KEY,
                previous_id TEXT,
                entry_json TEXT NOT NULL
            );
            CREATE TABLE global_checkpoint_log (
                id TEXT PRIMARY KEY,
                type TEXT,
                path TEXT,
                created_timestamp INTEGER,
                origin TEXT,
                external INTEGER,
                chat_entry_id TEXT,
                session_id TEXT
            );",
        )
        .unwrap();
        db
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_session(
        conn: &Connection,
        id: &str,
        name: Option<&str>,
        suggested: Option<&str>,
        head: Option<&str>,
        session_json: &str,
        updated: i64,
        transient: i64,
        temporary: i64,
        parent: Option<&str>,
    ) {
        conn.execute(
            "INSERT INTO sessions VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![id, name, suggested, head, session_json, updated, transient, temporary, parent],
        )
        .unwrap();
    }

    fn insert_entry(conn: &Connection, id: &str, prev: Option<&str>, entry: &serde_json::Value) {
        conn.execute("INSERT INTO chat_entries VALUES (?1, ?2, ?3)", rusqlite::params![id, prev, entry.to_string()])
            .unwrap();
    }

    fn msg_entry(role: &str, parts: serde_json::Value, ts: i64) -> serde_json::Value {
        serde_json::json!({
            "id": "e",
            "previousId": null,
            "type": "message",
            "createdTimestamp": ts,
            "message": { "role": role, "parts": parts }
        })
    }

    fn user_entry(text: &str, ts: i64, hidden: bool) -> serde_json::Value {
        let mut v = msg_entry("user", serde_json::json!([{ "type": "text", "text": text }]), ts);
        v["hidden"] = serde_json::Value::Bool(hidden);
        v
    }

    fn text_entry(text: &str, ts: i64) -> serde_json::Value {
        msg_entry("assistant", serde_json::json!([{ "type": "text", "text": text }]), ts)
    }

    fn tool_entry(resolved: &str, name: &str, params: serde_json::Value, ts: i64) -> serde_json::Value {
        msg_entry(
            "assistant",
            serde_json::json!([
                { "type": "reasoning", "text": "thinking" },
                {
                    "type": "toolCallRequest",
                    "resolvedToolId": resolved,
                    "name": name,
                    "parameters": params
                }
            ]),
            ts,
        )
    }

    fn write_pointer(home: &Path, lmstudio_home: &Path) {
        std::fs::create_dir_all(home).unwrap();
        std::fs::write(home.join(".lmstudio-home-pointer"), lmstudio_home.display().to_string()).unwrap();
    }

    fn ctx_for(home: &Path) -> AdapterContext {
        AdapterContext::new(home.to_path_buf(), home.join("data"), home.join("config"))
    }

    #[test]
    fn lists_and_reads_with_tool_fallback() {
        let _guard = env_lock().lock().unwrap();
        std::env::remove_var("LMSTUDIO_HOME");
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let lmhome = tmp.path().join("lmstudio");
        write_pointer(&home, &lmhome);
        let project = lmhome.join("apps/bionic/projects/p1");
        let db = fixture_db(&project);
        let conn = Connection::open(&db).unwrap();

        let cwd_json = r#"{"sessionParams":{"working_directory":"/proj/work"}}"#;
        insert_session(&conn, "s1", None, Some("Прототип"), Some("e6"), cwd_json, 1_700_000_900_000, 0, 0, None);

        insert_entry(&conn, "e1", None, &user_entry("<environment>…</environment>", 1_700_000_000_000, true));
        insert_entry(&conn, "e2", Some("e1"), &user_entry("сделай", 1_700_000_100_000, false));
        let mut e3 = tool_entry(
            "ngModule:lmstudio:shell-v1:shellCommand",
            "shell_command",
            serde_json::json!({"command": "echo hi", "workdir": "/proj/work"}),
            1_700_000_300_000,
        );
        e3["message"]["parts"].as_array_mut().unwrap().push(serde_json::json!({
            "type": "toolCallRequest",
            "resolvedToolId": "ngModule:lmstudio:sample-file-system:editFileTool",
            "name": "edit_file_tool",
            "parameters": {"path": "/proj/work/tmp.txt", "edits": []}
        }));
        insert_entry(&conn, "e3", Some("e2"), &e3);
        insert_entry(
            &conn,
            "e4",
            Some("e3"),
            &msg_entry("tool", serde_json::json!([{ "type": "toolCallResult", "result": [] }]), 1_700_000_400_000),
        );
        insert_entry(
            &conn,
            "e5",
            Some("e4"),
            &tool_entry("ngModule:lmstudio:foo:bar", "bogus", serde_json::json!({}), 1_700_000_500_000),
        );
        insert_entry(&conn, "e6", Some("e5"), &text_entry("Готово", 1_700_000_600_000));
        drop(conn);

        let ctx = ctx_for(&home);
        let ad = LmStudioAdapter;
        let det = ad.detect(&ctx);
        assert!(det.installed);
        assert_eq!(det.data_roots, vec![lmhome.join("apps/bionic")]);

        let before = std::fs::read(&db).unwrap();
        let sessions = ad.list_sessions(&ctx, &ListOptions::default()).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].session_id, "s1");
        assert_eq!(sessions[0].harness_id, "lm-studio");
        assert_eq!(sessions[0].title.as_deref(), Some("Прототип"));
        assert_eq!(sessions[0].cwd.as_deref(), Some(Path::new("/proj/work")));
        assert!(sessions[0].parent_session_id.is_none());
        assert!(sessions[0].storage_ref.ends_with("#s1"));

        let trace = ad.read_session(&ctx, &sessions[0]).unwrap();
        assert_eq!(trace.commands.len(), 1);
        assert_eq!(trace.commands[0].command, "echo hi");
        assert_eq!(trace.commands[0].cwd.as_deref(), Some(Path::new("/proj/work")));
        assert!(!trace.commands[0].background);
        assert_eq!(trace.file_ops.len(), 1);
        assert_eq!(trace.file_ops[0].path, PathBuf::from("/proj/work/tmp.txt"));
        assert_eq!(trace.file_ops[0].op, FileOpKind::Edit);
        assert_eq!(trace.file_ops[0].tool, "lm-studio.editFileTool");
        assert_eq!(trace.final_text, "Готово");
        assert_eq!(trace.tool_call_count, 3);
        assert_eq!(trace.message_count, 4); // user + 3 assistant messages
        assert!(trace.warnings.iter().any(|w| w.starts_with("unknown-tool:ngModule:lmstudio:foo:bar")));
        assert_eq!(trace.window.start_ms, 1_700_000_100_000);
        assert_eq!(trace.window.end_ms, 1_700_000_600_000);
        assert_eq!(std::fs::read(&db).unwrap(), before);
    }

    #[test]
    fn prefers_checkpoints_and_filters_subagents() {
        let _guard = env_lock().lock().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let lmhome = tmp.path().join("lmstudio");
        std::env::set_var("LMSTUDIO_HOME", &lmhome);
        let project = lmhome.join("apps/bionic/projects/p1");
        let db = fixture_db(&project);
        let conn = Connection::open(&db).unwrap();

        let cwd_json = r#"{"sessionParams":{"working_directory":"/proj/app"}}"#;
        insert_session(
            &conn,
            "s2",
            Some("Имя"),
            Some("Подсказка"),
            Some("c3"),
            cwd_json,
            1_700_100_900_000,
            0,
            0,
            None,
        );
        insert_session(
            &conn,
            "sub1",
            Some("Shell Approval Reviewer"),
            None,
            Some("sc1"),
            cwd_json,
            1_700_100_800_000,
            1,
            0,
            Some("s2"),
        );
        // Ephemeral draft with no committed head: never listed.
        insert_session(&conn, "tmp1", None, Some("Черновик"), None, cwd_json, 1_700_100_950_000, 0, 1, None);
        // Malformed session_json is tolerated; title still comes from suggested name.
        insert_session(&conn, "s3", None, Some("Без cwd"), Some("x1"), "{broken", 1_700_000_100_000, 0, 0, None);

        insert_entry(&conn, "c1", None, &user_entry("привет", 1_700_100_100_000, false));
        insert_entry(
            &conn,
            "c2",
            Some("c1"),
            &tool_entry(
                "ngModule:lmstudio:sample-file-system:editFileTool",
                "edit_file_tool",
                serde_json::json!({"path": "/proj/ignored.txt", "edits": []}),
                1_700_100_200_000,
            ),
        );
        insert_entry(&conn, "c3", Some("c2"), &text_entry("Сделано", 1_700_100_300_000));
        insert_entry(&conn, "sc1", None, &text_entry("Одобрено", 1_700_100_400_000));

        for (id, kind, path, ts) in [
            ("k1", "created", "/proj/a.txt", 1_700_100_210_000_i64),
            ("k2", "modified", "/proj/a.txt", 1_700_100_220_000),
            ("k3", "deleted", "/proj/old.txt", 1_700_100_230_000),
            ("k4", "created", "/proj/foreign.txt", 1_700_100_240_000),
        ] {
            let sid = if id == "k4" { "other-session" } else { "s2" };
            conn.execute(
                "INSERT INTO global_checkpoint_log VALUES (?1, ?2, ?3, ?4, 'session', 0, NULL, ?5)",
                rusqlite::params![id, kind, path, ts, sid],
            )
            .unwrap();
        }
        drop(conn);

        let ctx = ctx_for(&home);
        let ad = LmStudioAdapter;
        let default = ad.list_sessions(&ctx, &ListOptions::default()).unwrap();
        let ids: Vec<&str> = default.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, vec!["s2", "s3"]);
        assert_eq!(default[0].title.as_deref(), Some("Имя")); // session_name wins over suggested
        assert_eq!(default[1].cwd, None);

        let all = ad.list_sessions(&ctx, &ListOptions { include_archived: true }).unwrap();
        let all_ids: Vec<&str> = all.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(all_ids, vec!["s2", "sub1", "s3"]);
        let sub = all.iter().find(|s| s.session_id == "sub1").unwrap();
        assert_eq!(sub.parent_session_id.as_deref(), Some("s2"));
        assert_eq!(sub.title.as_deref(), Some("Shell Approval Reviewer"));

        let trace = ad.read_session(&ctx, &default[0]).unwrap();
        // Checkpoint journal is authoritative: tool path fallback is not duplicated.
        let ops: Vec<(String, FileOpKind)> =
            trace.file_ops.iter().map(|o| (o.path.to_string_lossy().to_string(), o.op)).collect();
        assert_eq!(
            ops,
            vec![
                ("/proj/a.txt".into(), FileOpKind::Create),
                ("/proj/a.txt".into(), FileOpKind::Edit),
                ("/proj/old.txt".into(), FileOpKind::Delete),
            ]
        );
        assert!(trace.file_ops.iter().all(|o| o.tool == "lm-studio.checkpoint"));
        assert_eq!(trace.final_text, "Сделано");
        assert_eq!(trace.tool_call_count, 1);
        assert_eq!(trace.window.start_ms, 1_700_100_100_000);
        assert_eq!(trace.window.end_ms, 1_700_100_300_000);

        // Sub-session reads from the same DB and keeps its parent link.
        let sub_trace = ad.read_session(&ctx, sub).unwrap();
        assert_eq!(sub_trace.final_text, "Одобрено");
        assert_eq!(sub_trace.summary.parent_session_id.as_deref(), Some("s2"));

        std::env::remove_var("LMSTUDIO_HOME");
    }

    #[test]
    fn missing_install_detects_false_and_errors() {
        let _guard = env_lock().lock().unwrap();
        std::env::remove_var("LMSTUDIO_HOME");
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let ctx = ctx_for(&home);
        let ad = LmStudioAdapter;
        let det = ad.detect(&ctx);
        assert!(!det.installed);
        assert!(det.data_roots.is_empty());
        assert!(!det.notes.is_empty());
        assert!(ad.list_sessions(&ctx, &ListOptions::default()).is_err());
    }

    #[test]
    fn cache_fallback_home_is_supported() {
        let _guard = env_lock().lock().unwrap();
        std::env::remove_var("LMSTUDIO_HOME");
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let cache = home.join(".cache/lm-studio/apps/bionic/projects");
        std::fs::create_dir_all(&cache).unwrap();
        let ctx = ctx_for(&home);
        let ad = LmStudioAdapter;
        let det = ad.detect(&ctx);
        assert!(det.installed);
        assert_eq!(det.data_roots, vec![home.join(".cache/lm-studio/apps/bionic")]);
    }
}
