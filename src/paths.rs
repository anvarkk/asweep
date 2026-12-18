use std::path::{Path, PathBuf};

use crate::error::{AsweepError, Result};

/// Resolved asweep directories (§8.1). All paths use the same layout on every OS.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub home_dir: PathBuf,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
}

impl AppPaths {
    /// `ASWEEP_DATA_DIR` / `ASWEEP_CONFIG_DIR` override both `ASWEEP_HOME` and the XDG defaults.
    pub fn resolve() -> Result<Self> {
        let home_dir = home_dir()?;
        let data_override = std::env::var_os("ASWEEP_DATA_DIR").map(PathBuf::from);
        let config_override = std::env::var_os("ASWEEP_CONFIG_DIR").map(PathBuf::from);
        let home_root = std::env::var_os("ASWEEP_HOME").map(PathBuf::from);

        let data_dir = match (data_override, &home_root) {
            (Some(p), _) => p,
            (None, Some(h)) => h.join("data"),
            (None, None) => {
                if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
                    PathBuf::from(xdg).join("asweep")
                } else {
                    home_dir.join(".local").join("share").join("asweep")
                }
            }
        };
        let config_dir = match (config_override, &home_root) {
            (Some(p), _) => p,
            (None, Some(h)) => h.join("config"),
            (None, None) => {
                if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
                    PathBuf::from(xdg).join("asweep")
                } else {
                    home_dir.join(".config").join("asweep")
                }
            }
        };
        Ok(Self { home_dir, data_dir, config_dir })
    }

    pub fn quarantine_dir(&self) -> PathBuf {
        self.data_dir.join("quarantine")
    }
    pub fn journal_dir(&self) -> PathBuf {
        self.data_dir.join("journal")
    }
    pub fn scans_dir(&self) -> PathBuf {
        self.data_dir.join("scans")
    }
    pub fn runs_dir(&self) -> PathBuf {
        self.data_dir.join("runs")
    }

    /// Create the directory layout if missing.
    pub fn ensure(&self) -> Result<()> {
        for dir in [
            self.data_dir.clone(),
            self.config_dir.clone(),
            self.quarantine_dir(),
            self.journal_dir(),
            self.scans_dir(),
            self.runs_dir(),
        ] {
            std::fs::create_dir_all(&dir)?;
        }
        Ok(())
    }
}

/// Best-effort home directory without extra crates.
pub fn home_dir() -> Result<PathBuf> {
    if cfg!(windows) {
        if let Some(p) = std::env::var_os("USERPROFILE").filter(|p| !p.is_empty()) {
            return Ok(PathBuf::from(p));
        }
        let drive = std::env::var_os("HOMEDRIVE");
        let path = std::env::var_os("HOMEPATH");
        if let (Some(d), Some(p)) = (drive, path) {
            return Ok(PathBuf::from(format!("{}{}", d.to_string_lossy(), p.to_string_lossy())));
        }
    } else if let Some(p) = std::env::var_os("HOME").filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(p));
    }
    Err(AsweepError::other("не удалось определить домашнюю папку (HOME/USERPROFILE)"))
}

/// Temp roots (§7.7): system temp plus `%LOCALAPPDATA%\Temp` on Windows.
pub fn temp_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(v) = std::env::var_os("TMPDIR").or_else(|| std::env::var_os("TEMP")).or_else(|| std::env::var_os("TMP"))
    {
        dirs.push(PathBuf::from(v));
    } else if cfg!(windows) {
        dirs.push(PathBuf::from(r"C:\Windows\Temp"));
    } else {
        dirs.push(PathBuf::from("/tmp"));
    }
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Temp"));
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if !seen.iter().any(|s| crate::core::fsx::paths_equal(s, &d)) {
            seen.push(d);
        }
    }
    seen.retain(|d| d.is_dir());
    seen
}

/// Harness storage roots used by the deny-list (§9.2 table + Appendix B).
pub fn harness_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        home.join(".claude"),
        home.join(".codex"),
        home.join(".kimi"),
        home.join(".dsh"),
        home.join(".gemini"),
        home.join(".local").join("share").join("opencode"),
        home.join(".local").join("state").join("opencode"),
    ];
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            roots.push(PathBuf::from(&appdata).join("Antigravity"));
            roots.push(PathBuf::from(&appdata).join("opencode"));
        }
    } else {
        roots.push(home.join(".config").join("opencode"));
    }
    if let Ok(p) = home_dir() {
        let _ = p;
    }
    roots.retain(|p| p.is_dir());
    roots
}

/// `true` when `path` is the given directory itself (a deny root, not inside it).
pub fn is_same_dir(a: &Path, b: &Path) -> bool {
    crate::core::fsx::paths_equal(a, b)
}

pub fn normalize_existing(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}
