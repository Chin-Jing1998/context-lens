use crate::activity::{ActivityLog, summarize_activity};
use crate::agy::{
    AgyRoots, agy_session_history, agy_stamp, default_agy_roots, discover_agy_sessions,
    read_agy_file, read_agy_live,
};
use crate::claude_desktop::describe_claude_desktop;
use crate::claude_details::summarize_details;
use crate::context::{
    BufferMeasurement, BufferPlacement, BuildContextArgs, build_context, percentage_number,
    token_number,
};
use crate::orca_session::orca_account_roots;
use crate::quota::current_quota;
use crate::reader::{ParsedSession, read_session};
use crate::session_details::{DetailQuery, DetailSource, build_session_details};
use crate::sessions::{
    AdditionalRoots, LiveClaude, SessionFile, SessionRoots, checkpoint, discover_sessions,
    metadata_ino, metadata_mtime_ms, read_live_claude, session_key_info,
};
use crate::settings::{
    ClaudeSettingsArgs, CodexSettingsArgs, LaunchSettings, SettingsResult, read_prices,
    resolve_claude_settings, resolve_codex_settings,
};
use crate::timing::session_timing;
use crate::usage::{
    INPUT_TOKEN_KEYS, add_totals, cache_state, estimate_cost, measured_req, req_token,
    set_totals_token, sum_requests, totals_token, uncached_input_req,
};
use crate::workspace::read_workspace_git;
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_hud_runtime::config_io::load_config_files;
use lens_hud_runtime::paths::{current_env_map, logic_paths, resolve_claude_paths};
use lens_types::{
    Accuracy, Budget, BudgetScope, Client, ContextView, HudSnapshot, LensConfig, Measurement,
    RequestUsage, SessionDetailsResponse, SessionSurface, SessionTelemetry, SnapshotSession,
    SnapshotTotals, TimingStatus, TokenKey, Totals, UsageThresholds, VcsKind,
    official_model_metadata,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

const STALE_OPEN_TASK_MS: i64 = 12 * 3600 * 1000;

fn fast_git_branch(cwd: &str) -> Option<String> {
    if cwd.is_empty() {
        return None;
    }
    let mut cur = Path::new(cwd);
    for _ in 0..16 {
        if cur.join(".jj").is_dir() {
            return None;
        }
        let dot_git = cur.join(".git");
        if dot_git.is_dir() {
            let head = fs::read_to_string(dot_git.join("HEAD")).ok()?;
            return head
                .trim()
                .strip_prefix("ref: refs/heads/")
                .map(str::to_owned);
        }
        if dot_git.is_file() {
            let content = fs::read_to_string(&dot_git).ok()?;
            let gitdir_raw = content.trim().strip_prefix("gitdir:")?.trim();
            let gitdir = if Path::new(gitdir_raw).is_absolute() {
                PathBuf::from(gitdir_raw)
            } else {
                cur.join(gitdir_raw)
            };
            let head = fs::read_to_string(gitdir.join("HEAD")).ok()?;
            return head
                .trim()
                .strip_prefix("ref: refs/heads/")
                .map(str::to_owned);
        }
        cur = cur.parent()?;
    }
    None
}

fn compute_totals(parsed: &ParsedSession, requests: &[RequestUsage]) -> Totals {
    let mut sum = sum_requests(requests, parsed.complete);
    if let Some(ref cumulative) = parsed.cumulative {
        let baseline = uncached_input_req(cumulative);
        if measured_req(cumulative, TokenKey::Input)
            && (cumulative.input > sum.input
                || (cumulative.input == sum.input && sum.hit_rate.is_none() && baseline.is_some()))
            && cumulative.cache_read.saturating_add(cumulative.cache_write) <= cumulative.input
        {
            if cumulative.input > sum.input {
                sum.complete = false;
            }
            if let Some(ref mut miss) = sum.missing_tokens {
                miss.retain(|k| !INPUT_TOKEN_KEYS.contains(k));
            }
            for key in INPUT_TOKEN_KEYS {
                set_totals_token(&mut sum, key, req_token(cumulative, key));
                if !measured_req(cumulative, key) {
                    sum.missing_tokens.get_or_insert_with(Vec::new).push(key);
                }
            }
            if sum.missing_tokens.as_ref().is_some_and(Vec::is_empty) {
                sum.missing_tokens = None;
            }
            sum.uncached_input = baseline;
            sum.hit_rate = if baseline.is_some() && sum.input > 0 {
                Some(sum.cache_read as f64 / sum.input as f64)
            } else {
                None
            };
        }
        for key in [TokenKey::Output, TokenKey::Reasoning] {
            if !measured_req(cumulative, key) {
                continue;
            }
            if let Some(ref mut miss) = sum.missing_tokens {
                miss.retain(|k| *k != key);
                if miss.is_empty() {
                    sum.missing_tokens = None;
                }
            }
            let cval = req_token(cumulative, key);
            if cval > totals_token(&sum, key) {
                set_totals_token(&mut sum, key, cval);
                sum.complete = false;
            }
        }
        if !sum.complete {
            sum.requests = None;
            sum.cache_read_requests = None;
        }
    }
    if requests.is_empty() && parsed.cumulative.is_none() && !sum.complete {
        sum.requests = None;
        sum.cache_read_requests = None;
    }
    sum
}

#[derive(Debug, Clone, Default)]
pub struct CollectorRoots {
    pub claude: Option<PathBuf>,
    pub codex: Option<PathBuf>,
    pub agy: Option<AgyRoots>,
}

#[derive(Debug, Clone, Default)]
pub struct SnapshotOptions {
    pub view: Option<ContextView>,
    pub launch: Option<LaunchSettings>,
    pub live: Option<LiveClaude>,
    pub git: bool,
}

#[derive(Clone)]
struct CachedParse {
    stamp: String,
    size: u64,
    data: ParsedSession,
}

pub struct SessionCollector {
    roots: Option<CollectorRoots>,
    files: Vec<SessionFile>,
    scanned_ms: i64,
    parsed_order: VecDeque<PathBuf>,
    parsed: HashMap<PathBuf, CachedParse>,
}

impl Default for SessionCollector {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SessionCollector {
    pub fn new(roots: Option<CollectorRoots>) -> Self {
        Self {
            roots,
            files: Vec::new(),
            scanned_ms: 0,
            parsed_order: VecDeque::new(),
            parsed: HashMap::new(),
        }
    }

    pub fn list(&mut self, refresh: bool) -> &[SessionFile] {
        let now = Utc::now().timestamp_millis();
        if refresh || now - self.scanned_ms > 2000 {
            let (sroots, extra, agy_roots) = match &self.roots {
                Some(r) => (
                    SessionRoots {
                        claude: r.claude.clone(),
                        codex: r.codex.clone(),
                    },
                    None,
                    r.agy.clone().unwrap_or_default(),
                ),
                None => {
                    let orca = orca_account_roots(None);
                    (SessionRoots::default(), Some(orca), default_agy_roots())
                }
            };
            let add_roots = extra.as_ref().map(|e| AdditionalRoots {
                claude: e.claude.clone(),
                codex: e.codex.clone(),
            });
            let mut files = describe_claude_desktop(discover_sessions(&sroots, add_roots.as_ref()));
            let empty_map = HashMap::new();
            let agy_cli = extra.as_ref().map(|e| e.agy.as_slice()).unwrap_or(&[]);
            let agy_orca = extra
                .as_ref()
                .map(|e| &e.agy_sessions)
                .unwrap_or(&empty_map);
            files.extend(discover_agy_sessions(&agy_roots, agy_cli, agy_orca));
            files.sort_by(|a, b| {
                let ta = DateTime::parse_from_rfc3339(&a.info.updated_at)
                    .ok()
                    .map(|d| d.timestamp_millis())
                    .unwrap_or(0);
                let tb = DateTime::parse_from_rfc3339(&b.info.updated_at)
                    .ok()
                    .map(|d| d.timestamp_millis())
                    .unwrap_or(0);
                tb.cmp(&ta)
            });
            self.files = files;
            self.scanned_ms = now;
        }
        &self.files
    }

    fn save_parsed(&mut self, file: PathBuf, entry: CachedParse) {
        if !self.parsed.contains_key(&file) {
            if self.parsed.len() >= 32
                && let Some(oldest) = self.parsed_order.pop_front()
            {
                self.parsed.remove(&oldest);
            }
            self.parsed_order.push_back(file.clone());
        }
        self.parsed.insert(file, entry);
    }

    fn read_file(&mut self, file: &SessionFile) -> Result<ParsedSession> {
        let stat = fs::metadata(&file.file)?;
        let history = agy_session_history(file);
        let surface_tag = match file.info.surface {
            Some(SessionSurface::Desktop) => "desktop",
            Some(SessionSurface::Cli) => "cli",
            None => "",
        };
        let stamp = if file.info.client == Client::Agy {
            match history.as_deref() {
                Some(h) => format!("{}:{}", agy_stamp(&file.file), agy_stamp(h)),
                None => agy_stamp(&file.file),
            }
        } else {
            format!(
                "{}:{}:{}:{}:{surface_tag}",
                metadata_ino(&stat),
                stat.len(),
                metadata_mtime_ms(&stat),
                file.info.model
            )
        };

        if let Some(old) = self.parsed.get_mut(&file.file)
            && old.stamp == stamp
        {
            if file.info.client != Client::Claude
                || file
                    .info
                    .title
                    .as_deref()
                    .is_some_and(|t| !t.is_empty() && t != "未命名对话")
            {
                old.data.info.title = file.info.title.clone();
            }
            return Ok(old.data.clone());
        }

        if file.info.client == Client::Agy {
            match read_agy_file(file, history.as_deref(), false) {
                Ok(data) => {
                    self.save_parsed(
                        file.file.clone(),
                        CachedParse {
                            stamp,
                            size: stat.len(),
                            data: data.clone(),
                        },
                    );
                    return Ok(data);
                }
                Err(err) => {
                    let is_busy_or_locked = err
                        .downcast_ref::<rusqlite::Error>()
                        .and_then(|e| match e {
                            rusqlite::Error::SqliteFailure(ffi, _) => {
                                Some(ffi.extended_code.get() & 255)
                            }
                            _ => None,
                        })
                        .is_some_and(|code| code == 5 || code == 6);
                    if is_busy_or_locked
                        && let Some(old) = self.parsed.get(&file.file)
                        && stamp.split(':').next() == old.stamp.split(':').next()
                    {
                        return Ok(old.data.clone());
                    }
                    return Err(err);
                }
            }
        }

        let mut data = read_session(&file.file, &file.info, false)?;
        let observed: HashSet<String> = data.requests.iter().map(|r| r.id.clone()).collect();
        let saved = checkpoint(&data.info, &data.requests, data.cumulative.as_ref());
        let retained_older = saved.requests.iter().any(|r| !observed.contains(&r.id));
        data.requests = saved.requests;
        data.cumulative = saved.cumulative;
        if retained_older {
            if let Some(ref mut act) = data.activity {
                act.complete = false;
            }
            if let Some(ref mut tim) = data.timing {
                tim.complete = false;
            }
            if let Some(ref mut det) = data.details {
                det.complete = false;
            }
            data.warnings.push(
                "Older request counters were retained; detailed event history is incomplete"
                    .to_owned(),
            );
        }

        if let Some(old) = self.parsed.get(&file.file)
            && stat.len() < old.size
        {
            data.warnings
                .push("Log was truncated; retained deduplicated token checkpoint".to_owned());
            if let Some(ref mut act) = data.activity {
                act.complete = false;
            }
            if let Some(ref mut tim) = data.timing {
                tim.complete = false;
            }
            if let Some(ref mut det) = data.details {
                det.complete = false;
            }
        }

        self.save_parsed(
            file.file.clone(),
            CachedParse {
                stamp,
                size: stat.len(),
                data: data.clone(),
            },
        );
        Ok(data)
    }

    pub fn get(&mut self, key: &str, options: &SnapshotOptions) -> Result<HudSnapshot> {
        let file = self
            .list(false)
            .iter()
            .find(|f| session_key_info(&f.info) == key)
            .cloned();
        let Some(file) = file else {
            bail!("Session not found; refresh the session list");
        };
        self.snapshot(&file, options)
    }

    pub fn details(&mut self, key: &str, query: &DetailQuery) -> Result<SessionDetailsResponse> {
        let files = self.list(false).to_vec();
        let Some(file) = files
            .iter()
            .find(|v| session_key_info(&v.info) == key)
            .cloned()
        else {
            bail!("Session not found; refresh the session list");
        };

        let mut selected = vec![file.clone()];
        let mut ids: HashSet<String> = HashSet::from([file.info.id.clone()]);
        for _ in 0..20 {
            let mut added = false;
            for child in &files {
                if child.info.client == file.info.client
                    && let Some(ref pid) = child.info.parent_id
                    && ids.contains(pid)
                    && ids.insert(child.info.id.clone())
                {
                    selected.push(child.clone());
                    added = true;
                }
            }
            if !added {
                break;
            }
        }

        let mut sources = Vec::new();
        let mut unavailable = Vec::new();
        for (i, current) in selected.into_iter().enumerate() {
            match self.read_file(&current) {
                Ok(parsed) => sources.push(DetailSource {
                    file: current,
                    parsed,
                }),
                Err(err) => {
                    if i == 0 {
                        return Err(err);
                    }
                    unavailable.push(current.info.id);
                }
            }
        }
        let prices = read_prices().unwrap_or_default();
        build_session_details(key, &sources, &prices, query, unavailable)
    }

    pub fn snapshot(
        &mut self,
        file: &SessionFile,
        options: &SnapshotOptions,
    ) -> Result<HudSnapshot> {
        let main = self.read_file(file)?;
        let mut warnings = main.warnings.clone();
        let main_totals = compute_totals(&main, &main.requests);
        let mut ids: HashSet<String> = main.requests.iter().map(|r| r.id.clone()).collect();
        let mut requests = main.requests.clone();
        let mut agent_totals = sum_requests(&[], true);
        let mut agent_count = 0u64;
        let mut agent_activity: Vec<ActivityLog> = Vec::new();
        let mut child_timings: Vec<crate::timing::TimingLog> = Vec::new();

        let all_files = self.list(false).to_vec();
        let mut descendants: HashSet<String> = HashSet::from([file.info.id.clone()]);
        for _ in 0..20 {
            let mut added = false;
            for child in &all_files {
                if child.info.client != file.info.client {
                    continue;
                }
                let Some(ref pid) = child.info.parent_id else {
                    continue;
                };
                if !descendants.contains(pid) || !descendants.insert(child.info.id.clone()) {
                    continue;
                }
                added = true;
                agent_count += 1;
                match self.read_file(child) {
                    Ok(parsed) => {
                        if let Some(ref act) = parsed.activity {
                            agent_activity.push(act.clone());
                        }
                        if let Some(ref tim) = parsed.timing {
                            child_timings.push(tim.clone());
                        }
                        let own: Vec<RequestUsage> = parsed
                            .requests
                            .iter()
                            .filter(|r| !ids.contains(&r.id))
                            .cloned()
                            .collect();
                        for r in &own {
                            ids.insert(r.id.clone());
                        }
                        requests.extend(own.iter().cloned());
                        let mut p_adj = parsed.clone();
                        if own.len() != parsed.requests.len() {
                            p_adj.cumulative = None;
                        }
                        agent_totals = add_totals(&agent_totals, &compute_totals(&p_adj, &own));
                        for w in parsed.warnings {
                            warnings.push(format!("Agent {}: {w}", child.info.id));
                        }
                    }
                    Err(_) => {
                        agent_totals.complete = false;
                        agent_activity.push(ActivityLog {
                            calls: Vec::new(),
                            complete: false,
                        });
                        warnings.push(format!("Agent {}: log unavailable", child.info.id));
                    }
                }
            }
            if !added {
                break;
            }
        }

        let now = Utc::now().timestamp_millis();
        let candidate = if file.info.client == Client::Claude {
            options
                .live
                .clone()
                .or_else(|| read_live_claude(&main.info))
        } else {
            None
        };
        let live = candidate.filter(|c| {
            c.stdin.get("session_id").and_then(Value::as_str) == Some(main.info.id.as_str())
                && DateTime::parse_from_rfc3339(&c.at).is_ok()
        });

        let mut used = main.used;
        let mut capacity = main.capacity.filter(|&c| c > 0);
        let mut at = main.at.clone();
        let mut reported_percent: Option<f64> = None;

        let fresh = live.as_ref().is_some_and(|l| match at.as_deref() {
            None => true,
            Some(a) => {
                let lt = DateTime::parse_from_rfc3339(&l.at)
                    .ok()
                    .map(|d| d.timestamp_millis());
                let at_ms = DateTime::parse_from_rfc3339(a)
                    .ok()
                    .map(|d| d.timestamp_millis());
                matches!((lt, at_ms), (Some(x), Some(y)) if x >= y)
            }
        });

        if fresh && let Some(ref l) = live {
            let cw = l.stdin.get("context_window").and_then(Value::as_object);
            let cu = cw
                .and_then(|w| w.get("current_usage"))
                .and_then(Value::as_object);
            let live_used = cu.and_then(|u| {
                let inp = token_number(u.get("input_tokens"))?;
                let cr = token_number(u.get("cache_read_input_tokens")).unwrap_or(0);
                let cw_t = token_number(u.get("cache_creation_input_tokens")).unwrap_or(0);
                Some(inp.saturating_add(cr).saturating_add(cw_t))
            });
            reported_percent =
                percentage_number(cw.and_then(|w| w.get("used_percentage"))).filter(|&p| p > 0.0);
            if let Some(lu) = live_used.filter(|&v| v > 0 && v <= 9_007_199_254_740_991) {
                used = Some(lu);
            } else if main.info.surface != Some(SessionSurface::Desktop)
                || reported_percent.is_some()
            {
                used = None;
            }
            if live_used.is_some_and(|v| v > 0) || reported_percent.is_some() {
                at = Some(l.at.clone());
            }
        }

        let metadata = if file.info.client == Client::Claude {
            official_model_metadata(Some(&main.info.model))
        } else {
            None
        };
        let context_live = live.as_ref().filter(|l| {
            let live_model = l
                .stdin
                .get("model")
                .and_then(Value::as_object)
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str);
            fresh
                || live_model == Some(main.info.model.as_str())
                || metadata.is_some_and(|meta| {
                    live_model
                        .and_then(|m| official_model_metadata(Some(m)))
                        .is_some_and(|lm| lm.id == meta.id)
                })
        });

        if let Some(cl) = context_live
            && (fresh || capacity.is_none())
            && let Some(sz) = token_number(
                cl.stdin
                    .get("context_window")
                    .and_then(Value::as_object)
                    .and_then(|w| w.get("context_window_size")),
            )
            .filter(|&v| v > 0)
        {
            capacity = Some(sz);
        }

        let agy_live = if file.info.client == Client::Agy {
            read_agy_live(&main.info, main.at.as_deref())
        } else {
            None
        };
        if let Some(pct) = agy_live.as_ref().and_then(|al| al.percent) {
            reported_percent = Some(pct);
        }

        let mut settings: SettingsResult = match file.info.client {
            Client::Claude => {
                let model_for_settings = context_live
                    .and_then(|cl| {
                        cl.stdin
                            .get("model")
                            .and_then(Value::as_object)
                            .and_then(|m| m.get("id"))
                            .and_then(Value::as_str)
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or(main.info.model.as_str());
                let empty_env = HashMap::new();
                let env_ref = context_live.map(|c| &c.environment).unwrap_or(&empty_env);
                resolve_claude_settings(ClaudeSettingsArgs {
                    cwd: &main.info.cwd,
                    model: model_for_settings,
                    capacity,
                    env: env_ref,
                    launch: options
                        .launch
                        .as_ref()
                        .or_else(|| context_live.and_then(|c| c.launch.as_ref())),
                    files: None,
                    global_file: None,
                })
            }
            Client::Codex => resolve_codex_settings(CodexSettingsArgs {
                cwd: &main.info.cwd,
                capacity,
                launch: options.launch.as_ref(),
                home: None,
                runtime: Some(&main.runtime),
            }),
            Client::Agy => SettingsResult {
                capacity: agy_live.as_ref().and_then(|al| al.size),
                warnings: Vec::new(),
                budget: Budget {
                    tokens: capacity,
                    accuracy: if capacity.is_none() {
                        Accuracy::Unknown
                    } else {
                        Accuracy::Reported
                    },
                    scope: BudgetScope::Total,
                    source: "Antigravity 会话有效上下文预算".to_owned(),
                    disabled: None,
                    prefix_tokens: None,
                },
            },
        };

        warnings.extend(settings.warnings);

        if let Some(hud_win) = context_live
            .and_then(|c| c.hud_window)
            .filter(|&w| w > 0 && w <= 9_007_199_254_740_991)
        {
            settings.budget.tokens = Some(hud_win);
            settings.budget.accuracy = Accuracy::Configured;
            settings.budget.source =
                "Context Lens display.autoCompactWindow (manual HUD override)".to_owned();
        }
        if file.info.client == Client::Claude && live.is_none() {
            warnings.push(
                "当前 Claude 会话没有状态栏实时采样；已配置采集命令不代表 Desktop / SDK 已执行它"
                    .to_owned(),
            );
        }
        if file.info.client == Client::Claude && capacity.is_none() && reported_percent.is_none() {
            warnings.push(
                "当前会话未上报有效窗口容量或占用率；不会根据模型别名、公开上限或压缩预算推测窗口占比"
                    .to_owned(),
            );
        }

        let agy_budget_view =
            file.info.client == Client::Agy && agy_live.as_ref().and_then(|a| a.size).is_none();
        let buffer = main.buffer.clone().or_else(|| {
            (agy_budget_view && capacity.is_some()).then(|| BufferMeasurement {
                measurement: Measurement {
                    tokens: None,
                    accuracy: Accuracy::Unknown,
                    source: "Antigravity 窗口外保留空间未上报".to_owned(),
                    at: None,
                },
                placement: BufferPlacement::Outside,
            })
        });

        let selected_view = if file.info.client == Client::Agy {
            if agy_budget_view {
                ContextView::Budget
            } else {
                ContextView::Model
            }
        } else {
            options.view.unwrap_or(ContextView::Budget)
        };

        let mut context = build_context(BuildContextArgs {
            used,
            capacity: settings.capacity,
            budget: settings.budget.clone(),
            categories: main.categories.clone(),
            buffer,
            view: selected_view,
            at,
            reported_percent,
            window_estimated: main.window_estimated
                || agy_live.as_ref().and_then(|a| a.percent).is_some(),
        });

        if file.info.client == Client::Codex
            && let Some(u) = used
            && settings.budget.scope == BudgetScope::Total
            && settings.budget.accuracy == Accuracy::Reported
            && let Some(bt) = settings.budget.tokens
        {
            context.remaining_before_compaction = Some(bt.saturating_sub(u));
        }
        if let Some(ref mb) = main.message_breakdown
            && !mb.is_empty()
        {
            context.message_breakdown = Some(mb.clone());
        }

        let prices = match read_prices() {
            Ok(p) => p,
            Err(_) => {
                warnings
                    .push("Price configuration is invalid; no custom price was applied".to_owned());
                LensConfig::default()
            }
        };

        let all = add_totals(&main_totals, &agent_totals);
        if !all.complete {
            warnings.push(
                "Some history or counters are unavailable; cumulative values may be incomplete and request counts may be unknown"
                    .to_owned(),
            );
        }

        let native_cost_usd = live
            .as_ref()
            .and_then(|l| l.stdin.get("cost"))
            .and_then(Value::as_object)
            .and_then(|c| c.get("total_cost_usd"))
            .and_then(Value::as_f64)
            .filter(|&v| v.is_finite() && v >= 0.0);

        let git = if options.git {
            read_workspace_git(&main.info.cwd)
        } else {
            None
        };

        let hud_env = current_env_map();
        let claude_paths = resolve_claude_paths(&hud_env);
        let lp = logic_paths(&claude_paths, Some(&main.info.cwd), None);
        let hud_cfg = load_config_files(&lp).config;

        let mut telemetry = main.telemetry.clone().unwrap_or_default();
        if let Some(lt) = live.as_ref().and_then(|l| l.telemetry.as_ref()) {
            merge_telemetry(&mut telemetry, lt);
        }
        if let Some(at_t) = agy_live.as_ref().and_then(|a| a.telemetry.as_ref()) {
            merge_telemetry(&mut telemetry, at_t);
        }
        if !fresh && let Some(main_eff) = main.telemetry.as_ref().and_then(|t| t.effort.as_deref())
        {
            telemetry.effort = Some(main_eff.to_owned());
        }

        let open_agents_transcript = main
            .open_agents
            .iter()
            .filter(|&&ts| ts == 0 || now.saturating_sub(ts) <= STALE_OPEN_TASK_MS)
            .count() as u64;
        let running_child_sessions = child_timings
            .iter()
            .filter(|t| {
                let st = session_timing(t, now);
                st.status == TimingStatus::Running
                    && t.last_activity_at
                        .is_none_or(|last| now.saturating_sub(last) <= STALE_OPEN_TASK_MS)
            })
            .count() as u64;
        let running_agents = open_agents_transcript.max(running_child_sessions);
        if running_agents > 0 {
            telemetry.running_agents = Some(running_agents);
        }
        let running_workflows = main
            .open_workflows
            .iter()
            .filter(|&&ts| ts == 0 || now.saturating_sub(ts) <= STALE_OPEN_TASK_MS)
            .count() as u64;
        if running_workflows > 0 {
            telemetry.running_workflows = Some(running_workflows);
        }

        if !hud_cfg.git_status.protected_branches.is_empty() {
            let branch = match git.as_ref() {
                Some(g) if g.vcs == Some(VcsKind::Jj) => None,
                Some(g) => Some(g.branch.clone()),
                None => fast_git_branch(&main.info.cwd).or_else(|| {
                    main.details
                        .as_ref()
                        .and_then(|d| d.metadata.git_branch.as_ref())
                        .map(|m| m.value.clone())
                }),
            };
            if let Some(ref b) = branch
                && hud_cfg.git_status.protected_branches.iter().any(|p| p == b)
            {
                telemetry.protected_branch = Some(true);
            }
        }

        telemetry.usage_thresholds = Some(UsageThresholds {
            caution: hud_cfg.display.usage_caution_threshold,
            warning: hud_cfg.display.usage_warning_threshold,
            critical: hud_cfg.display.usage_critical_threshold,
        });

        let telemetry_opt = (telemetry != SessionTelemetry::default()).then_some(telemetry);

        let mut session_model = main.info.model.clone();
        if file.info.client == Client::Claude
            && (session_model.is_empty() || session_model == "unknown")
            && let Some(lm) = live
                .as_ref()
                .and_then(|l| l.stdin.get("model"))
                .and_then(Value::as_object)
                .and_then(|m| m.get("id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            session_model = lm.to_owned();
        }

        let snapshot_session = SnapshotSession {
            id: main.info.id.clone(),
            client: main.info.client.as_str().to_owned(),
            cwd: main.info.cwd.clone(),
            model: session_model,
            updated_at: main.info.updated_at.clone(),
            parent_id: main.info.parent_id.clone(),
            title: main.info.title.clone(),
            surface: main.info.surface,
            model_name: main.info.model_name.clone(),
            agent: None,
            selected_model: None,
        };

        let quota_source = live
            .as_ref()
            .and_then(|l| l.quota.as_deref())
            .or_else(|| agy_live.as_ref().and_then(|a| a.quota.as_deref()))
            .or(main.quota.as_deref());

        let mut all_warnings = warnings;
        all_warnings.extend(context.warnings.iter().cloned());
        let mut seen_w = HashSet::new();
        all_warnings.retain(|w| seen_w.insert(w.clone()));

        Ok(HudSnapshot {
            session: snapshot_session,
            context,
            totals: SnapshotTotals {
                main: main_totals,
                agents: agent_totals,
                all: all.clone(),
                agent_count,
            },
            cache: cache_state(
                if fresh {
                    live.as_ref().and_then(|l| l.stdin.get("prompt_cache"))
                } else {
                    None
                },
                now,
                live.as_ref().map(|l| l.at.as_str()),
            ),
            activity: main
                .activity
                .as_ref()
                .map(|a| summarize_activity(a, &agent_activity)),
            timing: main.timing.as_ref().map(|t| session_timing(t, now)),
            insights: main.details.as_ref().map(summarize_details),
            quota: current_quota(quota_source, now),
            has_request_details: Some(!requests.is_empty()),
            telemetry: telemetry_opt,
            git,
            cost: estimate_cost(&requests, &prices, all.complete, None),
            native_cost_usd,
            warnings: all_warnings,
            captured_at: DateTime::<Utc>::from_timestamp_millis(now)
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        })
    }
}

fn merge_telemetry(dst: &mut SessionTelemetry, src: &SessionTelemetry) {
    if src.effort.is_some() {
        dst.effort = src.effort.clone();
    }
    if src.advisor_model.is_some() {
        dst.advisor_model = src.advisor_model.clone();
    }
    if src.output_style.is_some() {
        dst.output_style = src.output_style.clone();
    }
    if src.output_speed.is_some() {
        dst.output_speed = src.output_speed;
    }
    if src.auth_method.is_some() {
        dst.auth_method = src.auth_method.clone();
    }
    if src.auth_user.is_some() {
        dst.auth_user = src.auth_user.clone();
    }
    if src.launch_dir.is_some() {
        dst.launch_dir = src.launch_dir.clone();
    }
    if src.added_dirs.is_some() {
        dst.added_dirs = src.added_dirs.clone();
    }
    if src.worktree.is_some() {
        dst.worktree = src.worktree.clone();
    }
    if src.last_turn_tokens.is_some() {
        dst.last_turn_tokens = src.last_turn_tokens;
    }
    if src.running_agents.is_some() {
        dst.running_agents = src.running_agents;
    }
    if src.running_workflows.is_some() {
        dst.running_workflows = src.running_workflows;
    }
    if src.protected_branch.is_some() {
        dst.protected_branch = src.protected_branch;
    }
    if src.usage_thresholds.is_some() {
        dst.usage_thresholds = src.usage_thresholds;
    }
}
