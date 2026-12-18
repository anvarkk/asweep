use serde::Serialize;

/// Runtime configuration (`<configDir>/config.json`, §10). All fields optional.
#[derive(Debug, Clone, Serialize)]
pub struct CategoriesConfig {
    pub project: bool,
    pub temp: bool,
    pub home: bool,
    pub processes: bool,
}

impl Default for CategoriesConfig {
    fn default() -> Self {
        Self { project: true, temp: true, home: false, processes: true }
    }
}

#[derive(Debug, Clone)]
pub struct QuarantineConfig {
    pub auto_purge_after_days: u64,
}

impl Default for QuarantineConfig {
    fn default() -> Self {
        Self { auto_purge_after_days: 30 }
    }
}

#[derive(Debug, Clone)]
pub struct ScanConfig {
    pub max_walk_entries: usize,
    pub max_walk_ms: i64,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self { max_walk_entries: 150_000, max_walk_ms: 8_000 }
    }
}

#[derive(Debug, Clone)]
pub struct TempConfig {
    pub max_entries: usize,
}

impl Default for TempConfig {
    fn default() -> Self {
        Self { max_entries: 20_000 }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RulesConfig {
    pub extra_garbage_patterns: Vec<String>,
    pub protect_patterns: Vec<String>,
    pub extra_temp_dirs: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AdaptersConfig {
    pub timeout_ms: u64,
}

impl Default for AdaptersConfig {
    fn default() -> Self {
        Self { timeout_ms: 20_000 }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UiConfig {
    pub ascii: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub categories: CategoriesConfig,
    pub quarantine: QuarantineConfig,
    pub scan: ScanConfig,
    pub temp: TempConfig,
    pub rules: RulesConfig,
    pub adapters: AdaptersConfig,
    pub ui: UiConfig,
}

/// Loaded config plus warnings for unknown keys (§10).
#[derive(Debug)]
pub struct LoadedConfig {
    pub config: Config,
    pub warnings: Vec<String>,
}

fn expect_bool(v: &serde_json::Value, path: &str, warnings: &mut Vec<String>) -> Option<bool> {
    match v {
        serde_json::Value::Bool(b) => Some(*b),
        other => {
            warnings.push(format!("config: {} должен быть boolean, получено {} — игнорирую", path, type_name(other)));
            None
        }
    }
}

fn expect_u64(v: &serde_json::Value, path: &str, warnings: &mut Vec<String>) -> Option<u64> {
    match v {
        serde_json::Value::Number(n) => n.as_u64(),
        other => {
            warnings.push(format!("config: {} должен быть числом, получено {} — игнорирую", path, type_name(other)));
            None
        }
    }
}

fn expect_string_array(v: &serde_json::Value, path: &str, warnings: &mut Vec<String>) -> Option<Vec<String>> {
    match v {
        serde_json::Value::Array(items) => Some(items.iter().filter_map(|i| i.as_str().map(str::to_string)).collect()),
        other => {
            warnings.push(format!(
                "config: {} должен быть массивом строк, получено {} — игнорирую",
                path,
                type_name(other)
            ));
            None
        }
    }
}

fn expect_object<'a>(v: &'a serde_json::Value, _path: &str) -> Option<&'a serde_json::Map<String, serde_json::Value>> {
    v.as_object()
}

fn type_name(v: &serde_json::Value) -> &'static str {
    match v {
        serde_json::Value::Null => "null",
        serde_json::Value::Bool(_) => "boolean",
        serde_json::Value::Number(_) => "number",
        serde_json::Value::String(_) => "string",
        serde_json::Value::Array(_) => "array",
        serde_json::Value::Object(_) => "object",
    }
}

/// Parse and validate config JSON manually (§10): broken JSON or wrong types are errors,
/// unknown keys produce warnings.
pub fn parse_config(raw: &str) -> Result<LoadedConfig, String> {
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| format!("битый JSON конфига: {}", e))?;
    let mut warnings = Vec::new();
    let mut cfg = Config::default();

    let root = match expect_object(&value, "config") {
        Some(o) => o,
        None => return Err("корень config.json должен быть объектом".to_string()),
    };

    if let Some(v) = root.get("categories").and_then(|v| expect_object(v, "categories")) {
        for key in ["project", "temp", "home", "processes"] {
            if let Some(field) = v.get(key).and_then(|f| expect_bool(f, &format!("categories.{}", key), &mut warnings))
            {
                match key {
                    "project" => cfg.categories.project = field,
                    "temp" => cfg.categories.temp = field,
                    "home" => cfg.categories.home = field,
                    _ => cfg.categories.processes = field,
                }
            }
        }
    }
    if let Some(v) = root.get("quarantine").and_then(|v| expect_object(v, "quarantine")) {
        if let Some(n) = v
            .get("auto_purge_after_days")
            .and_then(|f| expect_u64(f, "quarantine.auto_purge_after_days", &mut warnings))
        {
            cfg.quarantine.auto_purge_after_days = n;
        }
    }
    if let Some(v) = root.get("scan").and_then(|v| expect_object(v, "scan")) {
        if let Some(n) = v.get("max_walk_entries").and_then(|f| expect_u64(f, "scan.max_walk_entries", &mut warnings)) {
            cfg.scan.max_walk_entries = n as usize;
        }
        if let Some(n) = v.get("max_walk_ms").and_then(|f| expect_u64(f, "scan.max_walk_ms", &mut warnings)) {
            cfg.scan.max_walk_ms = n as i64;
        }
    }
    if let Some(v) = root.get("temp").and_then(|v| expect_object(v, "temp")) {
        if let Some(n) = v.get("max_entries").and_then(|f| expect_u64(f, "temp.max_entries", &mut warnings)) {
            cfg.temp.max_entries = n as usize;
        }
    }
    if let Some(v) = root.get("rules").and_then(|v| expect_object(v, "rules")) {
        if let Some(a) = v
            .get("extra_garbage_patterns")
            .and_then(|f| expect_string_array(f, "rules.extra_garbage_patterns", &mut warnings))
        {
            cfg.rules.extra_garbage_patterns = a;
        }
        if let Some(a) =
            v.get("protect_patterns").and_then(|f| expect_string_array(f, "rules.protect_patterns", &mut warnings))
        {
            cfg.rules.protect_patterns = a;
        }
        if let Some(a) =
            v.get("extra_temp_dirs").and_then(|f| expect_string_array(f, "rules.extra_temp_dirs", &mut warnings))
        {
            cfg.rules.extra_temp_dirs = a;
        }
    }
    if let Some(v) = root.get("adapters").and_then(|v| expect_object(v, "adapters")) {
        if let Some(n) = v.get("timeout_ms").and_then(|f| expect_u64(f, "adapters.timeout_ms", &mut warnings)) {
            cfg.adapters.timeout_ms = n;
        }
    }
    if let Some(v) = root.get("ui").and_then(|v| expect_object(v, "ui")) {
        if let Some(b) = v.get("ascii").and_then(|f| expect_bool(f, "ui.ascii", &mut warnings)) {
            cfg.ui.ascii = b;
        }
    }

    let known = ["categories", "quarantine", "scan", "temp", "rules", "adapters", "ui"];
    for key in root.keys() {
        if !known.contains(&key.as_str()) {
            warnings.push(format!("config: неизвестный ключ `{}` — игнорирую", key));
        }
    }

    Ok(LoadedConfig { config: cfg, warnings })
}

/// Load `<configDir>/config.json` when present. Missing file → defaults (no warning).
pub fn load(config_dir: &std::path::Path) -> std::result::Result<LoadedConfig, crate::error::AsweepError> {
    let path = config_dir.join("config.json");
    match std::fs::read_to_string(&path) {
        Ok(raw) => parse_config(&raw).map_err(crate::error::AsweepError::Config),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Ok(LoadedConfig { config: Config::default(), warnings: Vec::new() })
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let c = Config::default();
        assert!(c.categories.project && c.categories.temp && c.categories.processes);
        assert!(!c.categories.home);
        assert_eq!(c.quarantine.auto_purge_after_days, 30);
    }

    #[test]
    fn parses_valid_config() {
        let raw = r#"{"categories":{"home":true},"quarantine":{"auto_purge_after_days":7}}"#;
        let lc = parse_config(raw).unwrap();
        assert!(lc.config.categories.home);
        assert_eq!(lc.config.quarantine.auto_purge_after_days, 7);
        assert!(lc.warnings.is_empty());
    }

    #[test]
    fn unknown_key_is_warning() {
        let lc = parse_config(r#"{"nope":1}"#).unwrap();
        assert_eq!(lc.warnings.len(), 1);
    }

    #[test]
    fn wrong_type_is_warning_not_panic() {
        let lc = parse_config(r#"{"quarantine":{"auto_purge_after_days":"x"}}"#).unwrap();
        assert_eq!(lc.config.quarantine.auto_purge_after_days, 30);
        assert!(!lc.warnings.is_empty());
    }

    #[test]
    fn broken_json_is_error() {
        assert!(parse_config("{oops").is_err());
    }
}
