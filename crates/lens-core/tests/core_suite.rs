use lens_core::active::{
    ActiveSessionInfo, VisibleSessionHint, WindowsProcess, agy_lock_candidates, choose_active,
    codex_resume_candidates, in_process_tree, visible_session, windows_resume_candidates,
};
use lens_core::activity::{ActivityReader, extract_shell_skill_reads, summarize_activity};
use lens_core::agy::{
    AgyRoots, capture_agy_statusline_body, discover_agy_sessions, read_agy_file, read_agy_live_in,
};
use lens_core::agy_context::agy_context_breakdown;
use lens_core::agy_wire::{WireValue, fields, read_varint};
use lens_core::context::{BufferMeasurement, BufferPlacement, BuildContextArgs, build_context};
use lens_core::cost_adapters::{
    CostSource, CostSourceFormat, read_sqlite_costs, validate_cost_session,
};
use lens_core::cost_deepseek::{current_deepseek_logs, read_deepseek_costs};
use lens_core::cost_history::CostHistory;
use lens_core::cost_report::{CostQuery, CostReportOptions, build_cost_report, cost_range};
use lens_core::orca_context::orca_snapshot;
use lens_core::orca_session::{
    OrcaCategoryFact, OrcaFacts, OrcaFactsKind, OrcaSession, orca_local_path_for_platform,
};
use lens_core::pricing::{bundled_prices, official_price};
use lens_core::pricing_agents::deep_seek_tier;
use lens_core::pricing_google::parse_google_prices;
use lens_core::reader::{parse_events, read_session};
use lens_core::session_details::{DetailQuery, DetailSource, build_session_details};
use lens_core::sessions::{SessionFile, SessionRoots, checkpoint_in, discover_sessions, valid_id};
use lens_core::settings::{
    ClaudeSettingsArgs, LaunchSettings, launch_settings, resolve_claude_settings, validate_prices,
};
use lens_core::snapshot::{CollectorRoots, SessionCollector, SnapshotOptions};
use lens_core::terminal::render_lens_lines;
use lens_core::updates::{newer_version, parse_release_response};
use lens_core::usage::{cache_state, estimate_cost, merge_requests, normalize_usage, sum_requests};
use lens_types::{
    Accuracy, ActiveCandidate, Budget, BudgetScope, CacheStatus, Category, Client, ContextView,
    CostSession, LensConfig, Measurement, RequestUsage, SessionInfo, SessionSurface, TokenKey,
    UpdateState,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut b = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        out.push(b);
        if v == 0 {
            break;
        }
    }
}

fn pb_varint(field: u32, val: u64, out: &mut Vec<u8>) {
    encode_varint(u64::from(field) << 3, out);
    encode_varint(val, out);
}

fn pb_bytes(field: u32, payload: &[u8], out: &mut Vec<u8>) {
    encode_varint((u64::from(field) << 3) | 2, out);
    encode_varint(payload.len() as u64, out);
    out.extend_from_slice(payload);
}

fn sample_request(id: &str, model: &str, at: &str, input: u64, output: u64) -> RequestUsage {
    RequestUsage {
        id: id.to_owned(),
        model: model.to_owned(),
        at: at.to_owned(),
        complete: true,
        input,
        output,
        cache_read: 0,
        cache_write: 0,
        cache_write_5m: 0,
        cache_write_1h: 0,
        reasoning: 0,
        missing_tokens: None,
        uncached_input: Some(input),
        timestamp_known: Some(true),
        service_tier: None,
    }
}

#[test]
fn pricing_catalog_and_google_markdoc_and_deepseek_holidays() {
    let catalog = bundled_prices();
    let total_models: usize = catalog.values().map(|p| p.models.len()).sum();
    assert!(
        total_models >= 90,
        "bundled catalog should include all official models, got {total_models}"
    );

    let fixture_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/gemini-pricing.md");
    let md = fs::read_to_string(&fixture_path).expect("read gemini-pricing.md fixture");
    let parsed = parse_google_prices(&md).expect("parse google prices");
    let carbon = parsed
        .get("gemini-4-carbon")
        .expect("gemini-4-carbon parsed");
    let carbon_std = carbon
        .tiers
        .as_ref()
        .and_then(|t| t.get("standard"))
        .unwrap_or(&carbon.tier);
    assert_eq!(carbon_std.rates.input, Some(2.0));
    assert_eq!(carbon_std.rates.output, Some(10.0));
    assert_eq!(carbon_std.rates.cache_read, Some(0.1));
    assert!(
        carbon_std.date_change.is_some(),
        "December 1, 2026 date change should be extracted"
    );
    let neon = parsed.get("gemini-4-neon").expect("gemini-4-neon parsed");
    let neon_std = neon
        .tiers
        .as_ref()
        .and_then(|t| t.get("standard"))
        .unwrap_or(&neon.tier);
    assert_eq!(neon_std.rates.input, Some(3.0));
    assert_eq!(neon_std.rates.output, Some(15.0));

    // DeepSeek 2026 China holiday & UTC peak policy (01:00-04:00 / 06:00-10:00 UTC Mon-Fri):
    // 2026-05-01 (Friday, Labor Day holiday) 02:00Z -> off-peak
    assert_eq!(
        deep_seek_tier(Some("2026-05-01T02:00:00Z")),
        Some("off-peak")
    );
    // 2026-05-06 (Wednesday, non-holiday) 02:00Z -> standard (peak)
    assert_eq!(
        deep_seek_tier(Some("2026-05-06T02:00:00Z")),
        Some("standard")
    );
    // 2026-05-06 (Wednesday) 05:00Z (outside 01..04 & 06..10 UTC) -> off-peak
    assert_eq!(
        deep_seek_tier(Some("2026-05-06T05:00:00Z")),
        Some("off-peak")
    );
    // 2026-05-09 (Saturday) 02:00Z -> off-peak
    assert_eq!(
        deep_seek_tier(Some("2026-05-09T02:00:00Z")),
        Some("off-peak")
    );

    let req = sample_request(
        "r1",
        "claude-sonnet-4-6",
        "2026-10-01T12:00:00.000Z",
        10_000,
        2_000,
    );
    let hit = official_price(&req, &catalog).expect("sonnet 4.6 official price");
    assert!(hit.rates.input.unwrap_or(0.0) > 0.0);
    assert!(hit.rates.output.unwrap_or(0.0) > 0.0);
}

