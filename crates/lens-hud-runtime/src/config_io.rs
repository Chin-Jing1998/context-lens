use crate::paths::{
    ClaudePaths, LogicPaths, create_dir_private, read_json_object_nofollow, set_file_mode_0600,
};
use anyhow::{Result, bail};
use lens_hud_core::{
    HudConfig, config_problems, has_safe_config_shape, merge_config, merge_overrides,
    migrate_legacy_layout,
};
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

const CAPABILITY_KEYS: &[&str] = &["externalUsagePath", "externalUsageWritePath"];

#[derive(Debug, Clone)]
pub struct LoadedConfig {
    pub config: HudConfig,
    pub base: Map<String, Value>,
    pub r#override: Map<String, Value>,
    pub problems: Vec<String>,
    pub base_unreadable: Option<String>,
}

enum FileReadOutcome {
    Missing,
    Valid(Map<String, Value>),
    Unreadable(String),
}

fn read_config_file(path: &Path, label: &str) -> FileReadOutcome {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return FileReadOutcome::Missing,
        Err(_) => return FileReadOutcome::Unreadable(format!("{label} could not be read")),
    };
    let trimmed = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let parsed: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => return FileReadOutcome::Unreadable(format!("{label} is not valid JSON")),
    };
    if !has_safe_config_shape(&parsed, 0) {
        return FileReadOutcome::Unreadable(format!("{label} is not a valid config object"));
    }
    match parsed.as_object() {
        Some(obj) => FileReadOutcome::Valid(obj.clone()),
        None => FileReadOutcome::Unreadable(format!("{label} is not a JSON object")),
    }
}

pub fn load_config_files(paths: &LogicPaths) -> LoadedConfig {
    let mut problems = Vec::new();
    let mut base_unreadable = None;

    let base = match read_config_file(&paths.config, "config.json") {
        FileReadOutcome::Missing => Map::new(),
        FileReadOutcome::Valid(obj) => obj,
        FileReadOutcome::Unreadable(msg) => {
            problems.push(msg.clone());
            base_unreadable = Some(msg);
            Map::new()
        }
    };

    let override_map = match read_config_file(&paths.override_path, "context-lens.json") {
        FileReadOutcome::Missing => Map::new(),
        FileReadOutcome::Valid(obj) => obj,
        FileReadOutcome::Unreadable(msg) => {
            problems.push(msg);
            Map::new()
        }
    };

    let merged_raw = merge_overrides(&base, &override_map);
    let migrated = migrate_legacy_layout(&merged_raw);
    problems.extend(config_problems(&migrated));
    let config = merge_config(&migrated);

    LoadedConfig {
        config,
        base,
        r#override: override_map,
        problems,
        base_unreadable,
    }
}

/// Writes through a symlink (e.g. dotfiles repo) atomically while preserving 0o600 permissions.
pub fn replace_file_private(file: &Path, text: &str) -> std::io::Result<()> {
    let target = if file.exists() {
        fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf())
    } else {
        file.to_path_buf()
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = Path::new(&format!("{}.{}.tmp", target.display(), std::process::id())).to_path_buf();
    fs::write(&tmp, text)?;
    set_file_mode_0600(&tmp);
    fs::rename(&tmp, &target)?;
    set_file_mode_0600(&target);
    Ok(())
}

/// Persists `hud set` output while preserving `externalUsagePath`/`externalUsageWritePath` from disk
/// and saving the previous `config.json` into `config.undo.json`.
pub fn write_config(paths: &ClaudePaths, config: &Value) -> Result<()> {
    let Some(obj) = config.as_object() else {
        bail!("not a config object");
    };
    let on_disk_display = read_json_object_nofollow(&paths.config_path, 64 * 1024)
        .and_then(|m| m.get("display").and_then(Value::as_object).cloned())
        .unwrap_or_default();

    let mut next = obj.clone();
    let mut display = next
        .remove("display")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    for key in CAPABILITY_KEYS {
        display.remove(*key);
        if let Some(existing) = on_disk_display.get(*key) {
            display.insert((*key).to_owned(), existing.clone());
        }
    }
    if !display.is_empty() {
        next.insert("display".to_owned(), Value::Object(display));
    }

    create_dir_private(&paths.hud_dir)?;
    let undo_content = fs::read_to_string(&paths.config_path).unwrap_or_else(|_| "{}\n".to_owned());
    fs::write(&paths.undo_path, undo_content)?;
    set_file_mode_0600(&paths.undo_path);

    let serialized = format!("{}\n", serde_json::to_string_pretty(&Value::Object(next))?);
    replace_file_private(&paths.config_path, &serialized)?;
    Ok(())
}

/// `hud set --undo`: swaps `config.json` with `config.undo.json`.
pub fn undo_config(paths: &ClaudePaths) -> Result<()> {
    let previous = fs::read_to_string(&paths.undo_path)?;
    let current = fs::read_to_string(&paths.config_path).unwrap_or_else(|_| "{}\n".to_owned());
    replace_file_private(&paths.config_path, &previous)?;
    fs::write(&paths.undo_path, current)?;
    set_file_mode_0600(&paths.undo_path);
    Ok(())
}
