use chrono::DateTime;
use lens_hud_core::config::{
    CompactContextFormat, ContextValueMode, FirstLineSegment, HudColorValue, HudElement,
    LineLayoutType, PromptCacheFormat,
};
use lens_hud_core::{
    AgentStatus, ClockConfig, ContextWindowData, CostData, CurrentUsageData, EnvSnapshot,
    HudConfig, Language, ModelData, OpenTask, OpenTaskKind, PromptCacheData, RenderContext,
    ScopedUsageWindow, SessionTokenUsage, StdinData, ToolEntry, ToolStatus, TranscriptData,
    UsageData, is_cjk_language, merge_config, render_lines,
};
use lens_hud_runtime::commands::scrub_config;
use lens_hud_runtime::transcript::parse_transcript;
use lens_types::{GitStatus, VcsKind};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::LazyLock;

static RE_SGR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;:]*m").unwrap_or_else(|_| unreachable!()));
static RE_OSC8: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b\]8;[^;\x07\x1b]*;([^\x07\x1b]*)(?:\x07|\x1b\\)")
        .unwrap_or_else(|_| unreachable!())
});

fn plain(s: &str) -> String {
    let no_sgr = RE_SGR.replace_all(s, "");
    RE_OSC8.replace_all(&no_sgr, "").into_owned()
}

fn base_ctx(config: HudConfig) -> RenderContext {
    RenderContext {
        context_budget: None,
        stdin: StdinData {
            cwd: Some("/home/dev/my-project".to_owned()),
            model: Some(ModelData {
                id: Some("claude-opus-5-5".to_owned()),
                display_name: Some("Opus 5.5".to_owned()),
            }),
            context_window: Some(ContextWindowData {
                context_window_size: Some(200_000.0),
                used_percentage: Some(45.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        transcript: TranscriptData::default(),
        claude_md_count: 0,
        rules_count: 0,
        mcp_count: 0,
        hooks_count: 0,
        cost_totals: None,
        output_speed: None,
        git_status: None,
        usage_data: None,
        memory_usage: None,
        config,
        extra_label: None,
        auth_info: None,
        env: EnvSnapshot::default(),
        clock: ClockConfig::default(),
    }
}

fn parse_entries(entries: &[Value], now_ms: i64) -> TranscriptData {
    let tmp = tempfile::tempdir().expect("tempdir");
    let file = tmp.path().join("transcript.jsonl");
    let content: String = entries
        .iter()
        .map(|e| format!("{}\n", serde_json::to_string(e).expect("json")))
        .collect();
    fs::write(&file, content).expect("write transcript");
    parse_transcript(Some(&file), tmp.path(), now_ms)
}

#[test]
fn rejected_mcp_call_leaves_server_error_state_unchanged() {
    let ts = "2026-10-01T12:00:00.000Z";
    let entries = vec![
        json!({
            "type": "assistant", "timestamp": ts,
            "message": { "content": [{ "type": "tool_use", "id": "1", "name": "mcp__example__run", "input": {} }] }
        }),
        json!({
            "type": "user", "timestamp": ts,
            "toolUseResult": "User rejected tool use",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "1", "is_error": true }] }
        }),
        json!({
            "type": "assistant", "timestamp": ts,
            "message": { "content": [{ "type": "tool_use", "id": "2", "name": "mcp__github__run", "input": {} }] }
        }),
        json!({
            "type": "user", "timestamp": ts,
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "2", "is_error": true }] }
        }),
        json!({
            "type": "assistant", "timestamp": ts,
            "message": { "content": [{ "type": "tool_use", "id": "3", "name": "mcp__github__run", "input": {} }] }
        }),
        json!({
            "type": "user", "timestamp": ts,
            "toolUseResult": "User rejected tool use",
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "3", "is_error": true }] }
        }),
    ];
    let parsed = parse_entries(&entries, 1_790_856_000_000);
    assert_eq!(parsed.mcp_errors, vec!["github"]);
}

