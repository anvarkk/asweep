//! Adapter registry (§9.1/§9.3): built-in adapters plus external sidecar discovery from
//! `<configDir>/adapters/asweep-adapter-*` and `PATH`.

use std::path::{Path, PathBuf};

use super::sidecar::{describe as describe_sidecar, SidecarAdapter};
use super::{AdapterContext, AdapterSourceKind, AdapterStatus, HarnessAdapter};

/// All built-in adapters (§9.2), in display order.
pub fn builtin_adapters() -> Vec<Box<dyn HarnessAdapter>> {
    vec![
        Box::new(super::opencode::OpencodeAdapter),
        Box::new(super::claude_code::ClaudeCodeAdapter),
        Box::new(super::codex::CodexAdapter),
        Box::new(super::deepseek_harness::DeepSeekHarnessAdapter),
        Box::new(super::kimi::KimiAdapter),
        Box::new(super::antigravity::AntigravityAdapter),
        Box::new(super::lm_studio::LmStudioAdapter),
    ]
}

/// Candidate executable names for external adapters on this platform.
fn is_adapter_executable(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !name.starts_with("asweep-adapter-") {
        return false;
    }
    #[cfg(windows)]
    {
        matches!(path.extension().and_then(|e| e.to_str()), Some("exe") | Some("cmd") | Some("bat")) && path.is_file()
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        path.is_file() && (std::fs::metadata(path).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false))
    }
}