#[test]
fn context_builder_and_usage_estimation() {
    let mut cats = BTreeMap::new();
    cats.insert(
        Category::SystemPrompt,
        Measurement {
            tokens: Some(10_000),
            source: "test".to_owned(),
            accuracy: Accuracy::Estimated,
            at: None,
        },
    );
    cats.insert(
        Category::Messages,
        Measurement {
            tokens: Some(40_000),
            source: "test".to_owned(),
            accuracy: Accuracy::Estimated,
            at: None,
        },
    );

    let ctx = build_context(BuildContextArgs {
        used: Some(60_000),
        capacity: Some(200_000),
        budget: Budget {
            tokens: Some(160_000),
            source: "configured".to_owned(),
            accuracy: Accuracy::Configured,
            scope: BudgetScope::Total,
            disabled: None,
            prefix_tokens: None,
        },
        categories: cats,
        buffer: Some(BufferMeasurement {
            measurement: Measurement {
                tokens: Some(40_000),
                source: "buffer".to_owned(),
                accuracy: Accuracy::Derived,
                at: None,
            },
            placement: BufferPlacement::Outside,
        }),
        view: ContextView::Budget,
        at: Some("2026-12-19T00:00:00.000Z".to_owned()),
        reported_percent: None,
        window_estimated: false,
    });
    assert_eq!(ctx.denominator, Some(160_000));
    assert!((ctx.percent.unwrap_or(0.0) - 37.5).abs() < 1e-6);
    assert!((ctx.window_percent.unwrap_or(0.0) - 30.0).abs() < 1e-6);
    let unclassified = ctx
        .segments
        .iter()
        .find(|s| s.id == Category::Unclassified)
        .expect("unclassified remainder");
    assert_eq!(unclassified.tokens, Some(10_000));

    // Usage normalization & dedup
    let raw_claude = json!({
        "input_tokens": 100,
        "output_tokens": 50,
        "cache_read_input_tokens": 300,
        "cache_creation_input_tokens": 20
    });
    let r1 = normalize_usage(
        Client::Claude,
        raw_claude.as_object().expect("obj"),
        "claude:m1".to_owned(),
        "claude-sonnet-4-6".to_owned(),
        "2026-12-19T01:00:00.000Z".to_owned(),
    );
    assert_eq!(r1.input, 420);
    assert_eq!(r1.uncached_input, Some(100));
    let mut r2 = r1.clone();
    r2.output = 80;
    let merged = merge_requests(&[r1, r2]);
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].output, 80);

    let totals = sum_requests(&merged, true);
    assert_eq!(totals.input, 420);
    assert_eq!(totals.output, 80);
    assert!((totals.hit_rate.unwrap_or(0.0) - (300.0 / 420.0)).abs() < 1e-6);

    let cfg = validate_prices(&json!({
        "currency": "USD",
        "prices": {
            "claude-sonnet-4-6": { "input": 3.0, "output": 15.0, "cacheRead": 0.3, "cacheWrite": 3.75 }
        }
    }))
    .expect("valid prices");
    let cost = estimate_cost(&merged, &cfg, true, None);
    assert!(cost.complete);
    assert!(cost.amount.unwrap_or(0.0) > 0.0);

    let warm = cache_state(
        Some(&json!({ "warm": true, "expires_at": 2_000_000_000.0 })),
        1_700_000_000_000,
        Some("2026-12-19T01:00:00.000Z"),
    );
    assert_eq!(warm.state, CacheStatus::Warm);
}

#[test]
fn claude_attachments_fixture_and_settings() {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/claude-attachments.jsonl");
    let info = SessionInfo {
        id: "fixture-1".to_owned(),
        client: Client::Claude,
        cwd: "/fixture".to_owned(),
        model: String::new(),
        updated_at: "2026-12-19T00:00:00.000Z".to_owned(),
        parent_id: None,
        title: None,
        surface: None,
        model_name: None,
    };
    let parsed = read_session(&fixture, &info, false).expect("read fixture");
    assert_eq!(parsed.info.model, "m");
    assert_eq!(parsed.used, Some(420));
    assert!(parsed.categories.contains_key(&Category::SystemPrompt));
    assert!(parsed.categories.contains_key(&Category::SystemTools));
    assert!(parsed.categories.contains_key(&Category::MemoryFiles));
    assert!(parsed.categories.contains_key(&Category::Skills));
    assert!(parsed.categories.contains_key(&Category::McpInstructions));
    assert!(parsed.categories.contains_key(&Category::McpTools));

    let launch: LaunchSettings =
        launch_settings("claude", &["--autocompact".to_owned(), "180k".to_owned()]);
    let res = resolve_claude_settings(ClaudeSettingsArgs {
        cwd: "/nonexistent-test-dir",
        model: "claude-sonnet-4-6",
        capacity: Some(200_000),
        env: &HashMap::new(),
        launch: Some(&launch),
        files: Some(&[]),
        global_file: Some(Path::new("/nonexistent-claude.json")),
    });
    assert_eq!(res.budget.tokens, Some(180_000));
    assert_eq!(res.budget.accuracy, Accuracy::Configured);
}