#[test]
fn running_bash_command_truncates_from_start_not_as_path() {
    let mut cfg = HudConfig::default();
    cfg.display.show_tools = true;
    let mut ctx = base_ctx(cfg);
    ctx.transcript.tools.push(ToolEntry {
        id: "b1".to_owned(),
        name: "Bash".to_owned(),
        target: Some("git -C /home/me/project status".to_owned()),
        status: ToolStatus::Running,
        start_time_ms: 1_000,
        end_time_ms: None,
    });
    let out = render_lines(&ctx, Some(120), 2_000)
        .into_iter()
        .map(|l| plain(&l))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        out.contains("Bash: git -C /home/me/p..."),
        "unexpected tools line: {out}"
    );
}

#[test]
fn forked_task_notification_user_turn_closes_background_agent() {
    let ts1 = "2026-10-01T12:00:00.000Z";
    let ts2 = "2026-10-01T12:01:00.000Z";
    let entries = vec![
        json!({
            "type": "assistant", "timestamp": ts1,
            "message": { "content": [{ "type": "tool_use", "id": "ag1", "name": "Agent", "input": { "run_in_background": true, "subagent_type": "Explore" } }] }
        }),
        json!({
            "type": "user", "timestamp": ts1,
            "toolUseResult": { "isAsync": true, "agentId": "a-fork" },
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "ag1" }] }
        }),
        json!({
            "type": "user", "timestamp": ts2,
            "origin": { "kind": "task-notification" },
            "message": { "content": "<task-notification>\n<task-id>a-fork</task-id>\n<status>completed</status>\n</task-notification>" }
        }),
    ];
    let parsed = parse_entries(&entries, 1_790_856_120_000);
    assert_eq!(parsed.agents.len(), 1);
    assert_eq!(parsed.agents[0].status, AgentStatus::Completed);
    assert!(parsed.open_tasks.is_empty());
}

#[test]
fn pt_br_locale_renders_and_is_not_cjk() {
    assert!(!is_cjk_language(Language::PtBr));
    let mut cfg = HudConfig {
        language: Language::PtBr,
        ..Default::default()
    };
    cfg.display.show_agent_count = true;
    cfg.display.show_workflow_count = true;
    cfg.display.show_last_turn_tokens = true;
    let mut ctx = base_ctx(cfg);
    ctx.transcript.last_turn_tokens = Some(SessionTokenUsage {
        input_tokens: 40_000,
        output_tokens: 8_000,
        ..Default::default()
    });
    let out = render_lines(&ctx, Some(140), 1_790_856_000_000)
        .into_iter()
        .map(|l| plain(&l))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(out.contains("Agentes: 0"), "out: {out}");
    assert!(out.contains("Fluxos: 0"), "out: {out}");
    assert!(out.contains("Contexto"), "out: {out}");
    assert!(out.contains("Último turno 48k"), "out: {out}");
}

#[test]
fn protected_branches_flag_and_scrub_config_masks_entries() {
    let raw: Map<String, Value> = serde_json::from_value(json!({
        "gitStatus": { "protectedBranches": ["main", "acme-incident"] }
    }))
    .expect("raw map");
    let cfg = merge_config(&raw);
    let scrubbed = scrub_config(&cfg);
    assert_eq!(
        scrubbed["gitStatus"]["protectedBranches"],
        json!(["xxxx", "xxxxxxxxxxxxx"])
    );

    let mut ctx = base_ctx(cfg);
    ctx.git_status = Some(GitStatus {
        branch: "main".to_owned(),
        is_dirty: true,
        ahead: 0,
        behind: 0,
        vcs: Some(VcsKind::Git),
        conflict: None,
        file_stats: None,
        line_diff: None,
        branch_url: None,
    });
    let lines = render_lines(&ctx, Some(120), 1_000);
    assert!(
        lines[0].contains("\x1b[31m🚨main*🚨\x1b[0m"),
        "line: {}",
        lines[0]
    );
}