/// Discover external adapter executables in `<configDir>/adapters` and on `PATH` (§9.3).
pub fn discover_external_paths(config_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let adapters_dir = config_dir.join("adapters");
    if let Ok(rd) = std::fs::read_dir(&adapters_dir) {
        for e in rd.flatten() {
            if is_adapter_executable(&e.path()) {
                out.push(e.path());
            }
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if let Ok(rd) = std::fs::read_dir(&dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if is_adapter_executable(&p) && !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Compute the status of every adapter (built-in + external) for `adapters list`/doctor (§9.1).
pub fn all_statuses(ctx: &AdapterContext, timeout_ms: u64) -> Vec<AdapterStatus> {
    let mut out = Vec::new();
    let mut seen_ids: std::collections::HashSet<String> = Default::default();

    for ad in builtin_adapters() {
        let id = ad.id().to_string();
        seen_ids.insert(id.clone());
        let detection = ad.detect(ctx);
        let mut status = AdapterStatus {
            id,
            display_name: ad.display_name().to_string(),
            source: AdapterSourceKind::Builtin,
            installed: detection.installed,
            data_roots: detection.data_roots,
            session_count: None,
            notes: detection.notes,
            error: None,
        };
        if status.installed {
            match ad.list_sessions(ctx, &super::ListOptions { include_archived: false }) {
                Ok(sessions) => status.session_count = Some(sessions.len() as u32),
                Err(e) => status.error = Some(e.to_string()),
            }
        }
        out.push(status);
    }

    // External sidecars (§9.3): describe with a 5 s timeout; duplicate ids are ignored.
    for path in discover_external_paths(&ctx.config_dir) {
        let info = match describe_sidecar(&path) {
            Ok(i) => i,
            Err(e) => {
                out.push(AdapterStatus {
                    id: path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.display().to_string()),
                    display_name: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    source: AdapterSourceKind::External,
                    installed: false,
                    data_roots: vec![path],
                    session_count: None,
                    notes: Vec::new(),
                    error: Some(e.to_string()),
                });
                continue;
            }
        };
        let mut notes = Vec::new();
        if seen_ids.contains(&info.id) {
            notes.push("duplicate-id".to_string());
            out.push(AdapterStatus {
                id: info.id.clone(),
                display_name: info.display_name.clone().unwrap_or_default(),
                source: AdapterSourceKind::External,
                installed: true,
                data_roots: vec![path],
                session_count: None,
                notes,
                error: None,
            });
            continue;
        }
        seen_ids.insert(info.id.clone());
        let adapter = SidecarAdapter::new(path.clone(), info.clone(), timeout_ms);
        let mut status = AdapterStatus {
            id: info.id.clone(),
            display_name: info.display_name.unwrap_or_else(|| info.id.clone()),
            source: AdapterSourceKind::External,
            installed: true,
            data_roots: vec![path],
            session_count: None,
            notes,
            error: None,
        };
        match adapter.list_sessions(ctx, &super::ListOptions { include_archived: false }) {
            Ok(sessions) => status.session_count = Some(sessions.len() as u32),
            Err(e) => status.error = Some(e.to_string()),
        }
        out.push(status);
    }

    out
}

/// Resolve an adapter by id (built-in first, then externals). `None` when unknown (§5.2 exit 2).
/// Canonical built-in adapter id for user-facing aliases (`bionic` → `lm-studio`, `agy` →
/// `antigravity`, …). Unknown ids (e.g. external sidecars) are returned as-is by callers.
pub fn canonical_id(id: &str) -> Option<&'static str> {
    match id.trim().to_ascii_lowercase().as_str() {
        "opencode" => Some("opencode"),
        "claude" | "claude-code" => Some("claude-code"),
        "codex" => Some("codex"),
        "dsh" | "deepseek-harness" => Some("deepseek-harness"),
        "kimi" => Some("kimi"),
        "agy" | "antigravity" => Some("antigravity"),
        "bionic" | "lm-studio" | "lmstudio" | "lm studio" => Some("lm-studio"),
        _ => None,
    }
}

pub fn resolve(ctx: &AdapterContext, id: &str, timeout_ms: u64) -> Option<Box<dyn HarnessAdapter>> {
    let builtin_id = canonical_id(id).unwrap_or(id);
    for ad in builtin_adapters() {
        if ad.id() == builtin_id {
            return Some(ad);
        }
    }
    for path in discover_external_paths(&ctx.config_dir) {
        let info = describe_sidecar(&path).ok()?;
        if info.id == id {
            return Some(Box::new(SidecarAdapter::new(path, info, timeout_ms)));
        }
    }
    None
}

/// Guess the harness id from an executable basename (`asweep run --harness auto`, §5.2). Maps
/// common agent command names to built-in adapter ids; `None` → baseline-only mode.
pub fn guess_harness_from_exe(exe_name: &str) -> Option<&'static str> {
    let name = exe_name.to_lowercase();
    let stem = name.rsplit(['/', '\\']).next().unwrap_or(&name);
    let stem = stem.trim_end_matches(".exe");
    match stem {
        "opencode" => Some("opencode"),
        "claude" | "claude-code" => Some("claude-code"),
        "codex" => Some("codex"),
        "dsh" | "deepseek-harness" => Some("deepseek-harness"),
        "kimi" => Some("kimi"),
        "agy" | "antigravity" => Some("antigravity"),
        "bionic" | "lm-studio" | "lmstudio" | "lm studio" => Some("lm-studio"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_ids_are_stable() {
        let ids: Vec<&str> = builtin_adapters().iter().map(|a| a.id()).collect();
        assert_eq!(
            ids,
            vec!["opencode", "claude-code", "codex", "deepseek-harness", "kimi", "antigravity", "lm-studio"]
        );
    }

    #[test]
    fn canonical_id_maps_aliases() {
        assert_eq!(canonical_id("bionic"), Some("lm-studio"));
        assert_eq!(canonical_id("LM Studio"), Some("lm-studio"));
        assert_eq!(canonical_id("lm-studio"), Some("lm-studio"));
        assert_eq!(canonical_id("agy"), Some("antigravity"));
        assert_eq!(canonical_id("custom-sidecar"), None);
    }

    #[test]
    fn guess_harness_maps_common_names() {
        assert_eq!(guess_harness_from_exe("opencode"), Some("opencode"));
        assert_eq!(guess_harness_from_exe("C:\\tools\\claude.exe"), Some("claude-code"));
        assert_eq!(guess_harness_from_exe("codex.cmd"), None); // .cmd shim: not auto-mapped
        assert_eq!(guess_harness_from_exe("agy"), Some("antigravity"));
        assert_eq!(guess_harness_from_exe("bionic"), Some("lm-studio"));
        assert_eq!(guess_harness_from_exe("LM Studio.exe"), Some("lm-studio"));
        assert_eq!(guess_harness_from_exe("python"), None);
    }

    #[test]
    fn external_discovery_finds_files() {
        let tmp = tempfile::tempdir().unwrap();
        let adapters_dir = tmp.path().join("adapters");
        std::fs::create_dir_all(&adapters_dir).unwrap();
        let exe = adapters_dir.join(if cfg!(windows) { "asweep-adapter-demo.exe" } else { "asweep-adapter-demo" });
        std::fs::write(&exe, b"#!/bin/sh\n").unwrap();
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = std::fs::metadata(&exe).unwrap().permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&exe, perm).unwrap();
        }
        // Non-matching names are ignored.
        std::fs::write(adapters_dir.join(if cfg!(windows) { "other.exe" } else { "other" }), b"x").unwrap();

        let found = discover_external_paths(tmp.path());
        assert_eq!(found.len(), 1);
        assert!(found[0].to_string_lossy().contains("asweep-adapter-demo"));
    }
}