#[test]
fn agy_wire_sqlite_and_live_statusline() {
    // Build synthetic protobuf TokenBreakdown + GenerationMetadata + SQLite DB
    let mut detail_msg = Vec::new();
    pb_bytes(1, b"1: USER_INPUT", &mut detail_msg);
    pb_varint(3, 1200, &mut detail_msg);

    let mut group_sys = Vec::new();
    pb_varint(2, 1, &mut group_sys); // SystemPrompt
    pb_varint(4, 800, &mut group_sys);

    let mut group_msg = Vec::new();
    pb_varint(2, 7, &mut group_msg); // Messages
    pb_varint(4, 1200, &mut group_msg);
    pb_bytes(5, &detail_msg, &mut group_msg);

    let mut breakdown_bytes = Vec::new();
    pb_bytes(1, &group_sys, &mut breakdown_bytes);
    pb_bytes(1, &group_msg, &mut breakdown_bytes);
    pb_varint(2, 2000, &mut breakdown_bytes);

    let (v, _) = read_varint(&breakdown_bytes, 0).expect("varint");
    assert!(v.is_some());
    let f = fields(&breakdown_bytes, &[2]).expect("fields");
    assert!(f.contains_key(&2));

    let bd = agy_context_breakdown(
        Some(&WireValue::Bytes(&breakdown_bytes)),
        2000,
        "2026-12-19T00:00:00.000Z",
    )
    .expect("breakdown ok")
    .expect("breakdown some");
    assert_eq!(
        bd.categories
            .get(&Category::SystemPrompt)
            .and_then(|m| m.tokens),
        Some(800)
    );
    assert_eq!(
        bd.categories
            .get(&Category::Messages)
            .and_then(|m| m.tokens),
        Some(1200)
    );
    assert_eq!(bd.message_breakdown.as_ref().map(Vec::len), Some(1));

    // Full AGY SQLite discovery + read_agy_file test
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let cid = "11111111-2222-3333-4444-555555555555";
    fs::create_dir_all(root.join("conversations")).expect("mkdir");

    let idx_db = Connection::open(root.join("conversation_summaries.db")).expect("open idx");
    idx_db
        .execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                title TEXT,
                workspace_uris TEXT,
                last_modified_time TEXT,
                last_user_input_time TEXT,
                parent_conversation_id TEXT
            );",
        )
        .expect("schema");
    idx_db
        .execute(
            "INSERT INTO conversation_summaries VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            rusqlite::params![
                cid,
                "Rust Rewrite Session",
                r#"["file:///tmp/demo"]"#,
                "2026-12-19T01:00:00.000Z",
                "2026-12-19T00:55:00.000Z"
            ],
        )
        .expect("insert");
    drop(idx_db);

    // Build gen_metadata protobuf blob
    let mut ts_pb = Vec::new();
    pb_varint(1, 1_797_642_000, &mut ts_pb);

    let mut win_pb = Vec::new();
    pb_varint(1, 2000, &mut win_pb);
    pb_bytes(3, &breakdown_bytes, &mut win_pb);
    pb_varint(4, 200_000, &mut win_pb);

    let mut start_pb = Vec::new();
    pb_bytes(4, &ts_pb, &mut start_pb);
    pb_bytes(10, &win_pb, &mut start_pb);

    let mut usage_pb = Vec::new();
    pb_varint(2, 500, &mut usage_pb); // uncached
    pb_varint(3, 150, &mut usage_pb); // output
    pb_varint(5, 1500, &mut usage_pb); // cache_read
    pb_bytes(11, b"resp-1", &mut usage_pb);

    let mut chat_pb = Vec::new();
    pb_bytes(4, &usage_pb, &mut chat_pb);
    pb_bytes(9, &start_pb, &mut chat_pb);
    pb_bytes(19, b"gemini-2.5-pro", &mut chat_pb);
    pb_bytes(21, b"Gemini 2.5 Pro", &mut chat_pb);

    let mut gen_pb = Vec::new();
    pb_bytes(1, &chat_pb, &mut gen_pb);

    let conv_db =
        Connection::open(root.join("conversations").join(format!("{cid}.db"))).expect("open conv");
    conv_db
        .execute_batch(
            "CREATE TABLE trajectory_meta (cascade_id TEXT);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB, step_payload BLOB);",
        )
        .expect("conv schema");
    conv_db
        .execute("INSERT INTO trajectory_meta VALUES (?1)", [cid])
        .expect("meta");
    conv_db
        .execute(
            "INSERT INTO gen_metadata VALUES (0, ?1)",
            rusqlite::params![gen_pb],
        )
        .expect("gen");
    drop(conv_db);

    let discovered = discover_agy_sessions(
        &AgyRoots {
            desktop: Some(root.to_path_buf()),
            cli: None,
        },
        &[],
        &HashMap::new(),
    );
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].info.id, cid);
    assert_eq!(discovered[0].info.cwd, "/tmp/demo");

    let parsed = read_agy_file(&discovered[0], None, false).expect("read agy");
    assert_eq!(parsed.info.model, "gemini-2.5-pro");
    assert_eq!(parsed.used, Some(2000));
    assert_eq!(parsed.capacity, Some(200_000));
    assert_eq!(parsed.requests.len(), 1);
    assert_eq!(parsed.requests[0].input, 2000);
    assert_eq!(parsed.requests[0].cache_read, 1500);

    // Statusline live capture + read round-trip
    let lens_tmp = TempDir::new().expect("lens_tmp");
    let now_ms = 1_797_642_000_000i64;
    let status_body = json!({
        "conversation_id": cid,
        "product": "antigravity",
        "cwd": "/tmp/demo",
        "model": { "id": "gemini-2.5-pro", "effort": "high" },
        "context_window": {
            "context_window_size": 1_000_000,
            "used_percentage": 12.5,
            "total_input_tokens": 2000,
            "current_usage": { "input_tokens": 500, "output_tokens": 150, "cache_read_input_tokens": 1500 }
        }
    })
    .to_string();
    capture_agy_statusline_body(&status_body, lens_tmp.path(), now_ms);
    let mut cli_info = parsed.info.clone();
    cli_info.surface = Some(SessionSurface::Cli);
    let live = read_agy_live_in(lens_tmp.path(), &cli_info, None, now_ms).expect("agy live");
    assert_eq!(live.size, Some(1_000_000));
    assert_eq!(live.percent, Some(12.5));
}

