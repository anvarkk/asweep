//! CLI integration tests (§5, §14.1): the compiled `asweep` binary driven with `assert_cmd`,
//! every invocation isolated via `ASWEEP_HOME`; harness storages are pointed at synthetic
//! fixtures through environment variables (OpenCode DB built in-test with rusqlite).

use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::prelude::*;
use rusqlite::Connection;

fn asweep() -> Command {
    let mut cmd = Command::cargo_bin("asweep").unwrap();
    cmd.env_remove("ASWEEP_DATA_DIR").env_remove("ASWEEP_CONFIG_DIR");
    cmd
}

/// Isolated ASWEEP_HOME + a fake project directory.
struct Env {
    tmp: tempfile::TempDir,
    home: PathBuf,
    proj: PathBuf,
}

impl Env {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("asweep-home");
        let proj = tmp.path().join("proj");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        Self { tmp, home, proj }
    }

    fn cmd(&self) -> Command {
        let mut cmd = asweep();
        cmd.env("ASWEEP_HOME", &self.home);
        cmd
    }
}

fn json_out(assert: &assert_cmd::assert::Assert) -> serde_json::Value {
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("not JSON ({e}): {stdout}"))
}

fn mtime_ms(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path).unwrap().modified().unwrap()
}

/// Synthetic OpenCode V2 database with one session whose cwd is `proj` and one write op on
/// `<proj>/debug.log`; the final text deliberately does not mention it (→ obvious garbage).
fn opencode_fixture(db: &Path, proj: &Path) {
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let conn = Connection::open(db).unwrap();
    conn.execute_batch(
        "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT, title TEXT, time_created INTEGER, time_updated INTEGER);
         CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, role TEXT);
         CREATE TABLE session_part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, ordinal INTEGER, type TEXT, data TEXT);",
    )
    .unwrap();
    let dir = proj.to_string_lossy().replace('\\', "/");
    conn.execute(
        "INSERT INTO session_v2 VALUES ('ses_cli_1', NULL, ?1, 'CLI task', 1700000000000, 1700000900000)",
        [dir.clone()],
    )
    .unwrap();
    conn.execute("INSERT INTO session_message VALUES ('m1','ses_cli_1','assistant')", []).unwrap();
    let tool_write = format!(
        r#"{{"type":"tool","name":"write","state":{{"status":"completed","input":{{"path":"{}/debug.log"}}}},"time":{{"created":1700000200000,"completed":1700000201000}}}}"#,
        dir
    );
    let text = r#"{"type":"text","text":"Done."}"#;
    conn.execute("INSERT INTO session_part VALUES ('p1','m1','ses_cli_1',1,'tool',?1)", [tool_write]).unwrap();
    conn.execute("INSERT INTO session_part VALUES ('p2','m1','ses_cli_1',2,'text',?1)", [text]).unwrap();
}

#[test]
fn help_version_and_usage_errors() {
    let env = Env::new();
    env.cmd().arg("--help").assert().success().stdout(predicate::str::contains("asweep"));
    env.cmd().arg("--version").assert().success().stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
    // Unknown flag → clap usage error, exit 2.
    env.cmd().args(["scan", "--bogus-flag"]).assert().code(2);
}

#[test]
fn doctor_json_reports_checks() {
    let env = Env::new();
    let assert = env.cmd().args(["doctor", "--json"]).assert().success();
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    assert_eq!(v["command"], "doctor");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert!(v["data"]["checks"].as_array().is_some_and(|c| !c.is_empty()));
    for check in v["data"]["checks"].as_array().unwrap() {
        assert!(check["name"].is_string());
        assert!(check["ok"].is_boolean());
    }
    assert!(v["data"]["adapters"].as_array().is_some());
}

#[test]
fn adapters_list_contains_all_builtin_ids() {
    let env = Env::new();
    let assert = env.cmd().args(["adapters", "list", "--json"]).assert().success();
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    let ids: Vec<&str> = v["data"]["adapters"].as_array().unwrap().iter().filter_map(|a| a["id"].as_str()).collect();
    for expected in ["opencode", "claude-code", "codex", "deepseek-harness", "kimi", "antigravity", "lm-studio"] {
        assert!(ids.contains(&expected), "missing adapter {expected} in {ids:?}");
    }
}

