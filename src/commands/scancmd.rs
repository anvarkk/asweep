//! `scan` and `clean` (§5.1): post-hoc session scans with optional application (§7.6, §8.2).

use std::path::{Path, PathBuf};

use crate::adapters::registry;
use crate::adapters::ListOptions;
use crate::cli::parse_categories;
use crate::core::engine::{self, ScanRequest};
use crate::core::{ids, quarantine};
use crate::error::{AsweepError, Result};
use crate::model::{Candidate, Category, Confidence, SessionSummary, SessionTrace};

use super::{ok_envelope, print_json, Context};

/// One resolved session with its best-effort trace and explicit `--cwd` override.
struct PreparedSession {
    session: SessionSummary,
    trace: Option<SessionTrace>,
    workspace_override: Option<PathBuf>,
}

/// Resolved inputs shared by `scan` and `clean`.
struct Prepared {
    adapter_id: String,
    sessions: Vec<PreparedSession>,
    warnings: Vec<String>,
}

/// Default enabled categories from config (§10). Shared with the `run` wrapper.
pub(super) fn default_categories(ctx: &Context) -> Vec<Category> {
    let mut out = Vec::new();
    if ctx.config.categories.project {
        out.push(Category::Project);
    }
    if ctx.config.categories.temp {
        out.push(Category::Temp);
    }
    if ctx.config.categories.home {
        out.push(Category::Home);
    }
    if ctx.config.categories.processes {
        out.push(Category::Processes);
    }
    out
}

fn latest_session<'a>(sessions: impl Iterator<Item = &'a SessionSummary>) -> Option<&'a SessionSummary> {
    sessions.max_by_key(|s| (s.updated_at_ms, s.session_id.clone()))
}

fn push_warning(warnings: &mut Vec<String>, warning: String) {
    if !warnings.iter().any(|w| w == &warning) {
        warnings.push(warning);
    }
}

/// Resolve one `--session` selector: exact id, unique prefix, or `last` (§5.2).
fn resolve_selector(
    sessions: &[SessionSummary],
    selector: &str,
    cwd: Option<&Path>,
    harness_id: &str,
    warnings: &mut Vec<String>,
) -> Result<SessionSummary> {
    if selector == "last" || selector.is_empty() {
        if let Some(root) = cwd {
            let in_dir: Vec<&SessionSummary> = sessions
                .iter()
                .filter(|s| s.cwd.as_ref().map(|c| crate::core::fsx::paths_equal(c, root)).unwrap_or(false))
                .collect();
            if let Some(s) = latest_session(in_dir.into_iter()) {
                return Ok(s.clone());
            }
            push_warning(
                warnings,
                format!("нет сессий харнесса для каталога {} — беру последнюю вообще", root.display()),
            );
        }
        return Ok(latest_session(sessions.iter()).expect("sessions non-empty").clone());
    }
    if let Some(s) = sessions.iter().find(|s| s.session_id == selector) {
        return Ok(s.clone());
    }
    let matches: Vec<&SessionSummary> = sessions.iter().filter(|s| s.matches_prefix(selector)).collect();
    match matches.len() {
        0 => Err(AsweepError::SessionNotFound(format!("{selector} (харнесс {harness_id})"))),
        1 => Ok(matches[0].clone()),
        n => {
            let ids: Vec<&str> = matches.iter().map(|s| s.session_id.as_str()).collect();
            Err(AsweepError::other(format!("префикс сессии `{selector}` неоднозначен ({n}): {}", ids.join(", "))))
        }
    }
}