#[test]
fn deepseek_zstd_and_cost_report_and_sqlite_adapters() {
    let dir = TempDir::new().expect("tempdir");
    let sdir = dir.path().join("s1");
    fs::create_dir_all(&sdir).expect("mkdir");
    let old_log = sdir.join("session.jsonl");
    let new_zstd = sdir.join("session.v2.jsonl.zstd");

    let jsonl = [
        json!({"type":"session","version":4,"id":"dsh-1","isSeeded":true}),
        json!({"type":"assistant/message","time":1_797_600_000_000i64,"data":{"turn":0,"step":0,"usage":{"inputTokens":999,"outputTokens":999}}}),
        json!({"type":"session/end-seed","data":{"inherited":true}}),
        json!({"type":"session/title","data":{"title":"DeepSeek Task"}}),
        json!({"type":"request/context","data":{"model":"deepseek-chat"}}),
        json!({"type":"assistant/message","time":1_797_642_000_000i64,"data":{"turn":1,"step":0,"usage":{"inputTokens":1000,"outputTokens":200,"cacheReadTokens":400}}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");

    fs::write(&old_log, "stale").expect("write old");
    let mut enc =
        zstd::stream::write::Encoder::new(fs::File::create(&new_zstd).expect("create"), 1)
            .expect("zstd enc");
    enc.write_all(jsonl.as_bytes()).expect("write zstd");
    enc.finish().expect("finish zstd");

    let picked = current_deepseek_logs(&[old_log, new_zstd.clone()]);
    assert_eq!(picked, vec![new_zstd.clone()]);

    let src = CostSource {
        tool: "deepseek".to_owned(),
        tool_name: "DeepSeek Harness".to_owned(),
        format: CostSourceFormat::DeepSeek,
        path: dir.path().to_path_buf(),
    };
    let sessions = read_deepseek_costs(&new_zstd, &src).expect("read zstd");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title.as_deref(), Some("DeepSeek Task"));
    assert_eq!(sessions[0].requests.len(), 1); // seeded turn skipped!
    assert_eq!(sessions[0].requests[0].input, 1400);

    // OpenCode SQLite adapter
    let oc_path = dir.path().join("opencode.db");
    let oc_db = Connection::open(&oc_path).expect("oc db");
    oc_db
        .execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, title TEXT, parent_id TEXT, time_created INTEGER);
             CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);",
        )
        .expect("oc schema");
    oc_db
        .execute(
            "INSERT INTO session VALUES ('oc1', 'OC Session', NULL, 1797640000000)",
            [],
        )
        .expect("s");
    oc_db
        .execute(
            "INSERT INTO message VALUES ('m1', 'oc1', 1797642000000, ?1)",
            [json!({
                "role": "assistant",
                "modelID": "claude-sonnet-4-6",
                "time": { "created": 1_797_642_000_000i64 },
                "tokens": { "input": 500, "output": 100, "reasoning": 50, "cache": { "read": 200, "write": 0 } }
            })
            .to_string()],
        )
        .expect("m");
    drop(oc_db);

    let oc_src = CostSource {
        tool: "opencode".to_owned(),
        tool_name: "OpenCode".to_owned(),
        format: CostSourceFormat::OpenCode,
        path: oc_path,
    };
    let oc_sessions = read_sqlite_costs(&oc_src).expect("read sqlite costs");
    assert_eq!(oc_sessions.len(), 1);
    assert_eq!(oc_sessions[0].requests.len(), 1);
    assert_eq!(oc_sessions[0].requests[0].output, 150);

    // Cost report + range
    let now_ms = chrono::DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
        .expect("ts")
        .timestamp_millis();
    let q = CostQuery {
        period: Some("7d".to_owned()),
        time_zone: Some("Asia/Shanghai".to_owned()),
        ..CostQuery::default()
    };
    let range = cost_range(&q, now_ms).expect("range");
    assert_eq!(range.start, "2026-12-13");
    assert_eq!(range.end, "2026-12-19");

    let cfg = LensConfig::default();
    let report = build_cost_report(
        &oc_sessions,
        &cfg,
        &q,
        None,
        &CostReportOptions {
            now_ms: Some(now_ms),
            loading: false,
            failed: false,
        },
    )
    .expect("report");
    assert_eq!(report.totals.cumulative.requests, 1);
    assert!(report.totals.cumulative.amount.unwrap_or(0.0) > 0.0);

    // CostHistory import + validate
    let hist_dir = TempDir::new().expect("hist_dir");
    let mut history = CostHistory::new(
        Some(hist_dir.path().to_path_buf()),
        Some(vec![]),
        Some(Box::new(Vec::new)),
    );
    let doc = json!({
        "version": 1,
        "sessions": [{
            "tool": "custom",
            "toolName": "Custom Tool",
            "id": "cs-1",
            "complete": true,
            "requests": [{
                "id": "req-1",
                "model": "claude-sonnet-4-6",
                "at": "2026-12-19T02:00:00.000Z",
                "complete": true,
                "input": 1000,
                "output": 200,
                "cacheRead": 0,
                "cacheWrite": 0,
                "cacheWrite5m": 0,
                "cacheWrite1h": 0,
                "reasoning": 0
            }]
        }]
    });
    assert!(validate_cost_session(&doc["sessions"][0]).is_ok());
    let imported = history.import_document(&doc).expect("import");
    assert_eq!(imported, 1);
    assert_eq!(history.active_files().len(), 1);
    let snap = history
        .snapshot("custom:cs-1", ContextView::Budget)
        .expect("custom snapshot");
    assert_eq!(snap.totals.main.input, 1000);
}