#[test]
fn other_window_omits_full_window_denominator_in_both_mode() {
    let mut cfg = HudConfig::default();
    cfg.display.compact_context_format = CompactContextFormat::Full;
    cfg.display.context_value = ContextValueMode::Both;
    let mut ctx = base_ctx(cfg);
    ctx.stdin.context_window = Some(ContextWindowData {
        context_window_size: Some(1_000_000.0),
        used_percentage: Some(18.0),
        current_usage: Some(CurrentUsageData {
            input_tokens: Some(2.0),
            cache_creation_input_tokens: Some(1_447.0),
            cache_read_input_tokens: Some(84_655.0),
            output_tokens: Some(752.0),
        }),
        ..Default::default()
    });
    let out = render_lines(&ctx, Some(120), 1_000)
        .into_iter()
        .map(|l| plain(&l))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(out.contains("18% (86k)"), "out: {out}");
    assert!(!out.contains("/1.0M)"), "out: {out}");
}

#[test]
fn usage_thresholds_and_caution_band_colors_plus_5h_label() {
    let now_ms = 1_790_856_000_000;
    let make_usage =
        |five_hour: u64, seven_day: Option<u64>, scoped: Vec<ScopedUsageWindow>| UsageData {
            five_hour: Some(five_hour),
            seven_day,
            five_hour_reset_at_ms: Some(now_ms + 90 * 60 * 1000),
            seven_day_reset_at_ms: seven_day.map(|_| now_ms + 24 * 60 * 60 * 1000),
            balance_label: None,
            scoped_windows: scoped,
        };

    // 4-band usage colors: caution 50 (yellow), warning 75 (208), critical 90 (red)
    let mut cfg = HudConfig::default();
    cfg.display.usage_caution_threshold = 50.0;
    cfg.display.usage_warning_threshold = 75.0;
    cfg.display.usage_critical_threshold = 90.0;
    cfg.colors.usage_warning = HudColorValue::Indexed(208);

    for (pct, expected_ansi) in [
        (49, "\x1b[94m49%"),
        (50, "\x1b[33m50%"),
        (75, "\x1b[38;5;208m75%"),
        (90, "\x1b[31m90%"),
    ] {
        let mut ctx = base_ctx(cfg.clone());
        ctx.usage_data = Some(make_usage(pct, None, vec![]));
        let rendered = render_lines(&ctx, Some(160), now_ms).join("\n");
        assert!(
            rendered.contains(expected_ansi),
            "pct={pct} expected {expected_ansi:?} in {rendered:?}"
        );
        // Alone -> no `5h` label
        assert!(
            !plain(&rendered).contains("Usage 5h "),
            "rendered: {rendered}"
        );
    }

    // With weekly beside it -> `Usage 5h` label appears
    let mut ctx = base_ctx(cfg);
    ctx.config.display.seven_day_threshold = 0.0;
    ctx.usage_data = Some(make_usage(25, Some(40), vec![]));
    let out = plain(&render_lines(&ctx, Some(160), now_ms).join("\n"));
    assert!(out.contains("Usage 5h "), "out: {out}");
    assert!(out.contains("Weekly "), "out: {out}");
}

#[test]
fn compactions_orderable_in_expanded_and_compact() {
    let mut cfg = HudConfig::default();
    cfg.display.show_compactions = true;
    cfg.element_order = vec![
        HudElement::Project,
        HudElement::Context,
        HudElement::Compactions,
    ];
    cfg.display.merge_groups = vec![vec![HudElement::Context, HudElement::Compactions]];
    let mut ctx = base_ctx(cfg);
    ctx.transcript.compaction_count = 2;
    let expanded = render_lines(&ctx, Some(120), 1_000)
        .into_iter()
        .map(|l| plain(&l))
        .collect::<Vec<_>>();
    assert_eq!(expanded.len(), 2, "expanded: {expanded:?}");
    assert!(expanded[1].contains("Context") && expanded[1].contains("Compactions: 2"));

    let mut compact_cfg = HudConfig {
        line_layout: LineLayoutType::Compact,
        project_line_order: vec![FirstLineSegment::Model, FirstLineSegment::Compactions],
        ..Default::default()
    };
    compact_cfg.display.show_compactions = true;
    let mut cctx = base_ctx(compact_cfg);
    cctx.transcript.compaction_count = 3;
    let compact = plain(&render_lines(&cctx, Some(120), 1_000)[0]);
    assert!(
        compact.contains("45% | Compactions: 3 | my-project"),
        "compact: {compact}"
    );
}

