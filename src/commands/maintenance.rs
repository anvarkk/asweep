//! `history`, `restore`, `purge`, `doctor` (§5.1, §8.4–§8.6).

use std::path::Path;

use crate::adapters::registry;
use crate::core::time::{now_ms, parse_rfc3339_to_ms};
use crate::core::{git, journal, purge as purge_mod};
use crate::error::{AsweepError, Result};
use crate::model::transaction::ItemStatus;

use super::{ok_envelope, print_json, Context};

fn txn_status(m: &crate::model::transaction::TxnManifest) -> &'static str {
    if m.purged_at.is_some() {
        return "purged";
    }
    if m.restored_at.is_some() {
        return "restored";
    }
    let failed = m.items.iter().any(|i| i.status == ItemStatus::Failed) || !m.skipped.is_empty();
    if failed {
        return "partial";
    }
    if m.finished_at.is_none() {
        return "running";
    }
    "ok"
}

pub fn history(ctx: &Context, limit: usize, json: bool) -> Result<i32> {
    ctx.emit_warnings();
    // Reconcile interrupted transactions first (§8.6).
    journal::reconcile(&ctx.paths.data_dir, &ctx.paths.journal_dir())?;
    let mut txns = journal::list_txns(&ctx.paths.journal_dir())?;
    txns.truncate(limit);

    if json {
        let rows: Vec<serde_json::Value> = txns
            .iter()
            .map(|m| {
                serde_json::json!({
                    "txnId": m.txn_id,
                    "createdAt": m.created_at,
                    "harnessId": m.harness_id,
                    "sessionIds": m.session_ids,
                    "items": m.items.len(),
                    "bytes": m.stats.bytes,
                    "processesKilled": m.stats.processes_killed,
                    "status": txn_status(m),
                })
            })
            .collect();
        print_json(&ok_envelope("history", serde_json::json!({ "transactions": rows }), &ctx.warnings));
        return Ok(0);
    }

    if txns.is_empty() {
        println!("Транзакций нет.");
        return Ok(0);
    }
    println!("{:<28} {:<24} {:<16} {:>7} {:>10} STATUS", "TXN", "CREATED (UTC)", "HARNESS", "ITEMS", "BYTES");
    for m in &txns {
        println!(
            "{:<28} {:<24} {:<16} {:>7} {:>10} {}",
            m.txn_id,
            m.created_at,
            m.harness_id,
            m.items.len(),
            m.stats.bytes,
            txn_status(m)
        );
    }
    Ok(0)
}

pub fn restore(ctx: &Context, txn_arg: &str, only: Option<&Path>, json: bool) -> Result<i32> {
    ctx.emit_warnings();
    let txn_id = journal::resolve_txn_id(&ctx.paths.journal_dir(), txn_arg)?;
    let outcome = crate::core::restore::restore(&ctx.paths.data_dir, &ctx.paths.journal_dir(), &txn_id, only)?;

    if json {
        let data = serde_json::json!({
            "txnId": txn_id,
            "restored": outcome.restored.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
            "skipped": outcome.skipped.iter().map(|(p, r)| serde_json::json!({ "path": p.to_string_lossy(), "reason": r })).collect::<Vec<_>>(),
            "conflicts": outcome.conflicts.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>(),
        });
        print_json(&ok_envelope("restore", data, &ctx.warnings));
    } else {
        println!("Восстановлено: {}.", outcome.restored.len());
        for (p, reason) in &outcome.skipped {
            println!("  пропущено: {} ({reason})", p.display());
        }
        for p in &outcome.conflicts {
            println!("  конфликт: {}", p.display());
        }
    }
    Ok(if outcome.is_partial() { 3 } else { 0 })
}

/// Parse a duration like `30d`, `48h`, `15m`, `90s` (§5.1 `--older-than`).
fn parse_duration(spec: &str) -> Result<i64> {
    let spec = spec.trim();
    let idx = spec
        .find(|c: char| c.is_alphabetic())
        .ok_or_else(|| AsweepError::other(format!("не разобрать длительность `{spec}` (примеры: 30d, 48h, 15m)")))?;
    let (num, unit) = spec.split_at(idx);
    let n: i64 = num
        .parse()
        .map_err(|_| AsweepError::other(format!("не разобрать длительность `{spec}` (примеры: 30d, 48h, 15m)")))?;
    let millis = match unit {
        "s" => n * 1_000,
        "m" => n * 60_000,
        "h" => n * 3_600_000,
        "d" => n * 86_400_000,
        other => {
            return Err(AsweepError::other(format!("неизвестная единица `{other}` в `{spec}` (ожидается s|m|h|d)")))
        }
    };
    Ok(millis)
}

pub fn purge(ctx: &Context, older_than: Option<&str>, txn: Option<&str>, yes: bool, json: bool) -> Result<i32> {
    ctx.emit_warnings();
    let cutoff_ms = match older_than {
        Some(spec) => now_ms() - parse_duration(spec)?,
        None => now_ms() - (ctx.config.quarantine.auto_purge_after_days as i64) * 86_400_000,
    };
    let outcome = purge_mod::purge(&ctx.paths.data_dir, &ctx.paths.journal_dir(), txn, cutoff_ms, yes)?;

    if json {
        let data = serde_json::json!({
            "purgedTxnIds": outcome.purged_txn_ids,
            "freedBytes": outcome.freed_bytes,
            "dryRun": outcome.dry_run,
        });
        print_json(&ok_envelope("purge", data, &ctx.warnings));
        return Ok(0);
    }
    if outcome.purged_txn_ids.is_empty() {
        println!("Нечего удалять.");
        return Ok(0);
    }
    if outcome.dry_run {
        println!(
            "Dry-run (без --yes): было бы удалено {} транзакц.: {}",
            outcome.purged_txn_ids.len(),
            outcome.purged_txn_ids.join(", ")
        );
    } else {
        println!("Удалено {} транзакц., освобождено {} Б.", outcome.purged_txn_ids.len(), outcome.freed_bytes);
    }
    Ok(0)
}