#[test]
fn active_orca_details_checkpoint_updates_and_terminal() {
    // Active session resolution
    let mut parents = HashMap::new();
    parents.insert(300, 200);
    parents.insert(200, 100);
    assert!(in_process_tree(300, 100, &parents));
    assert!(!in_process_tree(300, 999, &parents));

    let cands = vec![ActiveCandidate {
        key: "claude:abc".to_owned(),
        pid: 300,
        evidence: "test".to_owned(),
    }];
    let chosen = choose_active(&cands, &parents, Some(100), &HashMap::new());
    assert_eq!(chosen.selected.as_deref(), Some("claude:abc"));

    let mut cmds = HashMap::new();
    cmds.insert(55, "/usr/local/bin/agy".to_owned());
    let agy_out = "p55\nn/home/u/.gemini/antigravity-cli/presence/11111111-2222-3333-4444-555555555555.lock\n";
    let locked = agy_lock_candidates(
        agy_out,
        Path::new("/home/u/.gemini/antigravity-cli/presence"),
        &cmds,
    );
    assert_eq!(locked.len(), 1);
    assert_eq!(locked[0].key, "agy:11111111-2222-3333-4444-555555555555");

    let codex_uid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let files = vec![ActiveSessionInfo {
        id: codex_uid.to_owned(),
        client: "codex".to_owned(),
        surface: None,
        parent_id: None,
        title: Some("Fix bug".to_owned()),
        cwd: "/tmp".to_owned(),
        last_user_at: None,
    }];
    let ps_out = format!("  42 /opt/bin/codex --no-daemon resume {codex_uid}\n");
    let pids = HashSet::from([42]);
    let resumed = codex_resume_candidates(&ps_out, &files, &pids);
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].key, format!("codex:{codex_uid}"));

    let win_resumed = windows_resume_candidates(
        &files,
        &[WindowsProcess {
            process_id: 77,
            parent_process_id: 10,
            name: "codex.exe".to_owned(),
            command_line: Some(format!("codex.exe resume {codex_uid}")),
            executable_path: None,
        }],
    );
    assert_eq!(win_resumed.len(), 1);
    assert_eq!(
        visible_session(
            &files,
            Some("codex"),
            Some(&VisibleSessionHint {
                title: Some("Fix   bug".to_owned()),
                ..VisibleSessionHint::default()
            })
        ),
        Some(Some(format!("codex:{codex_uid}")))
    );

    // Orca path translation & snapshot overlay
    assert_eq!(
        orca_local_path_for_platform(Some("/home/user/repo"), Some("Ubuntu"), true).as_deref(),
        Some(r"\\wsl.localhost\Ubuntu\home\user\repo")
    );
    assert_eq!(
        orca_local_path_for_platform(Some("/home/../etc/passwd"), Some("Ubuntu"), true),
        None
    );
    let orca_sess = OrcaSession {
        id: "orca-1".to_owned(),
        agent: "claude".to_owned(),
        workspace_id: "ws-1".to_owned(),
        native_key: None,
        title: "Orca Chat".to_owned(),
        model: "claude-sonnet-4-6".to_owned(),
        effort: "high".to_owned(),
        state: "working".to_owned(),
        created_at: Some(1_797_640_000_000),
        updated_at: Some(1_797_642_000_000),
        facts: Some(OrcaFacts {
            kind: OrcaFactsKind::Report,
            at: 1_797_642_000_000,
            used: Some(50_000),
            window: Some(200_000),
            percent: Some(25.0),
            threshold: Some(160_000),
            model: Some("claude-sonnet-4-6".to_owned()),
            categories: vec![OrcaCategoryFact {
                name: "Messages".to_owned(),
                tokens: 30_000,
            }],
        }),
    };
    let osnap = orca_snapshot(&orca_sess, ContextView::Budget, None);
    assert_eq!(osnap.context.used_tokens, Some(50_000));
    assert_eq!(osnap.context.remaining_before_compaction, Some(110_000));

    // Terminal rendering sanity check
    let lines = render_lens_lines(&osnap, 100);
    assert!(!lines.is_empty());
    assert!(lines[0].contains("Context Lens"));

    // Discovery + collector + details + checkpoint
    let dir = TempDir::new().expect("dir");
    let claude_proj = dir.path().join("projects").join("p1");
    fs::create_dir_all(&claude_proj).expect("mkdir");
    let log_file = claude_proj.join("sess_01.jsonl");
    let events_jsonl = [
        json!({"type":"user","cwd":"/tmp/proj","sessionId":"sess_01","timestamp":"2026-12-19T01:00:00.000Z","message":{"content":"hello"}}),
        json!({"type":"assistant","cwd":"/tmp/proj","sessionId":"sess_01","timestamp":"2026-12-19T01:00:05.000Z","message":{"id":"msg_1","model":"claude-sonnet-4-6","usage":{"input_tokens":500,"output_tokens":100,"cache_read_input_tokens":200,"cache_creation_input_tokens":0}}}),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    fs::write(&log_file, &events_jsonl).expect("write log");

    let found = discover_sessions(
        &SessionRoots {
            claude: Some(dir.path().join("projects")),
            codex: Some(dir.path().join("empty-codex")),
        },
        None,
    );
    assert_eq!(found.len(), 1);
    assert!(valid_id(&found[0].info.id));

    let cp_home = TempDir::new().expect("cp_home");
    let parsed = parse_events(
        &found[0].info,
        events_jsonl
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok()),
        false,
    );
    let saved = checkpoint_in(cp_home.path(), &parsed.info, &parsed.requests, None);
    assert_eq!(saved.requests.len(), 1);

    let details = build_session_details(
        "claude:sess_01",
        &[DetailSource {
            file: SessionFile {
                info: found[0].info.clone(),
                file: log_file,
                size: 100,
                mtime_ms: 1,
                last_user_at: None,
            },
            parsed,
        }],
        &LensConfig::default(),
        &DetailQuery {
            section: Some("requests".to_owned()),
            ..DetailQuery::default()
        },
        Vec::new(),
    )
    .expect("details");
    assert_eq!(details.total, 1);

    let mut collector = SessionCollector::new(Some(CollectorRoots {
        claude: Some(dir.path().join("projects")),
        codex: Some(dir.path().join("empty-codex")),
        agy: Some(AgyRoots::default()),
    }));
    let snap = collector
        .get("claude:sess_01", &SnapshotOptions::default())
        .expect("collector get");
    assert_eq!(snap.totals.main.input, 700);

    // Updates check
    assert!(newer_version("v0.15.0", "0.14.5"));
    assert!(!newer_version("v0.14.5", "0.14.5"));
    let upd = parse_release_response(
        200,
        Some(&json!({
            "draft": false,
            "prerelease": false,
            "tag_name": "v9.0.0",
            "html_url": "https://github.com/Chin-Jing1998/context-lens/releases/tag/v9.0.0",
            "published_at": "2026-12-19T00:00:00Z"
        })),
    )
    .expect("parse release");
    assert_eq!(upd.state, UpdateState::Available);
    assert!(upd.available);

    let _ = (
        CostSession {
            tool: "t".to_owned(),
            tool_name: "T".to_owned(),
            id: "1".to_owned(),
            title: None,
            parent_id: None,
            requests: vec![],
            complete: true,
            excluded_request_ids: None,
        },
        TokenKey::Input,
    );
}

fn encode_agy_step_metadata(
    created_secs: u64,
    started_secs: u64,
    ended_secs: u64,
    call_id: &str,
    tool_name: &str,
    args_json: Option<&str>,
) -> Vec<u8> {
    let mut created = Vec::new();
    pb_varint(1, created_secs, &mut created);
    let mut started = Vec::new();
    pb_varint(1, started_secs, &mut started);
    let mut ended = Vec::new();
    pb_varint(1, ended_secs, &mut ended);

    let mut call = Vec::new();
    pb_bytes(1, call_id.as_bytes(), &mut call);
    pb_bytes(2, tool_name.as_bytes(), &mut call);
    if let Some(args) = args_json {
        pb_bytes(3, args.as_bytes(), &mut call);
    }

    let mut meta = Vec::new();
    pb_bytes(1, &created, &mut meta);
    pb_bytes(4, &call, &mut meta);
    pb_bytes(8, &ended, &mut meta);
    pb_bytes(32, &started, &mut meta);
    meta
}