#[test]
fn prompt_cache_relative_format_and_single_space_duration() {
    let now_ms = 1_790_856_000_000;
    let mut cfg = HudConfig::default();
    cfg.display.show_prompt_cache = true;
    cfg.display.prompt_cache_format = PromptCacheFormat::Relative;
    cfg.display.show_duration = true;

    let render_cache = |delta_secs: i64| -> Vec<String> {
        let mut ctx = base_ctx(cfg.clone());
        ctx.stdin.cost = Some(CostData {
            total_duration_ms: Some(3_600_000.0),
            ..Default::default()
        });
        ctx.stdin.prompt_cache = Some(PromptCacheData {
            warm: Some(true),
            caching_observed: Some(true),
            ttl: Some("5m".to_owned()),
            expires_at: Some(((now_ms / 1000) + delta_secs) as f64),
            hit_ratio: None,
        });
        render_lines(&ctx, Some(120), now_ms)
            .into_iter()
            .map(|l| plain(&l))
            .collect()
    };

    let l240 = render_cache(240);
    assert!(l240[0].contains("│ ⏱ 1h 0m"), "duration line: {}", l240[0]);
    assert!(l240.iter().any(|l| l == "Cache ⏱ 4m"), "lines: {l240:?}");
    assert!(render_cache(3900).iter().any(|l| l == "Cache ⏱ 1h 5m"));
    assert!(render_cache(35).iter().any(|l| l == "Cache ⏱ 35s"));
    assert!(render_cache(60).iter().any(|l| l == "Cache ⏱ 1m"));
    assert!(render_cache(-1).iter().any(|l| l == "Cache ⏱ expired"));
}

#[test]
fn last_turn_tokens_tracks_since_last_prompt_and_renders_independently() {
    let ts = "2026-10-01T12:00:00.000Z";
    let entries = vec![
        json!({ "type": "user", "timestamp": ts, "message": { "content": "first prompt" } }),
        json!({
            "type": "assistant", "timestamp": ts,
            "message": { "id": "m1", "usage": { "input_tokens": 10000, "output_tokens": 2000 } }
        }),
        json!({ "type": "user", "timestamp": ts, "message": { "content": "second prompt" } }),
        json!({
            "type": "assistant", "timestamp": ts,
            "message": { "id": "m2", "usage": { "input_tokens": 40000, "output_tokens": 8000 } }
        }),
        // tool_result user turn does NOT reset the turn
        json!({
            "type": "user", "timestamp": ts,
            "message": { "content": [{ "type": "tool_result", "tool_use_id": "t1" }] }
        }),
        json!({
            "type": "assistant", "timestamp": ts,
            "message": { "id": "m3", "usage": { "input_tokens": 2000, "output_tokens": 0 } }
        }),
        // pending prompt without response yet keeps prior turn total
        json!({ "type": "user", "timestamp": ts, "message": { "content": "third prompt" } }),
    ];
    let parsed = parse_entries(&entries, 1_790_856_000_000);
    let turn = parsed.last_turn_tokens.as_ref().expect("last_turn_tokens");
    assert_eq!(turn.input_tokens + turn.output_tokens, 50_000);

    let mut cfg = HudConfig::default();
    cfg.display.show_last_turn_tokens = true;
    let mut ctx = base_ctx(cfg);
    ctx.transcript = parsed;
    let out = render_lines(&ctx, Some(120), 1_790_856_000_000)
        .into_iter()
        .map(|l| plain(&l))
        .collect::<Vec<_>>();
    assert!(out.iter().any(|l| l == "Last turn 50k"), "out: {out:?}");
}

