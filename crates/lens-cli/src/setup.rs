use anyhow::{Result, bail};
use chrono::Utc;
use lens_hud_runtime::paths::{current_env_map, resolve_claude_paths, set_file_mode_0600};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const SHELLS: &[&str] = &["posix", "gitbash", "powershell"];

static RE_BEARER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(Bearer)\s+["']?[^"'\s]+"#).unwrap_or_else(|_| unreachable!())
});
static RE_AUTH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(Authorization\s*:\s*)["']?[^"'\s]+"#).unwrap_or_else(|_| unreachable!())
});
static RE_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(token|api[_-]?key|secret|password|pass|auth)(=|:)\s*["']?[^"'\s]+"#)
        .unwrap_or_else(|_| unreachable!())
});
static RE_SK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bsk-[A-Za-z0-9_-]{8,}\b").unwrap_or_else(|_| unreachable!()));
static RE_GH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bgh[pousr]_[A-Za-z0-9_]{8,}\b").unwrap_or_else(|_| unreachable!())
});
static RE_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));
static RE_CONTEXT_LENS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)context[- ]lens").unwrap_or_else(|_| unreachable!()));

fn posix_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn build_command(
    shell: &str,
    exe: &Path,
    env: &std::collections::HashMap<String, String>,
) -> String {
    let exe_str = exe.display().to_string();
    match shell {
        "gitbash" => format!(r#"exec "{exe_str}" hud --statusline"#),
        "powershell" => {
            let sys_root = env
                .get("SystemRoot")
                .or_else(|| env.get("SYSTEMROOT"))
                .map(String::as_str)
                .unwrap_or(r"C:\Windows")
                .trim_end_matches(['\\', '/']);
            format!(r#"{sys_root}\System32\cmd.exe /d /s /c ""{exe_str}" hud --statusline""#)
        }
        _ => format!("{} hud --statusline", posix_quote(&exe_str)),
    }
}

fn read_settings(file: &Path) -> Result<Map<String, Value>> {
    if !file.exists() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(file)?;
    let trimmed = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw).trim();
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_str(trimmed)?;
    match val.as_object() {
        Some(obj) => Ok(obj.clone()),
        None => bail!("{} does not contain a JSON object", file.display()),
    }
}

fn redact(command: &str) -> String {
    let s = RE_BEARER.replace_all(command, "$1 [REDACTED]");
    let s = RE_AUTH.replace_all(&s, "$1[REDACTED]");
    let s = RE_SECRET.replace_all(&s, "$1$2[REDACTED]");
    let s = RE_SK.replace_all(&s, "sk-[REDACTED]");
    let s = RE_GH.replace_all(&s, "[GITHUB_TOKEN_REDACTED]");
    let collapsed = RE_WS.replace_all(&s, " ").trim().to_owned();
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() > 160 {
        format!("{}...", chars[..157].iter().collect::<String>())
    } else {
        collapsed
    }
}

fn write_atomic_preserving_mode(path: &Path, body: &str) -> Result<()> {
    let target = if path.exists() {
        fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    let prev_mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(&target)
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    };
    let temp = PathBuf::from(format!("{}.{}.tmp", target.display(), std::process::id()));
    fs::write(&temp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(mode) = prev_mode {
            let _ = fs::set_permissions(&temp, fs::Permissions::from_mode(mode));
        } else {
            set_file_mode_0600(&temp);
        }
    }
    #[cfg(not(unix))]
    set_file_mode_0600(&temp);
    fs::rename(&temp, &target)?;
    Ok(())
}

pub fn run_setup(argv: &[String]) -> Result<Value> {
    let Some(action) = argv.first().map(String::as_str) else {
        bail!("usage: context-lens setup inspect|install --shell posix|gitbash|powershell");
    };
    let rest = &argv[1..];
    let flag = |name: &str| -> Option<String> {
        let idx = rest.iter().position(|a| a == name)?;
        rest.get(idx + 1).cloned()
    };
    let shell = flag("--shell").unwrap_or_else(|| {
        let env = current_env_map();
        lens_hud_runtime::install::detect_shell(&env).to_owned()
    });
    if !matches!(action, "inspect" | "install") || !SHELLS.contains(&shell.as_str()) {
        bail!("usage: context-lens setup inspect|install --shell posix|gitbash|powershell");
    }

    let env = current_env_map();
    let claude = resolve_claude_paths(&env);
    let config_dir = claude.config_dir;
    let hud_dir = config_dir.join("plugins").join("context-lens");

    let exe = match flag("--entry") {
        Some(entry) => {
            let p = PathBuf::from(&entry);
            if !p.is_absolute() || !p.is_file() {
                bail!("--entry must be an existing absolute file path");
            }
            p
        }
        None => std::env::current_exe()?,
    };

    let settings_path = config_dir.join("settings.json");
    let mut settings = read_settings(&settings_path)?;
    let lens_path = config_dir.join("context-lens.json");
    let mut lens = read_settings(&lens_path)?;

    let command = build_command(&shell, &exe, &env);
    let existing = settings
        .get("statusLine")
        .and_then(Value::as_object)
        .and_then(|s| s.get("command"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let existing_kind = if existing.is_empty() {
        "none"
    } else if RE_CONTEXT_LENS.is_match(&existing) {
        "context-lens"
    } else {
        "other"
    };
    let show_terminal = rest.iter().any(|a| a == "--lens");

    let mut report = json!({
        "settingsPath": settings_path.display().to_string(),
        "command": command,
        "existing": existing_kind,
        "existingPreview": if existing.is_empty() { String::new() } else { redact(&existing) },
        "showTerminal": show_terminal,
    });

    if action == "inspect" {
        return Ok(report);
    }

    fs::create_dir_all(&hud_dir)?;

    if settings_path.exists() {
        let stamp = Utc::now().format("%Y%m%dT%H%M%S").to_string();
        let backup = PathBuf::from(format!("{}.bak.{stamp}", settings_path.display()));
        fs::copy(&settings_path, &backup)?;
        if let Some(obj) = report.as_object_mut() {
            obj.insert(
                "backupPath".to_owned(),
                Value::String(backup.display().to_string()),
            );
        }
    }

    if existing_kind == "other" {
        let prev = hud_dir.join("previous-statusline.txt");
        fs::write(&prev, &existing)?;
        set_file_mode_0600(&prev);
        if let Some(obj) = report.as_object_mut() {
            obj.insert(
                "previousCommandPath".to_owned(),
                Value::String(prev.display().to_string()),
            );
        }
    }

    let mut status_line = if existing_kind == "context-lens" {
        settings
            .get("statusLine")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    } else {
        Map::new()
    };
    status_line.insert("type".to_owned(), Value::String("command".to_owned()));
    status_line.insert("command".to_owned(), Value::String(command));
    settings.insert("statusLine".to_owned(), Value::Object(status_line));
    write_atomic_preserving_mode(
        &settings_path,
        &format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(settings))?
        ),
    )?;

    if lens_path.exists() {
        let backup = PathBuf::from(format!(
            "{}.bak.{}",
            lens_path.display(),
            Utc::now().timestamp_millis()
        ));
        fs::copy(&lens_path, &backup)?;
        if let Some(obj) = report.as_object_mut() {
            obj.insert(
                "lensBackupPath".to_owned(),
                Value::String(backup.display().to_string()),
            );
        }
    }
    let mut display = lens
        .get("display")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    display.insert("showTerminal".to_owned(), Value::Bool(show_terminal));
    display.insert("showLens".to_owned(), Value::Bool(show_terminal));
    lens.insert("display".to_owned(), Value::Object(display));
    write_atomic_preserving_mode(
        &lens_path,
        &format!("{}\n", serde_json::to_string_pretty(&Value::Object(lens))?),
    )?;
    if let Some(obj) = report.as_object_mut() {
        obj.insert(
            "lensConfigPath".to_owned(),
            Value::String(lens_path.display().to_string()),
        );
    }

    Ok(report)
}