#[test]
fn opencode_list_scan_and_clean_are_readonly_safe() {
    let env = Env::new();
    let db = env.tmp.path().join("opencode").join("opencode.db");
    opencode_fixture(&db, &env.proj);
    std::fs::write(env.proj.join("debug.log"), "junk\n").unwrap();

    // list: one session from the fixture.
    let assert = env.cmd().args(["list", "--harness", "opencode", "--json"]).env("OPENCODE_DB", &db).assert().success();
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    let sessions = v["data"]["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["session_id"], "ses_cli_1");

    // scan: read-only — the DB size and mtime must not change.
    let before_size = std::fs::metadata(&db).unwrap().len();
    let before_mtime = mtime_ms(&db);
    let assert = env
        .cmd()
        .args(["scan", "--harness", "opencode", "--session", "last", "--cwd"])
        .arg(&env.proj)
        .arg("--json")
        .env("OPENCODE_DB", &db)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    assert_eq!(v["data"]["mode"], "post_hoc");
    // Single-session JSON keeps session_id and also carries the additive session_ids list.
    assert_eq!(v["data"]["session_id"], "ses_cli_1");
    assert_eq!(v["data"]["session_ids"], serde_json::json!(["ses_cli_1"]));
    let file_candidates: Vec<&serde_json::Value> =
        v["data"]["candidates"].as_array().unwrap().iter().filter_map(|c| c.get("File")).collect();
    let cands: Vec<&&serde_json::Value> = file_candidates
        .iter()
        .filter(|c| c["display_path"].as_str().is_some_and(|p| p.ends_with("debug.log")))
        .collect();
    assert_eq!(cands.len(), 1, "expected debug.log candidate in {v}");
    assert_eq!(cands[0]["confidence"], "obvious");
    assert_eq!(std::fs::metadata(&db).unwrap().len(), before_size);
    assert_eq!(mtime_ms(&db), before_mtime);

    // clean without --yes is a dry-run: nothing moves.
    let assert = env
        .cmd()
        .args(["clean", "--harness", "opencode", "--session", "last", "--cwd"])
        .arg(&env.proj)
        .arg("--json")
        .env("OPENCODE_DB", &db)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["data"]["mode"], "dry-run");
    assert_eq!(v["data"]["txnId"], serde_json::Value::Null);
    assert!(env.proj.join("debug.log").exists());

    // clean --yes applies the obvious candidate.
    let assert = env
        .cmd()
        .args(["clean", "--harness", "opencode", "--session", "last", "--cwd"])
        .arg(&env.proj)
        .arg("--json")
        .arg("--yes")
        .env("OPENCODE_DB", &db)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["data"]["mode"], "applied");
    assert!(!env.proj.join("debug.log").exists());
    let txn_id = v["data"]["txnId"].as_str().unwrap().to_string();

    // history shows the transaction; restore brings the file back.
    let assert = env.cmd().args(["history", "--json"]).assert().success();
    let v = json_out(&assert);
    let txns = v["data"]["transactions"].as_array().unwrap();
    assert!(txns.iter().any(|t| t["txnId"] == txn_id));

    env.cmd().args(["restore", &txn_id, "--json"]).assert().success();
    assert_eq!(std::fs::read_to_string(env.proj.join("debug.log")).unwrap(), "junk\n");

    // purge: dry-run without --yes, real removal with --yes.
    let assert = env.cmd().args(["purge", "--txn", &txn_id, "--json"]).assert().success();
    let v = json_out(&assert);
    assert_eq!(v["data"]["dryRun"], true);
    assert!(env.home.join("data/quarantine").join(&txn_id).exists());

    let assert = env.cmd().args(["purge", "--txn", &txn_id, "--yes", "--json"]).assert().success();
    let v = json_out(&assert);
    assert_eq!(v["data"]["dryRun"], false);
    assert!(!env.home.join("data/quarantine").join(&txn_id).exists());

    // Unknown harness selector → usage error exit 2 with an error envelope.
    let assert = env.cmd().args(["list", "--harness", "nope", "--json"]).assert().code(2);
    let v = json_out(&assert);
    assert_eq!(v["ok"], false);

    // scan without --harness → runtime error exit 1.
    env.cmd().args(["scan", "--json"]).env("OPENCODE_DB", &db).assert().code(1);
}

