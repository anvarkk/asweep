//! `run` (§5.2/§7.8): baseline → agent → session match → scan → clean, returning the agent's exit code.

use std::path::Path;

use crossterm::tty::IsTty;

use crate::adapters::registry;
use crate::core::baseline::{Baseline, BaselineGit};
use crate::core::engine::{self, ScanRequest};
use crate::core::git;
use crate::core::ids::{new_run_id, new_scan_id};
use crate::core::journal::write_json_atomic;
use crate::core::quarantine::{self, ApplyPlan};
use crate::core::session_match;
use crate::core::time::{now_ms, rfc3339_utc};
use crate::core::walk::WalkLimits;
use crate::core::wrapper;
use crate::error::{AsweepError, Result};
use crate::model::{Candidate, Confidence, ScanMode, SessionTrace};

use super::{ok_envelope, print_json, Context};

/// Resolve `--harness auto|none|<id>` (§5.2): `auto` guesses from the executable basename.
fn resolve_harness(harness: Option<&str>, cmd: &[String]) -> Option<String> {
    let spec = harness.unwrap_or("auto");
    match spec {
        "none" => None,
        "auto" => {
            let exe = Path::new(&cmd[0]).file_name().map(|s| s.to_string_lossy().to_lowercase())?;
            registry::guess_harness_from_exe(&exe).map(str::to_string)
        }
        other => Some(registry::canonical_id(other).unwrap_or(other).to_string()),
    }
}

fn git_state_for(cwd: &Path) -> Option<BaselineGit> {
    if !git::is_repo(cwd) {
        return None;
    }
    let s = git::status(cwd)?;
    let strings = |v: Vec<std::path::PathBuf>| v.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
    Some(BaselineGit {
        head: s.head,
        tracked_modified: strings(s.tracked_modified),
        tracked_deleted: strings(s.tracked_deleted),
        untracked: strings(s.untracked),
    })
}