/// One doctor check result (§8.1); shared by the CLI and the desktop GUI.
#[derive(Debug, Clone)]
pub struct DoctorCheck {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// Doctor report: plain checks plus raw adapter statuses for the JSON envelope (§8.1).
#[derive(Debug)]
pub struct DoctorReport {
    pub checks: Vec<DoctorCheck>,
    pub adapters: Vec<crate::adapters::AdapterStatus>,
}

/// Run every doctor check without printing anything — reusable by GUI frontends.
pub fn run_doctor(ctx: &Context) -> DoctorReport {
    let mut checks: Vec<DoctorCheck> = Vec::new();
    let mut push = |name: &str, ok: bool, detail: String| {
        checks.push(DoctorCheck { name: name.to_string(), ok, detail });
    };

    // Version / OS.
    push("version", true, format!("asweep {} / {}", super::VERSION, std::env::consts::OS));

    // Directories + write permission probe (§8.1).
    for (name, dir) in [
        ("dataDir", ctx.paths.data_dir.clone()),
        ("configDir", ctx.paths.config_dir.clone()),
        ("quarantineDir", ctx.paths.quarantine_dir()),
        ("journalDir", ctx.paths.journal_dir()),
    ] {
        let writable = std::fs::create_dir_all(&dir).is_ok();
        let detail = if writable {
            dir.to_string_lossy().into_owned()
        } else {
            format!("не создаётся/нет прав: {}", dir.display())
        };
        push(name, writable, detail);
    }

    // Adapters (§9).
    let statuses = registry::all_statuses(&ctx.adapter_ctx, ctx.config.adapters.timeout_ms);
    for s in &statuses {
        push(
            &format!("adapter:{}", s.id),
            s.installed && s.error.is_none(),
            if s.installed {
                format!(
                    "установлен; {}",
                    s.data_roots.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join(", ")
                )
            } else {
                s.notes.join("; ")
            },
        );
    }

    // git availability (kept after adapters so ordering matches the CLI output).
    let git_ok = git::git_available();
    push(
        "git",
        git_ok,
        if git_ok {
            "git доступен".into()
        } else {
            "git не найден в PATH — baseline без git-состояния".into()
        },
    );

    // Quarantine state (§8).
    let mut txns = 0usize;
    let mut bytes = 0u64;
    if let Ok(entries) = std::fs::read_dir(ctx.paths.quarantine_dir()) {
        for e in entries.flatten() {
            if e.path().is_dir() {
                txns += 1;
                let (b, _) = crate::core::fsx::tree_stats(&e.path(), usize::MAX);
                bytes += b;
            }
        }
    }
    push("quarantine", true, format!("{txns} транзакц., {bytes} Б"));

    // Journal sanity: every manifest must parse with a valid timestamp.
    let (count, bad) = match journal::list_txns(&ctx.paths.journal_dir()) {
        Ok(list) => (list.len(), list.iter().filter(|m| parse_rfc3339_to_ms(&m.created_at).is_none()).count()),
        Err(_) => (0, 1),
    };
    push("journal", bad == 0, format!("{count} записей, битых: {bad}"));

    DoctorReport { checks, adapters: statuses }
}

pub fn doctor(ctx: &Context, json: bool) -> Result<i32> {
    ctx.emit_warnings();
    let report = run_doctor(ctx);

    if json {
        let data = serde_json::json!({
            "checks": report.checks.iter().map(|c| serde_json::json!({
                "name": c.name, "ok": c.ok, "detail": c.detail,
            })).collect::<Vec<_>>(),
            "adapters": report.adapters,
        });
        print_json(&ok_envelope("doctor", data, &ctx.warnings));
        return Ok(0);
    }

    for c in &report.checks {
        println!("[{}] {} — {}", if c.ok { "ok" } else { "!!" }, c.name, c.detail);
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::AdapterContext;
    use crate::config::Config;
    use crate::core::engine::EngineContext;
    use crate::paths::AppPaths;

    fn test_context(dir: &Path) -> Context {
        let paths = AppPaths { home_dir: dir.join("home"), data_dir: dir.join("data"), config_dir: dir.join("config") };
        paths.ensure().expect("ensure paths");
        let engine_ctx = EngineContext::from_paths(&paths, &[]);
        let adapter_ctx = AdapterContext::new(paths.home_dir.clone(), paths.data_dir.clone(), paths.config_dir.clone());
        Context { paths, config: Config::default(), warnings: Vec::new(), engine_ctx, adapter_ctx }
    }

    #[test]
    fn doctor_report_contains_core_checks_and_is_consistent() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let ctx = test_context(tmp.path());
        let report = run_doctor(&ctx);

        let names: Vec<&str> = report.checks.iter().map(|c| c.name.as_str()).collect();
        for expected in
            ["version", "dataDir", "configDir", "quarantineDir", "journalDir", "git", "quarantine", "journal"]
        {
            assert!(names.contains(&expected), "missing check {expected}: {names:?}");
        }
        // Fresh temp dirs are writable and the journal is empty.
        for c in report
            .checks
            .iter()
            .filter(|c| matches!(c.name.as_str(), "dataDir" | "journalDir" | "quarantine" | "journal"))
        {
            assert!(c.ok, "check {} failed: {}", c.name, c.detail);
        }
        assert!(report.checks.iter().any(|c| c.name == "journal" && c.detail.starts_with('0')));
    }
}
