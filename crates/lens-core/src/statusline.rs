use crate::sessions::{
    SessionFile, capture_claude, claude_launch_settings, metadata_mtime_ms, valid_id,
};
use crate::settings::{ClaudeSettingsArgs, resolve_claude_settings};
use crate::snapshot::{SessionCollector, SnapshotOptions};
use crate::terminal::render_lens_lines;
use chrono::{DateTime, Utc};
use lens_hud_core::StdinData;
use lens_hud_core::config::DisplayConfig;
use lens_hud_core::parsers::format_auth_segment;
use lens_hud_runtime::HudLensHooks;
use lens_hud_runtime::auth::read_auth_info;
use lens_hud_runtime::paths::{UserSettings, current_env_map};
use lens_types::{Accuracy, Client, SessionInfo};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

pub fn capture_statusline_hook(
    raw_val: &Value,
    show_terminal: bool,
    hud_window: Option<u64>,
    claude_json: &Path,
    settings: &UserSettings,
) -> Option<u64> {
    let stdin: StdinData = serde_json::from_value(raw_val.clone()).ok()?;
    let launch = claude_launch_settings();
    let env = current_env_map();
    let show_auth = settings.get_bool("display", "showAuth") == Some(true);
    let show_auth_user = settings.get_bool("display", "showAuthUser") == Some(true);
    let auth_user_full_email = settings.get_bool("display", "authUserFullEmail") == Some(true);
    let auth_user_length = settings
        .get("display", "authUserLength")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(8);

    let account = if show_auth || show_auth_user {
        let auth = read_auth_info(claude_json, &env);
        let auth_method = if show_auth { auth.method.clone() } else { None };
        let disp = DisplayConfig {
            show_auth: false,
            show_auth_user,
            auth_user_full_email,
            auth_user_length,
            ..Default::default()
        };
        let auth_user = format_auth_segment(Some(&auth), &disp);
        Some((auth_method, auth_user))
    } else {
        None
    };

    capture_claude(&stdin, launch.as_ref(), hud_window, account);
    if !show_terminal {
        return None;
    }

    let cwd = stdin
        .workspace
        .as_ref()
        .and_then(|w| w.project_dir.as_deref())
        .or(stdin.cwd.as_deref())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| {
            std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        });
    let model = stdin
        .model
        .as_ref()
        .and_then(|m| m.id.as_deref())
        .unwrap_or("");
    let capacity = stdin
        .context_window
        .as_ref()
        .and_then(|w| w.context_window_size)
        .filter(|&v| v.is_finite() && v > 0.0)
        .map(|v| v as u64);

    let resolved = resolve_claude_settings(ClaudeSettingsArgs {
        cwd: &cwd,
        model,
        capacity,
        env: &env,
        launch: launch.as_ref(),
        files: None,
        global_file: None,
    });
    (resolved.budget.accuracy == Accuracy::Configured)
        .then_some(resolved.budget.tokens)
        .flatten()
}

pub fn extended_statusline_hook(raw_val: &Value, columns: usize) -> Vec<String> {
    let Ok(stdin) = serde_json::from_value::<StdinData>(raw_val.clone()) else {
        return Vec::new();
    };
    let Some(sid) = stdin.session_id_str().filter(|s| valid_id(s)) else {
        return Vec::new();
    };
    let Some(file) = stdin.transcript_path.as_deref().filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let Ok(stat) = fs::metadata(file) else {
        return Vec::new();
    };
    let mtime_ms = metadata_mtime_ms(&stat);
    let updated_at = DateTime::<Utc>::from_timestamp_millis(mtime_ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let sf = SessionFile {
        info: SessionInfo {
            client: Client::Claude,
            id: sid,
            cwd: stdin.cwd.unwrap_or_default(),
            model: stdin.model.and_then(|m| m.id).unwrap_or_default(),
            updated_at,
            parent_id: None,
            title: None,
            surface: None,
            model_name: None,
        },
        file: PathBuf::from(file),
        size: stat.len(),
        mtime_ms,
        last_user_at: None,
    };
    let mut collector = SessionCollector::default();
    match collector.snapshot(&sf, &SnapshotOptions::default()) {
        Ok(snapshot) => render_lens_lines(&snapshot, columns),
        Err(_) => Vec::new(),
    }
}

pub fn hud_lens_hooks() -> HudLensHooks<'static> {
    HudLensHooks {
        capture_statusline: Some(&capture_statusline_hook),
        extended_statusline: Some(&extended_statusline_hook),
    }
}
