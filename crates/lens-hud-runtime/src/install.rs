use anyhow::{Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const SHELLS: &[&str] = &["posix", "gitbash", "powershell"];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReport {
    pub settings_path: String,
    pub shell: String,
    pub command: String,
    pub replaced: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_command_path: Option<String>,
}

pub fn detect_shell(env: &HashMap<String, String>) -> &'static str {
    if !cfg!(windows) {
        return "posix";
    }
    let has_msystem = env.get("MSYSTEM").is_some_and(|v| !v.is_empty());
    let has_bash = env
        .get("SHELL")
        .is_some_and(|v| v.to_ascii_lowercase().contains("bash"));
    if has_msystem || has_bash {
        "gitbash"
    } else {
        "powershell"
    }
}

fn posix_quote(val: &str) -> String {
    format!("'{}'", val.replace('\'', r"'\''"))
}

fn build_statusline_command(shell: &str, exe: &Path, env: &HashMap<String, String>) -> String {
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

/// Installs the pure-Rust `context-lens hud --statusline` command into Claude Code's `settings.json`.
/// Smoothly migrates legacy `statusline.mjs` / `statusline.cmd` commands without requiring `--replace`.
pub fn install_hud(
    config_dir: &Path,
    argv: &[String],
    env: &HashMap<String, String>,
    executable: Option<&Path>,
) -> Result<InstallReport> {
    let mut shell_arg: Option<String> = None;
    let mut replace = false;
    let mut i = 0;
    while i < argv.len() {
        if argv[i] == "--shell" {
            shell_arg = argv.get(i + 1).cloned();
            i += 2;
            continue;
        }
        if let Some(rest) = argv[i].strip_prefix("--shell=") {
            shell_arg = Some(rest.to_owned());
        } else if argv[i] == "--replace" {
            replace = true;
        }
        i += 1;
    }

    let shell = shell_arg.unwrap_or_else(|| detect_shell(env).to_owned());
    if !SHELLS.contains(&shell.as_str()) {
        bail!("--shell must be one of {}", SHELLS.join(", "));
    }

    let exe_path: PathBuf = match executable {
        Some(p) => p.to_path_buf(),
        None => std::env::current_exe()?,
    };

    let hud_dir = config_dir.join("plugins").join("context-lens");
    let settings_path = config_dir.join("settings.json");
    let mut settings = read_settings(&settings_path)?;
    let command = build_statusline_command(&shell, &exe_path, env);

    let existing = settings
        .get("statusLine")
        .and_then(Value::as_object)
        .and_then(|m| m.get("command"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    let is_ours = existing.contains("context-lens")
        || existing.contains("statusline.mjs")
        || existing.contains("statusline.cmd");
    let replaced = if existing.is_empty() {
        "none"
    } else if is_ours {
        "context-lens"
    } else {
        "other"
    };

    if replaced == "other" && !replace {
        bail!(
            "statusLine already runs another command. Ask the user, then run install --replace (settings.json is backed up first)."
        );
    }

    fs::create_dir_all(&hud_dir)?;
    // Clean up obsolete legacy JS/CMD statusline wrappers when migrating.
    for legacy in ["statusline.mjs", "statusline.cmd"] {
        let legacy_path = hud_dir.join(legacy);
        if legacy_path.exists() {
            let _ = fs::remove_file(legacy_path);
        }
    }

    let mut report = InstallReport {
        settings_path: settings_path.display().to_string(),
        shell,
        command: command.clone(),
        replaced: replaced.to_owned(),
        backup_path: None,
        previous_command_path: None,
    };

    if settings_path.exists() {
        let stamp = Utc::now().format("%Y%m%dT%H%M%S");
        let backup = PathBuf::from(format!("{}.bak.{stamp}", settings_path.display()));
        fs::copy(&settings_path, &backup)?;
        report.backup_path = Some(backup.display().to_string());
    }

    if replaced == "other" {
        let prev = hud_dir.join("previous-statusline.txt");
        fs::write(&prev, &existing)?;
        crate::paths::set_file_mode_0600(&prev);
        report.previous_command_path = Some(prev.display().to_string());
    }

    let mut status_line = if replaced == "context-lens" {
        settings
            .get("statusLine")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    } else {
        Map::new()
    };
    status_line.insert("type".to_owned(), json!("command"));
    status_line.insert("command".to_owned(), json!(command));
    settings.insert("statusLine".to_owned(), Value::Object(status_line));

    let target = if settings_path.exists() {
        fs::canonicalize(&settings_path).unwrap_or_else(|_| settings_path.clone())
    } else {
        settings_path.clone()
    };
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }

    #[cfg(unix)]
    let existing_mode = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(&target)
            .map(|m| m.permissions().mode() & 0o777)
            .unwrap_or(0o600)
    };

    let tmp = PathBuf::from(format!("{}.{}.tmp", target.display(), std::process::id()));
    let body = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(settings))?
    );
    fs::write(&tmp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(existing_mode));
    }
    fs::rename(&tmp, &target)?;

    Ok(report)
}
