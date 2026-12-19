use crate::config_io::{LoadedConfig, undo_config, write_config};
use crate::install::install_hud;
use crate::paths::{ClaudePaths, LogicPaths};
use crate::probes::{ProbeRunner, ReplayProbeRunner};
use crate::state::read_heartbeat;
use crate::{RenderOutput, RenderSources, render_stdin};
use chrono::{DateTime, Utc};
use lens_hud_core::{
    HudConfig, StdinData, check_value, config_key, config_keys, merge_config, merge_overrides,
    schema_lines,
};
use lens_types::ansi::{strip_ansi, text_width};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

const FILE_KEYS: &[&str] = &[
    "display.externalUsagePath",
    "display.externalUsageWritePath",
];
const ALWAYS_EXPECTED: &[&str] = &[
    "exit 0",
    "only safe escapes",
    "no line wider than columns",
    "every line closes its OSC 8 link",
];

static RE_BEARER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(Bearer)\s+["']?[^"'\s]+"#).unwrap_or_else(|_| unreachable!())
});
static RE_AUTH_HDR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(Authorization\s*:\s*)["']?[^"'\s]+"#).unwrap_or_else(|_| unreachable!())
});
static RE_SECRET_KV: LazyLock<Regex> = LazyLock::new(|| {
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

static EXPECT_PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"^exit 0$",
        r"^finishes within \d+ms$",
        r"^at most \d+ lines$",
        r"^no line wider than columns$",
        r"^every line closes its OSC 8 link$",
        r"^only safe escapes$",
        r"^no lone surrogate$",
        r"(?s)^contains .+$",
        r"(?s)^lacks .+$",
    ]
    .into_iter()
    .map(|p| Regex::new(p).unwrap_or_else(|_| unreachable!()))
    .collect()
});

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub lines: Vec<String>,
    pub failed: bool,
    pub json_only: bool,
}

fn fail(lines: Vec<String>) -> CommandOutput {
    CommandOutput {
        lines,
        failed: true,
        json_only: false,
    }
}

fn parse_args(args: &[String]) -> (HashMap<String, Vec<String>>, Vec<String>) {
    let mut flags: HashMap<String, Vec<String>> = HashMap::new();
    let mut words = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !arg.starts_with("--") {
            words.push(arg.clone());
            i += 1;
            continue;
        }
        let takes_val = i + 1 < args.len() && !args[i + 1].starts_with("--");
        let val = if takes_val {
            i += 1;
            args[i].clone()
        } else {
            String::new()
        };
        flags.entry(arg.clone()).or_default().push(val);
        i += 1;
    }
    (flags, words)
}

fn set_path(target: &mut Map<String, Value>, key: &str, value: Value) {
    let parts: Vec<&str> = key.split('.').collect();
    if parts.is_empty() {
        return;
    }
    let mut node = target;
    for part in &parts[..parts.len() - 1] {
        let entry = node
            .entry((*part).to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        if let Some(obj) = entry.as_object_mut() {
            node = obj;
        } else {
            return;
        }
    }
    if let Some(last) = parts.last() {
        node.insert((*last).to_owned(), value);
    }
}

fn get_path<'a>(source: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    let mut parts = key.split('.');
    let first = parts.next()?;
    let mut cur = source.get(first)?;
    for part in parts {
        cur = cur.as_object()?.get(part)?;
    }
    Some(cur)
}

