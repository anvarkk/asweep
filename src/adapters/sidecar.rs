//! External adapter (sidecar) support (§9.3): one-shot child processes speaking JSON over
//! stdin/stdout. `--describe` for discovery; `list`/`read` with a shared `roots` object. No
//! threads: stdout is redirected to a temp file and the child is polled with `try_wait`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{AdapterContext, AdapterDetection, AdapterError, AdapterResult, Capabilities, HarnessAdapter, ListOptions};
use crate::model::{SessionSummary, SessionTrace};

/// Response size cap (§9.3): 64 MiB.
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
/// `--describe` timeout (§9.3).
pub const DESCRIBE_TIMEOUT_MS: u64 = 5_000;

/// Result of `asweep-adapter-<name> --describe`.
#[derive(Debug, Clone, Deserialize)]
pub struct DescribeInfo {
    #[serde(rename = "apiVersion")]
    pub api_version: u32,
    pub id: String,
    #[serde(rename = "displayName", default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub capabilities: Capabilities,
}

/// Build the command for a sidecar executable; `.cmd`/`.bat` need `cmd.exe /d /s /c` on Windows.
fn build_sidecar_command(path: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(path);
    #[cfg(windows)]
    {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
        if ext == "cmd" || ext == "bat" {
            let mut line = String::from("\"");
            line.push_str(&path.to_string_lossy());
            for a in args {
                line.push(' ');
                if a.contains(' ') {
                    line.push('"');
                    line.push_str(a);
                    line.push('"');
                } else {
                    line.push_str(a);
                }
            }
            line.push('"');
            cmd = Command::new("cmd.exe");
            cmd.args(["/d", "/s", "/c", &line]);
        } else {
            cmd.args(args);
        }
    }
    #[cfg(not(windows))]
    cmd.args(args);
    cmd
}

/// Run a sidecar one-shot call with stdin JSON and a hard timeout; stdout is captured through a
/// temp file so no reader thread is needed (§12: no threads/pools).
pub fn run_sidecar(
    path: &Path,
    args: &[&str],
    stdin_json: Option<&serde_json::Value>,
    timeout_ms: u64,
) -> AdapterResult<serde_json::Value> {
    let out_path = std::env::temp_dir().join(format!("asweep-sidecar-{}.out", fastrand::u64(..)));
    let mut cmd = build_sidecar_command(path, args);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::from(std::fs::File::create(&out_path).map_err(AdapterError::Io)?))
        .stderr(Stdio::null());

    let mut child =
        cmd.spawn().map_err(|e| AdapterError::Other(format!("не удалось запустить {}: {}", path.display(), e)))?;
    if let Some(input) = stdin_json {
        use std::io::Write;
        if let Some(mut si) = child.stdin.take() {
            if let Ok(bytes) = serde_json::to_vec(input) {
                let _ = si.write_all(&bytes);
            }
            // Drop closes stdin (one-shot protocol: process exits after answering).
        }
    } else {
        drop(child.stdin.take());
    }

    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = std::fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
                if bytes > MAX_RESPONSE_BYTES {
                    let _ = std::fs::remove_file(&out_path);
                    return Err(AdapterError::Other(format!(
                        "ответ адаптера больше {} МиБ",
                        MAX_RESPONSE_BYTES / (1024 * 1024)
                    )));
                }
                let raw = std::fs::read_to_string(&out_path).unwrap_or_default();
                let _ = std::fs::remove_file(&out_path);
                if !status.success() {
                    // Error shape: { "ok": false, "error": { code, message } }.
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                        if let Some(err) = v.get("error") {
                            let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("");
                            return Err(AdapterError::Other(msg.to_string()));
                        }
                    }
                    return Err(AdapterError::Other(format!("адаптер завершился с кодом {:?}", status.code())));
                }
                let v: serde_json::Value = serde_json::from_str(&raw)
                    .map_err(|e| AdapterError::Other(format!("некорректный JSON от адаптера: {}", e)))?;
                if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
                    let msg = v
                        .get("error")
                        .and_then(|e| e.get("message"))
                        .and_then(|m| m.as_str())
                        .unwrap_or("ошибка адаптера");
                    return Err(AdapterError::Other(msg.to_string()));
                }
                return Ok(v);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = std::fs::remove_file(&out_path);
                    return Err(AdapterError::Other(format!("таймаут {} мс", timeout_ms)));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&out_path);
                return Err(AdapterError::Io(e));
            }
        }
    }
}

