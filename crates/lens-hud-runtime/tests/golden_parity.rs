#![cfg(not(windows))]

use lens_hud_core::StdinData;
use lens_hud_runtime::{HudLensHooks, execute_hud};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use url::Url;

const NOW_MS: i64 = 1_790_856_000_000; // 2026-10-01T12:00:00.000Z
const NOW_SEC: f64 = 1_790_856_000.0;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn merge_json(base: &Value, patch: &Value) -> Value {
    match (base.as_object(), patch.as_object()) {
        (Some(b), Some(p)) => {
            let mut out = b.clone();
            for (k, pv) in p {
                if pv.is_string() && pv.as_str() == Some("__REMOVE__") {
                    out.remove(k);
                } else {
                    let next = match out.get(k) {
                        Some(bv) => merge_json(bv, pv),
                        None => pv.clone(),
                    };
                    out.insert(k.clone(), next);
                }
            }
            Value::Object(out)
        }
        _ => patch.clone(),
    }
}

struct GoldenCase {
    name: String,
    stdin: Value,
    config: Option<Value>,
    git: Option<&'static str>,
    columns: Option<usize>,
    transcript: &'static str,
    project_name: &'static str,
}

impl GoldenCase {
    fn new(name: impl Into<String>, stdin: Value) -> Self {
        Self {
            name: name.into(),
            stdin,
            config: None,
            git: None,
            columns: None,
            transcript: "transcript.jsonl",
            project_name: "my-project",
        }
    }
}

