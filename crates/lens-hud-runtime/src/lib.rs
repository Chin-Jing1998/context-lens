pub mod auth;
pub mod commands;
pub mod config_io;
pub mod config_reader;
pub mod install;
pub mod paths;
pub mod probes;
pub mod state;
pub mod stdin_io;
pub mod transcript;

use crate::auth::read_auth_info;
use crate::commands::{CommandOutput, run_hud_subcommand};
use crate::config_io::load_config_files;
use crate::config_reader::{ConfigCounts, count_configs};
use crate::paths::{
    LogicPaths, UserSettings, current_env_map, get_terminal_width, logic_paths, now_ms,
    prepare_data_dir, resolve_claude_paths, resolve_clock_config, resolve_usage_paths,
};
use crate::probes::{
    ProbeRunner, SystemProbeRunner, parse_usage_target, probes_to_start, resolve_memory_usage,
    resolve_vcs_status, write_usage_snapshot,
};
use crate::state::{get_cost_totals, get_output_speed, read_heartbeat, write_heartbeat};
use crate::stdin_io::{is_hud_disabled, read_process_stdin};
use crate::transcript::{add_subagent_efforts, parse_transcript};
use lens_hud_core::config::{LineLayoutType, ModelSourceMode};
use lens_hud_core::parsers::{
    WrittenSnapshot, external_usage_snapshot, extra_cmd_label, get_usage_from_stdin,
    is_context_unreported, resolve_usage,
};
use lens_hud_core::render::activity::shown_agents;
use lens_hud_core::{
    EnvSnapshot, HudConfig, MessageKey, RenderContext, StdinData, TranscriptData, render_lines, t,
    terminal_filter,
};
use lens_types::ansi::{truncate_to_width, visible_width};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use url::Url;

const FIX_SUFFIX: &str = ". Type /context-lens:hud to fix it.";
pub const HUD_COMMANDS: &[&str] = &["doctor", "schema", "preview", "set", "report", "install"];

#[derive(Debug, Clone)]
pub struct RenderOutput {
    pub lines: Vec<String>,
    pub snapshot: Option<WrittenSnapshot>,
    pub failed: bool,
}

pub struct RenderSources<'a> {
    pub probes: &'a dyn ProbeRunner,
    pub files: bool,
    pub paths: &'a LogicPaths,
    pub data_dir: &'a Path,
    pub now_ms: i64,
    pub columns: Option<usize>,
    pub context_budget: Option<u64>,
    pub env: &'a HashMap<String, String>,
}

pub fn build_env_snapshot(env: &HashMap<String, String>) -> EnvSnapshot {
    let clean_url = |key: &str| -> Option<String> {
        let raw = env.get(key)?.trim();
        let url = Url::parse(raw).ok()?;
        Some(format!(
            "{}{}",
            url.origin().ascii_serialization(),
            url.path()
        ))
    };
    EnvSnapshot {
        use_bedrock: env.get("CLAUDE_CODE_USE_BEDROCK").map(String::as_str) == Some("1"),
        use_vertex: env.get("CLAUDE_CODE_USE_VERTEX").map(String::as_str) == Some("1"),
        anthropic_base_url: clean_url("ANTHROPIC_BASE_URL"),
        anthropic_api_base_url: clean_url("ANTHROPIC_API_BASE_URL"),
    }
}

fn needs_transcript(config: &HudConfig, stdin: &StdinData) -> bool {
    let d = &config.display;
    d.show_tools
        || d.show_skills
        || d.show_mcp
        || d.show_agents
        || d.show_todos
        || d.show_config_counts
        || d.show_session_tokens
        || d.show_last_turn_tokens
        || d.show_compactions
        || d.show_advisor
        || d.show_session_start_date
        || d.show_last_response_at
        || d.show_effort_level
        || d.show_agent_count
        || d.show_workflow_count
        || d.model_source != ModelSourceMode::Stdin
        || is_context_unreported(stdin)
}