fn capture(cwd: &Path, ctx: &Context) -> Baseline {
    let limits = WalkLimits {
        max_entries: ctx.config.scan.max_walk_entries,
        deadline_ms: now_ms() + ctx.config.scan.max_walk_ms,
    };
    Baseline::capture(cwd, limits, git_state_for(cwd))
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    ctx: &Context,
    harness: Option<&str>,
    cwd_arg: Option<&Path>,
    auto: bool,
    review: bool,
    no_clean: bool,
    json: bool,
    cmd: &[String],
) -> Result<i32> {
    ctx.emit_warnings();
    if cmd.is_empty() {
        return Err(AsweepError::other("укажите команду агента после `--` (например: asweep run -- opencode)"));
    }

    let cwd = match cwd_arg {
        Some(p) => p.to_path_buf(),
        None => std::env::current_dir()?,
    };
    if !cwd.is_dir() {
        return Err(AsweepError::other(format!("каталог не существует: {}", cwd.display())));
    }

    let harness_id = resolve_harness(harness, cmd);
    let adapter = match &harness_id {
        Some(id) => registry::resolve(&ctx.adapter_ctx, id, ctx.config.adapters.timeout_ms),
        None => None,
    };
    if let (Some(id), true) = (&harness_id, adapter.is_none()) {
        // An explicitly requested harness must exist; `auto` degrades to baseline-only.
        if harness.map(|h| h != "auto").unwrap_or(false) {
            return Err(AsweepError::HarnessNotFound(id.clone()));
        }
    }

    let run_id = new_run_id();
    let run_dir = ctx.paths.runs_dir().join(&run_id);
    std::fs::create_dir_all(&run_dir)?;
    let started_ms = now_ms();
    let mut run_json = serde_json::json!({
        "run_id": run_id,
        "harness_id": harness_id,
        "command": cmd,
        "cwd": cwd.to_string_lossy(),
        "started_at": rfc3339_utc(started_ms),
        "ended_at": serde_json::Value::Null,
        "exit_code": serde_json::Value::Null,
        "session_id": serde_json::Value::Null,
        "scan_id": serde_json::Value::Null,
        "txn_id": serde_json::Value::Null,
        "status": "running",
    });
    let run_json_path = run_dir.join("run.json");
    write_json_atomic(&run_json_path, &run_json)?;

    // Baseline before the agent (§7.8).
    let baseline_before = capture(&cwd, ctx);
    baseline_before.save(&run_dir.join("baseline.json"))?;

    if !json && !auto {
        eprintln!("asweep run {}: запуск `{}` в {} …", run_id, cmd.join(" "), cwd.display());
    } else if json {
        eprintln!("asweep run {}: запуск `{}` …", run_id, cmd.join(" "));
    }

    let mut agent_cmd = wrapper::build_agent_command(cmd, &cwd).map_err(|e| {
        run_json["status"] = serde_json::json!("failed");
        run_json["error"] = serde_json::Value::String(e.to_string());
        let _ = write_json_atomic(&run_json_path, &run_json);
        AsweepError::Io(e)
    })?;
    let mut child = match agent_cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            run_json["status"] = serde_json::json!("failed");
            run_json["error"] = serde_json::Value::String(e.to_string());
            let _ = write_json_atomic(&run_json_path, &run_json);
            return Err(AsweepError::Io(e));
        }
    };
    let (exit_code, descendants) = match wrapper::wait_with_descendants(&mut child) {
        Ok(v) => v,
        Err(e) => {
            run_json["status"] = serde_json::json!("failed");
            run_json["error"] = serde_json::Value::String(e.to_string());
            let _ = write_json_atomic(&run_json_path, &run_json);
            return Err(AsweepError::Io(e));
        }
    };

    // Baseline after the agent.
    let baseline_after = capture(&cwd, ctx);
    baseline_after.save(&run_dir.join("after.json"))?;

    // Session matching + scan (§7.1/§7.8).
    let mut session_id: Option<String> = None;
    let mut trace: Option<SessionTrace> = None;
    let mut mode = ScanMode::BaselineOnly;
    if let Some(adapter) = &adapter {
        match session_match::find_session(adapter.as_ref(), &ctx.adapter_ctx, started_ms, Some(&cwd)) {
            Ok(Some(session)) => {
                session_id = Some(session.session_id.clone());
                match adapter.read_session(&ctx.adapter_ctx, &session) {
                    Ok(t) => {
                        trace = Some(t);
                        mode = ScanMode::Wrapper;
                    }
                    Err(e) => eprintln!("warning: сессию {} прочитать не удалось: {}", session.session_id, e),
                }
            }
            Ok(None) => eprintln!("warning: сессия харнесса {} после прогона не найдена — baseline-only", adapter.id()),
            Err(e) => eprintln!("warning: поиск сессии не удался: {e}"),
        }
    }

    let scan_id = new_scan_id();
    let req = ScanRequest {
        harness_id: harness_id.clone().unwrap_or_else(|| "none".to_string()),
        session_id: session_id.clone(),
        trace: trace.as_ref(),
        workspace_root: Some(cwd.clone()),
        categories: super::scancmd::default_categories(ctx),
        mode,
        baseline_before: Some(&baseline_before),
        baseline_after: Some(&baseline_after),
        descendants,
        scan_id: scan_id.clone(),
    };

    let report = match engine::run_scan(&ctx.engine_ctx, &req, &ctx.config) {
        Ok(r) => r,
        Err(e) => {
            // Clean errors must not mask the agent's exit code (§5.5).
            eprintln!("warning: скан не выполнен: {e}");
            run_json["status"] = serde_json::json!("completed");
            run_json["ended_at"] = serde_json::Value::String(rfc3339_utc(now_ms()));
            run_json["exit_code"] = serde_json::json!(exit_code);
            run_json["cleanup_error"] = serde_json::Value::String(e.to_string());
            let _ = write_json_atomic(&run_json_path, &run_json);
            if json {
                print_json(&ok_envelope("run", run_json.clone(), &ctx.warnings));
            }
            return Ok(exit_code);
        }
    };
    engine::persist_scan(&ctx.paths.data_dir, &report)?;

    // Clean phase (§7.8): TUI preview interactively, --auto applies obvious (+review with --review).
    let interactive = !json && !auto && std::io::stdout().is_tty();
    let mut txn_id: Option<String> = None;
    let mut clean_error: Option<String> = None;

    if !no_clean {
        let selected: Vec<Candidate> = if interactive {
            // `None` = user declined at the confirmation prompt → apply nothing.
            crate::tui::confirm_apply(&report, ctx.config.ui.ascii).unwrap_or_default()
        } else {
            report
                .candidates
                .iter()
                .filter(|c| c.selected_by_default() || (auto && review && c.confidence() == Confidence::Review))
                .cloned()
                .collect()
        };

        if !selected.is_empty() {
            match quarantine::apply(
                &ctx.paths.data_dir,
                &ctx.paths.journal_dir(),
                ApplyPlan {
                    harness_id: harness_id.clone().unwrap_or_else(|| "none".to_string()),
                    session_ids: session_id.clone().into_iter().collect(),
                    categories: req.categories.iter().map(|c| c.as_str().to_string()).collect(),
                    scan_id: scan_id.clone(),
                    selected,
                },
            ) {
                Ok(manifest) => {
                    txn_id = Some(manifest.txn_id.clone());
                    run_json["txn_id"] = serde_json::Value::String(manifest.txn_id.clone());
                    if quarantine::is_partial(&manifest) {
                        let note = format!("частичное применение: пропущено {}", manifest.skipped.len());
                        eprintln!("warning: {note}");
                        clean_error = Some(note);
                    }
                }
                Err(e) => {
                    eprintln!("warning: чистка не выполнена: {e}");
                    clean_error = Some(e.to_string());
                }
            }
        } else if !interactive {
            eprintln!("asweep: кандидатов к применению нет.");
        }
    }

    run_json["status"] = serde_json::json!("completed");
    run_json["ended_at"] = serde_json::Value::String(rfc3339_utc(now_ms()));
    run_json["exit_code"] = serde_json::json!(exit_code);
    if let Some(v) = &session_id {
        run_json["session_id"] = serde_json::Value::String(v.clone());
    }
    run_json["scan_id"] = serde_json::Value::String(scan_id.clone());
    if let Some(e) = &clean_error {
        run_json["cleanup_error"] = serde_json::Value::String(e.clone());
    }
    let _ = write_json_atomic(&run_json_path, &run_json);

    if json {
        let report_value = serde_json::to_value(&report).map_err(AsweepError::Json)?;
        let data = serde_json::json!({
            "runId": run_id,
            "harnessId": harness_id,
            "exitCode": exit_code,
            "sessionId": session_id,
            "scanId": scan_id,
            "txnId": txn_id,
            "mode": format!("{:?}", mode).to_lowercase(),
            "report": report_value,
            "summary": {
                "obvious": report.stats.obvious,
                "review": report.stats.review,
                "processes": report.stats.processes,
                "bytes": report.stats.bytes,
            },
        });
        print_json(&ok_envelope("run", data, &ctx.warnings));
    } else {
        println!(
            "asweep run {}: агент exited {}, скан {} (obvious {}, review {}), txn: {}.",
            run_id,
            exit_code,
            scan_id,
            report.stats.obvious,
            report.stats.review,
            txn_id.as_deref().unwrap_or("—")
        );
    }

    Ok(exit_code)
}