fn parse_value(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

fn parse_assignments(pairs: &[String]) -> (Vec<String>, Vec<(String, Value)>) {
    let mut problems = Vec::new();
    let mut assignments = Vec::new();
    for pair in pairs {
        let Some(at) = pair.find('=') else {
            problems.push(format!("{:?} is not key=value", pair));
            continue;
        };
        if at == 0 {
            problems.push(format!("{:?} is not key=value", pair));
            continue;
        }
        let key = pair[..at].trim().to_owned();
        let val = parse_value(&pair[at + 1..]);
        if FILE_KEYS.contains(&key.as_str()) {
            problems.push(format!(
                "{key} names a file the HUD reads or writes, so only the user sets it, by editing config.json"
            ));
            continue;
        }
        if let Some(prob) = check_value(&key, &val) {
            problems.push(prob);
        } else {
            assignments.push((key, val));
        }
    }
    (problems, assignments)
}

pub fn redact_command(command: &str) -> String {
    let s1 = RE_BEARER.replace_all(command, "$1 [REDACTED]");
    let s2 = RE_AUTH_HDR.replace_all(&s1, "$1[REDACTED]");
    let s3 = RE_SECRET_KV.replace_all(&s2, "$1$2[REDACTED]");
    let s4 = RE_SK.replace_all(&s3, "sk-[REDACTED]");
    let s5 = RE_GH.replace_all(&s4, "[GITHUB_TOKEN_REDACTED]");
    let preview = RE_WS.replace_all(&s5, " ").trim().to_owned();
    if preview.chars().count() > 160 {
        let cut: String = preview.chars().take(157).collect();
        format!("{cut}...")
    } else {
        preview
    }
}

fn read_json_obj(path: &Path) -> Option<Map<String, Value>> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let val: Value = serde_json::from_str(trimmed).ok()?;
    val.as_object().cloned()
}

fn merge_deep(base: &Value, patch: &Value) -> Value {
    match (base.as_object(), patch.as_object()) {
        (Some(b), Some(p)) => {
            let mut out = b.clone();
            for (k, pv) in p {
                let merged = match out.get(k) {
                    Some(bv) => merge_deep(bv, pv),
                    None => pv.clone(),
                };
                out.insert(k.clone(), merged);
            }
            Value::Object(out)
        }
        _ => patch.clone(),
    }
}

fn scratch_dir(data_dir: &Path) -> PathBuf {
    let dir = data_dir.join("preview");
    let _ = fs::remove_dir_all(&dir);
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn mask_text(text: &str) -> String {
    let mut out = String::new();
    for g in text.graphemes(true) {
        if g == "/" || g == "\\" {
            out.push_str(g);
        } else {
            let w = text_width(g, false);
            if w >= 2 {
                out.push('全');
            } else {
                for _ in 0..w {
                    out.push('x');
                }
            }
        }
    }
    out
}

pub fn scrub_stdin(val: &Value, path_key: &str) -> Value {
    const KEPT: &[&str] = &[
        "version",
        "model.id",
        "model.display_name",
        "effort.level",
        "prompt_cache.ttl",
        "workspace.repo.host",
    ];
    match val {
        Value::Array(arr) => Value::Array(
            arr.iter()
                .map(|item| scrub_stdin(item, &format!("{path_key}.*")))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let child_key = if path_key.is_empty() {
                    k.clone()
                } else {
                    format!("{path_key}.{k}")
                };
                out.insert(k.clone(), scrub_stdin(v, &child_key));
            }
            Value::Object(out)
        }
        Value::String(s) if !KEPT.contains(&path_key) => Value::String(mask_text(s)),
        _ => val.clone(),
    }
}

pub fn scrub_config(config: &HudConfig) -> Map<String, Value> {
    let mut out = Map::new();
    let Ok(Value::Object(cfg_map)) = serde_json::to_value(config) else {
        return out;
    };
    for entry in config_keys() {
        let Some(val) = get_path(&cfg_map, &entry.key) else {
            continue;
        };
        if val == &entry.default {
            continue;
        }
        let mask_value = |item: &Value| -> Value {
            match item.as_str() {
                Some(s) => Value::String(mask_text(s)),
                None => item.clone(),
            }
        };
        let scrubbed = if entry.free_text {
            match val {
                Value::Array(arr) => Value::Array(arr.iter().map(mask_value).collect()),
                other => mask_value(other),
            }
        } else {
            val.clone()
        };
        set_path(&mut out, &entry.key, scrubbed);
    }
    out
}