/// Resolve `--harness` + one or more `--session` selectors (+ optional `--cwd`) into concrete
/// sessions (§5.2/§5.3). Selectors are comma-separated or repeated; duplicates are collapsed.
fn prepare(ctx: &Context, harness: Option<&str>, session_sel: &[String], cwd: Option<&Path>) -> Result<Prepared> {
    let harness_id = match harness {
        Some(id) => registry::canonical_id(id).unwrap_or(id).to_string(),
        None => {
            return Err(AsweepError::other("укажите --harness <id> (см. `asweep adapters list`)"));
        }
    };
    let adapter = registry::resolve(&ctx.adapter_ctx, &harness_id, ctx.config.adapters.timeout_ms)
        .ok_or_else(|| AsweepError::HarnessNotFound(harness_id.clone()))?;

    let sessions = adapter
        .list_sessions(&ctx.adapter_ctx, &ListOptions { include_archived: false })
        .map_err(|e| AsweepError::Adapter { id: harness_id.clone(), message: e.to_string() })?;
    if sessions.is_empty() {
        return Err(AsweepError::NoSessions(harness_id));
    }

    let selectors: Vec<String> = if session_sel.is_empty() {
        vec!["last".to_string()]
    } else {
        session_sel.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    };
    if selectors.is_empty() {
        return Err(AsweepError::other("пустой селектор --session"));
    }

    let mut warnings: Vec<String> = Vec::new();
    let mut chosen: Vec<SessionSummary> = Vec::new();
    for selector in &selectors {
        let session = resolve_selector(&sessions, selector, cwd, &harness_id, &mut warnings)?;
        if !chosen.iter().any(|s| s.session_id == session.session_id) {
            chosen.push(session);
        }
    }

    // Trace is best-effort: a broken session store must not block the scan (§9.3).
    let workspace_override = cwd.map(PathBuf::from);
    let mut entries = Vec::with_capacity(chosen.len());
    for session in chosen {
        let trace = match adapter.read_session(&ctx.adapter_ctx, &session) {
            Ok(t) => Some(t),
            Err(e) => {
                warnings.push(format!("сессия {} прочитана не полностью: {}", session.session_id, e));
                None
            }
        };
        entries.push(PreparedSession { session, trace, workspace_override: workspace_override.clone() });
    }

    Ok(Prepared { adapter_id: harness_id, sessions: entries, warnings })
}

/// Categories for a scan: explicit `--categories` wins, else config defaults (§10).
fn selected_categories(ctx: &Context, categories: Option<&[String]>) -> Result<Vec<Category>> {
    match categories {
        Some(values) => parse_categories(values).map_err(AsweepError::other),
        None => Ok(default_categories(ctx)),
    }
}

/// Run post-hoc scans for the prepared session(s) and persist the (merged) report (§7.2).
fn run_posthoc_scan(ctx: &Context, prepared: &Prepared, categories: Vec<Category>) -> Result<crate::model::ScanReport> {
    let scan_id = ids::new_scan_id();
    let mut reports = Vec::with_capacity(prepared.sessions.len());
    for ps in &prepared.sessions {
        let req = ScanRequest {
            harness_id: prepared.adapter_id.clone(),
            session_id: Some(ps.session.session_id.clone()),
            trace: ps.trace.as_ref(),
            workspace_root: ps.workspace_override.clone().or_else(|| ps.session.cwd.clone()),
            categories: categories.clone(),
            mode: crate::model::ScanMode::PostHoc,
            baseline_before: None,
            baseline_after: None,
            descendants: Vec::new(),
            scan_id: scan_id.clone(),
        };
        reports.push(engine::run_scan(&ctx.engine_ctx, &req, &ctx.config)?);
    }
    let session_ids: Vec<String> = prepared.sessions.iter().map(|s| s.session.session_id.clone()).collect();
    let report = if reports.len() == 1 {
        reports.pop().expect("one report")
    } else {
        engine::merge_reports(&prepared.adapter_id, &scan_id, session_ids, categories, reports)
    };
    engine::persist_scan(&ctx.paths.data_dir, &report)?;
    Ok(report)
}

fn candidate_brief(c: &Candidate) -> serde_json::Value {
    match c {
        Candidate::File(f) => serde_json::json!({
            "id": f.id, "kind": "file", "path": f.display_path, "sizeBytes": f.size_bytes,
            "confidence": format!("{:?}", f.confidence).to_lowercase(),
        }),
        Candidate::Process(p) => serde_json::json!({
            "id": p.id, "kind": "process", "pid": p.pid, "name": p.name,
            "confidence": format!("{:?}", p.confidence).to_lowercase(),
        }),
    }
}