fn build_cases() -> Vec<GoldenCase> {
    let typical = json!({
        "session_id": "golden-session",
        "transcript_path": "<TRANSCRIPT>",
        "cwd": "<PROJECT>",
        "workspace": { "current_dir": "<PROJECT>", "project_dir": "<PROJECT>", "added_dirs": [] },
        "model": { "id": "claude-opus-5-5", "display_name": "Opus 5.5" },
        "version": "2.1.286",
        "output_style": { "name": "default" },
        "cost": {
            "total_cost_usd": 1.2345,
            "total_duration_ms": 3_600_000,
            "total_api_duration_ms": 600_000,
            "total_lines_added": 156,
            "total_lines_removed": 23
        },
        "context_window": {
            "total_input_tokens": 90_000,
            "total_output_tokens": 1_200,
            "context_window_size": 200_000,
            "used_percentage": 45,
            "remaining_percentage": 55,
            "current_usage": {
                "input_tokens": 8_000,
                "output_tokens": 1_200,
                "cache_creation_input_tokens": 2_000,
                "cache_read_input_tokens": 80_000
            }
        },
        "exceeds_200k_tokens": false,
        "rate_limits": {
            "five_hour": { "used_percentage": 25, "resets_at": NOW_SEC + 5_400.0 },
            "seven_day": { "used_percentage": 41.2, "resets_at": NOW_SEC + 3.0 * 86_400.0 + 3_600.0 }
        }
    });

    let rich = merge_json(
        &typical,
        &json!({
            "session_name": "auth-fix",
            "effort": { "level": "high" },
            "thinking": { "enabled": true },
            "fast_mode": false,
            "output_style": { "name": "Explanatory" },
            "workspace": {
                "git_worktree": "feat-auth",
                "repo": { "host": "github.com", "owner": "Chin-Jing1998", "name": "context-lens" }
            },
            "prompt_cache": {
                "warm": true,
                "caching_observed": true,
                "ttl": "5m",
                "expires_at": NOW_SEC + 240.0,
                "requests": 10,
                "misses": 1,
                "hit_ratio": 0.91
            },
            "pr": { "number": 1234, "url": "https://github.com/Chin-Jing1998/context-lens/pull/1234", "review_state": "pending" }
        }),
    );

    let api_user = merge_json(&typical, &json!({ "rate_limits": "__REMOVE__" }));
    let minimal = json!({ "model": { "display_name": "Opus" }, "cwd": "<PROJECT>" });
    let context_warning = merge_json(
        &typical,
        &json!({ "context_window": { "used_percentage": 75, "remaining_percentage": 25 } }),
    );
    let context_critical = merge_json(
        &typical,
        &json!({
            "context_window": {
                "total_input_tokens": 184_000,
                "used_percentage": 92,
                "remaining_percentage": 8,
                "current_usage": { "input_tokens": 12_000, "cache_creation_input_tokens": 4_000, "cache_read_input_tokens": 168_000 }
            }
        }),
    );
    let null_context = merge_json(
        &typical,
        &json!({
            "context_window": { "used_percentage": null, "remaining_percentage": null, "current_usage": null, "total_input_tokens": 0 }
        }),
    );
    let zero_percent_live = merge_json(
        &typical,
        &json!({ "context_window": { "used_percentage": 0, "remaining_percentage": 100 } }),
    );
    let one_million = merge_json(
        &typical,
        &json!({
            "model": { "id": "claude-opus-5-5[1m]", "display_name": "Opus 5.5 (1M context)" },
            "context_window": { "context_window_size": 1_000_000, "used_percentage": 9, "remaining_percentage": 91 }
        }),
    );
    let limit_reached = merge_json(
        &typical,
        &json!({ "rate_limits": { "five_hour": { "used_percentage": 100, "resets_at": NOW_SEC + 1_800.0 } } }),
    );
    let weekly_high = merge_json(
        &typical,
        &json!({ "rate_limits": { "seven_day": { "used_percentage": 85, "resets_at": NOW_SEC + 86_400.0 } } }),
    );
    let spend_limit = merge_json(
        &typical,
        &json!({ "rate_limits": { "spend_limit": { "used_percentage": 62.8, "resets_at": NOW_SEC + 20.0 * 86_400.0 } } }),
    );
    let added_dirs = merge_json(
        &typical,
        &json!({ "workspace": { "added_dirs": ["/work/shared-lib", "/work/docs"] } }),
    );
    let moved_cwd = merge_json(
        &typical,
        &json!({ "cwd": "<PROJECT>/src/lib", "workspace": { "current_dir": "<PROJECT>/src/lib" } }),
    );
    let bedrock = merge_json(
        &api_user,
        &json!({ "model": { "id": "us.anthropic.claude-opus-5-5-v1:0", "display_name": "Opus 5.5" } }),
    );

    let kitchen_sink = json!({
        "gitStatus": { "showAheadBehind": true, "showFileStats": true, "showWorktree": true },
        "display": {
            "showTools": true,
            "showAgents": true,
            "showTodos": true,
            "showSkills": true,
            "showMcp": true,
            "showCost": true,
            "showDailyCost": true,
            "showWeeklyCost": true,
            "showDuration": true,
            "showSpeed": true,
            "showSessionName": true,
            "showClaudeCodeVersion": true,
            "showEffortLevel": true,
            "showPromptCache": true,
            "showCacheHitRate": true,
            "showSessionTokens": true,
            "defaultHideSessionTokens": false,
            "showOutputStyle": true,
            "showSessionStartDate": true,
            "showLastResponseAt": true,
            "showCompactions": true,
            "showAdvisor": true,
            "showConfigCounts": true,
            "usagePace": true
        }
    });

    let mut cases = Vec::new();
    let default_inputs: Vec<(&str, Value)> = vec![
        ("typical", typical.clone()),
        ("rich", rich.clone()),
        ("minimal", minimal.clone()),
        ("apiUser", api_user.clone()),
        ("contextWarning", context_warning),
        ("contextCritical", context_critical.clone()),
        ("nullContext", null_context.clone()),
        ("zeroPercentLiveUsage", zero_percent_live),
        ("oneMillion", one_million),
        ("limitReached", limit_reached.clone()),
        ("weeklyHigh", weekly_high),
        ("spendLimit", spend_limit),
        ("addedDirs", added_dirs),
        ("movedCwd", moved_cwd.clone()),
        ("bedrock", bedrock.clone()),
    ];
    for (n, s) in default_inputs {
        cases.push(GoldenCase::new(format!("default/{n}"), s));
    }
    for cols in [40, 60, 80, 120] {
        let mut c = GoldenCase::new(format!("default/typical@{cols}"), typical.clone());
        c.columns = Some(cols);
        cases.push(c);
    }
    for (n, g, cols) in [
        ("default/git-clean", "clean", None),
        ("default/git-dirty", "dirty", None),
        ("default/git-dirty@40", "dirty", Some(40)),
    ] {
        let mut c = GoldenCase::new(n, typical.clone());
        c.git = Some(g);
        c.columns = cols;
        cases.push(c);
    }

    let options: Vec<(&str, Value)> = vec![
        (
            "contextValue=tokens",
            json!({ "display": { "contextValue": "tokens", "compactContextFormat": "full" } }),
        ),
        (
            "contextValue=remaining",
            json!({ "display": { "contextValue": "remaining", "compactContextFormat": "full" } }),
        ),
        (
            "contextValue=both",
            json!({ "display": { "contextValue": "both", "compactContextFormat": "full" } }),
        ),
        (
            "showContextBar=false",
            json!({ "display": { "showContextBar": false } }),
        ),
        (
            "showTokenBreakdown=false",
            json!({ "display": { "showTokenBreakdown": false } }),
        ),
        (
            "contextThresholds=50/60",
            json!({ "display": { "contextWarningThreshold": 50, "contextCriticalThreshold": 60 } }),
        ),
        (
            "autoCompactWindow=160000",
            json!({ "display": { "autoCompactWindow": 160_000 } }),
        ),
        (
            "usageValue=remaining",
            json!({ "display": { "usageValue": "remaining" } }),
        ),
        (
            "usageBarEnabled=false",
            json!({ "display": { "usageBarEnabled": false } }),
        ),
        (
            "usageCompact=true",
            json!({ "display": { "usageCompact": true } }),
        ),
        (
            "showResetLabel=false",
            json!({ "display": { "showResetLabel": false } }),
        ),
        (
            "timeFormat=absolute",
            json!({ "display": { "timeFormat": "absolute" } }),
        ),
        (
            "timeFormat=both",
            json!({ "display": { "timeFormat": "both" } }),
        ),
        (
            "timeFormat=elapsed",
            json!({ "display": { "timeFormat": "elapsed" } }),
        ),
        (
            "timeFormat=elapsedAndAbsolute",
            json!({ "display": { "timeFormat": "elapsedAndAbsolute" } }),
        ),
        (
            "hourCycle=h12+seconds",
            json!({ "display": { "timeFormat": "absolute", "hourCycle": "h12", "showClockSeconds": true } }),
        ),
        (
            "usageThreshold=50",
            json!({ "display": { "usageThreshold": 50 } }),
        ),
        (
            "sevenDayThreshold=0",
            json!({ "display": { "sevenDayThreshold": 0 } }),
        ),
        (
            "showUsage=false",
            json!({ "display": { "showUsage": false } }),
        ),
        (
            "usagePace=true",
            json!({ "display": { "usagePace": true } }),
        ),
        (
            "modelFormat=compact",
            json!({ "display": { "modelFormat": "compact" } }),
        ),
        (
            "modelFormat=short",
            json!({ "display": { "modelFormat": "short" } }),
        ),
        (
            "modelOverride",
            json!({ "display": { "modelOverride": "My Model" } }),
        ),
        (
            "showProvider+providerName",
            json!({ "display": { "showProvider": true, "providerName": "Acme Proxy" } }),
        ),
        (
            "showModel=false",
            json!({ "display": { "showModel": false } }),
        ),
        (
            "showProject=false",
            json!({ "display": { "showProject": false } }),
        ),
        ("pathLevels=2", json!({ "pathLevels": 2 })),
        (
            "addedDirsLayout=line",
            json!({ "display": { "addedDirsLayout": "line" } }),
        ),
        (
            "showAddedDirs=false",
            json!({ "display": { "showAddedDirs": false } }),
        ),
        (
            "elementOrder=usage,context,project",
            json!({ "elementOrder": ["usage", "context", "project"] }),
        ),
        (
            "mergeGroups=[]",
            json!({ "display": { "mergeGroups": [] } }),
        ),
        (
            "mergeGroups=project+context+usage",
            json!({ "display": { "mergeGroups": [["project", "context", "usage"]] } }),
        ),
        (
            "rightAlign=context",
            json!({ "display": { "mergeGroups": [["project", "context", "usage"]], "rightAlign": ["context"] } }),
        ),
        (
            "elementOrder+cost",
            json!({ "elementOrder": ["project", "context", "usage", "cost"], "display": { "showCost": true, "mergeGroups": [["context", "usage", "cost"]] } }),
        ),
        (
            "projectLineOrder",
            json!({ "projectLineOrder": ["project", "model", "cost"], "display": { "showCost": true } }),
        ),
        (
            "customLine=first",
            json!({ "display": { "customLine": "ship it", "customLinePosition": "first" } }),
        ),
        (
            "customLine=last",
            json!({ "display": { "customLine": "ship it" } }),
        ),
        ("maxWidth=60", json!({ "maxWidth": 60 })),
        ("language=zh-Hans", json!({ "language": "zh-Hans" })),
        ("language=zh-Hant", json!({ "language": "zh-Hant" })),
        (
            "colors",
            json!({ "colors": { "context": "#00ff88", "usage": 141, "warning": "brightMagenta", "model": "red", "barFilled": "■", "barEmpty": "·" } }),
        ),
        (
            "effortFormat=symbol",
            json!({ "display": { "showEffortLevel": true, "effortFormat": "symbol" } }),
        ),
        (
            "effortFormat=text",
            json!({ "display": { "showEffortLevel": true, "effortFormat": "text" } }),
        ),
        (
            "toolsMaxVisible=2+toolNameMaxLength=6",
            json!({ "display": { "showTools": true, "toolsMaxVisible": 2, "toolNameMaxLength": 6 } }),
        ),
        (
            "skillsMaxVisible=1",
            json!({ "display": { "showSkills": true, "skillsMaxVisible": 1 } }),
        ),
        (
            "gitStatus.enabled=false",
            json!({ "gitStatus": { "enabled": false } }),
        ),
        (
            "gitStatus.showDirty=false",
            json!({ "gitStatus": { "showDirty": false } }),
        ),
        (
            "branchOverflow=wrap",
            json!({ "gitStatus": { "branchOverflow": "wrap" } }),
        ),
        (
            "contextDetailMode=always",
            json!({ "display": { "contextDetailMode": "always" } }),
        ),
        (
            "contextDetailMode=warning",
            json!({ "display": { "contextDetailMode": "warning" } }),
        ),
        (
            "contextDetailMode=never",
            json!({ "display": { "contextDetailMode": "never" } }),
        ),
        (
            "compactContextFormat=minimal",
            json!({ "display": { "compactContextFormat": "minimal", "contextValue": "tokens" } }),
        ),
        (
            "defaultHideSessionTokens=false",
            json!({ "display": { "showSessionTokens": true, "defaultHideSessionTokens": false } }),
        ),
        (
            "showCompactionsOnlyWhenPresent=false",
            json!({ "display": { "showCompactions": true, "showCompactionsOnlyWhenPresent": false } }),
        ),
        (
            "showGitFilesInCompact=true",
            json!({ "display": { "showGitFilesInCompact": true } }),
        ),
        (
            "usageDetailMode=always",
            json!({ "display": { "usageDetailMode": "always" } }),
        ),
        (
            "usageDetailMode=never",
            json!({ "display": { "usageDetailMode": "never" } }),
        ),
    ];

    for (n, cfg) in options {
        let mut c = GoldenCase::new(format!("option/{n}"), rich.clone());
        if cfg.get("gitStatus").is_some() {
            c.git = Some("dirty");
        }
        c.config = Some(cfg);
        cases.push(c);
    }

    let toggle_keys = [
        "showTools",
        "showAgents",
        "showTodos",
        "showSkills",
        "showMcp",
        "showCost",
        "showDailyCost",
        "showWeeklyCost",
        "showDuration",
        "showSpeed",
        "showSessionName",
        "showClaudeCodeVersion",
        "showEffortLevel",
        "showPromptCache",
        "showCacheHitRate",
        "showSessionTokens",
        "defaultHideSessionTokens",
        "showOutputStyle",
        "showSessionStartDate",
        "showLastResponseAt",
        "showCompactions",
        "showAdvisor",
        "showConfigCounts",
        "usagePace",
    ];
    for key in toggle_keys {
        let mut c = GoldenCase::new(format!("toggle/{key}"), rich.clone());
        let mut d = Map::new();
        d.insert(key.to_owned(), Value::Bool(true));
        c.config = Some(json!({ "display": Value::Object(d) }));
        cases.push(c);
    }

    let extra_toggles: Vec<(&str, Value, Value)> = vec![
        (
            "toggle/showRoutedCost+bedrock",
            bedrock.clone(),
            json!({ "display": { "showCost": true, "showRoutedCost": true } }),
        ),
        (
            "toggle/showCost+bedrock",
            bedrock,
            json!({ "display": { "showCost": true } }),
        ),
        (
            "toggle/showWeeklyCost+apiUser",
            api_user.clone(),
            json!({ "display": { "showWeeklyCost": true } }),
        ),
        (
            "toggle/weeklyCostPeriod=monday+apiUser",
            api_user.clone(),
            json!({ "display": { "showWeeklyCost": true, "weeklyCostPeriod": "monday" } }),
        ),
    ];
    for (n, s, cfg) in extra_toggles {
        let mut c = GoldenCase::new(n, s);
        c.config = Some(cfg);
        cases.push(c);
    }

    for cols in [None, Some(60), Some(120)] {
        let at = cols.map(|v| format!("@{v}")).unwrap_or_default();
        let mut exp = GoldenCase::new(format!("kitchen-sink/expanded{at}"), rich.clone());
        exp.config = Some(kitchen_sink.clone());
        exp.git = Some("dirty");
        exp.columns = cols;
        cases.push(exp);

        let mut cmp = GoldenCase::new(format!("kitchen-sink/compact{at}"), rich.clone());
        cmp.config = Some(merge_json(
            &kitchen_sink,
            &json!({ "lineLayout": "compact" }),
        ));
        cmp.git = Some("dirty");
        cmp.columns = cols;
        cases.push(cmp);
    }
    {
        let mut c = GoldenCase::new("kitchen-sink/compact+separators", rich.clone());
        c.config = Some(merge_json(
            &kitchen_sink,
            &json!({ "lineLayout": "compact", "showSeparators": true }),
        ));
        c.git = Some("dirty");
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("kitchen-sink/zh-Hans", rich.clone());
        c.config = Some(merge_json(&kitchen_sink, &json!({ "language": "zh-Hans" })));
        c.git = Some("dirty");
        cases.push(c);
    }

    for (n, s) in [
        ("typical", typical.clone()),
        ("apiUser", api_user),
        ("contextCritical", context_critical),
        ("limitReached", limit_reached.clone()),
        ("nullContext", null_context),
        ("minimal", minimal),
    ] {
        let mut c = GoldenCase::new(format!("compact/{n}"), s);
        c.config = Some(json!({ "lineLayout": "compact" }));
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("compact/git-dirty@40", typical.clone());
        c.config = Some(json!({ "lineLayout": "compact" }));
        c.git = Some("dirty");
        c.columns = Some(40);
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("compact/usageCompact", typical.clone());
        c.config = Some(json!({ "lineLayout": "compact", "display": { "usageCompact": true } }));
        cases.push(c);
    }

    let activity =
        json!({ "display": { "showTools": true, "showAgents": true, "showTodos": true } });
    {
        let mut c = GoldenCase::new("activity/expanded", typical.clone());
        c.config = Some(activity.clone());
        c.transcript = "transcript-activity.jsonl";
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("activity/compact", typical.clone());
        c.config = Some(merge_json(&activity, &json!({ "lineLayout": "compact" })));
        c.transcript = "transcript-activity.jsonl";
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("activity/deleted-tasks", typical.clone());
        c.config = Some(json!({ "display": { "showTodos": true } }));
        c.transcript = "transcript-deleted-tasks.jsonl";
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("activity/deleted-tasks-compact", typical.clone());
        c.config = Some(json!({ "lineLayout": "compact", "display": { "showTodos": true } }));
        c.transcript = "transcript-deleted-tasks.jsonl";
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("default/typical@30", typical.clone());
        c.columns = Some(30);
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("default/cjk-path@40", typical.clone());
        c.project_name = "我的项目";
        c.columns = Some(40);
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("default/cjk-path+zh-Hans@40", typical.clone());
        c.project_name = "我的项目";
        c.config = Some(json!({ "language": "zh-Hans" }));
        c.columns = Some(40);
        cases.push(c);
    }
    let one_row = json!({
        "elementOrder": ["project", "context", "usage"],
        "display": { "mergeGroups": [["project", "context", "usage"]] }
    });
    {
        let mut c = GoldenCase::new("option/oneRow@120", rich.clone());
        c.config = Some(one_row.clone());
        c.columns = Some(120);
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("option/oneRow-stacks@50", rich.clone());
        c.config = Some(one_row.clone());
        c.columns = Some(50);
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("option/oneRow+rightAlign=context@120", rich);
        c.config = Some(merge_json(
            &one_row,
            &json!({ "display": { "rightAlign": ["context"] } }),
        ));
        c.columns = Some(120);
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("option/showLaunchDir+movedCwd", moved_cwd);
        c.config = Some(json!({ "pathLevels": 2, "display": { "showLaunchDir": true } }));
        cases.push(c);
    }
    let push_thresholds = json!({
        "gitStatus": { "showAheadBehind": true, "pushWarningThreshold": 1, "pushCriticalThreshold": 3 }
    });
    {
        let mut c = GoldenCase::new("git/ahead+pushThresholds", typical.clone());
        c.config = Some(push_thresholds.clone());
        c.git = Some("ahead");
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("compact/ahead+pushThresholds", typical.clone());
        c.config = Some(merge_json(
            &push_thresholds,
            &json!({ "lineLayout": "compact" }),
        ));
        c.git = Some("ahead");
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("compact/timeFormat=elapsed", typical);
        c.config = Some(json!({ "lineLayout": "compact", "display": { "timeFormat": "elapsed" } }));
        cases.push(c);
    }
    {
        let mut c = GoldenCase::new("compact/timeFormat=elapsed+text", limit_reached);
        c.config = Some(json!({
            "lineLayout": "compact",
            "display": { "timeFormat": "elapsed", "usageBarEnabled": false }
        }));
        cases.push(c);
    }

    cases
}