pub fn problem_line(problems: &[String], columns: Option<usize>) -> Vec<String> {
    if problems.is_empty() {
        return Vec::new();
    }
    let more = if problems.len() > 1 {
        format!(" (and {} more)", problems.len() - 1)
    } else {
        String::new()
    };
    let line = format!("context-lens: {}{more}", problems[0]);
    let full = format!("{line}{FIX_SUFFIX}");
    let Some(cols) = columns else {
        return vec![full];
    };
    if visible_width(&full, false) <= cols {
        return vec![full];
    }
    let cut_line = truncate_to_width(&line, cols.saturating_sub(FIX_SUFFIX.len()).max(1), false);
    vec![truncate_to_width(
        &format!("{cut_line}{FIX_SUFFIX}"),
        cols,
        false,
    )]
}

pub fn render_stdin(stdin: &StdinData, config: &HudConfig, src: RenderSources<'_>) -> RenderOutput {
    let d = &config.display;
    let stdin_usage = get_usage_from_stdin(stdin);
    let mut facts: Vec<&str> = vec!["extra"];
    if d.show_memory_usage && config.line_layout == LineLayoutType::Expanded {
        facts.push("memory");
    }
    if d.show_usage && !d.external_usage_path.is_empty() {
        facts.push("usage.read");
    }
    if !d.external_usage_write_path.is_empty() && stdin_usage.is_some() {
        facts.push("usage.target");
    }

    let (answers, transcript, git_status) = std::thread::scope(|s| {
        let h_facts = s.spawn(|| src.probes.ask(&facts));
        let h_transcript = s.spawn(|| {
            if src.files && needs_transcript(config, stdin) {
                let mut data =
                    parse_transcript(src.paths.transcript.as_deref(), src.data_dir, src.now_ms);
                if d.show_agents
                    && d.show_agent_effort
                    && let Some(sub_dir) = src.paths.subagents.as_deref()
                {
                    let shown_ids: HashSet<String> = shown_agents(&data.agents, src.now_ms)
                        .into_iter()
                        .map(|a| a.id.clone())
                        .collect();
                    let mut subset: Vec<_> = data
                        .agents
                        .iter()
                        .filter(|a| shown_ids.contains(&a.id))
                        .cloned()
                        .collect();
                    add_subagent_efforts(sub_dir, &mut subset);
                    let effort_map: HashMap<String, Option<String>> =
                        subset.into_iter().map(|a| (a.id, a.effort)).collect();
                    for ag in &mut data.agents {
                        if let Some(eff) = effort_map.get(&ag.id) {
                            ag.effort = eff.clone();
                        }
                    }
                }
                data
            } else {
                TranscriptData::default()
            }
        });
        let h_vcs = s.spawn(|| {
            resolve_vcs_status(
                config,
                src.probes,
                stdin.cwd.as_deref(),
                stdin.workspace.as_ref().and_then(|w| w.repo.as_ref()),
            )
        });
        (
            h_facts.join().unwrap_or_default(),
            h_transcript.join().unwrap_or_default(),
            h_vcs.join().unwrap_or(None),
        )
    });

    let clock = resolve_clock_config(src.env);
    let usage_data = if d.show_usage {
        resolve_usage(
            config,
            stdin_usage.clone(),
            answers.get("usage.read").and_then(Value::as_str),
            src.now_ms,
        )
    } else {
        None
    };

    let counts = if src.files && d.show_config_counts {
        count_configs(src.paths)
    } else {
        ConfigCounts::default()
    };

    let cost_totals = if d.show_daily_cost || d.show_weekly_cost {
        get_cost_totals(
            stdin,
            d.show_routed_cost,
            usage_data.as_ref().and_then(|u| u.seven_day_reset_at_ms),
            d.weekly_cost_period,
            src.data_dir,
            src.now_ms,
            clock.tz,
        )
    } else {
        None
    };

    let output_speed = if d.show_speed {
        get_output_speed(stdin, src.data_dir)
    } else {
        None
    };

    let memory_usage = answers
        .get("memory")
        .and_then(|v| resolve_memory_usage(Some(v)));
    let extra_label = extra_cmd_label(answers.get("extra").and_then(Value::as_str));
    let auth_info = if src.files && (d.show_auth || d.show_auth_user) {
        Some(read_auth_info(&src.paths.claude_json, src.env))
    } else {
        None
    };

    let render_ctx = RenderContext {
        context_budget: src.context_budget,
        stdin: stdin.clone(),
        transcript,
        claude_md_count: counts.claude_md_count,
        rules_count: counts.rules_count,
        mcp_count: counts.mcp_count,
        hooks_count: counts.hooks_count,
        cost_totals,
        output_speed,
        git_status,
        usage_data,
        memory_usage,
        config: config.clone(),
        extra_label,
        auth_info,
        env: build_env_snapshot(src.env),
        clock,
    };

    let lines = render_lines(&render_ctx, src.columns, src.now_ms);
    let target = parse_usage_target(answers.get("usage.target"));
    let snapshot = external_usage_snapshot(target.as_ref(), stdin_usage.as_ref(), src.now_ms);

    RenderOutput {
        lines,
        snapshot,
        failed: false,
    }
}