fn human_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} МБ", b / MB)
    } else {
        format!("{bytes} Б")
    }
}

pub fn scan(
    ctx: &Context,
    harness: Option<&str>,
    session_sel: &[String],
    cwd: Option<&Path>,
    categories: Option<&[String]>,
    include_review: bool,
    json: bool,
) -> Result<i32> {
    ctx.emit_warnings();
    let prepared = prepare(ctx, harness, session_sel, cwd)?;
    let cats = selected_categories(ctx, categories)?;
    let report = run_posthoc_scan(ctx, &prepared, cats)?;

    if json {
        let data = serde_json::to_value(&report).map_err(AsweepError::Json)?;
        let mut warnings = ctx.warnings.clone();
        warnings.extend(prepared.warnings);
        print_json(&ok_envelope("scan", data, &warnings));
        return Ok(0);
    }

    for w in &prepared.warnings {
        eprintln!("warning: {w}");
    }
    let session_ids: Vec<&str> = prepared.sessions.iter().map(|s| s.session.session_id.as_str()).collect();
    if session_ids.len() == 1 {
        println!(
            "Скан {}: харнесс {}, сессия {}, режим post-hoc.",
            report.scan_id, prepared.adapter_id, session_ids[0]
        );
    } else {
        println!(
            "Скан {}: харнесс {}, сессии {} ({}), режим post-hoc.",
            report.scan_id,
            prepared.adapter_id,
            session_ids.join(", "),
            session_ids.len()
        );
    }
    if let Some(root) = &report.workspace_root {
        println!("Рабочая область: {}", root.display());
    }
    println!(
        "Кандидаты: obvious {} / review {} / процессы {}; объём {}.",
        report.stats.obvious,
        report.stats.review,
        report.stats.processes,
        human_bytes(report.stats.bytes)
    );
    let shown: Vec<&Candidate> = if include_review {
        report.candidates.iter().collect()
    } else {
        report.candidates_by_confidence(Confidence::Obvious)
    };
    for c in &shown {
        match c {
            Candidate::File(f) => println!("  [{}] {} {}", f.confidence.as_str(), f.category.as_str(), f.display_path),
            Candidate::Process(p) => {
                println!("  [{}] процесс {} (pid {}, {}) {}", p.confidence.as_str(), p.name, p.pid, p.id, p.cmdline)
            }
        }
    }
    if shown.is_empty() {
        println!("Ничего не найдено.");
    }
    Ok(0)
}