/// Append a second OpenCode session to an OpenCode fixture DB; it writes `<dir>/<file>` and
/// finishes with `final_text`.
fn opencode_add_session(db: &Path, session_id: &str, dir: &Path, file: &str, final_text: &str, updated_ms: i64) {
    let conn = Connection::open(db).unwrap();
    let dir = dir.to_string_lossy().replace('\\', "/");
    let title = format!("task {session_id}");
    conn.execute(
        "INSERT INTO session_v2 VALUES (?1, NULL, ?2, ?3, ?4, ?5)",
        rusqlite::params![session_id, &dir, &title, updated_ms - 900_000, updated_ms],
    )
    .unwrap();
    let message_id = format!("m_{session_id}");
    conn.execute(
        "INSERT INTO session_message VALUES (?1, ?2, 'assistant')",
        rusqlite::params![&message_id, session_id],
    )
    .unwrap();
    let tool_write = format!(
        r#"{{"type":"tool","name":"write","state":{{"status":"completed","input":{{"path":"{}/{}"}}}},"time":{{"created":{},"completed":{}}}}}"#,
        dir,
        file,
        updated_ms - 800_000,
        updated_ms - 799_000
    );
    conn.execute(
        "INSERT INTO session_part VALUES (?1, ?2, ?3, 1, 'tool', ?4)",
        rusqlite::params![format!("p_{session_id}"), &message_id, session_id, &tool_write],
    )
    .unwrap();
    let text = serde_json::json!({ "type": "text", "text": final_text }).to_string();
    conn.execute(
        "INSERT INTO session_part VALUES (?1, ?2, ?3, 2, 'text', ?4)",
        rusqlite::params![format!("t_{session_id}"), &message_id, session_id, &text],
    )
    .unwrap();
}

#[test]
fn multi_session_scan_and_clean_apply_together() {
    let env = Env::new();
    let db = env.tmp.path().join("opencode").join("opencode.db");
    opencode_fixture(&db, &env.proj);
    let proj2 = env.tmp.path().join("proj2");
    std::fs::create_dir_all(&proj2).unwrap();
    opencode_add_session(&db, "ses_cli_2", &proj2, "debug2.log", "Done.", 1_700_000_990_000);
    std::fs::write(env.proj.join("debug.log"), "junk1\n").unwrap();
    std::fs::write(proj2.join("debug2.log"), "junk2\n").unwrap();

    // Comma-separated selectors scan both sessions and merge their candidates.
    let assert = env
        .cmd()
        .args(["scan", "--harness", "opencode", "--session", "ses_cli_1,ses_cli_2", "--json"])
        .env("OPENCODE_DB", &db)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    assert_eq!(v["data"]["session_id"], serde_json::Value::Null);
    let ids: Vec<&str> = v["data"]["session_ids"].as_array().unwrap().iter().filter_map(|x| x.as_str()).collect();
    assert_eq!(ids, vec!["ses_cli_1", "ses_cli_2"]);
    let display: Vec<String> = v["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c.get("File"))
        .filter_map(|f| f["display_path"].as_str().map(str::to_string))
        .collect();
    assert!(display.iter().any(|p| p.ends_with("debug.log")), "{display:?}");
    assert!(display.iter().any(|p| p.ends_with("debug2.log")), "{display:?}");

    // Repeated --session flags also work and clean applies both sessions in one transaction.
    let assert = env
        .cmd()
        .args(["clean", "--harness", "opencode", "--session", "ses_cli_1", "--session", "ses_cli_2", "--yes", "--json"])
        .env("OPENCODE_DB", &db)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["data"]["mode"], "applied");
    assert!(!env.proj.join("debug.log").exists());
    assert!(!proj2.join("debug2.log").exists());
    let txn_id = v["data"]["txnId"].as_str().unwrap();
    let manifest: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(env.home.join("data/journal").join(format!("{txn_id}.json"))).unwrap(),
    )
    .unwrap();
    let manifest_ids: Vec<&str> =
        manifest["session_ids"].as_array().unwrap().iter().filter_map(|x| x.as_str()).collect();
    assert_eq!(manifest_ids, vec!["ses_cli_1", "ses_cli_2"]);
}