/// Discovery: run `--describe` and validate the response (§9.3).
pub fn describe(path: &Path) -> AdapterResult<DescribeInfo> {
    let raw = run_sidecar(path, &["--describe"], None, DESCRIBE_TIMEOUT_MS)?;
    let info: DescribeInfo = serde_json::from_value(raw)
        .map_err(|e| AdapterError::Other(format!("некорректный --describe ответ: {}", e)))?;
    if info.api_version != 1 {
        return Err(AdapterError::Other(format!("неподдерживаемая версия API: {}", info.api_version)));
    }
    Ok(info)
}

fn roots_json(ctx: &AdapterContext) -> serde_json::Value {
    serde_json::json!({
        "home_dir": ctx.home_dir,
        "temp_dirs": ctx.temp_dirs,
        "config_dir": ctx.config_dir,
        "data_dir": ctx.data_dir,
    })
}

/// A `HarnessAdapter` backed by a sidecar executable (§9.3).
pub struct SidecarAdapter {
    pub path: PathBuf,
    pub info: DescribeInfo,
    pub timeout_ms: u64,
}

impl SidecarAdapter {
    pub fn new(path: PathBuf, info: DescribeInfo, timeout_ms: u64) -> Self {
        Self { path, info, timeout_ms }
    }
}

impl HarnessAdapter for SidecarAdapter {
    fn id(&self) -> &'static str {
        // Ids come from `--describe`; the registry leaks them into `'static` via `Box::leak`.
        Box::leak(Box::new(self.info.id.clone()))
    }
    fn display_name(&self) -> &'static str {
        let name = self.info.display_name.clone().unwrap_or_else(|| self.info.id.clone());
        Box::leak(Box::new(name))
    }
    fn capabilities(&self) -> Capabilities {
        self.info.capabilities
    }

    fn detect(&self, ctx: &AdapterContext) -> AdapterDetection {
        let _ = ctx;
        if self.path.is_file() {
            AdapterDetection { installed: true, data_roots: vec![self.path.clone()], notes: Vec::new() }
        } else {
            AdapterDetection {
                installed: false, data_roots: Vec::new(), notes: vec!["файл адаптера не найден".into()]
            }
        }
    }

    fn list_sessions(&self, ctx: &AdapterContext, opts: &ListOptions) -> AdapterResult<Vec<SessionSummary>> {
        let req = serde_json::json!({
            "op": "list",
            "include_archived": opts.include_archived,
            "roots": roots_json(ctx),
        });
        let resp = run_sidecar(&self.path, &["list"], Some(&req), self.timeout_ms)?;
        let sessions: Vec<SessionSummary> =
            serde_json::from_value(resp.get("sessions").cloned().unwrap_or_default())
                .map_err(|e| AdapterError::Other(format!("некорректный список сессий: {}", e)))?;
        Ok(sessions)
    }

    fn read_session(&self, ctx: &AdapterContext, summary: &SessionSummary) -> AdapterResult<SessionTrace> {
        let req = serde_json::json!({
            "op": "read",
            "summary": summary,
            "roots": roots_json(ctx),
        });
        let resp = run_sidecar(&self.path, &["read"], Some(&req), self.timeout_ms)?;
        let trace: SessionTrace = serde_json::from_value(resp.get("trace").cloned().unwrap_or(serde_json::Value::Null))
            .map_err(|e| AdapterError::Other(format!("некорректный трейс: {}", e)))?;
        Ok(trace)
    }
}

/// Serialize a `SessionSummary` for embedding in sidecar requests (snake_case, §9.3).
#[allow(dead_code)]
fn summary_to_json(s: &SessionSummary) -> AdapterResult<serde_json::Value> {
    serde_json::to_value(s).map_err(|e| AdapterError::Other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_command_windows_shim() {
        // Smoke: constructing the command does not panic on any platform.
        let cmd = build_sidecar_command(Path::new("asweep-adapter-x"), &["list"]);
        assert!(!cmd.get_program().to_string_lossy().is_empty());
    }

    #[test]
    fn describe_missing_file_errors() {
        let err = describe(Path::new("/nonexistent/asweep-adapter-nope"));
        assert!(err.is_err());
    }
}