#[allow(clippy::too_many_arguments)]
pub fn clean(
    ctx: &Context,
    harness: Option<&str>,
    session_sel: &[String],
    cwd: Option<&Path>,
    categories: Option<&[String]>,
    include_review: bool,
    yes: bool,
    json: bool,
) -> Result<i32> {
    ctx.emit_warnings();
    let prepared = prepare(ctx, harness, session_sel, cwd)?;
    let cats = selected_categories(ctx, categories)?;

    // Dry-run without --yes (§5.1): scan and report what would be applied.
    if !yes {
        let report = run_posthoc_scan(ctx, &prepared, cats.clone())?;
        let selected: Vec<&Candidate> = report
            .candidates
            .iter()
            .filter(|c| c.selected_by_default() || (include_review && c.confidence() == Confidence::Review))
            .collect();
        if json {
            let data = serde_json::json!({
                "scanId": report.scan_id,
                "txnId": serde_json::Value::Null,
                "mode": "dry-run",
                "summary": {
                    "obvious": report.stats.obvious,
                    "review": report.stats.review,
                    "processes": report.stats.processes,
                    "bytes": report.stats.bytes,
                    "selected": selected.len(),
                },
                "candidates": selected.iter().map(|c| candidate_brief(c)).collect::<Vec<_>>(),
                "applied": [],
                "skipped": [],
            });
            let mut warnings = ctx.warnings.clone();
            warnings.extend(prepared.warnings);
            print_json(&ok_envelope("clean", data, &warnings));
            return Ok(0);
        }
        for w in &prepared.warnings {
            eprintln!("warning: {w}");
        }
        println!("Предпросмотр (dry-run, без --yes ничего не перемещается):");
        println!(
            "  скан {}, кандидатов к применению: {} ({})",
            report.scan_id,
            selected.len(),
            human_bytes(report.stats.bytes)
        );
        for c in &selected {
            match c {
                Candidate::File(f) => println!("  [{}] {}", f.confidence.as_str(), f.display_path),
                Candidate::Process(p) => println!("  [{}] процесс {} (pid {})", p.confidence.as_str(), p.name, p.pid),
            }
        }
        return Ok(0);
    }

    // Active-run guard (§13).
    if let Some(run_id) = quarantine::find_active_run(&ctx.paths.runs_dir()) {
        return Err(AsweepError::ActiveRun(format!("{run_id} — дождитесь завершения прогона")));
    }

    let report = run_posthoc_scan(ctx, &prepared, cats.clone())?;
    let selected: Vec<Candidate> = report
        .candidates
        .iter()
        .filter(|c| c.selected_by_default() || (include_review && c.confidence() == Confidence::Review))
        .cloned()
        .collect();

    if selected.is_empty() {
        if json {
            let data = serde_json::json!({
                "scanId": report.scan_id,
                "txnId": serde_json::Value::Null,
                "mode": "applied",
                "summary": { "files": 0, "dirs": 0, "bytes": 0, "processesKilled": 0 },
                "candidates": [],
                "applied": [],
                "skipped": [],
            });
            print_json(&ok_envelope("clean", data, &ctx.warnings));
            return Ok(0);
        }
        println!("Нечего применять — скан {} не дал кандидатов.", report.scan_id);
        return Ok(0);
    }

    let plan = quarantine::ApplyPlan {
        harness_id: prepared.adapter_id.clone(),
        session_ids: prepared.sessions.iter().map(|s| s.session.session_id.clone()).collect(),
        categories: cats.iter().map(|c| c.as_str().to_string()).collect(),
        scan_id: report.scan_id.clone(),
        selected,
    };
    let manifest = quarantine::apply(&ctx.paths.data_dir, &ctx.paths.journal_dir(), plan)?;

    let applied: Vec<String> = manifest
        .items
        .iter()
        .filter(|i| i.status == crate::model::transaction::ItemStatus::Quarantined)
        .map(|i| i.original_path.to_string_lossy().into_owned())
        .collect();
    let skipped: Vec<serde_json::Value> = manifest
        .skipped
        .iter()
        .map(|s| serde_json::json!({ "path": s.path.to_string_lossy(), "reason": s.reason }))
        .collect();

    if json {
        let data = serde_json::json!({
            "scanId": report.scan_id,
            "txnId": manifest.txn_id,
            "mode": "applied",
            "summary": {
                "files": manifest.stats.files,
                "dirs": manifest.stats.dirs,
                "bytes": manifest.stats.bytes,
                "processesKilled": manifest.stats.processes_killed,
            },
            "candidates": [],
            "applied": applied,
            "skipped": skipped,
        });
        let mut warnings = ctx.warnings.clone();
        warnings.extend(prepared.warnings);
        print_json(&ok_envelope("clean", data, &warnings));
    } else {
        for w in &prepared.warnings {
            eprintln!("warning: {w}");
        }
        println!(
            "Применено (txn {}): файлов {}, каталогов {}, процессов остановлено {}, {:.1} МБ.",
            manifest.txn_id,
            manifest.stats.files,
            manifest.stats.dirs,
            manifest.stats.processes_killed,
            manifest.stats.bytes as f64 / (1024.0 * 1024.0)
        );
        for s in &manifest.skipped {
            println!("  пропущено: {} ({})", s.path.to_string_lossy(), s.reason);
        }
        println!("Откат: asweep restore {}", manifest.txn_id);
    }

    Ok(if quarantine::is_partial(&manifest) { 3 } else { 0 })
}