#[test]
fn agy_mcp_and_skills_regression() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    let cid = "22222222-3333-4444-5555-666666666666";
    fs::create_dir_all(root.join("conversations")).expect("mkdir conv");
    let log_dir = root
        .join("brain")
        .join(cid)
        .join(".system_generated")
        .join("logs");
    fs::create_dir_all(&log_dir).expect("mkdir logs");

    let db_path = root.join("conversations").join(format!("{cid}.db"));
    let db = Connection::open(&db_path).expect("open db");
    db.execute_batch(
        "CREATE TABLE trajectory_meta (cascade_id TEXT);
         CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
         CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, status INTEGER, metadata BLOB, step_payload BLOB);",
    )
    .expect("schema");
    db.execute("INSERT INTO trajectory_meta VALUES (?1)", [cid])
        .expect("meta");

    // 1. Eager MCP tool (step_type=132, status=3)
    let m_eager = encode_agy_step_metadata(
        1_797_642_010,
        1_797_642_010,
        1_797_642_012,
        "call_eager_1",
        "mcp_magpie-artifacts_publish_artifact",
        Some(r#"{"file_path":"/tmp/a.html"}"#),
    );
    // 2. Legacy step_type=38 call_mcp_tool (status=3)
    let m_st38 = encode_agy_step_metadata(
        1_797_642_020,
        1_797_642_020,
        1_797_642_021,
        "call_st38_1",
        "call_mcp_tool",
        Some(r#"{"ServerName":"ipreader","ToolName":"browse_toc","Arguments":{}}"#),
    );
    // 3. list_resources MCP resource call (step_type=132, status=3)
    let m_list_res = encode_agy_step_metadata(
        1_797_642_030,
        1_797_642_030,
        1_797_642_031,
        "call_res_1",
        "list_resources",
        Some(r#"{"ServerName":"agy_context_ip"}"#),
    );
    // 4. view_file SKILL.md (step_type=132, status=3) + step_type=8 (status=3)
    let m_view132 = encode_agy_step_metadata(
        1_797_642_040,
        1_797_642_040,
        1_797_642_041,
        "call_view_1",
        "view_file",
        Some(r#"{"AbsolutePath":"/Users/u/.agents/skills/patent-doc-format/SKILL.md"}"#),
    );
    let m_view8 = encode_agy_step_metadata(
        1_797_642_050,
        1_797_642_050,
        1_797_642_051,
        "call_view_2",
        "view_file",
        Some(r#"{"AbsolutePath":"/Users/u/.agents/skills/oil-ui/SKILL.md"}"#),
    );
    // 5. Cleared (status=5) batch at steps 101..104:
    //    101: read_file SKILL.md (args wiped in DB, double-JSON-encoded in transcript)
    //    102: read_file regular file (args wiped in DB, confirmed non-skill in transcript)
    //    103: list_resources cleared
    //    104: eager mcp_* cleared
    let m_cl_skill = encode_agy_step_metadata(
        1_797_642_101,
        1_797_642_101,
        1_797_642_102,
        "call_cl_skill",
        "read_file",
        None,
    );
    let m_cl_other = encode_agy_step_metadata(
        1_797_642_102,
        1_797_642_102,
        1_797_642_103,
        "call_cl_other",
        "read_file",
        None,
    );
    let m_cl_res = encode_agy_step_metadata(
        1_797_642_103,
        1_797_642_103,
        1_797_642_104,
        "call_cl_res",
        "list_resources",
        None,
    );
    let m_cl_eager = encode_agy_step_metadata(
        1_797_642_104,
        1_797_642_104,
        1_797_642_105,
        "call_cl_eager",
        "mcp_magpie-artifacts_publish_artifact",
        None,
    );

    for (idx, st_type, status, meta) in [
        (10, 132, 3, &m_eager),
        (20, 38, 3, &m_st38),
        (30, 132, 3, &m_list_res),
        (40, 132, 3, &m_view132),
        (50, 8, 3, &m_view8),
        (101, 132, 5, &m_cl_skill),
        (102, 132, 5, &m_cl_other),
        (103, 132, 5, &m_cl_res),
        (104, 132, 5, &m_cl_eager),
    ] {
        db.execute(
            "INSERT INTO steps VALUES (?1, ?2, ?3, ?4, NULL)",
            rusqlite::params![idx, st_type, status, meta],
        )
        .expect("insert step");
    }
    drop(db);

    let iso = |secs: i64| {
        chrono::DateTime::<chrono::Utc>::from_timestamp(secs, 0)
            .expect("ts")
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let transcript = [
        json!({
            "step_index": 100,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "created_at": iso(1_797_642_100),
            "tool_calls": [
                { "name": "read_file", "args": { "Path": "\"/Users/u/.agents/skills/officecli/SKILL.md\"" } },
                { "name": "read_file", "args": { "Path": "\"/Users/u/repo/src/main.rs\"" } },
                { "name": "list_resources", "args": { "ServerName": "\"basic-memory\"" } },
                { "name": "mcp_magpie-artifacts_publish_artifact", "args": { "file_path": "\"/tmp/b.html\"" } }
            ]
        }),
        json!({ "step_index": 101, "type": "GENERIC", "status": "DONE", "created_at": iso(1_797_642_101) }),
        json!({ "step_index": 102, "type": "GENERIC", "status": "DONE", "created_at": iso(1_797_642_102) }),
        json!({ "step_index": 103, "type": "GENERIC", "status": "DONE", "created_at": iso(1_797_642_103) }),
        json!({ "step_index": 104, "type": "GENERIC", "status": "DONE", "created_at": iso(1_797_642_104) }),
    ]
    .iter()
    .map(Value::to_string)
    .collect::<Vec<_>>()
    .join("\n");
    let tr_path = log_dir.join("transcript.jsonl");
    fs::write(&tr_path, transcript).expect("write transcript");

    let sfile = SessionFile {
        info: SessionInfo {
            id: cid.to_owned(),
            client: Client::Agy,
            cwd: "/Users/u/repo".to_owned(),
            model: String::new(),
            updated_at: iso(1_797_642_200),
            parent_id: None,
            title: Some("AGY Regression".to_owned()),
            surface: Some(SessionSurface::Desktop),
            model_name: None,
        },
        file: db_path,
        size: 1024,
        mtime_ms: 1,
        last_user_at: None,
    };

    let parsed = read_agy_file(&sfile, Some(&tr_path), false).expect("read agy file");
    let act = parsed.activity.expect("activity");
    assert!(
        act.complete,
        "cleared skill/non-skill/mcp steps should all resolve cleanly"
    );
    let summary = summarize_activity(&act, &[]);
    assert_eq!(
        summary.mcp.total, 5,
        "expected 5 MCP calls (eager + st38 + list_resources + 2 cleared)"
    );
    assert_eq!(
        summary.skills.total, 3,
        "expected 3 skill reads (2 view_file + 1 cleared read_file)"
    );

    let mcp_pairs: HashSet<(String, String)> = summary
        .mcp
        .groups
        .iter()
        .map(|g| (g.name.clone(), g.detail.clone()))
        .collect();
    assert!(mcp_pairs.contains(&("magpie-artifacts".to_owned(), "publish_artifact".to_owned())));
    assert!(mcp_pairs.contains(&("ipreader".to_owned(), "browse_toc".to_owned())));
    assert!(mcp_pairs.contains(&("agy_context_ip".to_owned(), "list_resources".to_owned())));
    assert!(mcp_pairs.contains(&("basic-memory".to_owned(), "list_resources".to_owned())));

    let sk_names: HashSet<String> = summary
        .skills
        .groups
        .iter()
        .map(|g| g.name.clone())
        .collect();
    assert!(sk_names.contains("patent-doc-format"));
    assert!(sk_names.contains("oil-ui"));
    assert!(sk_names.contains("officecli"));
}

#[test]
fn codex_shell_skill_reads_regression() {
    // 1. Multi-file cat with brace expansion
    let brace_cmd = json!([
        "/bin/zsh",
        "-lc",
        "pwd; cat /Users/u/.orca/bots/audit/skills/{patent-redteam-audit,figure-and-docx-gate}/SKILL.md /Users/u/.codex/skills/officecli/SKILL.md"
    ]);
    assert_eq!(
        extract_shell_skill_reads(Some(&brace_cmd), Some("/Users/u/work")),
        vec![
            "patent-redteam-audit".to_owned(),
            "figure-and-docx-gate".to_owned(),
            "officecli".to_owned(),
        ]
    );

    // 2. Compound commands with head / sed / nl / newline / pipe
    let compound_cmd = json!([
        "/bin/zsh",
        "-lc",
        "head -118 ~/.codex/skills/fuguang-capture/SKILL.md | tail -n 20\nsed -n '1,120p' ~/.codex/skills/patent-search/SKILL.md && nl -ba skills/figure-gate/SKILL.md"
    ]);
    assert_eq!(
        extract_shell_skill_reads(Some(&compound_cmd), Some("/Users/u/work")),
        vec![
            "fuguang-capture".to_owned(),
            "patent-search".to_owned(),
            "figure-gate".to_owned(),
        ]
    );

    // 3. Negative tests: ls, wc -l loop, rg, heredoc python must NEVER count as skill reads
    let negative_cmds = [
        json!([
            "/bin/zsh",
            "-lc",
            "ls -ld ~/.codex/skills/accidental-data-loss-prevention/SKILL.md"
        ]),
        json!([
            "/bin/zsh",
            "-lc",
            "for x in '/Users/u/.codex/skills/officecli/SKILL.md'; do wc -l \"$x\"; done"
        ]),
        json!([
            "/bin/zsh",
            "-lc",
            "rg -n 'SKILL.md' src/ && find ~/.codex -name SKILL.md"
        ]),
        json!([
            "/bin/zsh",
            "-lc",
            "python3 - <<'PY'\ncat /Users/u/.codex/skills/fake/SKILL.md\nPY"
        ]),
    ];
    for cmd in negative_cmds {
        assert!(
            extract_shell_skill_reads(Some(&cmd), Some("/Users/u/work")).is_empty(),
            "must not falsely detect skill reads in {cmd}"
        );
    }

    // 4. End-to-end ActivityReader on Codex CommandExecution with parsed_cmd type=unknown
    let info = SessionInfo {
        id: "codex-test-1".to_owned(),
        client: Client::Codex,
        cwd: "/Users/u/work".to_owned(),
        model: "gpt-5.4".to_owned(),
        updated_at: "2026-12-19T02:00:00.000Z".to_owned(),
        parent_id: None,
        title: None,
        surface: None,
        model_name: None,
    };
    let mut reader = ActivityReader::new(&info);
    let ok_ev = json!({
        "type": "event_msg",
        "timestamp": "2026-12-19T02:00:01.000Z",
        "payload": {
            "type": "item_completed",
            "thread_id": "codex-test-1",
            "item": {
                "type": "CommandExecution",
                "id": "cmd_1",
                "command": ["/bin/zsh", "-lc", "cat ~/.codex/skills/{officecli,fuguang-capture}/SKILL.md | head -50"],
                "cwd": "/Users/u/work",
                "parsed_cmd": [{"type": "unknown", "cmd": "cat ..."}],
                "exit_code": 0,
                "status": "completed"
            }
        }
    });
    let fail_ev = json!({
        "type": "event_msg",
        "timestamp": "2026-12-19T02:00:02.000Z",
        "payload": {
            "type": "item_completed",
            "thread_id": "codex-test-1",
            "item": {
                "type": "CommandExecution",
                "id": "cmd_2",
                "command": ["/bin/zsh", "-lc", "cat ~/.codex/skills/missing-skill/SKILL.md"],
                "cwd": "/Users/u/work",
                "parsed_cmd": [{"type": "unknown", "cmd": "cat ..."}],
                "exit_code": 1,
                "status": "failed"
            }
        }
    });
    reader.accept(ok_ev.as_object().expect("obj"), true);
    reader.accept(fail_ev.as_object().expect("obj"), true);
    let log = reader.finish(true);
    let summary = summarize_activity(&log, &[]);
    assert_eq!(
        summary.skills.total, 2,
        "only succeeded command skill reads should count"
    );
    assert_eq!(summary.skills.reads, 2);
}

#[test]
fn rejected_activity_and_multi_client_turn_task_parity() {
    use lens_types::{ActivityStatus, UsageThresholds};

    // 1. UsageThresholds 4-band classification
    let th = UsageThresholds {
        caution: 50.0,
        warning: 75.0,
        critical: 90.0,
    };
    assert_eq!(th.band(20.0), "normal");
    assert_eq!(th.band(50.0), "caution");
    assert_eq!(th.band(75.0), "warning");
    assert_eq!(th.band(90.0), "critical");

    // 2. Claude: User rejected tool use != Failed, plus last_turn_tokens & open agents/workflows + TaskStop
    let claude_info = SessionInfo {
        id: "claude-parity-1".to_owned(),
        client: Client::Claude,
        cwd: "/tmp/work".to_owned(),
        model: "claude-sonnet-4-6".to_owned(),
        updated_at: "2026-12-19T03:00:00.000Z".to_owned(),
        parent_id: None,
        title: None,
        surface: None,
        model_name: None,
    };
    let claude_events = vec![
        json!({
            "type": "user",
            "uuid": "u1",
            "timestamp": "2026-12-19T03:00:01.000Z",
            "message": { "role": "user", "content": "turn one" }
        }),
        json!({
            "type": "assistant",
            "uuid": "a1",
            "timestamp": "2026-12-19T03:00:02.000Z",
            "message": {
                "id": "msg_1",
                "model": "claude-sonnet-4-6",
                "usage": { "input_tokens": 1000, "output_tokens": 200 },
                "content": [
                    { "type": "tool_use", "id": "tu_mcp_rej", "name": "mcp__demo__query", "input": {} },
                    { "type": "tool_use", "id": "tu_mcp_fail", "name": "mcp__demo__query", "input": {} },
                    { "type": "tool_use", "id": "tu_ag_1", "name": "Agent", "input": { "run_in_background": true } },
                    { "type": "tool_use", "id": "tu_ag_2", "name": "Agent", "input": { "run_in_background": true } },
                    { "type": "tool_use", "id": "tu_wf_1", "name": "Workflow", "input": { "run_in_background": true } }
                ]
            }
        }),
        json!({
            "type": "user",
            "uuid": "u_res_1",
            "timestamp": "2026-12-19T03:00:03.000Z",
            "toolUseResult": "User rejected tool use",
            "message": {
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "tu_mcp_rej", "is_error": true, "content": "User rejected tool use" }
                ]
            }
        }),
        json!({
            "type": "user",
            "uuid": "u_res_2",
            "timestamp": "2026-12-19T03:00:04.000Z",
            "message": {
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "tu_mcp_fail", "is_error": true, "content": "connection timeout" }
                ]
            }
        }),
        json!({
            "type": "user",
            "uuid": "u_res_ag2",
            "timestamp": "2026-12-19T03:00:05.000Z",
            "toolUseResult": { "agentId": "ag_stop_me", "isAsync": true },
            "message": {
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "tu_ag_2", "is_error": false, "content": "launched" }
                ]
            }
        }),
        json!({
            "type": "assistant",
            "uuid": "a2",
            "timestamp": "2026-12-19T03:00:06.000Z",
            "message": {
                "id": "msg_2",
                "model": "claude-sonnet-4-6",
                "usage": { "input_tokens": 500, "output_tokens": 50 },
                "content": [
                    { "type": "tool_use", "id": "tu_stop", "name": "TaskStop", "input": { "task_id": "ag_stop_me" } }
                ]
            }
        }),
        json!({
            "type": "user",
            "uuid": "u_stop_res",
            "timestamp": "2026-12-19T03:00:07.000Z",
            "message": {
                "role": "user",
                "content": [
                    { "type": "tool_result", "tool_use_id": "tu_stop", "is_error": false, "content": "stopped" }
                ]
            }
        }),
        json!({
            "type": "user",
            "uuid": "u2",
            "timestamp": "2026-12-19T03:00:10.000Z",
            "message": { "role": "user", "content": "turn two" }
        }),
        json!({
            "type": "assistant",
            "uuid": "a3",
            "timestamp": "2026-12-19T03:00:11.000Z",
            "message": {
                "id": "msg_3",
                "model": "claude-sonnet-4-6",
                "usage": { "input_tokens": 300, "cache_read_input_tokens": 100, "output_tokens": 80 },
                "content": [{ "type": "text", "text": "done" }]
            }
        }),
    ];
    let claude_parsed = parse_events(&claude_info, claude_events, false);
    let claude_act = summarize_activity(claude_parsed.activity.as_ref().expect("act"), &[]);
    assert_eq!(claude_act.mcp.total, 2);
    assert_eq!(claude_act.mcp.rejected, 1);
    assert_eq!(claude_act.mcp.failed, 1);
    assert_eq!(
        claude_parsed
            .telemetry
            .as_ref()
            .and_then(|t| t.last_turn_tokens),
        Some(480),
        "last turn tokens should reset on turn two and sum input+cache+output"
    );
    assert_eq!(
        claude_parsed.open_agents.len(),
        1,
        "one agent stopped by TaskStop, one still open"
    );
    assert_eq!(claude_parsed.open_workflows.len(), 1);

    // 3. Codex: declined command is Rejected, turn_context resets last_turn_tokens, spawn_agent tracked
    let codex_info = SessionInfo {
        id: "codex-parity-1".to_owned(),
        client: Client::Codex,
        cwd: "/tmp/work".to_owned(),
        model: "gpt-5.4".to_owned(),
        updated_at: "2026-12-19T03:05:00.000Z".to_owned(),
        parent_id: None,
        title: None,
        surface: None,
        model_name: None,
    };
    let codex_events = vec![
        json!({
            "type": "turn_context",
            "timestamp": "2026-12-19T03:05:01.000Z",
            "payload": { "thread_id": "codex-parity-1", "model": "gpt-5.4" }
        }),
        json!({
            "type": "event_msg",
            "timestamp": "2026-12-19T03:05:02.000Z",
            "payload": {
                "type": "item_completed",
                "thread_id": "codex-parity-1",
                "item": {
                    "type": "CommandExecution",
                    "id": "cmd_declined",
                    "command": ["rm", "-rf", "/tmp/foo"],
                    "status": "declined"
                }
            }
        }),
        json!({
            "type": "response_item",
            "timestamp": "2026-12-19T03:05:03.000Z",
            "payload": {
                "type": "function_call",
                "call_id": "spawn_1",
                "name": "spawn_agent",
                "arguments": "{}"
            }
        }),
        json!({
            "type": "token_usage_record",
            "timestamp": "2026-12-19T03:05:04.000Z",
            "payload": {
                "thread_id": "codex-parity-1",
                "response_id": "resp_1",
                "model": "gpt-5.4",
                "usage": { "input_tokens": 900, "output_tokens": 120 }
            }
        }),
    ];
    let codex_parsed = parse_events(&codex_info, codex_events, false);
    let codex_act = summarize_activity(codex_parsed.activity.as_ref().expect("act"), &[]);
    assert_eq!(codex_act.commands.rejected, 1);
    assert_eq!(codex_act.commands.failed, 0);
    assert_eq!(
        codex_act.commands.recent[0].status,
        ActivityStatus::Rejected
    );
    assert_eq!(
        codex_parsed
            .telemetry
            .as_ref()
            .and_then(|t| t.last_turn_tokens),
        Some(1020)
    );
    assert_eq!(codex_parsed.open_agents.len(), 1);
}