#[test]
fn multi_session_duplicate_and_last_selectors_collapse_to_one_session() {
    let env = Env::new();
    let db = env.tmp.path().join("opencode").join("opencode.db");
    opencode_fixture(&db, &env.proj);
    std::fs::write(env.proj.join("debug.log"), "junk\n").unwrap();

    let assert = env
        .cmd()
        .args(["scan", "--harness", "opencode", "--session", "ses_cli_1,ses_cli_1,last", "--json"])
        .env("OPENCODE_DB", &db)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    assert_eq!(v["data"]["session_id"], "ses_cli_1");
    assert_eq!(v["data"]["session_ids"], serde_json::json!(["ses_cli_1"]));
    let files: Vec<&serde_json::Value> = v["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c.get("File"))
        .filter(|f| f["display_path"].as_str().is_some_and(|p| p.ends_with("debug.log")))
        .collect();
    assert_eq!(files.len(), 1, "{v}");
    assert_eq!(files[0]["confidence"], "obvious");
}

#[test]
fn multi_session_shared_file_is_merged_and_unknown_selector_is_usage_error() {
    let env = Env::new();
    let db = env.tmp.path().join("opencode").join("opencode.db");
    opencode_fixture(&db, &env.proj);
    // The second session writes the same file and mentions it in its final answer.
    opencode_add_session(&db, "ses_cli_2", &env.proj, "debug.log", "I updated debug.log for you.", 1_700_000_990_000);
    std::fs::write(env.proj.join("debug.log"), "junk\n").unwrap();

    let assert = env
        .cmd()
        .args(["scan", "--harness", "opencode", "--session", "ses_cli_1,ses_cli_2", "--json"])
        .env("OPENCODE_DB", &db)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    assert_eq!(v["data"]["session_id"], serde_json::Value::Null);
    assert_eq!(v["data"]["session_ids"], serde_json::json!(["ses_cli_1", "ses_cli_2"]));
    let files: Vec<&serde_json::Value> = v["data"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c.get("File"))
        .filter(|f| f["display_path"].as_str().is_some_and(|p| p.ends_with("debug.log")))
        .collect();
    assert_eq!(files.len(), 1, "shared file must be deduped: {v}");
    assert_eq!(files[0]["confidence"], "obvious");
    assert_eq!(files[0]["evidence"]["mentioned_in_final"], true, "evidence must be unioned: {v}");

    // An unknown selector anywhere in the list rejects the whole command before scanning (exit 2).
    let assert = env
        .cmd()
        .args(["scan", "--harness", "opencode", "--session", "ses_cli_1,nope", "--json"])
        .env("OPENCODE_DB", &db)
        .assert()
        .code(2);
    let v = json_out(&assert);
    assert_eq!(v["ok"], false);
    assert_eq!(v["error"]["code"], "SESSION_NOT_FOUND");
    assert!(env.proj.join("debug.log").exists());
}

/// Fake agent: writes `debug.log`, spawns a long-lived background process, waits >1 s so the
/// descendant poller observes it, then exits with code 7.
#[cfg(windows)]
fn write_fake_agent(proj: &Path) {
    let script = "@echo off\r\n> debug.log echo junk from agent\r\nstart \"\" /b cmd /c \"ping -n 60 127.0.0.1 >nul\"\r\nping -n 3 127.0.0.1 >nul\r\nexit /b 7\r\n";
    std::fs::write(proj.join("agent.cmd"), script).unwrap();
}

#[cfg(windows)]
#[test]
fn run_wrapper_passthrough_cleanup_and_descendants() {
    let env = Env::new();
    write_fake_agent(&env.proj);

    let assert = env
        .cmd()
        .args(["run", "--harness", "none", "--auto", "--json", "--", "agent.cmd"])
        .current_dir(&env.proj)
        .assert()
        // The agent's exit code passes through (§5.5).
        .code(7);
    let v = json_out(&assert);
    assert_eq!(v["ok"], true);
    assert_eq!(v["command"], "run");
    assert_eq!(v["data"]["exitCode"], 7);
    assert_eq!(v["data"]["sessionId"], serde_json::Value::Null);

    // The scratch file created by the agent was quarantined.
    assert!(!env.proj.join("debug.log").exists());
    let txn_id = v["data"]["txnId"].as_str().unwrap().to_string();
    let items_dir = env.home.join("data/quarantine").join(&txn_id).join("items");
    assert!(items_dir.is_dir(), "quarantine dir missing for {txn_id}");

    // run.json + baseline.json on disk with the agent's exit code.
    let runs = env.home.join("data/runs");
    let run_dirs: Vec<PathBuf> = std::fs::read_dir(&runs).unwrap().flatten().map(|e| e.path()).collect();
    assert_eq!(run_dirs.len(), 1);
    let run_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(run_dirs[0].join("run.json")).unwrap()).unwrap();
    assert_eq!(run_json["status"], "completed");
    assert_eq!(run_json["exit_code"], 7);
    assert!(run_dirs[0].join("baseline.json").exists());
    assert!(run_dirs[0].join("after.json").exists());

    // The background descendant process tree was killed during apply. The cmd.exe shim and its
    // ping child are both descendants; whether the poller observed one or both depends on timing.
    let manifest: serde_json::Value = {
        let path = env.home.join("data/journal").join(format!("{txn_id}.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let killed = manifest["stats"]["processes_killed"].as_u64().unwrap_or(0);
    assert!(killed >= 1, "expected at least one background descendant killed: {manifest}");
    let procs = manifest["processes"].as_array().expect("processes array in journal");
    assert!(!procs.is_empty());
    assert!(procs.iter().any(|p| p["killed"] == true), "at least one descendant must be killed: {manifest}");
}

#[cfg(windows)]
#[test]
fn run_no_clean_and_baseline_only_when_nothing_new() {
    let env = Env::new();
    // Agent that changes nothing and exits 0.
    std::fs::write(env.proj.join("quiet.cmd"), "@echo off\r\nexit /b 0\r\n").unwrap();

    let assert = env
        .cmd()
        .args(["run", "--harness", "none", "--no-clean", "--json", "--", "quiet.cmd"])
        .current_dir(&env.proj)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["data"]["exitCode"], 0);
    assert_eq!(v["data"]["txnId"], serde_json::Value::Null);
    // No session found (harness none) → baseline-only mode.
    assert_eq!(v["data"]["mode"], "baselineonly");

    // A run with cleanup enabled but nothing to clean: txn stays null, exit code preserved.
    let assert = env
        .cmd()
        .args(["run", "--harness", "none", "--auto", "--json", "--", "quiet.cmd"])
        .current_dir(&env.proj)
        .assert()
        .success();
    let v = json_out(&assert);
    assert_eq!(v["data"]["exitCode"], 0);
    assert_eq!(v["data"]["txnId"], serde_json::Value::Null);

    // Unknown explicit harness → exit 2 (usage), agent never started.
    env.cmd()
        .args(["run", "--harness", "nope", "--auto", "--json", "--", "quiet.cmd"])
        .current_dir(&env.proj)
        .assert()
        .code(2);

    // Agent that cannot be launched → exit 1.
    env.cmd().args(["run", "--harness", "none", "--json", "--", "Z:\\no-such-dir\\agent.exe"]).assert().code(1);
}

#[test]
fn agentsweep_binary_shares_the_same_cli() {
    let env = Env::new();
    Command::cargo_bin("agentsweep")
        .unwrap()
        .env("ASWEEP_HOME", &env.home)
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn json_output_has_no_ansi_escapes() {
    let env = Env::new();
    let out = env.cmd().args(["doctor", "--json"]).assert().success();
    let stdout = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
    assert!(!stdout.contains('\u{1b}'), "JSON output must not contain ANSI escapes");
    // Sanity: the envelope parses.
    serde_json::from_str::<serde_json::Value>(&stdout).unwrap();
}

#[test]
fn unknown_session_selector_exits_2() {
    let env = Env::new();
    let db = env.tmp.path().join("opencode").join("opencode.db");
    opencode_fixture(&db, &env.proj);
    env.cmd()
        .args(["scan", "--harness", "opencode", "--session", "zzz", "--json"])
        .env("OPENCODE_DB", &db)
        .assert()
        .code(2);
}

#[test]
fn purge_rejects_bad_duration() {
    let env = Env::new();
    env.cmd().args(["purge", "--older-than", "30parsecs", "--json"]).assert().failure();
}
