use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::time::Duration;

use sysinfo::{ProcessesToUpdate, System};

use crate::core::rules::DenyContext;
use crate::core::FS_TIME_SLACK_MS;
use crate::model::{CommandHint, TimeWindow};

/// One process row from a single `sysinfo` snapshot (§7.8).
#[derive(Debug, Clone)]
pub struct ProcInfo {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub name: String,
    pub cmdline: String,
    pub cwd: Option<PathBuf>,
    pub start_time_ms: i64,
}

/// System process names that are always protected (§7.8).
fn is_system_name(name: &str) -> bool {
    let n = name.to_lowercase();
    #[cfg(windows)]
    const NAMES: &[&str] = &[
        "system",
        "idle",
        "csrss",
        "wininit",
        "services",
        "lsass",
        "smss",
        "winlogon",
        "fontdrvhost",
        "dwm",
        "explorer",
    ];
    #[cfg(not(windows))]
    const NAMES: &[&str] = &["init", "systemd", "launchd", "kernel_task"];
    NAMES.contains(&n.as_str())
}

/// Take exactly one process-table snapshot (§12: no per-poll shells).
pub fn snapshot() -> Vec<ProcInfo> {
    let mut sys = System::new_all();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    sys.processes()
        .iter()
        .map(|(pid, p)| ProcInfo {
            pid: pid.as_u32(),
            ppid: p.parent().map(|x| x.as_u32()),
            name: p.name().to_string_lossy().to_string(),
            cmdline: p.cmd().iter().map(|s| s.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "),
            cwd: p.cwd().map(|c| c.to_path_buf()),
            start_time_ms: (p.start_time() as i64) * 1000,
        })
        .collect()
}

/// Protected pid set: own process and its ancestors, `pid <= 4`, system names (§7.8).
pub fn protected_pids(procs: &[ProcInfo]) -> std::collections::HashSet<u32> {
    let mut protected: std::collections::HashSet<u32> = std::collections::HashSet::new();
    let by_pid: std::collections::HashMap<u32, &ProcInfo> = procs.iter().map(|p| (p.pid, p)).collect();
    let mut cur = sysinfo::get_current_pid().ok().map(|p| p.as_u32());
    // Walk the ancestor chain (bounded to avoid cycles).
    for _ in 0..64 {
        let Some(pid) = cur else { break };
        if !protected.insert(pid) {
            break;
        }
        cur = by_pid.get(&pid).and_then(|p| p.ppid);
    }
    for p in procs {
        if p.pid <= 4 || is_system_name(&p.name) {
            protected.insert(p.pid);
        }
    }
    protected
}

/// Processes eligible as post-hoc candidates: not protected, started after the window start (§7.8).
fn eligible<'a>(
    procs: &'a [ProcInfo],
    protected: &std::collections::HashSet<u32>,
    window_start_ms: i64,
) -> Vec<&'a ProcInfo> {
    procs
        .iter()
        .filter(|p| !protected.contains(&p.pid))
        .filter(|p| p.start_time_ms >= window_start_ms.saturating_sub(FS_TIME_SLACK_MS))
        .collect()
}

fn command_looks_background(cmd: &CommandHint) -> bool {
    if cmd.background {
        return true;
    }
    let c = cmd.command.trim();
    c.ends_with('&') || c.starts_with("start ") || c.contains("Start-Process") || c.contains("nohup")
}

/// Extract absolute path tokens from a command string.
fn absolute_path_tokens(command: &str) -> Vec<String> {
    command
        .split(|c: char| c.is_whitespace() || "'\"".contains(c))
        .filter(|t| {
            let t = t.trim_matches(|c: char| ",;)".contains(c));
            if t.len() < 3 {
                return false;
            }
            t.starts_with('/')
                || (t.as_bytes().get(1) == Some(&b':') && t.as_bytes()[0].is_ascii_alphabetic())
                || t.starts_with("./")
        })
        .map(|t| crate::core::fsx::norm_str(t.trim_matches(|c: char| ",;)".contains(c))))
        .collect()
}

/// Post-hoc process matching (§7.8): background commands from the trace matched against live
/// processes. Any match is `review` (never killed without explicit selection).
pub fn post_hoc_process_candidates(
    procs: &[ProcInfo],
    protected: &std::collections::HashSet<u32>,
    window: Option<&TimeWindow>,
    commands: &[CommandHint],
    workspace_root: Option<&Path>,
) -> Vec<crate::model::ProcessCandidate> {
    let window_start = window.map(|w| w.start_ms).unwrap_or(0);
    let eligible = eligible(procs, protected, window_start);
    let mut out = Vec::new();
    for cmd in commands.iter().filter(|c| command_looks_background(c)) {
        let not_before = (cmd.time_ms - FS_TIME_SLACK_MS).max(window_start.saturating_sub(FS_TIME_SLACK_MS));
        let abs_tokens = absolute_path_tokens(&cmd.command);
        let ws_norm = workspace_root.map(crate::core::fsx::norm_path);
        for p in &eligible {
            if p.start_time_ms < not_before {
                continue;
            }
            let cmdline_norm = crate::core::fsx::norm_str(&p.cmdline);
            let strong = abs_tokens.iter().any(|t| cmdline_norm.contains(t))
                || ws_norm.as_ref().map(|w| cmdline_norm.contains(w)).unwrap_or(false);
            // Weak match: only the executable name coincides (node/python/…).
            let weak = !strong && {
                let cmd_exe = cmd.command.split_whitespace().next().map(|s| s.to_lowercase());
                p.name.to_lowercase().trim_end_matches(".exe")
                    == cmd_exe.as_deref().map(|e| e.trim_end_matches(".exe")).unwrap_or("")
                    && !cmd_exe.unwrap_or_default().is_empty()
            };
            if strong || weak {
                let mut reasons = vec![format!("command-ref:{}", truncate(&cmd.command, 120))];
                if weak {
                    reasons.push("weak-match:exe-only".to_string());
                }
                out.push(crate::model::ProcessCandidate {
                    id: crate::core::ids::process_id(p.pid, p.start_time_ms),
                    kind: crate::model::CandidateKind::Process,
                    confidence: crate::model::Confidence::Review,
                    selected_by_default: false,
                    pid: p.pid,
                    start_time_ms: p.start_time_ms,
                    name: p.name.clone(),
                    cmdline: p.cmdline.clone(),
                    cwd: p.cwd.clone(),
                    reasons,
                });
            }
        }
    }
    // Dedup by id.
    let mut seen = std::collections::HashSet::new();
    out.retain(|c| seen.insert(c.id.clone()));
    out
}

