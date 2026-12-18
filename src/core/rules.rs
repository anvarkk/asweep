use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};

use crate::model::PatternClass;

/// Built-in patterns from Appendix A. Directory-only names are marked as such.
pub struct PatternRules {
    pub extra_garbage: GlobSet,
    pub protect: GlobSet,
}

impl Default for PatternRules {
    fn default() -> Self {
        Self::new(&[], &[])
    }
}

fn build_globs(patterns: &[&str]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for p in patterns {
        if let Ok(g) = Glob::new(p) {
            builder.add(g);
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

/// Garbage basenames (Appendix A, `garbage`). Canonical casing is matched as-is on POSIX;
/// on Windows matching is case-insensitive.
const GARBAGE_NAMES: &[&str] = &[".DS_Store", "Thumbs.db", "desktop.ini", "ehthumbs.db"];
/// Garbage extensions/suffixes.
const GARBAGE_EXT: &[&str] = &[
    ".tmp",
    ".temp",
    ".bak",
    ".orig",
    ".rej",
    ".swp",
    ".swo",
    ".swn",
    "~",
    ".part",
    ".partial",
    ".crdownload",
    ".download",
    ".log",
    ".dmp",
    ".stackdump",
];
/// Garbage directory names (Appendix A, `каталоги`).
const GARBAGE_DIRS: &[&str] =
    &["tmp", "temp", ".tmp", ".temp", "scratch", ".scratch", "drafts", ".drafts", "debug", ".debug", "logs"];
/// Cache pattern basenames.
const CACHE_NAMES: &[&str] = &[
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".cache",
    ".turbo",
    ".parcel-cache",
    ".eslintcache",
    ".stylelintcache",
    ".sass-cache",
];
/// Build pattern basenames.
const BUILD_NAMES: &[&str] = &[
    "dist",
    "build",
    "out",
    "target",
    "coverage",
    ".next",
    ".nuxt",
    ".output",
    ".svelte-kit",
    ".vercel",
    ".astro",
    "storybook-static",
];
/// Dep pattern basenames.
const DEP_NAMES: &[&str] = &["node_modules", ".venv", "venv", ".tox", "vendor", "bower_components"];

impl PatternRules {
    pub fn new(extra_garbage: &[String], protect: &[String]) -> Self {
        let extra_refs: Vec<&str> = extra_garbage.iter().map(|s| s.as_str()).collect();
        let protect_refs: Vec<&str> = protect.iter().map(|s| s.as_str()).collect();
        Self { extra_garbage: build_globs(&extra_refs), protect: build_globs(&protect_refs) }
    }

    /// Classify a basename per Appendix A (§7.5). `is_dir` restricts directory-only patterns.
    pub fn classify_pattern(
        &self,
        basename: &str,
        is_dir: bool,
        rel_hint: Option<&str>,
    ) -> (PatternClass, Option<String>) {
        let key = if cfg!(windows) { basename.to_lowercase() } else { basename.to_string() };

        // Extra user patterns (config `rules.extra_garbage_patterns`) match basename and rel path.
        if self.extra_garbage.is_match(&key) || rel_hint.map(|r| self.extra_garbage.is_match(r)).unwrap_or(false) {
            return (PatternClass::Garbage, Some("extra-garbage".to_string()));
        }

        if name_in(&key, GARBAGE_NAMES) {
            return (PatternClass::Garbage, Some(key.clone()));
        }
        for ext in GARBAGE_EXT {
            if key.ends_with(ext) {
                // `core.*` special case: extension .dmp etc. already covered; handle `*~`.
                return (PatternClass::Garbage, Some(format!("*{}", ext)));
            }
        }
        if key.starts_with("core.") && key.len() > 5 {
            return (PatternClass::Garbage, Some("core.*".to_string()));
        }
        // Copies: "x copy.txt", "x copy (1).txt", "x.copy.txt"
        if is_copy_name(&key) {
            return (PatternClass::Garbage, Some("copy-name".to_string()));
        }
        if key.starts_with("untitled") || key.starts_with("untitled-") {
            return (PatternClass::Garbage, Some(key.clone()));
        }
        if is_dir && name_in(&key, GARBAGE_DIRS) {
            return (PatternClass::Garbage, Some(key.clone()));
        }

        if name_in(&key, CACHE_NAMES) {
            return (PatternClass::Cache, Some(key.clone()));
        }
        if name_in(&key, BUILD_NAMES) || key.ends_with(".tsbuildinfo") {
            return (
                PatternClass::Build,
                Some(if key.ends_with(".tsbuildinfo") { "*.tsbuildinfo".into() } else { key.clone() }),
            );
        }
        if name_in(&key, DEP_NAMES) {
            return (PatternClass::Dep, Some(key.clone()));
        }
        (PatternClass::None, None)
    }

    /// `rules.protect_patterns`: matched basename or relative path → never a candidate.
    pub fn is_protected_pattern(&self, basename: &str, rel_hint: Option<&str>) -> bool {
        let lower = if cfg!(windows) { basename.to_lowercase() } else { basename.to_string() };
        self.protect.is_match(&lower) || rel_hint.map(|r| self.protect.is_match(r)).unwrap_or(false)
    }
}

/// Case-insensitive built-in name matching on Windows; exact casing elsewhere (§Appendix A).
fn name_in(key: &str, names: &[&str]) -> bool {
    names.iter().any(|n| if cfg!(windows) { key.eq_ignore_ascii_case(n) } else { key == *n })
}

fn is_copy_name(lower: &str) -> bool {
    // "* copy.*", "* copy (N).*", "*.copy.*"
    if lower.contains(".copy.") {
        return true;
    }
    let Some(idx) = lower.find(" copy") else { return false };
    let tail = &lower[idx + 5..];
    if let Some(dot) = tail.find('.') {
        let between = &tail[..dot];
        // allow " copy" (no N) or " copy (N)"
        return between.is_empty()
            || (between.starts_with(" (")
                && between.ends_with(')')
                && between[2..between.len() - 1].chars().all(|c| c.is_ascii_digit()));
    }
    tail.is_empty()
}

/// Deny-list context (§Appendix B): roots that are never candidates.
pub struct DenyContext {
    pub home_dir: PathBuf,
    pub temp_dirs: Vec<PathBuf>,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub workspace_root: Option<PathBuf>,
}

/// Protected first-level names under the home directory (Appendix B).
const HOME_PROTECTED: &[&str] = &[
    "desktop",
    "documents",
    "downloads",
    "pictures",
    "music",
    "videos",
    "onedrive",
    "appdata",
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".docker",
    ".config",
    ".local",
    ".cache",
    ".mozilla",
    ".npm",
    ".cargo",
    ".rustup",
    ".gradle",
    ".m2",
];

/// POSIX system roots (Appendix B).
#[cfg(not(windows))]
const POSIX_DENY_ROOTS: &[&str] = &[
    "/etc",
    "/usr",
    "/bin",
    "/sbin",
    "/opt",
    "/var",
    "/System",
    "/Library",
    "/Applications",
    "/dev",
    "/proc",
    "/sys",
    "/boot",
    "/root",
];

/// Check the deny list. Returns `Some(reason)` when the path (or an ancestor between home and
/// the path) is denied. The path itself being a deny root also counts as denied (§Appendix B).
pub fn deny_reason(path: &Path, ctx: &DenyContext) -> Option<&'static str> {
    let norm = crate::core::fsx::norm_path(path);

    // Roots themselves and filesystem/disk roots.
    for root in std::iter::once(&ctx.home_dir)
        .chain(ctx.temp_dirs.iter())
        .chain(std::iter::once(&ctx.data_dir))
        .chain(std::iter::once(&ctx.config_dir))
        .chain(ctx.workspace_root.as_ref())
    {
        if crate::core::fsx::paths_equal(root, path) {
            return Some("deny-root");
        }
    }
    // asweep's own storage (dataDir/configDir) is never a candidate, including everything inside.
    // It usually lives under `~/.local` or on a volume that is also a temp root; without this any
    // other temp root over a common parent would resurface our own scans/journal as temp junk.
    for root in [&ctx.data_dir, &ctx.config_dir] {
        if is_inside_or_equal(root, path) {
            return Some("deny-own-data");
        }
    }
    // Disk/FS root: no parent.
    if Path::new(&norm).parent().is_none()
        || norm.trim_end_matches('/').is_empty()
        || norm.matches('/').count() <= 1 && cfg!(not(windows))
    {
        return Some("deny-fs-root");
    }

    // Any `.git` component.
    for seg in norm.split('/') {
        if seg == ".git" {
            return Some("deny-git");
        }
    }

    // Harness storage roots under home (§9.2 + Appendix B).
    let harness_roots = crate::paths::harness_roots(&ctx.home_dir);
    for root in &harness_roots {
        if is_inside_or_equal(root, path) {
            return Some("deny-harness-storage");
        }
    }

    // Home-protected first-level names: denied when an ancestor (strictly below home) matches.
    // Exemption: paths inside the workspace root or a temp root stay scannable even when the
    // project itself lives under e.g. ~/Documents).
    let in_allowed = ctx.workspace_root.as_ref().map(|w| is_inside_or_equal(w, path)).unwrap_or(false)
        || ctx.temp_dirs.iter().any(|t| is_inside_or_equal(t, path));
    if !in_allowed {
        let home_norm = crate::core::fsx::norm_path(&ctx.home_dir);
        if let Some(rest) = norm.strip_prefix(&format!("{}/", home_norm.trim_end_matches('/'))) {
            for seg in rest.split('/') {
                let s = seg.to_lowercase();
                if HOME_PROTECTED.contains(&s.as_str()) {
                    return Some("deny-home-protected");
                }
            }
        }
    }

    #[cfg(windows)]
    {
        // Windows system locations.
        let mut win_denies: Vec<String> = Vec::new();
        if let Ok(sr) = std::env::var("SystemRoot") {
            win_denies.push(crate::core::fsx::norm_path(Path::new(&sr)));
        }
        for p in [r"C:\Windows", r"C:\Program Files", r"C:\Program Files (x86)", r"C:\ProgramData"] {
            win_denies.push(crate::core::fsx::norm_path(Path::new(p)));
        }
        // %APPDATA% and %LOCALAPPDATA% (except its Temp subtree) are denied only when they are
        // real user-profile locations: a workspace or temp root that happens to live inside
        // (or nested under, as in tests) one of them stays scannable.
        let under_allowed_root = |root: &str| {
            ctx.workspace_root
                .as_ref()
                .map(|w| {
                    let r = root.trim_end_matches('/');
                    let w = crate::core::fsx::norm_path(w);
                    w == r || w.starts_with(&format!("{}/", r))
                })
                .unwrap_or(false)
                || ctx.temp_dirs.iter().any(|t| {
                    let r = root.trim_end_matches('/');
                    let t = crate::core::fsx::norm_path(t);
                    t == r || t.starts_with(&format!("{}/", r))
                })
        };
        if let Ok(appdata) = std::env::var("APPDATA") {
            let a = crate::core::fsx::norm_path(Path::new(&appdata));
            if !under_allowed_root(&a) && !ctx.temp_dirs.iter().any(|t| is_inside_or_equal(t, path)) {
                win_denies.push(a);
            }
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let local_norm = crate::core::fsx::norm_path(Path::new(&local));
            // %LOCALAPPDATA%\Temp is a temp root, not denied; the rest of LOCALAPPDATA is.
            if !under_allowed_root(&local_norm)
                && !ctx.temp_dirs.iter().any(|t| crate::core::fsx::paths_equal(t, &Path::new(&local).join("Temp")))
            {
                win_denies.push(local_norm);
            }
        }
        for root in &win_denies {
            let r = root.trim_end_matches('/');
            if norm == *r || norm.starts_with(&format!("{}/", r)) {
                // Exception: LOCALAPPDATA\Temp subtree is allowed (temp root).
                let under_temp_root = ctx.temp_dirs.iter().any(|t| is_inside_or_equal(t, path));
                if !under_temp_root {
                    return Some("deny-windows-system");
                }
            }
        }
    }

    #[cfg(not(windows))]
    {
        for root in POSIX_DENY_ROOTS {
            let r = *root;
            if norm == r || norm.starts_with(&format!("{}/", r)) {
                // /var/tmp is a temp root exception.
                let under_temp_root = ctx.temp_dirs.iter().any(|t| is_inside_or_equal(t, path));
                if !under_temp_root {
                    return Some("deny-posix-system");
                }
            }
        }
        if norm == "/lib" || (norm.starts_with("/lib/") && !norm.starts_with("/lib64")) {
            return Some("deny-posix-system");
        }
    }

    None
}

fn is_inside_or_equal(root: &Path, p: &Path) -> bool {
    crate::core::fsx::paths_equal(root, p) || crate::core::fsx::is_inside(root, p)
}

/// Resolve `rules.extra_temp_dirs` (config strings → existing directories).
pub fn extra_temp_dirs(entries: &[String]) -> Vec<PathBuf> {
    entries.iter().map(PathBuf::from).filter(|p| p.is_dir()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_patterns() {
        let r = PatternRules::default();
        assert_eq!(r.classify_pattern("app.tmp", false, None).0, PatternClass::Garbage);
        assert_eq!(r.classify_pattern(".DS_Store", false, None).0, PatternClass::Garbage);
        assert_eq!(r.classify_pattern("notes~", false, None).0, PatternClass::Garbage);
        assert_eq!(r.classify_pattern("report copy.txt", false, None).0, PatternClass::Garbage);
        assert_eq!(r.classify_pattern("report copy (2).txt", false, None).0, PatternClass::Garbage);
        assert_eq!(r.classify_pattern("file.copy.bak", false, None).0, PatternClass::Garbage);
        assert_eq!(r.classify_pattern("Untitled-3", false, None).0, PatternClass::Garbage);
        // dir-only pattern on a file is not garbage
        assert_eq!(r.classify_pattern("logs", false, None).0, PatternClass::None);
        assert_eq!(r.classify_pattern("logs", true, None).0, PatternClass::Garbage);
    }

    #[test]
    fn cache_build_dep_patterns() {
        let r = PatternRules::default();
        assert_eq!(r.classify_pattern("__pycache__", true, None).0, PatternClass::Cache);
        assert_eq!(r.classify_pattern("dist", true, None).0, PatternClass::Build);
        assert_eq!(r.classify_pattern("app.tsbuildinfo", false, None).0, PatternClass::Build);
        assert_eq!(r.classify_pattern("node_modules", true, None).0, PatternClass::Dep);
        assert_eq!(r.classify_pattern("main.rs", false, None).0, PatternClass::None);
    }

    #[test]
    fn extra_patterns_from_config() {
        let r = PatternRules::new(&["*.snap".to_string()], &["keep/*".to_string()]);
        assert_eq!(r.classify_pattern("x.snap", false, None).0, PatternClass::Garbage);
        assert!(r.is_protected_pattern("anything", Some("keep/this")));
    }

    #[test]
    fn copy_name_edge_cases() {
        let r = PatternRules::default();
        assert_eq!(r.classify_pattern("copy.txt", false, None).0, PatternClass::None); // " copy" requires prefix
        assert_eq!(r.classify_pattern("a copy.txt", false, None).0, PatternClass::Garbage);
        assert_eq!(r.classify_pattern("a copy (12).txt", false, None).0, PatternClass::Garbage);
    }

    #[test]
    fn deny_roots() {
        // Synthetic POSIX-style paths: real tempdirs on macOS live under /var/folders, which
        // would trip the /var deny root independently of the deny logic under test.
        let home = Path::new("/home/u");
        let ctx = DenyContext {
            home_dir: home.to_path_buf(),
            temp_dirs: vec![home.join("tmp"), PathBuf::from("/tmp")],
            data_dir: home.join("data"),
            config_dir: home.join("cfg"),
            workspace_root: Some(home.join("ws")),
        };
        assert_eq!(deny_reason(&ctx.home_dir, &ctx), Some("deny-root"));
        assert_eq!(deny_reason(&home.join("Documents/file.txt"), &ctx), Some("deny-home-protected"));
        assert_eq!(deny_reason(&home.join("ws/.git/config"), &ctx), Some("deny-git"));
        assert_eq!(deny_reason(&home.join("ws/src/main.rs"), &ctx), None);
        assert_eq!(deny_reason(&home.join("tmp/x.tmp"), &ctx), None);
    }
}
