//! Agent wrapper (§S2): spawn the agent with inherited stdio, monitor descendants while it
//! runs, translate exit codes. The heavy orchestration lives in `commands::run`; this module
//! provides process-level primitives that are unit-testable without a full scan.

use std::io;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use crate::core::descendants::DescendantTracker;
use crate::core::DESCENDANT_POLL_MS;

/// Build a `Command` for the agent. On Windows `.cmd/.bat` shims must go through
/// `cmd.exe /d /s /c "<line>"` (§13/Phase 4); everything else is spawned directly.
pub fn build_agent_command(cmd: &[String], cwd: &Path) -> io::Result<Command> {
    if cmd.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "пустая команда"));
    }
    #[cfg(windows)]
    {
        let is_shim = {
            let name = &cmd[0];
            let lower = name.to_lowercase();
            lower.ends_with(".cmd")
                || lower.ends_with(".bat")
                || (!name.contains('.') && !name.contains('/') && !name.contains('\\') && shim_on_path(name))
        };
        if is_shim {
            let mut c = Command::new("cmd.exe");
            c.arg("/d").arg("/s").arg("/c").arg(build_cmd_line(cmd));
            c.current_dir(cwd);
            return Ok(c);
        }
    }
    let mut c = Command::new(&cmd[0]);
    if cmd.len() > 1 {
        c.args(&cmd[1..]);
    }
    c.current_dir(cwd);
    Ok(c)
}

#[cfg(windows)]
fn shim_on_path(name: &str) -> bool {
    let path = match std::env::var_os("PATH") {
        Some(p) => p,
        None => return false,
    };
    let exts = ["cmd", "bat", "exe"];
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            if dir.join(format!("{}.{}", name, ext)).is_file() {
                return true;
            }
        }
    }
    false
}

/// Quote arguments for `cmd.exe /c` (Windows rules: wrap spaces-containing args in quotes).
#[cfg(windows)]
fn build_cmd_line(cmd: &[String]) -> String {
    let mut line = String::new();
    for (i, part) in cmd.iter().enumerate() {
        if i > 0 {
            line.push(' ');
        }
        if part.contains(' ') || part.contains('\t') {
            line.push('"');
            line.push_str(part);
            line.push('"');
        } else {
            line.push_str(part);
        }
    }
    line
}

/// Exit code per §5.5: the agent's own code, or `128 + signal` on POSIX.
pub fn agent_exit_code(status: &ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = status.signal() {
            return 128 + sig;
        }
    }
    1
}

/// Wait for the child while polling its descendant tree once per second (§7.8/§12).
/// Returns `(exit_code, descendants)` — the accumulated `{pid, start_time_ms}` set.
pub fn wait_with_descendants(child: &mut Child) -> io::Result<(i32, Vec<(u32, i64)>)> {
    let mut tracker = DescendantTracker::new(child.id());
    let mut next_poll = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((agent_exit_code(&status), tracker.descendants()));
        }
        if Instant::now() >= next_poll {
            tracker.poll();
            next_poll = Instant::now() + Duration::from_millis(DESCENDANT_POLL_MS);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_passthrough() {
        let mut c = Command::new(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" });
        if cfg!(windows) {
            c.args(["/d", "/c", "exit 7"]);
        } else {
            c.arg("-c").arg("exit 7");
        }
        let mut child = c.spawn().unwrap();
        let (code, _desc) = wait_with_descendants(&mut child).unwrap();
        assert_eq!(code, 7);
    }

    #[test]
    fn exit_code_zero() {
        let mut c = Command::new(if cfg!(windows) { "cmd.exe" } else { "/bin/sh" });
        if cfg!(windows) {
            c.args(["/d", "/c", "exit 0"]);
        } else {
            c.arg("-c").arg("exit 0");
        }
        let mut child = c.spawn().unwrap();
        let (code, _) = wait_with_descendants(&mut child).unwrap();
        assert_eq!(code, 0);
    }

    #[cfg(windows)]
    #[test]
    fn cmd_line_quoting() {
        let cmd: Vec<String> = ["prog".into(), "arg with space".into(), "plain".into()].to_vec();
        assert_eq!(build_cmd_line(&cmd), r#"prog "arg with space" plain"#);
    }

    #[cfg(windows)]
    #[test]
    fn cmd_shim_spawns_and_exits() {
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("fake-agent.cmd");
        std::fs::write(&shim, "@echo off\r\nexit 42\r\n").unwrap();
        let mut c = build_agent_command(&[shim.to_string_lossy().to_string()], dir.path()).unwrap();
        assert!(c.get_program().to_string_lossy().ends_with("cmd.exe"));
        let mut child = c.spawn().unwrap();
        let (code, _) = wait_with_descendants(&mut child).unwrap();
        assert_eq!(code, 42);
    }

    #[test]
    fn empty_command_is_error() {
        assert!(build_agent_command(&[], Path::new(".")).is_err());
    }
}