fn setup_git(cwd: &Path, env: &HashMap<String, String>, state: &str) {
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .args([
                "-c",
                "user.name=Golden",
                "-c",
                "user.email=golden@example.com",
            ])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["commit", "-q", "--allow-empty", "-m", "init"]);
    if state == "ahead" {
        let remote = cwd.parent().expect("parent").join("remote.git");
        let st = Command::new("git")
            .env_clear()
            .envs(env)
            .args(["init", "-q", "--bare"])
            .arg(&remote)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("init bare");
        assert!(st.success());
        git(&["remote", "add", "origin", &remote.display().to_string()]);
        git(&["push", "-q", "-u", "origin", "main"]);
        git(&["commit", "-q", "--allow-empty", "-m", "two"]);
        git(&["commit", "-q", "--allow-empty", "-m", "three"]);
        return;
    }
    if state != "dirty" {
        return;
    }
    fs::write(cwd.join("tracked.txt"), "one\n").expect("write tracked");
    git(&["add", "tracked.txt"]);
    git(&["commit", "-q", "-m", "add file"]);
    fs::write(cwd.join("tracked.txt"), "one\ntwo\nthree\n").expect("modify tracked");
    fs::write(cwd.join("untracked.txt"), "new\n").expect("write untracked");
}

fn parse_expected(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_lines: Vec<&str> = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("### ") {
            if let Some(prev) = cur_name.take() {
                let body = cur_lines.join("\n").trim_end_matches('\n').to_owned();
                out.push((prev, body));
            }
            cur_name = Some(name.to_owned());
            cur_lines.clear();
        } else if cur_name.is_some() {
            cur_lines.push(line);
        }
    }
    if let Some(prev) = cur_name {
        let body = cur_lines.join("\n").trim_end_matches('\n').to_owned();
        out.push((prev, body));
    }
    out
}

