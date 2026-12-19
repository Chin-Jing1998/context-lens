use crate::context::token_number;
use anyhow::{Result, bail};
use lens_hud_runtime::paths::{
    create_dir_private, current_env_map, home_of, resolve_claude_paths, set_file_mode_0600,
};
use lens_types::{Accuracy, Budget, BudgetScope, LensConfig, Rate};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use uuid::Uuid;

static RE_CURRENCY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Z]{3}$").unwrap_or_else(|_| unreachable!()));
static RE_TOKEN_SETTING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d+(?:\.\d+)?)\s*([kKmM]?)$").unwrap_or_else(|_| unreachable!())
});
static RE_MODEL_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\[(?:1m|200k)\]").unwrap_or_else(|_| unreachable!()));
static RE_MODEL_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:-|@)\d{8}$").unwrap_or_else(|_| unreachable!()));
static RE_PROFILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\w.-]+$").unwrap_or_else(|_| unreachable!()));

pub fn lens_home() -> PathBuf {
    if let Ok(custom) = std::env::var("CONTEXT_LENS_HOME")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom);
    }
    let env = current_env_map();
    home_of(&env).join(".config").join("context-lens")
}

pub fn config_path() -> PathBuf {
    lens_home().join("config.json")
}

pub fn config_path_in(home: &Path) -> PathBuf {
    home.join("config.json")
}

pub fn read_document(file: &Path, is_toml: bool) -> Result<Map<String, Value>> {
    let f = File::open(file)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        bail!("Configuration must be a regular file under 1 MiB");
    }
    let mut text = String::new();
    f.take(1024 * 1024 + 1).read_to_string(&mut text)?;
    let trimmed = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
    let val: Value = if is_toml {
        let tv: toml::Value = toml::from_str(trimmed)?;
        serde_json::to_value(tv)?
    } else {
        serde_json::from_str(trimmed)?
    };
    Ok(val.as_object().cloned().unwrap_or_default())
}