fn sample_stdin_value() -> Value {
    json!({
        "cwd": "/home/user/my-project",
        "model": { "id": "claude-opus-5-5", "display_name": "Opus 5.5" },
        "version": "2.1.310",
        "context_window": {
            "context_window_size": 200_000,
            "used_percentage": 45,
            "remaining_percentage": 55,
            "total_input_tokens": 90_000,
            "total_output_tokens": 1_200,
            "current_usage": {
                "input_tokens": 8_000,
                "output_tokens": 1_200,
                "cache_creation_input_tokens": 2_000,
                "cache_read_input_tokens": 80_000
            }
        },
        "cost": {
            "total_cost_usd": 1.23,
            "total_duration_ms": 3_600_000,
            "total_api_duration_ms": 600_000,
            "total_lines_added": 156,
            "total_lines_removed": 23
        }
    })
}

pub fn doctor_report(
    claude_paths: &ClaudePaths,
    logic_paths: &LogicPaths,
    loaded: &LoadedConfig,
    now_ms: i64,
) -> Value {
    type SettingsEntry = (&'static str, PathBuf, Option<Map<String, Value>>);
    let mut settings_list: Vec<SettingsEntry> = Vec::new();
    if let Some(proj) = &logic_paths.project {
        settings_list.push((
            "local",
            proj.local_settings.clone(),
            read_json_obj(&proj.local_settings),
        ));
        if let Some(ps) = &proj.settings {
            settings_list.push(("project", ps.clone(), read_json_obj(ps)));
        }
    }
    settings_list.push((
        "user",
        logic_paths.user.settings.clone(),
        read_json_obj(&logic_paths.user.settings),
    ));

    let status_source = settings_list.iter().find(|(_, _, val)| {
        val.as_ref()
            .and_then(|m| m.get("statusLine"))
            .is_some_and(Value::is_object)
    });
    let command = status_source
        .and_then(|(_, _, val)| val.as_ref())
        .and_then(|m| m.get("statusLine"))
        .and_then(Value::as_object)
        .and_then(|sl| sl.get("command"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let kind = if command.is_empty() {
        "none"
    } else if command.contains("context-lens")
        || command.contains("statusline.mjs")
        || command.contains("statusline.cmd")
    {
        "context-lens"
    } else {
        "other"
    };

    let hooks_off = settings_list
        .iter()
        .find(|(_, _, val)| {
            val.as_ref()
                .and_then(|m| m.get("disableAllHooks"))
                .is_some_and(Value::is_boolean)
        })
        .filter(|(_, _, val)| {
            val.as_ref()
                .and_then(|m| m.get("disableAllHooks"))
                .and_then(Value::as_bool)
                == Some(true)
        });

    let beat = read_heartbeat(claude_paths);
    let mut findings: Vec<String> = Vec::new();
    if kind == "none" {
        findings.push("No statusLine is set. Fix: `context-lens hud install`.".to_owned());
    }
    if kind == "other" {
        findings.push(format!(
            "statusLine runs another command ({}). Fix: ask the user, then `context-lens hud install --replace`.",
            redact_command(command)
        ));
    }
    if let Some((scope, file, _)) = hooks_off {
        findings.push(format!(
            "disableAllHooks is true in {scope} settings ({}), which also turns the status line off. Fix: ask the user before changing it.",
            file.display()
        ));
    }
    if kind == "context-lens" && beat.is_none() {
        findings.push(
            "Claude Code hasn't run the HUD yet. Fix: send any message; if it stays blank, `context-lens hud install` again."
                .to_owned(),
        );
    }
    if let Some(b) = &beat
        && let Some(outcome) = b.get("outcome").and_then(Value::as_str)
        && outcome != "ok"
    {
        findings.push(format!("The last render failed: {outcome}"));
    }
    for prob in &loaded.problems {
        findings.push(format!(
            "{prob}. Fix: `context-lens hud set` a valid value (`context-lens hud schema <key>` says what it takes)."
        ));
    }
    if findings.is_empty() {
        findings.push("None. The HUD is set up and rendering.".to_owned());
    }

    let exe_path = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let last_render = beat.as_ref().map(|b| {
        let at = b.get("at").and_then(Value::as_i64).unwrap_or(now_ms);
        json!({
            "secondsAgo": ((now_ms - at) as f64 / 1000.0).round() as i64,
            "runtime": b.get("runtime").cloned().unwrap_or(Value::Null),
            "path": b.get("path").cloned().unwrap_or(Value::Null),
            "outcome": b.get("outcome").cloned().unwrap_or(Value::Null),
            "columns": b.get("columns").cloned().unwrap_or(Value::Null),
        })
    });
    let status_line_json = match status_source {
        Some((scope, file, _)) => json!({
            "scope": scope,
            "file": file.display().to_string(),
            "kind": kind,
            "command": redact_command(command),
        }),
        None => json!({ "kind": "none" }),
    };

    json!({
        "runtime": {
            "name": "rust",
            "version": env!("CARGO_PKG_VERSION"),
            "path": exe_path,
            "supported": true,
        },
        "plugin": {
            "version": env!("CARGO_PKG_VERSION"),
        },
        "lastRender": last_render,
        "statusLine": status_line_json,
        "config": {
            "path": claude_paths.config_path.display().to_string(),
            "problems": loaded.problems,
        },
        "findings": findings,
    })
}

fn cmd_doctor(
    claude_paths: &ClaudePaths,
    logic_paths: &LogicPaths,
    loaded: &LoadedConfig,
    now_ms: i64,
) -> CommandOutput {
    let payload = doctor_report(claude_paths, logic_paths, loaded, now_ms);
    let pretty = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned());
    CommandOutput {
        lines: pretty.lines().map(ToOwned::to_owned).collect(),
        failed: false,
        json_only: true,
    }
}

fn cmd_preview(
    args: &[String],
    claude_paths: &ClaudePaths,
    logic_paths: &LogicPaths,
    loaded: &LoadedConfig,
    probes: &dyn ProbeRunner,
    env: &HashMap<String, String>,
    now_ms: i64,
) -> CommandOutput {
    let (flags, _) = parse_args(args);
    let set_pairs = flags.get("--set").cloned().unwrap_or_default();
    let (problems, assignments) = parse_assignments(&set_pairs);
    if !problems.is_empty() {
        return fail(problems);
    }

    let beat = read_heartbeat(claude_paths);
    let last = flags.contains_key("--last");
    let beat_stdin = beat
        .as_ref()
        .and_then(|b| b.get("stdin"))
        .filter(|v| v.is_object())
        .cloned();
    if last && beat_stdin.is_none() {
        return fail(vec![
            "No real render to replay yet: Claude Code hasn't run the HUD since it was installed."
                .to_owned(),
        ]);
    }

    let state_raw = flags
        .get("--state")
        .and_then(|v| v.last())
        .filter(|s| !s.is_empty())
        .map(String::as_str)
        .unwrap_or("{}");
    let Ok(state_val) = serde_json::from_str::<Value>(state_raw) else {
        return fail(vec![
            r#"--state must be JSON, such as '{"context_window":{"used_percentage":90}}'"#
                .to_owned(),
        ]);
    };

    let beat_cols = beat
        .as_ref()
        .and_then(|b| b.get("columns"))
        .and_then(Value::as_i64);
    let width: usize = match flags.get("--width").and_then(|v| v.last()) {
        Some(w_str) => match w_str.parse::<i64>() {
            Ok(w) if (10..=1000).contains(&w) => w as usize,
            _ => {
                return fail(vec![
                    "--width must be a whole number from 10 to 1000".to_owned(),
                ]);
            }
        },
        None => {
            let def = beat_cols.unwrap_or(100);
            if (10..=1000).contains(&def) {
                def as usize
            } else {
                100
            }
        }
    };

    let mut base = loaded.base.clone();
    for (k, v) in assignments {
        set_path(&mut base, &k, v);
    }
    let merged = merge_overrides(&base, &loaded.r#override);
    let config = merge_config(&merged);

    let base_stdin = if last {
        beat_stdin.unwrap_or_else(sample_stdin_value)
    } else {
        sample_stdin_value()
    };
    let merged_stdin = merge_deep(&base_stdin, &state_val);
    let stdin: StdinData = serde_json::from_value(merged_stdin).unwrap_or_default();

    let empty_probes = ReplayProbeRunner::empty();
    let active_probes: &dyn ProbeRunner = if last { probes } else { &empty_probes };
    let out: RenderOutput = render_stdin(
        &stdin,
        &config,
        RenderSources {
            probes: active_probes,
            files: last,
            paths: logic_paths,
            data_dir: &scratch_dir(&logic_paths.data),
            now_ms,
            columns: Some(width),
            context_budget: None,
            env,
        },
    );

    let mut lines = vec![format!(
        "Preview at {width} columns, {}:",
        if last {
            "replaying the last real render"
        } else {
            "with a sample session"
        }
    )];
    lines.extend(out.lines.into_iter().map(|l| strip_ansi(&l)));
    CommandOutput {
        lines,
        failed: false,
        json_only: false,
    }
}

fn cmd_set(args: &[String], claude_paths: &ClaudePaths, loaded: &LoadedConfig) -> CommandOutput {
    if args.first().map(String::as_str) == Some("--undo") {
        return match undo_config(claude_paths) {
            Ok(()) => CommandOutput {
                lines: vec!["Restored config.json from before the last `hud set`.".to_owned()],
                failed: false,
                json_only: false,
            },
            Err(e) => fail(vec![format!("context-lens set: {e}")]),
        };
    }
    if args.is_empty() {
        return fail(vec![
            "Usage: hud set key=value [key=value...], or hud set --undo".to_owned(),
        ]);
    }
    if let Some(unreadable) = &loaded.base_unreadable {
        return fail(vec![format!(
            "{unreadable}, so set would lose what is in it. Fix or move it first. Nothing was changed."
        )]);
    }
    let (problems, assignments) = parse_assignments(args);
    if !problems.is_empty() {
        let mut lines = problems;
        lines.push("Nothing was changed.".to_owned());
        return fail(lines);
    }

    let merged_before = merge_overrides(&loaded.base, &loaded.r#override);
    let mut next_base = loaded.base.clone();
    let mut lines = Vec::new();
    for (key, val) in assignments {
        let was = get_path(&merged_before, &key)
            .cloned()
            .or_else(|| config_key(&key).map(|m| m.default))
            .unwrap_or(Value::Null);
        set_path(&mut next_base, &key, val.clone());
        let shadowed = if get_path(&loaded.r#override, &key).is_some() {
            " context-lens.json also sets it, and its value wins."
        } else {
            ""
        };
        let val_json = serde_json::to_string(&val).unwrap_or_default();
        let was_json = serde_json::to_string(&was).unwrap_or_default();
        lines.push(format!(
            "Set {key} = {val_json} (was {was_json}).{shadowed}"
        ));
    }
    if let Err(e) = write_config(claude_paths, &Value::Object(next_base)) {
        return fail(vec![format!("context-lens set: {e}")]);
    }
    lines.push("`hud set --undo` puts it back.".to_owned());
    CommandOutput {
        lines,
        failed: false,
        json_only: false,
    }
}

fn cmd_report(
    args: &[String],
    claude_paths: &ClaudePaths,
    logic_paths: &LogicPaths,
    loaded: &LoadedConfig,
    env: &HashMap<String, String>,
) -> CommandOutput {
    let beat = read_heartbeat(claude_paths);
    let Some(beat) = beat else {
        return fail(vec![
            "No render to report yet: Claude Code hasn't run the HUD since it was installed. Use `hud doctor`."
                .to_owned(),
        ]);
    };
    let Some(raw_stdin) = beat.get("stdin").filter(|v| v.is_object()) else {
        return fail(vec![
            "No render to report yet: Claude Code hasn't run the HUD since it was installed. Use `hud doctor`."
                .to_owned(),
        ]);
    };

    let (flags, _) = parse_args(args);
    let wanted = flags.get("--expect").cloned().unwrap_or_default();
    let unknown: Vec<String> = wanted
        .iter()
        .filter(|w| !EXPECT_PATTERNS.iter().any(|p| p.is_match(w)))
        .map(|w| format!("{w:?}"))
        .collect();
    if !unknown.is_empty() {
        return fail(vec![format!(
            "Not in the case vocabulary: {}",
            unknown.join(", ")
        )]);
    }

    let scrubbed_stdin_val = scrub_stdin(raw_stdin, "");
    let scrubbed_cfg_map = scrub_config(&loaded.config);
    let columns = beat
        .get("columns")
        .and_then(Value::as_u64)
        .map(|c| c as usize)
        .unwrap_or(100);
    let beat_at = beat.get("at").and_then(Value::as_i64).unwrap_or(0);

    let mut expect_seen = HashSet::new();
    let mut expect_list = Vec::new();
    for &w in ALWAYS_EXPECTED {
        if expect_seen.insert(w.to_owned()) {
            expect_list.push(w.to_owned());
        }
    }
    for w in wanted {
        if expect_seen.insert(w.clone()) {
            expect_list.push(w);
        }
    }

    let note = flags.get("--note").map(|v| v.join(" ")).unwrap_or_default();
    let tz_name = iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned());
    let now_iso = DateTime::<Utc>::from_timestamp_millis(beat_at)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default();

    let test_case = json!({
        "note": note,
        "columns": columns,
        "stdin": scrubbed_stdin_val,
        "expect": expect_list,
        "config": scrubbed_cfg_map,
        "versions": {
            "claudeCode": raw_stdin.get("version").and_then(Value::as_str),
            "runtime": beat.get("runtime").and_then(Value::as_str),
            "hud": env!("CARGO_PKG_VERSION"),
        },
        "platform": std::env::consts::OS,
        "tz": tz_name,
        "now": now_iso,
    });

    let stdin_data: StdinData = serde_json::from_value(scrubbed_stdin_val).unwrap_or_default();
    let cfg = merge_config(&scrubbed_cfg_map);
    let empty_probes = ReplayProbeRunner::empty();
    let actual = render_stdin(
        &stdin_data,
        &cfg,
        RenderSources {
            probes: &empty_probes,
            files: false,
            paths: logic_paths,
            data_dir: &scratch_dir(&logic_paths.data),
            now_ms: beat_at,
            columns: Some(columns),
            context_budget: None,
            env,
        },
    );

    let actual_plain: Vec<String> = actual.lines.into_iter().map(|l| strip_ansi(&l)).collect();
    let payload = json!({ "case": test_case, "actual": actual_plain });
    let pretty = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_owned());
    CommandOutput {
        lines: pretty.lines().map(ToOwned::to_owned).collect(),
        failed: false,
        json_only: true,
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_hud_subcommand(
    name: &str,
    args: &[String],
    claude_paths: &ClaudePaths,
    logic_paths: &LogicPaths,
    loaded: &LoadedConfig,
    probes: &dyn ProbeRunner,
    env: &HashMap<String, String>,
    now_ms: i64,
) -> CommandOutput {
    match name {
        "doctor" => cmd_doctor(claude_paths, logic_paths, loaded, now_ms),
        "schema" => CommandOutput {
            lines: schema_lines(args),
            failed: false,
            json_only: false,
        },
        "preview" => cmd_preview(args, claude_paths, logic_paths, loaded, probes, env, now_ms),
        "set" => cmd_set(args, claude_paths, loaded),
        "report" => cmd_report(args, claude_paths, logic_paths, loaded, env),
        "install" => match install_hud(&claude_paths.config_dir, args, env, None) {
            Ok(report) => {
                let pretty =
                    serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_owned());
                CommandOutput {
                    lines: pretty.lines().map(ToOwned::to_owned).collect(),
                    failed: false,
                    json_only: true,
                }
            }
            Err(e) => fail(vec![format!("context-lens install: {e}")]),
        },
        _ => fail(vec![format!("Unknown command {name}")]),
    }
}
