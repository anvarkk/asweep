//! `list` and `adapters list` (§5.1/§5.2).

use crate::adapters::registry;
use crate::adapters::{HarnessAdapter, ListOptions};
use crate::core::time::rfc3339_utc;
use crate::error::{AsweepError, Result};
use crate::model::SessionSummary;

use super::{ok_envelope, print_json, Context};

/// Collect sessions for one installed adapter.
fn sessions_for(ctx: &Context, adapter: &dyn HarnessAdapter, all: bool) -> Result<Vec<SessionSummary>> {
    adapter
        .list_sessions(&ctx.adapter_ctx, &ListOptions { include_archived: all })
        .map_err(|e| AsweepError::Adapter { id: adapter.id().to_string(), message: e.to_string() })
}

pub fn list(ctx: &Context, harness: Option<&str>, all: bool, json: bool) -> Result<i32> {
    ctx.emit_warnings();
    let statuses = registry::all_statuses(&ctx.adapter_ctx, ctx.config.adapters.timeout_ms);

    let harness = harness.map(|h| registry::canonical_id(h).unwrap_or(h));
    let wanted: Vec<String> = match harness {
        Some(id) => vec![id.to_string()],
        None => statuses.iter().filter(|s| s.installed).map(|s| s.id.clone()).collect(),
    };
    if let Some(id) = harness {
        if !statuses.iter().any(|s| s.id == id && s.installed) {
            return Err(AsweepError::HarnessNotFound(format!(
                "{id} (доступны: {})",
                statuses.iter().filter(|s| s.installed).map(|s| s.id.as_str()).collect::<Vec<_>>().join(", ")
            )));
        }
    }

    let mut sessions: Vec<SessionSummary> = Vec::new();
    for id in &wanted {
        if let Some(adapter) = registry::resolve(&ctx.adapter_ctx, id, ctx.config.adapters.timeout_ms) {
            sessions.extend(sessions_for(ctx, adapter.as_ref(), all)?);
        }
    }
    sessions.sort_by_key(|s| std::cmp::Reverse((s.updated_at_ms, s.session_id.clone())));

    if json {
        let data = serde_json::json!({ "sessions": sessions });
        print_json(&ok_envelope("list", data, &ctx.warnings));
        return Ok(0);
    }

    if sessions.is_empty() {
        println!("Сессий не найдено.");
        return Ok(0);
    }
    println!("{:<16} {:<24} {:<24} TITLE / CWD", "HARNESS", "SESSION", "UPDATED (UTC)");
    for s in &sessions {
        let title = s.title.as_deref().unwrap_or("");
        let cwd = s.cwd.as_ref().map(|p| p.to_string_lossy()).unwrap_or_default();
        println!(
            "{:<16} {:<24} {:<24} {}",
            s.harness_id,
            s.session_id,
            rfc3339_utc(s.updated_at_ms),
            format!("{title} {cwd}").trim()
        );
    }
    Ok(0)
}

pub fn adapters_list(ctx: &Context, json: bool) -> Result<i32> {
    ctx.emit_warnings();
    let statuses = registry::all_statuses(&ctx.adapter_ctx, ctx.config.adapters.timeout_ms);
    if json {
        let data = serde_json::json!({ "adapters": statuses });
        print_json(&ok_envelope("adapters", data, &ctx.warnings));
        return Ok(0);
    }
    println!("{:<18} {:<24} {:<9} {:<9} NOTES", "ID", "DISPLAY", "INSTALLED", "SOURCE");
    for s in &statuses {
        let source = match s.source {
            crate::adapters::AdapterSourceKind::Builtin => "builtin",
            crate::adapters::AdapterSourceKind::External => "external",
        };
        println!(
            "{:<18} {:<24} {:<9} {:<9} {}",
            s.id,
            s.display_name,
            if s.installed { "yes" } else { "no" },
            source,
            s.notes.join("; ")
        );
    }
    Ok(0)
}