pub fn atomic_json<T: Serialize>(file: &Path, value: &T) -> Result<()> {
    if let Some(parent) = file.parent() {
        create_dir_private(parent)?;
    }
    let temp = PathBuf::from(format!("{}.{}.tmp", file.display(), Uuid::new_v4()));
    let body = format!("{}\n", serde_json::to_string_pretty(value)?);
    let res = (|| -> Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        f.write_all(body.as_bytes())?;
        drop(f);
        set_file_mode_0600(&temp);
        fs::rename(&temp, file)?;
        set_file_mode_0600(file);
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    res
}

pub fn validate_prices(value: &Value) -> Result<LensConfig> {
    let Some(raw) = value.as_object() else {
        bail!("Configuration must be an object");
    };
    let Some(currency) = raw.get("currency").and_then(Value::as_str) else {
        bail!("Currency must be three uppercase letters");
    };
    if !RE_CURRENCY.is_match(currency) {
        bail!("Currency must be three uppercase letters");
    }
    let Some(raw_prices) = raw.get("prices").and_then(Value::as_object) else {
        bail!("Prices must be a model-to-rate object");
    };
    if raw_prices.len() > 200 {
        bail!("At most 200 model prices are supported");
    }
    let mut prices = BTreeMap::new();
    for (model, entry) in raw_prices {
        if model.is_empty()
            || model.len() > 160
            || model.chars().any(|c| (c as u32) < 0x20 || c == '\x7f')
            || matches!(model.as_str(), "__proto__" | "constructor" | "prototype")
        {
            bail!("Invalid model name");
        }
        let Some(obj) = entry.as_object() else {
            bail!("Each price must be an object");
        };
        let mut rates = Rate::default();
        for (k, v) in obj {
            let Some(num) = v.as_f64() else {
                bail!("Prices must be finite nonnegative amounts per million tokens");
            };
            if !num.is_finite() || !(0.0..=1e9).contains(&num) {
                bail!("Prices must be finite nonnegative amounts per million tokens");
            }
            match k.as_str() {
                "input" => rates.input = Some(num),
                "output" => rates.output = Some(num),
                "cacheRead" => rates.cache_read = Some(num),
                "cacheWrite" => rates.cache_write = Some(num),
                "cacheWrite5m" => rates.cache_write_5m = Some(num),
                "cacheWrite1h" => rates.cache_write_1h = Some(num),
                "cacheWrite12h" => rates.cache_write_12h = Some(num),
                _ => bail!("Prices must be finite nonnegative amounts per million tokens"),
            }
        }
        prices.insert(model.clone(), rates);
    }
    Ok(LensConfig {
        currency: currency.to_owned(),
        prices,
    })
}

pub fn read_prices() -> Result<LensConfig> {
    read_prices_from(&config_path())
}

pub fn read_prices_from(path: &Path) -> Result<LensConfig> {
    match fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LensConfig::default()),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    let map = read_document(path, false)?;
    validate_prices(&Value::Object(map))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TokenSettingValue {
    Tokens(u64),
    Auto,
}

pub fn token_setting(value: Option<&Value>, shorthand: bool) -> Option<TokenSettingValue> {
    let val = value?;
    if val.as_str() == Some("auto") {
        return Some(TokenSettingValue::Auto);
    }
    if let Some(n) = token_number(Some(val)) {
        return (n > 0).then_some(TokenSettingValue::Tokens(n));
    }
    let s = val.as_str()?.trim();
    let caps = RE_TOKEN_SETTING.captures(s)?;
    let num_str = caps.get(1)?.as_str();
    let suffix = caps.get(2).map(|m| m.as_str()).unwrap_or("");
    if !shorthand && !suffix.is_empty() {
        return None;
    }
    let mut num: f64 = num_str.parse().ok()?;
    num *= match suffix.to_ascii_lowercase().as_str() {
        "m" => 1e6,
        "k" => 1e3,
        _ => 1.0,
    };
    if shorthand && suffix.is_empty() && (100.0..=1000.0).contains(&num) {
        num *= 1000.0;
    }
    if !num.is_finite() || num <= 0.0 || num.fract() != 0.0 || num > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(TokenSettingValue::Tokens(num as u64))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_compact: Option<TokenSettingValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub overrides: Map<String, Value>,
}

pub fn launch_settings(client: &str, argv: &[String]) -> LaunchSettings {
    let mut result = LaunchSettings::default();
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--" {
            break;
        }
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f, Some(v)),
            None => (arg.as_str(), None),
        };
        if client == "claude" && flag == "--autocompact" {
            let raw = match inline {
                Some(v) => Some(v),
                None => {
                    i += 1;
                    argv.get(i).map(String::as_str)
                }
            };
            if let Some(s) = raw
                && let Some(parsed) = token_setting(Some(&Value::String(s.to_owned())), true)
            {
                result.auto_compact = Some(parsed);
            }
        } else if client == "codex" && (flag == "-p" || flag == "--profile") {
            let raw = match inline {
                Some(v) => Some(v.to_owned()),
                None => {
                    i += 1;
                    argv.get(i).cloned()
                }
            };
            result.profile = raw;
        } else if client == "codex" && (flag == "-c" || flag == "--config") {
            let raw = match inline {
                Some(v) => Some(v),
                None => {
                    i += 1;
                    argv.get(i).map(String::as_str)
                }
            };
            if let Some(assignment) = raw
                && let Ok(tv) = toml::from_str::<toml::Value>(assignment)
                && let Ok(Value::Object(map)) = serde_json::to_value(tv)
            {
                for key in [
                    "model_auto_compact_token_limit",
                    "model_auto_compact_token_limit_scope",
                    "model_context_window",
                ] {
                    if let Some(v) = map.get(key) {
                        result.overrides.insert(key.to_owned(), v.clone());
                    }
                }
            }
        }
        i += 1;
    }
    result
}

#[derive(Debug, Clone)]
pub struct SettingsResult {
    pub budget: Budget,
    pub capacity: Option<u64>,
    pub warnings: Vec<String>,
}

fn read_optional_doc(file: &Path, warnings: &mut Vec<String>, is_toml: bool) -> Map<String, Value> {
    match fs::metadata(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Map::new(),
        _ => {}
    }
    match read_document(file, is_toml) {
        Ok(m) => m,
        Err(_) => {
            warnings.push(format!("Could not parse settings: {}", file.display()));
            Map::new()
        }
    }
}

fn env_flag_enabled(val: Option<&str>) -> bool {
    let Some(s) = val else {
        return false;
    };
    !matches!(s.to_ascii_lowercase().as_str(), "" | "0" | "false" | "off")
}

pub struct ClaudeSettingsArgs<'a> {
    pub cwd: &'a str,
    pub model: &'a str,
    pub capacity: Option<u64>,
    pub env: &'a HashMap<String, String>,
    pub launch: Option<&'a LaunchSettings>,
    pub files: Option<&'a [PathBuf]>,
    pub global_file: Option<&'a Path>,
}