/// Wrapper-mode candidates: descendants of the wrapped agent still alive after its exit (§7.8).
pub fn wrapper_descendant_candidates(
    procs: &[ProcInfo],
    protected: &std::collections::HashSet<u32>,
    descendants: &[(u32, i64)],
) -> Vec<crate::model::ProcessCandidate> {
    let mut out = Vec::new();
    for p in procs {
        if protected.contains(&p.pid) {
            continue;
        }
        if descendants.iter().any(|(pid, st)| *pid == p.pid && (*st - p.start_time_ms).abs() < 2_000) {
            out.push(crate::model::ProcessCandidate {
                id: crate::core::ids::process_id(p.pid, p.start_time_ms),
                kind: crate::model::CandidateKind::Process,
                confidence: crate::model::Confidence::Obvious,
                selected_by_default: true,
                pid: p.pid,
                start_time_ms: p.start_time_ms,
                name: p.name.clone(),
                cmdline: p.cmdline.clone(),
                cwd: p.cwd.clone(),
                reasons: vec!["wrapper-descendant".to_string()],
            });
        }
    }
    out
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n {
        s.to_string()
    } else {
        format!("{}…", &s[..n])
    }
}

/// Re-check a process start time right before killing (§7.8). Returns the current start time.
pub fn verify_start_time(pid: u32) -> Option<i64> {
    let mut sys = System::new_all();
    sys.refresh_processes(ProcessesToUpdate::All, true);
    sys.process(sysinfo::Pid::from_u32(pid)).map(|p| (p.start_time() as i64) * 1000)
}

/// Kill a selected process candidate. POSIX: SIGTERM → grace → SIGKILL (via `kill(1)` to avoid a
/// libc dependency). Windows: `taskkill /PID <pid> /T /F`. Returns Err(reason) on failure.
pub fn kill_process(pid: u32, expected_start_ms: i64) -> Result<(), String> {
    if let Some(st) = verify_start_time(pid) {
        if (st - expected_start_ms).abs() > 5_000 {
            return Err(format!("pid-reused:start={}≠{}", st, expected_start_ms));
        }
    } else {
        return Err("process-gone".to_string());
    }

    #[cfg(windows)]
    {
        let out = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .output()
            .map_err(|e| format!("taskkill-spawn:{}", e))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!("taskkill-failed:{}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    }
    #[cfg(not(windows))]
    {
        let term = std::process::Command::new("kill").args(["-TERM", &pid.to_string()]).output();
        match term {
            Ok(o) if o.status.success() => {}
            _ => return Err("sigterm-failed".to_string()),
        }
        std::thread::sleep(Duration::from_millis(crate::core::PROCESS_GRACE_MS));
        if verify_start_time(pid).is_some() {
            let kill = std::process::Command::new("kill")
                .args(["-KILL", &pid.to_string()])
                .output()
                .map_err(|e| e.to_string())?;
            if !kill.status.success() {
                return Err("sigkill-failed".to_string());
            }
        }
        Ok(())
    }
}

/// `true` when the deny context marks this process cwd as a harness storage (never kill those).
pub fn in_deny_cwd(p: &ProcInfo, ctx: &DenyContext) -> bool {
    match &p.cwd {
        Some(cwd) => crate::core::rules::deny_reason(cwd, ctx).is_some(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_path_tokens_extraction() {
        let toks = absolute_path_tokens(r#"node C:\proj\server.js --flag "/c/tmp/x""#);
        assert!(toks.iter().any(|t| t.eq_ignore_ascii_case("c:/proj/server.js")));
        assert!(toks.iter().any(|t| t.contains("/c/tmp/x")));
    }

    #[test]
    fn background_detection() {
        let mk = |command: &str, bg: bool| CommandHint {
            time_ms: 0,
            command: command.into(),
            cwd: None,
            background: bg,
            tool: "shell".into(),
        };
        assert!(command_looks_background(&mk("node server.js &", false)));
        assert!(command_looks_background(&mk("nohup node x.js", false)));
        assert!(command_looks_background(&mk("Start-Process node", false)));
        assert!(!command_looks_background(&mk("npm run build", false)));
        assert!(command_looks_background(&mk("npm run dev", true)));
    }

    #[test]
    fn snapshot_has_current_process() {
        let procs = snapshot();
        assert!(procs.iter().any(|p| p.pid == std::process::id()));
        assert!(protected_pids(&procs).contains(&std::process::id()));
    }
}
