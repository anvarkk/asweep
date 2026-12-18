//! Command dispatch and shared runtime context (§5).

use crate::adapters::AdapterContext;
use crate::cli::{Cli, Command};
use crate::config::{self, Config};
use crate::core::engine::EngineContext;
use crate::error::{AsweepError, Result};
use crate::paths::AppPaths;

mod listcmd;
mod maintenance;
mod runcmd;
mod scancmd;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Shared runtime context for every command (§5.4 envelope + §10 config).
pub struct Context {
    pub paths: AppPaths,
    pub config: Config,
    pub warnings: Vec<String>,
    pub engine_ctx: EngineContext,
    pub adapter_ctx: AdapterContext,
}

impl Context {
    pub fn build() -> Result<Self> {
        let paths = AppPaths::resolve()?;
        paths.ensure()?;
        let loaded = config::load(&paths.config_dir)?;
        let engine_ctx = EngineContext::from_paths(&paths, &loaded.config.rules.extra_temp_dirs);
        let adapter_ctx = AdapterContext::new(paths.home_dir.clone(), paths.data_dir.clone(), paths.config_dir.clone());
        Ok(Self { paths, config: loaded.config, warnings: loaded.warnings, engine_ctx, adapter_ctx })
    }

    /// Print config warnings to stderr (human mode; JSON embeds them in the envelope).
    pub fn emit_warnings(&self) {
        for w in &self.warnings {
            eprintln!("warning: {w}");
        }
    }
}

/// Success envelope (§5.4).
pub fn ok_envelope(command: &str, data: serde_json::Value, warnings: &[String]) -> serde_json::Value {
    serde_json::json!({
        "ok": true,
        "command": command,
        "version": VERSION,
        "data": data,
        "warnings": warnings,
    })
}

/// Failure envelope (§5.4).
pub fn err_envelope(command: &str, err: &AsweepError) -> serde_json::Value {
    serde_json::json!({
        "ok": false,
        "command": command,
        "version": VERSION,
        "error": { "code": err.code(), "message": err.to_string() },
        "warnings": [],
    })
}

pub fn print_json(value: &serde_json::Value) {
    println!("{}", serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string()));
}

/// Exit code for an error (§5.3/§5.5): unknown selector given via a flag is a usage error (2);
/// everything else keeps the runtime mapping from [`AsweepError::exit_code`].
pub fn exit_for(err: &AsweepError) -> i32 {
    match err {
        AsweepError::HarnessNotFound(_) | AsweepError::SessionNotFound(_) => 2,
        other => other.exit_code(),
    }
}

/// Command name for the envelope.
fn command_name(command: &Option<Command>) -> &'static str {
    match command {
        None => "tui",
        Some(Command::Tui { .. }) => "tui",
        Some(Command::List { .. }) => "list",
        Some(Command::Adapters { .. }) => "adapters",
        Some(Command::Scan { .. }) => "scan",
        Some(Command::Clean { .. }) => "clean",
        Some(Command::Run { .. }) => "run",
        Some(Command::Restore { .. }) => "restore",
        Some(Command::History { .. }) => "history",
        Some(Command::Purge { .. }) => "purge",
        Some(Command::Doctor { .. }) => "doctor",
    }
}

/// Whether the selected subcommand carries `--json` (used only on the error path).
fn wants_json(command: &Option<Command>) -> bool {
    match command {
        Some(Command::List { json, .. })
        | Some(Command::Adapters { command: crate::cli::AdaptersCommand::List { json } })
        | Some(Command::Scan { json, .. })
        | Some(Command::Clean { json, .. })
        | Some(Command::Run { json, .. })
        | Some(Command::Restore { json, .. })
        | Some(Command::History { json, .. })
        | Some(Command::Purge { json, .. })
        | Some(Command::Doctor { json }) => *json,
        _ => false,
    }
}

fn execute(cli: &Cli) -> Result<i32> {
    let ctx = Context::build()?;
    match &cli.command {
        None => Ok(crate::tui::run(ctx.config.ui.ascii)),
        Some(Command::Tui { ascii }) => Ok(crate::tui::run(*ascii || ctx.config.ui.ascii)),
        Some(Command::List { harness, all, json }) => listcmd::list(&ctx, harness.as_deref(), *all, *json),
        Some(Command::Adapters { command: crate::cli::AdaptersCommand::List { json } }) => {
            listcmd::adapters_list(&ctx, *json)
        }
        Some(Command::Scan { harness, session, cwd, categories, include_review, json }) => scancmd::scan(
            &ctx,
            harness.as_deref(),
            session.as_deref(),
            cwd.as_deref(),
            categories.as_deref(),
            *include_review,
            *json,
        ),
        Some(Command::Clean { harness, session, cwd, categories, include_review, yes, json }) => scancmd::clean(
            &ctx,
            harness.as_deref(),
            session.as_deref(),
            cwd.as_deref(),
            categories.as_deref(),
            *include_review,
            *yes,
            *json,
        ),
        Some(Command::Run { harness, cwd, auto, review, no_clean, json, cmd }) => {
            runcmd::run(&ctx, harness.as_deref(), cwd.as_deref(), *auto, *review, *no_clean, *json, cmd)
        }
        Some(Command::Restore { txn_id, only, json }) => maintenance::restore(&ctx, txn_id, only.as_deref(), *json),
        Some(Command::History { limit, json }) => maintenance::history(&ctx, *limit, *json),
        Some(Command::Purge { older_than, txn, yes, json }) => {
            maintenance::purge(&ctx, older_than.as_deref(), txn.as_deref(), *yes, *json)
        }
        Some(Command::Doctor { json }) => maintenance::doctor(&ctx, *json),
    }
}

/// Library entry point: parse-free dispatch returning the process exit code.
pub fn dispatch(cli: Cli) -> i32 {
    match execute(&cli) {
        Ok(code) => code,
        Err(err) => {
            let name = command_name(&cli.command);
            if wants_json(&cli.command) {
                print_json(&err_envelope(name, &err));
            } else {
                eprintln!("error: {err}");
            }
            exit_for(&err)
        }
    }
}