pub fn resolve_claude_settings(args: ClaudeSettingsArgs<'_>) -> SettingsResult {
    let mut warnings = Vec::new();
    let claude_paths = resolve_claude_paths(args.env);
    let managed = if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/ClaudeCode")
    } else if cfg!(windows) {
        let prog_data = args
            .env
            .get("ProgramData")
            .map(String::as_str)
            .unwrap_or(r"C:\ProgramData");
        PathBuf::from(prog_data).join("ClaudeCode")
    } else {
        PathBuf::from("/etc/claude-code")
    };

    let default_files = [
        claude_paths.config_dir.join("settings.json"),
        Path::new(args.cwd).join(".claude").join("settings.json"),
        Path::new(args.cwd)
            .join(".claude")
            .join("settings.local.json"),
        managed.join("managed-settings.json"),
    ];
    let files: &[PathBuf] = args.files.unwrap_or(&default_files);

    let mut configured: Option<TokenSettingValue> = None;
    let mut source = "Client model capacity; tuned threshold not reported".to_owned();
    let mut disabled = args.launch.and_then(|l| l.disabled).unwrap_or(false);

    let stripped = RE_MODEL_SUFFIX.replace_all(args.model, "");
    let model = RE_MODEL_DATE.replace(&stripped, "").into_owned();

    for file in files {
        let data = read_optional_doc(file, &mut warnings, false);
        if data.get("autoCompactEnabled").and_then(Value::as_bool) == Some(false) {
            disabled = true;
        }
        if data.get("autoCompactEnabled").and_then(Value::as_bool) == Some(true) {
            disabled = false;
        }
        let per_model = data
            .get("modelSettings")
            .and_then(Value::as_object)
            .and_then(|ms| ms.get(&model))
            .and_then(Value::as_object);
        let has_per_model = per_model.is_some_and(|m| m.contains_key("autoCompactWindow"));
        let val = if has_per_model {
            per_model.and_then(|m| m.get("autoCompactWindow"))
        } else {
            data.get("autoCompactWindow")
        };
        if let Some(setting) = token_setting(val, false) {
            configured = Some(setting);
            source = format!(
                "{}{}",
                file.display(),
                if has_per_model {
                    format!(": modelSettings.{model}")
                } else {
                    ": autoCompactWindow".to_owned()
                }
            );
        }
    }

    let global_path = args.global_file.unwrap_or(&claude_paths.claude_json);
    let global = read_optional_doc(global_path, &mut warnings, false);
    if global.get("autoCompactEnabled").and_then(Value::as_bool) == Some(false) {
        disabled = true;
    }

    if let Some(launch_ac) = args.launch.and_then(|l| l.auto_compact.clone()) {
        configured = Some(launch_ac);
        source = "Claude launch --autocompact".to_owned();
    }

    if let Some(env_raw) = args.env.get("CLAUDE_CODE_AUTO_COMPACT_WINDOW")
        && let Some(TokenSettingValue::Tokens(n)) =
            token_setting(Some(&Value::String(env_raw.clone())), false)
    {
        configured = Some(TokenSettingValue::Tokens(n));
        source = "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_owned();
    }

    if env_flag_enabled(args.env.get("DISABLE_AUTO_COMPACT").map(String::as_str))
        || env_flag_enabled(args.env.get("DISABLE_COMPACT").map(String::as_str))
    {
        disabled = true;
        source = "DISABLE_AUTO_COMPACT / DISABLE_COMPACT".to_owned();
    }

    let capacity = args.capacity;
    let configured_num = match configured {
        Some(TokenSettingValue::Tokens(n)) => Some(n),
        _ => None,
    };
    let mut tokens = configured_num.or(capacity);
    let mut accuracy = if configured_num.is_some() || disabled {
        Accuracy::Configured
    } else {
        Accuracy::Estimated
    };
    if !disabled && configured_num.is_none() && capacity == Some(1_000_000) {
        tokens = Some(967_000);
        source.push_str("; native 1M default ≈967k");
    }
    if disabled {
        tokens = capacity;
        source.push_str("; auto-compaction disabled");
    }
    if tokens.is_none() {
        accuracy = Accuracy::Unknown;
    }
    if accuracy == Accuracy::Estimated {
        warnings.push(
            "Default compaction threshold is estimated; set an explicit autocompact window for an exact configured budget"
                .to_owned(),
        );
    }

    SettingsResult {
        capacity,
        budget: Budget {
            tokens,
            source,
            accuracy,
            scope: BudgetScope::Total,
            disabled: Some(disabled),
            prefix_tokens: None,
        },
        warnings,
    }
}