#[test]
fn open_tasks_lifecycle_resumed_read_and_stale_filtering() {
    let open_at = "2026-10-01T00:00:00.000Z";
    let open_ms = DateTime::parse_from_rfc3339(open_at)
        .expect("ts")
        .timestamp_millis();
    let notice = |task_id: &str, tool_use_id: Option<&str>| {
        let tuid = tool_use_id
            .map(|id| format!("<tool-use-id>{id}</tool-use-id>\n"))
            .unwrap_or_default();
        json!({
            "type": "queue-operation",
            "operation": "enqueue",
            "timestamp": "2026-10-01T00:01:00.000Z",
            "content": format!("<task-notification>\n<task-id>{task_id}</task-id>\n{tuid}<status>completed</status>\n</task-notification>")
        })
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let file = tmp.path().join("transcript.jsonl");
    let append_lines = |entries: &[Value]| {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .expect("open");
        for e in entries {
            writeln!(f, "{}", serde_json::to_string(e).expect("json")).expect("write");
        }
    };

    append_lines(&[
        json!({ "type": "assistant", "timestamp": open_at, "message": { "content": [{ "type": "tool_use", "id": "fg", "name": "Agent", "input": {} }] } }),
        json!({ "type": "assistant", "timestamp": open_at, "message": { "content": [{ "type": "tool_use", "id": "bg", "name": "Agent", "input": { "run_in_background": true } }] } }),
        json!({ "type": "user", "timestamp": open_at, "toolUseResult": { "isAsync": true, "agentId": "agent-bg" }, "message": { "content": [{ "type": "tool_result", "tool_use_id": "bg" }] } }),
        json!({ "type": "assistant", "timestamp": open_at, "message": { "content": [{ "type": "tool_use", "id": "wf1", "name": "Workflow", "input": {} }] } }),
        json!({ "type": "user", "timestamp": open_at, "toolUseResult": { "status": "async_launched", "taskId": "wtask1" }, "message": { "content": [{ "type": "tool_result", "tool_use_id": "wf1" }] } }),
        json!({ "type": "assistant", "timestamp": open_at, "message": { "content": [{ "type": "tool_use", "id": "wf2", "name": "Workflow", "input": {} }] } }),
        json!({ "type": "user", "timestamp": open_at, "toolUseResult": { "status": "async_launched", "taskId": "wtask2" }, "message": { "content": [{ "type": "tool_result", "tool_use_id": "wf2" }] } }),
    ]);
    let r1 = parse_transcript(Some(&file), tmp.path(), open_ms + 1_000);
    assert_eq!(r1.open_tasks.len(), 4);

    // Close fg via tool_result, wf2 via notice (taskId only), fail TaskStop on wf1, then succeed TaskStop on wf1
    append_lines(&[
        json!({ "type": "user", "timestamp": open_at, "message": { "content": [{ "type": "tool_result", "tool_use_id": "fg" }] } }),
        notice("wtask2", None),
        json!({ "type": "assistant", "timestamp": open_at, "message": { "content": [{ "type": "tool_use", "id": "stop-fail", "name": "TaskStop", "input": { "task_id": "wtask1" } }] } }),
        json!({ "type": "user", "timestamp": open_at, "message": { "content": [{ "type": "tool_result", "tool_use_id": "stop-fail", "is_error": true }] } }),
    ]);
    let r2 = parse_transcript(Some(&file), tmp.path(), open_ms + 2_000);
    assert_eq!(r2.open_tasks.len(), 2);

    append_lines(&[
        json!({ "type": "assistant", "timestamp": open_at, "message": { "content": [{ "type": "tool_use", "id": "stop-ok", "name": "TaskStop", "input": { "task_id": "wtask1" } }] } }),
        json!({ "type": "user", "timestamp": open_at, "message": { "content": [{ "type": "tool_result", "tool_use_id": "stop-ok" }] } }),
    ]);
    let r3 = parse_transcript(Some(&file), tmp.path(), open_ms + 3_000);
    assert_eq!(
        r3.open_tasks,
        vec![OpenTask {
            kind: OpenTaskKind::Agent,
            start_time_ms: open_ms
        }]
    );

    // Render fresh vs stale (> 12h)
    let mut cfg = HudConfig::default();
    cfg.display.show_agent_count = true;
    cfg.display.show_workflow_count = true;
    let mut ctx = base_ctx(cfg);
    ctx.transcript = r3;
    let fresh = plain(&render_lines(&ctx, Some(120), open_ms + 60_000)[0]);
    assert!(
        fresh.contains("Agents: 1") && fresh.contains("Workflows: 0"),
        "fresh: {fresh}"
    );
    let stale = plain(&render_lines(&ctx, Some(120), open_ms + 12 * 60 * 60 * 1000 + 1)[0]);
    assert!(
        stale.contains("Agents: 0") && stale.contains("Workflows: 0"),
        "stale: {stale}"
    );
}