/// Optional integration hooks supplied by `lens-cli` so the unified binary can capture desktop
/// statusline telemetry and emit `showLens` extended lines without coupling `lens-hud-runtime` to `lens-core`.
pub type CaptureStatuslineFn<'a> =
    &'a dyn Fn(&Value, bool, Option<u64>, &Path, &UserSettings) -> Option<u64>;
pub type ExtendedStatuslineFn<'a> = &'a dyn Fn(&Value, usize) -> Vec<String>;

#[derive(Default)]
pub struct HudLensHooks<'a> {
    pub capture_statusline: Option<CaptureStatuslineFn<'a>>,
    pub extended_statusline: Option<ExtendedStatuslineFn<'a>>,
}

pub struct HudRunResult {
    pub stdout_lines: Vec<String>,
    pub exit_code: i32,
}

/// Executes a HUD render (when `subcommand` is `None`) or a `/hud` subcommand.
#[allow(clippy::too_many_arguments)]
pub fn execute_hud(
    subcommand: Option<&str>,
    args: &[String],
    statusline_padding: bool,
    stdin_override: Option<(Value, StdinData)>,
    probes_override: Option<&dyn ProbeRunner>,
    env_override: Option<HashMap<String, String>>,
    now_override: Option<i64>,
    hooks: &HudLensHooks<'_>,
) -> HudRunResult {
    let isolated_env = env_override.is_some();
    let mut env = env_override.unwrap_or_else(current_env_map);
    if statusline_padding
        && let Some(cols_str) = env.get("COLUMNS")
        && let Ok(cols) = cols_str.trim().parse::<i64>()
        && cols > 0
    {
        env.insert("COLUMNS".to_owned(), (cols - 4).max(1).to_string());
    }

    if subcommand.is_none() && is_hud_disabled(&env) {
        return HudRunResult {
            stdout_lines: Vec::new(),
            exit_code: 0,
        };
    }

    let claude_paths = resolve_claude_paths(&env);
    let data_dir =
        prepare_data_dir(&claude_paths).unwrap_or_else(|_| claude_paths.data_dir.clone());
    let now = now_override.unwrap_or_else(now_ms);

    if let Some(cmd_name) = subcommand {
        let cwd_str = std::env::current_dir()
            .ok()
            .map(|p| p.display().to_string());
        let beat = read_heartbeat(&claude_paths);
        let beat_stdin_val = beat.as_ref().and_then(|b| b.get("stdin")).cloned();
        let beat_stdin: Option<StdinData> = beat_stdin_val
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok());
        let mut lpaths = logic_paths(
            &claude_paths,
            cwd_str.as_deref(),
            beat_stdin
                .as_ref()
                .and_then(|s| s.transcript_path.as_deref()),
        );
        lpaths.data = data_dir;
        let loaded = load_config_files(&lpaths);
        let settings = UserSettings::load(&claude_paths);
        let usage_paths = resolve_usage_paths(
            settings.get_str("display", "externalUsagePath"),
            settings.get_str("display", "externalUsageWritePath"),
            &claude_paths.home,
            &env,
        );
        let sys_probes = SystemProbeRunner::new(
            beat_stdin.as_ref().and_then(|s| s.cwd.as_deref()),
            &[],
            env.clone(),
            usage_paths,
        );
        let probes: &dyn ProbeRunner = probes_override.unwrap_or(&sys_probes);
        let out: CommandOutput = run_hud_subcommand(
            cmd_name,
            args,
            &claude_paths,
            &lpaths,
            &loaded,
            probes,
            &env,
            now,
        );
        let filtered = if out.json_only {
            out.lines
        } else {
            out.lines
                .into_iter()
                .map(|l| terminal_filter(beat_stdin.as_ref(), &l))
                .collect()
        };
        return HudRunResult {
            stdout_lines: filtered,
            exit_code: if out.failed { 1 } else { 0 },
        };
    }

    let settings = UserSettings::load(&claude_paths);
    let show_terminal = settings.get_bool("display", "showTerminal") == Some(true);

    let stdin_pair = match stdin_override {
        Some(pair) => Some(pair),
        None => read_process_stdin(),
    };

    let mut context_budget: Option<u64> = None;
    if let Some((ref raw_val, ref stdin_data)) = stdin_pair
        && (stdin_data.session_id_str().is_some() || show_terminal)
        && let Some(capture) = hooks.capture_statusline
    {
        let acw = settings
            .get("display", "autoCompactWindow")
            .and_then(Value::as_u64)
            .filter(|&w| w > 0);
        context_budget = capture(
            raw_val,
            show_terminal,
            acw,
            &claude_paths.claude_json,
            &settings,
        );
    }

    if !show_terminal {
        if let Some((ref raw_val, _)) = stdin_pair {
            write_heartbeat(&claude_paths, "ok", Some(raw_val), now, &env);
        }
        return HudRunResult {
            stdout_lines: Vec::new(),
            exit_code: 0,
        };
    }

    let Some((raw_val, stdin_data)) = stdin_pair else {
        let mut lpaths = logic_paths(&claude_paths, None, None);
        lpaths.data = data_dir;
        let loaded = load_config_files(&lpaths);
        let lang = loaded.config.language;
        let mut init_lines = vec![t(lang, MessageKey::InitInitializing).to_owned()];
        if cfg!(target_os = "macos") {
            init_lines.push(t(lang, MessageKey::InitMacosNote).to_owned());
        }
        return HudRunResult {
            stdout_lines: init_lines,
            exit_code: 0,
        };
    };

    let mut lpaths = logic_paths(
        &claude_paths,
        stdin_data.cwd.as_deref(),
        stdin_data.transcript_path.as_deref(),
    );
    lpaths.data = data_dir.clone();
    let loaded = load_config_files(&lpaths);

    let usage_paths = resolve_usage_paths(
        settings.get_str("display", "externalUsagePath"),
        settings.get_str("display", "externalUsageWritePath"),
        &claude_paths.home,
        &env,
    );
    let sys_probes = SystemProbeRunner::new(
        stdin_data.cwd.as_deref(),
        args,
        env.clone(),
        usage_paths.clone(),
    );
    let probes: &dyn ProbeRunner = match probes_override {
        Some(p) => p,
        None => {
            let early = probes_to_start(&settings);
            if !early.is_empty() {
                let _ = sys_probes.ask(&early);
            }
            &sys_probes
        }
    };

    let columns = if isolated_env {
        env.get("COLUMNS")
            .and_then(|s| s.trim().parse::<i64>().ok())
            .filter(|&n| n > 0)
            .map(|n| (n as usize).min(crate::paths::MAX_TERMINAL_WIDTH))
    } else {
        get_terminal_width(&env)
    };
    let out = render_stdin(
        &stdin_data,
        &loaded.config,
        RenderSources {
            probes,
            files: true,
            paths: &lpaths,
            data_dir: &data_dir,
            now_ms: now,
            columns,
            context_budget,
            env: &env,
        },
    );

    if let (Some(write_path), Some(snapshot)) =
        (usage_paths.write.as_deref(), out.snapshot.as_ref())
    {
        write_usage_snapshot(write_path, snapshot, now);
    }

    let mut all_lines = out.lines;
    all_lines.extend(problem_line(&loaded.problems, columns));

    if settings.get_bool("display", "showLens") == Some(true)
        && let Some(ext) = hooks.extended_statusline
    {
        let width = columns.unwrap_or(100);
        all_lines.extend(ext(&raw_val, width));
    }

    let filtered: Vec<String> = all_lines
        .iter()
        .map(|l| terminal_filter(Some(&stdin_data), l))
        .collect();

    let outcome = if out.failed {
        filtered.first().map(String::as_str).unwrap_or("failed")
    } else {
        "ok"
    };
    write_heartbeat(&claude_paths, outcome, Some(&raw_val), now, &env);

    HudRunResult {
        stdout_lines: filtered,
        exit_code: if out.failed { 1 } else { 0 },
    }
}