pub struct CodexSettingsArgs<'a> {
    pub cwd: &'a str,
    pub capacity: Option<u64>,
    pub launch: Option<&'a LaunchSettings>,
    pub home: Option<&'a Path>,
    pub runtime: Option<&'a Map<String, Value>>,
}

pub fn resolve_codex_settings(args: CodexSettingsArgs<'_>) -> SettingsResult {
    let mut warnings = Vec::new();
    let root = match args.home {
        Some(h) => h.to_path_buf(),
        None => std::env::var("CODEX_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home_of(&current_env_map()).join(".codex")),
    };
    let file = root.join("config.toml");
    let base = read_optional_doc(&file, &mut warnings, true);
    let mut data = base.clone();
    let mut sources: HashMap<String, String> = HashMap::new();

    let mut apply = |values: &Map<String, Value>, src: &str| {
        for key in [
            "model_auto_compact_token_limit",
            "model_auto_compact_token_limit_scope",
            "model_context_window",
        ] {
            if let Some(v) = values.get(key) {
                data.insert(key.to_owned(), v.clone());
                sources.insert(key.to_owned(), src.to_owned());
            }
        }
    };

    apply(&base, &file.display().to_string());

    let profile = args
        .launch
        .and_then(|l| l.profile.as_deref())
        .or_else(|| base.get("profile").and_then(Value::as_str));
    if let Some(prof) = profile
        && RE_PROFILE.is_match(prof)
    {
        if let Some(prof_tbl) = base
            .get("profiles")
            .and_then(Value::as_object)
            .and_then(|p| p.get(prof))
            .and_then(Value::as_object)
        {
            apply(prof_tbl, &format!("{}: profiles.{prof}", file.display()));
        }
        let prof_file = root.join(format!("{prof}.config.toml"));
        let prof_doc = read_optional_doc(&prof_file, &mut warnings, true);
        apply(&prof_doc, &prof_file.display().to_string());
    }

    if !args.cwd.is_empty() {
        let mut ancestors = Vec::new();
        let mut dir = PathBuf::from(args.cwd);
        loop {
            ancestors.push(dir.clone());
            match dir.parent() {
                Some(p) if p != dir => dir = p.to_path_buf(),
                _ => break,
            }
        }
        ancestors.reverse();
        let mut trusted = false;
        let projects = base.get("projects").and_then(Value::as_object);
        for d in ancestors {
            let key = d.display().to_string();
            if let Some(trust) = projects
                .and_then(|p| p.get(&key))
                .and_then(Value::as_object)
                .and_then(|m| m.get("trust_level"))
                .and_then(Value::as_str)
            {
                trusted = trust == "trusted";
            }
            if !trusted {
                continue;
            }
            let local = d.join(".codex").join("config.toml");
            if local.exists() {
                let doc = read_optional_doc(&local, &mut warnings, true);
                apply(&doc, &local.display().to_string());
            }
        }
    }

    if let Some(launch) = args.launch {
        apply(&launch.overrides, "Codex launch -c overrides");
    }
    if let Some(rt) = args.runtime {
        apply(rt, "Codex session runtime metadata");
    }

    let capacity = args
        .capacity
        .or_else(|| token_number(data.get("model_context_window")));
    let limit = token_number(data.get("model_auto_compact_token_limit")).filter(|&n| n > 0);
    if limit.is_none() {
        warnings.push(
            "Runtime auto-compaction default is not recorded; showing the reported model window as an estimate"
                .to_owned(),
        );
    }
    if args.launch.is_none() {
        warnings.push(
            "Saved Codex settings; launch/profile overrides may differ from this running session"
                .to_owned(),
        );
    }

    let limit_source = sources
        .get("model_auto_compact_token_limit")
        .cloned()
        .unwrap_or_default();
    let accuracy = if limit.is_none() {
        Accuracy::Estimated
    } else if limit_source == "Codex session runtime metadata" {
        Accuracy::Reported
    } else {
        Accuracy::Configured
    };
    let scope = if data
        .get("model_auto_compact_token_limit_scope")
        .and_then(Value::as_str)
        == Some("body_after_prefix")
    {
        BudgetScope::BodyAfterPrefix
    } else {
        BudgetScope::Total
    };

    SettingsResult {
        capacity,
        warnings,
        budget: Budget {
            tokens: limit.or(capacity),
            source: if limit.is_none() {
                "Reported model window; auto-compaction threshold unavailable".to_owned()
            } else {
                limit_source
            },
            accuracy,
            scope,
            disabled: None,
            prefix_tokens: None,
        },
    }
}