fn run_case(golden_dir: &Path, spec: &GoldenCase) -> String {
    let tmp = tempfile::tempdir().expect("tempdir");
    let base = fs::canonicalize(tmp.path()).expect("canonicalize");
    let home = base.join("home");
    let config_dir = home.join(".claude");
    let project = home.join("dev").join(spec.project_name);
    let transcript = config_dir
        .join("projects")
        .join("golden")
        .join("transcript.jsonl");
    fs::create_dir_all(&project).expect("mkdir project");
    fs::create_dir_all(transcript.parent().expect("parent")).expect("mkdir transcript");
    fs::copy(golden_dir.join(spec.transcript), &transcript).expect("copy transcript");

    let plugin_dir = config_dir.join("plugins").join("context-lens");
    fs::create_dir_all(&plugin_dir).expect("mkdir plugin");
    let cfg_val = match &spec.config {
        Some(c) => merge_json(&json!({ "display": { "showTerminal": true } }), c),
        None => json!({ "display": { "showTerminal": true } }),
    };
    fs::write(
        plugin_dir.join("config.json"),
        serde_json::to_string(&cfg_val).expect("serialize config"),
    )
    .expect("write config");

    let mut env = HashMap::new();
    if let Ok(path_env) = std::env::var("PATH") {
        env.insert("PATH".to_owned(), path_env);
    }
    env.insert("HOME".to_owned(), home.display().to_string());
    env.insert(
        "CLAUDE_CONFIG_DIR".to_owned(),
        config_dir.display().to_string(),
    );
    env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
    env.insert("LC_ALL".to_owned(), "en_US.UTF-8".to_owned());
    env.insert("TZ".to_owned(), "UTC".to_owned());
    env.insert("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned());
    env.insert("GIT_CONFIG_NOSYSTEM".to_owned(), "1".to_owned());
    if let Some(cols) = spec.columns {
        env.insert("COLUMNS".to_owned(), cols.to_string());
    }

    if let Some(git_state) = spec.git {
        setup_git(&project, &env, git_state);
    }

    let raw_stdin_str = serde_json::to_string(&spec.stdin)
        .expect("serialize stdin")
        .replace("<PROJECT>", &project.display().to_string())
        .replace("<TRANSCRIPT>", &transcript.display().to_string());
    let raw_stdin_val: Value = serde_json::from_str(&raw_stdin_str).expect("parse stdin val");
    let stdin_data: StdinData =
        serde_json::from_value(raw_stdin_val.clone()).expect("parse stdin data");

    let res = execute_hud(
        None,
        &[],
        false,
        Some((raw_stdin_val, stdin_data)),
        None,
        Some(env),
        Some(NOW_MS),
        &HudLensHooks::default(),
    );
    assert_eq!(res.exit_code, 0, "case {} exited non-zero", spec.name);

    let base_url = Url::from_file_path(&base).expect("file url").to_string();
    let base_url_trimmed = base_url.trim_end_matches('/');
    let base_str = base.display().to_string();

    res.stdout_lines
        .join("\n")
        .replace(base_url_trimmed, "file://<BASE>")
        .replace(&base_str, "<BASE>")
        .replace('\x1b', "\\e")
        .replace('\u{00a0}', "<NBSP>")
        .trim_end()
        .to_owned()
}

#[test]
fn golden_output_matches_expected_byte_for_byte() {
    let golden_dir = repo_root().join("tests").join("golden");
    let expected_raw =
        fs::read_to_string(golden_dir.join("expected.txt")).expect("read expected.txt");
    let expected = parse_expected(&expected_raw);
    let cases = build_cases();

    let expected_names: Vec<&str> = expected.iter().map(|(n, _)| n.as_str()).collect();
    let actual_names: Vec<&str> = cases.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(expected_names, actual_names, "golden case list mismatch");

    let mut diffs = Vec::new();
    for (spec, (_, exp)) in cases.iter().zip(expected.iter()) {
        let actual = run_case(&golden_dir, spec);
        if &actual != exp {
            diffs.push(format!(
                "=== {} ===\nEXPECTED:\n{exp}\nACTUAL:\n{actual}\n",
                spec.name
            ));
        }
    }

    assert!(
        diffs.is_empty(),
        "{} golden case(s) differed:\n{}",
        diffs.len(),
        diffs
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
