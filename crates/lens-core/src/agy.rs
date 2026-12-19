use crate::activity::ActivityLog;
use crate::agy_activity::{AgyTranscriptActivities, ClearedSteps, read_agy_activities};
use crate::agy_context::agy_context_breakdown;
use crate::agy_wire::{WireValue, fields, nested, read_varint, wire_string, wire_timestamp};
use crate::context::{percentage_number, token_number};
use crate::quota::agy_quota;
use crate::reader::ParsedSession;
use crate::sessions::{SessionFile, metadata_ino, metadata_mtime_ms, open_readonly_nofollow};
use crate::settings::{atomic_json, lens_home};
use crate::timing::TimingLog;
use crate::usage::{merge_requests, normalize_usage};
use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use lens_hud_runtime::paths::{current_env_map, home_of};
use lens_types::{
    Client, QuotaLimit, RequestUsage, SessionInfo, SessionSurface, SessionTelemetry, TokenKey,
    sanitize_display_text,
};
use regex::Regex;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use url::Url;

static RE_AGY_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$")
        .unwrap_or_else(|_| unreachable!())
});

const MAX_BLOB: i64 = 16 * 1024 * 1024;
const MAX_READ: i64 = 128 * 1024 * 1024;
const USAGE_FIELDS: [u32; 10] = [1, 2, 3, 4, 5, 7, 9, 11, 12, 13];

pub fn is_agy_id(id: &str) -> bool {
    RE_AGY_ID.is_match(id)
}

#[derive(Debug, Clone, Default)]
pub struct AgyRoots {
    pub desktop: Option<PathBuf>,
    pub cli: Option<PathBuf>,
}

pub fn default_agy_roots() -> AgyRoots {
    let env = current_env_map();
    let home = home_of(&env);
    AgyRoots {
        desktop: Some(home.join(".gemini").join("antigravity")),
        cli: Some(home.join(".gemini").join("antigravity-cli")),
    }
}

fn display_limit(val: Option<&str>, limit: usize) -> String {
    let Some(s) = val else {
        return String::new();
    };
    sanitize_display_text(s)
        .trim()
        .chars()
        .take(limit)
        .collect()
}

fn parse_iso_ms(val: Option<&str>) -> Option<i64> {
    DateTime::parse_from_rfc3339(val?)
        .ok()
        .map(|d| d.timestamp_millis())
}

fn regular_meta(file: &Path) -> Option<fs::Metadata> {
    let stat = fs::symlink_metadata(file).ok()?;
    stat.is_file().then_some(stat)
}

pub fn agy_history(root: &Path, id: &str) -> Option<PathBuf> {
    if !is_agy_id(id) {
        return None;
    }
    let mut dir = root.to_path_buf();
    for part in ["brain", id, ".system_generated", "logs"] {
        dir = dir.join(part);
        let meta = fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() {
            return None;
        }
    }
    let file = dir.join("transcript.jsonl");
    regular_meta(&file).map(|_| file)
}

pub fn agy_session_history(file: &SessionFile) -> Option<PathBuf> {
    if file.info.client != Client::Agy {
        return None;
    }
    if file.file.extension().and_then(|e| e.to_str()) != Some("db") {
        return None;
    }
    let root = file.file.parent()?.parent()?;
    agy_history(root, &file.info.id)
}

pub fn agy_stamp(file: &Path) -> String {
    let stat = regular_meta(file);
    let wal_path = PathBuf::from(format!("{}-wal", file.display()));
    let wal = regular_meta(&wal_path);
    let fmt = |m: Option<fs::Metadata>| match m {
        Some(st) => format!(
            "{}:{}:{}",
            metadata_ino(&st),
            st.len(),
            metadata_mtime_ms(&st)
        ),
        None => "::".to_owned(),
    };
    format!("{}:{}", fmt(stat), fmt(wal))
}

fn open_ro_db(file: &Path) -> Result<Connection> {
    if regular_meta(file).is_none() {
        bail!("Antigravity 数据库已移除");
    }
    let db = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.busy_timeout(Duration::from_millis(150))?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA busy_timeout=150;")?;
    Ok(db)
}

fn workspace_from_json(value: Option<&str>) -> String {
    let Some(s) = value else {
        return String::new();
    };
    if s.len() > 32_768 {
        return String::new();
    }
    let Ok(Value::Array(uris)) = serde_json::from_str::<Value>(s) else {
        return String::new();
    };
    for uri in uris {
        let Some(u) = uri.as_str() else {
            continue;
        };
        if !u.starts_with("file://") {
            continue;
        }
        if let Ok(parsed) = Url::parse(u) {
            if let Ok(path) = parsed.to_file_path() {
                return display_limit(path.to_str(), 4096);
            }
            if parsed
                .host_str()
                .is_none_or(|h| h.is_empty() || h.eq_ignore_ascii_case("localhost"))
                && !parsed.path().is_empty()
            {
                return display_limit(Some(parsed.path()), 4096);
            }
        }
    }
    String::new()
}

#[derive(Clone)]
struct SummaryRow {
    conversation_id: String,
    title: Option<String>,
    workspace_uris: Option<String>,
    last_modified_time: Option<String>,
    last_user_input_time: Option<String>,
    parent_conversation_id: Option<String>,
}

fn conversation_rows(rows: Vec<SummaryRow>, owner: &str) -> Vec<SummaryRow> {
    let mut ids = HashSet::new();
    ids.insert(owner.to_owned());
    for _ in 0..20 {
        let count = ids.len();
        for row in &rows {
            if let Some(ref parent) = row.parent_conversation_id
                && ids.contains(parent.as_str())
                && is_agy_id(&row.conversation_id)
            {
                ids.insert(row.conversation_id.clone());
            }
        }
        if ids.len() == count {
            break;
        }
    }
    rows.into_iter()
        .filter(|r| ids.contains(&r.conversation_id))
        .collect()
}

struct IndexCache {
    order: VecDeque<String>,
    map: HashMap<String, (String, Vec<SummaryRow>)>,
}

impl IndexCache {
    fn new() -> Self {
        Self {
            order: VecDeque::new(),
            map: HashMap::new(),
        }
    }
}

static AGY_INDEXES: LazyLock<Mutex<IndexCache>> = LazyLock::new(|| Mutex::new(IndexCache::new()));

pub fn discover_agy_sessions(
    roots: &AgyRoots,
    cli_roots: &[PathBuf],
    orca_sessions: &HashMap<PathBuf, String>,
) -> Vec<SessionFile> {
    let mut by_id: HashMap<String, Vec<SessionFile>> = HashMap::new();
    let mut isolated: HashMap<String, Vec<SessionFile>> = HashMap::new();

    let mut locations: Vec<(SessionSurface, PathBuf)> = Vec::new();
    if let Some(ref d) = roots.desktop {
        locations.push((SessionSurface::Desktop, d.clone()));
    }
    let mut seen_cli = HashSet::new();
    for candidate in roots
        .cli
        .iter()
        .chain(cli_roots.iter())
        .chain(orca_sessions.keys())
    {
        if seen_cli.insert(candidate.clone()) {
            locations.push((SessionSurface::Cli, candidate.clone()));
        }
    }

    for (surface, root) in locations {
        let owner = orca_sessions.get(&root);
        let index = root.join("conversation_summaries.db");
        let directory = root.join("conversations");
        if regular_meta(&index).is_none() {
            continue;
        }
        if let Ok(dir_meta) = fs::symlink_metadata(&directory)
            && !dir_meta.is_dir()
        {
            continue;
        }

        let stamp = agy_stamp(&index);
        let cache_key = match owner {
            Some(o) => format!("{}:{o}", root.display()),
            None => root.display().to_string(),
        };

        let cached_entry = AGY_INDEXES
            .lock()
            .ok()
            .and_then(|c| c.map.get(&cache_key).cloned());
        let rows = if let Some((ref old_stamp, ref old_rows)) = cached_entry
            && old_stamp == &stamp
        {
            old_rows.clone()
        } else {
            let loaded = load_summary_rows(&index, owner.map(String::as_str));
            match loaded {
                Ok(fresh) => {
                    if let Ok(mut cache) = AGY_INDEXES.lock() {
                        let max_entries = 8 + orca_sessions.len();
                        if !cache.map.contains_key(&cache_key) {
                            if cache.map.len() >= max_entries
                                && let Some(evicted) = cache.order.pop_front()
                            {
                                cache.map.remove(&evicted);
                            }
                            cache.order.push_back(cache_key.clone());
                        }
                        cache.map.insert(cache_key, (stamp, fresh.clone()));
                    }
                    fresh
                }
                Err(_) => cached_entry.map(|(_, r)| r).unwrap_or_default(),
            }
        };

        for row in rows {
            if !is_agy_id(&row.conversation_id) {
                continue;
            }
            let mut file = directory.join(format!("{}.db", row.conversation_id));
            let mut stat = regular_meta(&file);
            if stat.is_none()
                && let Some(hist) = agy_history(&root, &row.conversation_id)
            {
                stat = regular_meta(&hist);
                file = hist;
            }
            let Some(stat) = stat else {
                continue;
            };
            let mtime_ms = metadata_mtime_ms(&stat);
            let last_user_at = parse_iso_ms(row.last_user_input_time.as_deref());
            let updated_ms = parse_iso_ms(row.last_modified_time.as_deref()).unwrap_or(mtime_ms);
            let updated_at = DateTime::<Utc>::from_timestamp_millis(updated_ms)
                .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
            let parent_id = row
                .parent_conversation_id
                .filter(|p| is_agy_id(p) && p != &row.conversation_id);
            let title = display_limit(row.title.as_deref(), 200);
            let info = SessionFile {
                info: SessionInfo {
                    id: row.conversation_id.clone(),
                    client: Client::Agy,
                    surface: Some(surface),
                    cwd: workspace_from_json(row.workspace_uris.as_deref()),
                    model: String::new(),
                    updated_at,
                    parent_id,
                    title: Some(if title.is_empty() {
                        "未命名对话".to_owned()
                    } else {
                        title
                    }),
                    model_name: None,
                },
                file,
                size: stat.len(),
                mtime_ms,
                last_user_at,
            };
            if owner.is_some() {
                isolated.entry(row.conversation_id).or_default().push(info);
            } else {
                by_id.entry(row.conversation_id).or_default().push(info);
            }
        }
    }

    for (id, matches) in isolated {
        let mut merged = matches;
        if let Some(existing) = by_id.remove(&id) {
            merged.extend(
                existing
                    .into_iter()
                    .filter(|f| f.info.surface != Some(SessionSurface::Cli)),
            );
        }
        by_id.insert(id, merged);
    }

    by_id
        .into_values()
        .filter_map(|mut v| (v.len() == 1).then(|| v.remove(0)))
        .collect()
}

fn load_summary_rows(index: &Path, owner: Option<&str>) -> Result<Vec<SummaryRow>> {
    let db = open_ro_db(index)?;
    let mut col_stmt = db.prepare("PRAGMA table_info(conversation_summaries)")?;
    let cols: HashSet<String> = col_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();
    let optional_names = [
        "title",
        "workspace_uris",
        "last_modified_time",
        "last_user_input_time",
        "parent_conversation_id",
    ];
    let select_parts: Vec<String> = optional_names
        .iter()
        .map(|name| {
            if cols.contains(*name) {
                (*name).to_owned()
            } else {
                format!("NULL AS {name}")
            }
        })
        .collect();
    let sql = format!(
        "SELECT conversation_id, {} FROM conversation_summaries",
        select_parts.join(", ")
    );
    let mut stmt = db.prepare(&sql)?;
    let rows_iter = stmt.query_map([], |row| {
        Ok(SummaryRow {
            conversation_id: row.get::<_, String>(0).unwrap_or_default(),
            title: row.get::<_, Option<String>>(1).ok().flatten(),
            workspace_uris: row.get::<_, Option<String>>(2).ok().flatten(),
            last_modified_time: row.get::<_, Option<String>>(3).ok().flatten(),
            last_user_input_time: row.get::<_, Option<String>>(4).ok().flatten(),
            parent_conversation_id: row.get::<_, Option<String>>(5).ok().flatten(),
        })
    })?;
    let mut rows: Vec<SummaryRow> = rows_iter.filter_map(Result::ok).collect();
    if let Some(owner_id) = owner {
        rows = conversation_rows(rows, owner_id);
    }
    Ok(rows)
}

fn build_request_usage(
    usage: &HashMap<u32, WireValue<'_>>,
    info: &SessionInfo,
    index: &str,
    model: String,
    at: Option<String>,
    execution_id: String,
) -> Option<RequestUsage> {
    let keys = [2u32, 3, 4, 5, 9];
    let mut nums = [0u64; 5];
    let mut any_pos = false;
    for (i, k) in keys.iter().enumerate() {
        let val = if let Some(w) = usage.get(k) {
            w.as_token()?
        } else {
            0
        };
        if val > 0 {
            any_pos = true;
        }
        nums[i] = val;
    }
    if !any_pos {
        return None;
    }
    let [uncached, output, cache_write, cache_read, reasoning] = nums;
    let id_str = [11u32, 7, 12]
        .into_iter()
        .map(|k| wire_string(usage.get(&k)))
        .find(|s| !s.is_empty())
        .unwrap_or(execution_id);
    let service_tier = wire_string(usage.get(&13));
    let input = uncached.checked_add(cache_read)?.checked_add(cache_write)?;
    if input > 9_007_199_254_740_991 {
        return None;
    }
    Some(RequestUsage {
        id: if !id_str.is_empty() {
            format!("agy:{id_str}")
        } else {
            format!("agy:{}:{index}", info.id)
        },
        model,
        at: at.clone().unwrap_or_else(|| info.updated_at.clone()),
        timestamp_known: Some(at.is_some()),
        input,
        uncached_input: Some(uncached),
        output,
        cache_read,
        cache_write,
        cache_write_5m: 0,
        cache_write_1h: 0,
        reasoning,
        complete: true,
        missing_tokens: (cache_write > 0)
            .then(|| vec![TokenKey::CacheWrite5m, TokenKey::CacheWrite1h]),
        service_tier: (!service_tier.is_empty()).then_some(service_tier),
    })
}

struct GenerationItem<'a> {
    model: String,
    model_name: String,
    model_number: Option<u64>,
    used: Option<u64>,
    capacity: Option<u64>,
    breakdown: Option<WireValue<'a>>,
    at: Option<String>,
    request: Option<RequestUsage>,
}

fn parse_generation<'a, F>(
    data: &'a [u8],
    info: &SessionInfo,
    index: i64,
    mut step_time: F,
) -> Result<GenerationItem<'a>>
where
    F: FnMut(i64) -> Option<String>,
{
    let metadata = fields(data, &[1, 2, 4])?;
    let chat = nested(metadata.get(&1), &[3, 4, 9, 19, 21])?;
    let start = nested(chat.get(&9), &[4, 10])?;
    let window = nested(start.get(&10), &[1, 3, 4])?;
    let first: Option<u64> = match metadata.get(&2) {
        Some(WireValue::Bytes(b)) if !b.is_empty() => read_varint(b, 0)?.0,
        Some(WireValue::Varint(v)) => *v,
        _ => None,
    };
    let at = wire_timestamp(start.get(&4))?.or_else(|| {
        first
            .and_then(|idx| i64::try_from(idx).ok())
            .and_then(&mut step_time)
    });
    let model_name = wire_string(chat.get(&21));
    let model = wire_string(chat.get(&19));
    let usage = nested(chat.get(&4), &USAGE_FIELDS)?;
    let eff_model = if !model.is_empty() {
        model.clone()
    } else {
        model_name.clone()
    };
    let request = build_request_usage(
        &usage,
        info,
        &index.to_string(),
        eff_model,
        at.clone(),
        wire_string(metadata.get(&4)),
    );
    let model_number = usage
        .get(&1)
        .or_else(|| chat.get(&3))
        .and_then(WireValue::as_token);
    let used = window
        .get(&1)
        .and_then(WireValue::as_token)
        .filter(|&v| v > 0);
    let capacity = window
        .get(&4)
        .and_then(WireValue::as_token)
        .filter(|&v| v > 0);
    let breakdown = window.get(&3).cloned();

    Ok(GenerationItem {
        model,
        model_name,
        model_number,
        used,
        capacity,
        breakdown,
        at,
        request,
    })
}

pub fn read_agy_session(
    file: &SessionFile,
    usage_only: bool,
    cleared_steps: Option<&mut ClearedSteps>,
) -> Result<ParsedSession> {
    let mut info = file.info.clone();
    info.model.clear();
    let db = open_ro_db(&file.file)?;
    db.execute_batch("BEGIN")?;

    let cascade_id: String =
        db.query_row("SELECT cascade_id FROM trajectory_meta", [], |r| r.get(0))?;
    if cascade_id != info.id {
        bail!("Antigravity 会话数据库的身份与索引不符");
    }

    let mut result = ParsedSession::empty(info);

    let table_cols = |table: &str| -> HashSet<String> {
        db.prepare(&format!("PRAGMA table_info({table})"))
            .ok()
            .and_then(|mut s| {
                s.query_map([], |r| r.get::<_, String>(1))
                    .ok()
                    .map(|it| it.filter_map(Result::ok).collect())
            })
            .unwrap_or_default()
    };

    let step_cols = table_cols("steps");
    let has_steps = ["idx", "step_type", "metadata"]
        .iter()
        .all(|c| step_cols.contains(*c));
    let mut meta_stmt = if has_steps {
        db.prepare(&format!(
            "SELECT metadata FROM steps WHERE idx = ?1 AND length(metadata) <= {MAX_BLOB}"
        ))
        .ok()
    } else {
        None
    };

    let gen_cols = table_cols("gen_metadata");
    let has_gen = gen_cols.contains("idx") && gen_cols.contains("data");

    let mut bytes = 0i64;
    let mut first: Option<i64> = None;
    let mut last: Option<i64> = None;
    let mut same_model = true;
    let mut models: HashMap<u64, HashSet<String>> = HashMap::new();

    let observe = |stamp: Option<&str>, first: &mut Option<i64>, last: &mut Option<i64>| {
        if let Some(at) = parse_iso_ms(stamp) {
            *first = Some(match *first {
                Some(f) => f.min(at),
                None => at,
            });
            *last = Some(match *last {
                Some(l) => l.max(at),
                None => at,
            });
        }
    };

    if has_gen {
        let sql = format!(
            "SELECT idx, length(data) AS bytes, \
             CASE WHEN length(data) <= {MAX_BLOB} THEN data END AS data \
             FROM gen_metadata ORDER BY idx DESC"
        );
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        while let Ok(Some(row)) = rows.next() {
            let row_bytes: Option<i64> = row.get(1).ok();
            if let Some(b) = row_bytes {
                bytes += b;
                if bytes > MAX_READ {
                    result.complete = false;
                    break;
                }
            }
            let idx: Option<i64> = row.get(0).ok();
            let blob: Option<Vec<u8>> = row.get(2).ok();
            let (Some(idx), Some(data)) = (idx, blob) else {
                result.complete = false;
                continue;
            };
            let step_time = |step_idx: i64| -> Option<String> {
                let stmt = meta_stmt.as_mut()?;
                let raw: Vec<u8> = stmt.query_row([step_idx], |r| r.get(0)).ok()?;
                let f = fields(&raw, &[1]).ok()?;
                wire_timestamp(f.get(&1)).ok().flatten()
            };
            match parse_generation(&data, &result.info, idx, step_time) {
                Ok(item) => {
                    if !item.model.is_empty() || !item.model_name.is_empty() {
                        let eff = if !item.model.is_empty() {
                            item.model.clone()
                        } else {
                            item.model_name.clone()
                        };
                        if result.info.model.is_empty() {
                            result.info.model = eff.clone();
                            result.info.model_name =
                                (!item.model_name.is_empty()).then_some(item.model_name.clone());
                        }
                        same_model = same_model && result.info.model == eff;
                        if same_model
                            && result.at.is_none()
                            && (item.used.is_some() || item.capacity.is_some())
                        {
                            result.used =
                                item.used.or_else(|| item.request.as_ref().map(|r| r.input));
                            result.capacity = item.capacity;
                            result.window_estimated = item.used.is_some();
                            let at_str = item
                                .at
                                .clone()
                                .unwrap_or_else(|| result.info.updated_at.clone());
                            result.at = Some(at_str.clone());
                            if !usage_only
                                && let Some(used_val) = item.used
                                && item.breakdown.is_some()
                                && let Ok(Some(detail)) = agy_context_breakdown(
                                    item.breakdown.as_ref(),
                                    used_val,
                                    &at_str,
                                )
                            {
                                result.categories = detail.categories;
                                result.message_breakdown = detail.message_breakdown;
                            }
                        }
                    }
                    if let Some(num) = item.model_number
                        && !item.model.is_empty()
                    {
                        models.entry(num).or_default().insert(item.model);
                    }
                    if let Some(req) = item.request {
                        result.requests.push(req);
                    }
                    observe(item.at.as_deref(), &mut first, &mut last);
                }
                Err(_) => result.complete = false,
            }
        }
    }

    let latest = result.requests.first().cloned();

    if has_steps {
        if !usage_only {
            result.activity = Some(
                read_agy_activities(&db, &result.info, cleared_steps).unwrap_or(ActivityLog {
                    calls: Vec::new(),
                    complete: false,
                }),
            );
            if step_cols.contains("status") {
                let open_sql = format!(
                    "SELECT CASE WHEN length(metadata) <= {MAX_BLOB} THEN metadata END AS metadata \
                     FROM steps WHERE status = 2 ORDER BY idx DESC LIMIT 32"
                );
                if let Ok(mut stmt) = db.prepare(&open_sql)
                    && let Ok(mut rows) = stmt.query([])
                {
                    while let Ok(Some(row)) = rows.next() {
                        if let Ok(Some(meta_bytes)) = row.get::<_, Option<Vec<u8>>>(0)
                            && let Ok(meta) = fields(&meta_bytes, &[1, 4])
                            && let Ok(call) = nested(meta.get(&4), &[2])
                        {
                            let tool = wire_string(call.get(&2));
                            if matches!(
                                tool.as_str(),
                                "invoke_subagent" | "spawn_agent" | "Agent" | "Task"
                            ) {
                                let ts = wire_timestamp(meta.get(&1))
                                    .ok()
                                    .flatten()
                                    .and_then(|s| parse_iso_ms(Some(&s)))
                                    .unwrap_or_else(|| Utc::now().timestamp_millis());
                                result.open_agents.push(ts);
                            }
                        }
                    }
                }
            }
        }
        let cp_sql = format!(
            "SELECT idx, length(metadata) AS bytes, \
             CASE WHEN length(metadata) <= {MAX_BLOB} THEN metadata END AS metadata \
             FROM steps WHERE step_type = 23 ORDER BY idx DESC"
        );
        if let Ok(mut stmt) = db.prepare(&cp_sql)
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                let row_bytes: Option<i64> = row.get(1).ok();
                if let Some(b) = row_bytes {
                    bytes += b;
                    if bytes > MAX_READ {
                        result.complete = false;
                        break;
                    }
                }
                let idx: Option<i64> = row.get(0).ok();
                let blob: Option<Vec<u8>> = row.get(2).ok();
                let (Some(idx), Some(meta_bytes)) = (idx, blob) else {
                    result.complete = false;
                    continue;
                };
                let parsed = (|| -> Result<()> {
                    let step = fields(&meta_bytes, &[1, 9, 12])?;
                    let usage = nested(step.get(&9), &USAGE_FIELDS)?;
                    let num = usage.get(&1).and_then(WireValue::as_token);
                    let model = num
                        .and_then(|n| models.get(&n))
                        .filter(|s| s.len() == 1)
                        .and_then(|s| s.iter().next().cloned())
                        .unwrap_or_default();
                    let at = wire_timestamp(step.get(&1))?;
                    if let Some(req) = build_request_usage(
                        &usage,
                        &result.info,
                        &format!("checkpoint:{idx}"),
                        model,
                        at.clone(),
                        wire_string(step.get(&12)),
                    ) {
                        result.requests.push(req);
                        observe(at.as_deref(), &mut first, &mut last);
                    }
                    Ok(())
                })();
                if parsed.is_err() {
                    result.complete = false;
                }
            }
        }
    }

    result.requests.reverse();
    result.requests = merge_requests(&result.requests);

    if !usage_only && !result.requests.is_empty() {
        let mut turn_tokens = 0u64;
        if let Some(user_ms) = file.last_user_at {
            for r in &result.requests {
                if parse_iso_ms(Some(&r.at)).is_some_and(|t| t >= user_ms) {
                    turn_tokens = turn_tokens.saturating_add(r.input.saturating_add(r.output));
                }
            }
        }
        if turn_tokens == 0
            && let Some(lat) = result.requests.last()
        {
            turn_tokens = lat.input.saturating_add(lat.output);
        }
        if turn_tokens > 0 {
            result
                .telemetry
                .get_or_insert_with(SessionTelemetry::default)
                .last_turn_tokens = Some(turn_tokens);
        }
    }

    if result.used.is_none()
        && result.at.is_none()
        && let Some(ref lat) = latest
        && !lat.model.is_empty()
        && lat.model == result.info.model
        && lat.input > 0
    {
        result.used = Some(lat.input);
        result.at = Some(lat.at.clone());
    }

    if first.is_some() {
        result.timing = Some(TimingLog {
            started_at: first,
            reported_start: false,
            last_activity_at: last,
            turns: Vec::new(),
            complete: false,
        });
    }
    if !result.complete {
        result
            .warnings
            .push("Antigravity 的部分请求记录暂不可读".to_owned());
    }

    Ok(result)
}

pub struct TranscriptRecovery<'a> {
    pub steps: &'a mut ClearedSteps,
    pub only: bool,
}

pub fn read_agy_transcript(
    file: &SessionFile,
    usage_only: bool,
    mut recovery: Option<TranscriptRecovery<'_>>,
) -> Result<ParsedSession> {
    let mut info = file.info.clone();
    info.model.clear();
    let mut result = ParsedSession::empty(info.clone());

    let recovery_only = recovery.as_ref().is_some_and(|r| r.only);
    let mut activities =
        AgyTranscriptActivities::new(info, recovery.as_mut().map(|r| &mut *r.steps));

    let f = open_readonly_nofollow(&file.file)?;
    let reader = BufReader::new(f);
    let mut first: Option<i64> = None;
    let mut last: Option<i64> = None;
    let mut turn_tokens = 0u64;
    let mut running_agent_steps: HashMap<u64, i64> = HashMap::new();
    let mut pending_agent_batch: Option<(u64, HashSet<usize>)> = None;

    for line_res in reader.lines() {
        let Ok(line) = line_res else {
            result.complete = false;
            break;
        };
        if line.trim().is_empty() {
            continue;
        }
        if line.len() as i64 > MAX_BLOB {
            result.complete = false;
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(&line) else {
            result.complete = false;
            continue;
        };
        let Some(entry) = val.as_object() else {
            result.complete = false;
            continue;
        };
        let at = parse_iso_ms(entry.get("created_at").and_then(Value::as_str));
        let index = token_number(entry.get("step_index"));

        let wrong_id = ["session_id", "conversation_id"].iter().any(|k| {
            entry
                .get(*k)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty() && s != result.info.id)
        });
        if wrong_id {
            result.complete = false;
            continue;
        }
        if let Some(ts) = at {
            if first.is_none() {
                first = Some(ts);
            }
            last = Some(ts);
        }
        if !usage_only && let Some(idx) = index {
            activities.accept(entry, idx);
        }
        if recovery_only {
            continue;
        }
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");
        if !usage_only && let Some(idx) = index {
            if etype == "USER_INPUT" {
                turn_tokens = 0;
                pending_agent_batch = None;
            } else if etype == "PLANNER_RESPONSE" {
                if let Some(tools) = entry.get("tool_calls").and_then(Value::as_array) {
                    let agent_offsets: HashSet<usize> = tools
                        .iter()
                        .enumerate()
                        .filter_map(|(pos, t)| {
                            let name = t.as_object()?.get("name")?.as_str()?;
                            matches!(name, "invoke_subagent" | "spawn_agent" | "Agent" | "Task")
                                .then_some(pos)
                        })
                        .collect();
                    pending_agent_batch =
                        (!agent_offsets.is_empty()).then_some((idx, agent_offsets));
                } else {
                    pending_agent_batch = None;
                }
            } else if let Some((batch_idx, ref offsets)) = pending_agent_batch
                && idx > batch_idx
                && offsets.contains(&((idx - batch_idx - 1) as usize))
            {
                let st = entry.get("status").and_then(Value::as_str).unwrap_or("");
                if st == "RUNNING" {
                    running_agent_steps
                        .insert(idx, at.unwrap_or_else(|| Utc::now().timestamp_millis()));
                } else {
                    running_agent_steps.remove(&idx);
                }
            }
        }
        let Some(idx) = index else {
            continue;
        };
        if token_number(entry.get("input_tokens")).is_none()
            || !matches!(etype, "PLANNER_RESPONSE" | "CHECKPOINT")
        {
            continue;
        }
        let model = display_limit(entry.get("model").and_then(Value::as_str), 200);
        let mut raw_usage = Map::new();
        for (dst, src) in [
            ("input_tokens", "input_tokens"),
            ("output_tokens", "output_tokens"),
            ("cache_read_input_tokens", "cache_read_tokens"),
            ("cache_creation_input_tokens", "cache_write_tokens"),
            ("reasoning_output_tokens", "thinking_tokens"),
        ] {
            if let Some(v) = entry.get(src) {
                raw_usage.insert(dst.to_owned(), v.clone());
            }
        }
        let at_iso = match at {
            Some(ms) => DateTime::<Utc>::from_timestamp_millis(ms)
                .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
                .unwrap_or_else(|| result.info.updated_at.clone()),
            None => result.info.updated_at.clone(),
        };
        let mut req = normalize_usage(
            Client::Agy,
            &raw_usage,
            format!("agy:{}:step:{idx}", result.info.id),
            model.clone(),
            at_iso,
        );
        req.timestamp_known = Some(at.is_some());
        if etype == "PLANNER_RESPONSE" {
            if !model.is_empty() {
                result.info.model = model;
            }
            result.used = (req.input > 0).then_some(req.input);
            result.at = Some(req.at.clone());
        }
        if !usage_only {
            turn_tokens = turn_tokens.saturating_add(req.input.saturating_add(req.output));
        }
        result.requests.push(req);
    }

    result.requests = merge_requests(&result.requests);
    if !usage_only {
        result.activity = Some(activities.finish(result.complete));
        if turn_tokens > 0 {
            result
                .telemetry
                .get_or_insert_with(SessionTelemetry::default)
                .last_turn_tokens = Some(turn_tokens);
        }
        result.open_agents.extend(running_agent_steps.into_values());
    }
    if first.is_some() {
        result.timing = Some(TimingLog {
            started_at: first,
            reported_start: false,
            last_activity_at: last,
            turns: Vec::new(),
            complete: false,
        });
    }
    Ok(result)
}

pub fn read_agy_file(
    file: &SessionFile,
    history: Option<&Path>,
    usage_only: bool,
) -> Result<ParsedSession> {
    if file.file.extension().and_then(|e| e.to_str()) == Some("jsonl") {
        return read_agy_transcript(file, usage_only, None);
    }
    let mut cleared_steps: ClearedSteps = HashMap::new();
    let mut data = read_agy_session(file, usage_only, Some(&mut cleared_steps))?;
    let need_history = data.requests.is_empty() || (!usage_only && data.activity.is_none());
    let Some(hist_path) = history else {
        if let Some(ref mut act) = data.activity
            && !cleared_steps.is_empty()
        {
            act.complete = false;
        }
        return Ok(data);
    };
    if !need_history && cleared_steps.is_empty() {
        return Ok(data);
    }
    let has_recovery = !cleared_steps.is_empty();
    let mut hist_file = file.clone();
    hist_file.file = hist_path.to_path_buf();
    let old_history = match read_agy_transcript(
        &hist_file,
        usage_only,
        has_recovery.then_some(TranscriptRecovery {
            steps: &mut cleared_steps,
            only: !need_history,
        }),
    ) {
        Ok(h) => h,
        Err(err) => {
            if !has_recovery || data.activity.is_none() {
                return Err(err);
            }
            if let Some(ref mut act) = data.activity {
                act.complete = false;
            }
            return Ok(data);
        }
    };

    if has_recovery && let Some(ref mut act) = data.activity {
        if let Some(ref old_act) = old_history.activity {
            act.calls.extend(old_act.calls.iter().cloned());
        }
        act.complete = act.complete && cleared_steps.is_empty();
    }

    if data.requests.is_empty() && !old_history.requests.is_empty() {
        return Ok(ParsedSession {
            used: data.used.or(old_history.used),
            capacity: data.capacity,
            at: data.at.or(old_history.at),
            window_estimated: data.window_estimated,
            categories: data.categories,
            message_breakdown: data.message_breakdown,
            activity: data.activity.or(old_history.activity),
            ..old_history
        });
    }

    if data.activity.is_none() {
        data.activity = old_history.activity;
    }
    Ok(data)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgyLive {
    pub id: String,
    pub at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_at: Option<String>,
    pub model: String,
    pub size: Option<u64>,
    pub percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<Vec<QuotaLimit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<SessionTelemetry>,
}

fn agy_live_path(home: &Path, id: &str) -> PathBuf {
    home.join("live").join(format!("agy-cli-{id}.json"))
}

pub fn capture_agy_statusline() {
    let mut buf = Vec::new();
    if std::io::stdin().take(65_537).read_to_end(&mut buf).is_err() || buf.len() > 65_536 {
        return;
    }
    if let Ok(body) = std::str::from_utf8(&buf) {
        capture_agy_statusline_body(body, &lens_home(), Utc::now().timestamp_millis());
    }
}

pub fn capture_agy_statusline_body(body: &str, home: &Path, now_ms: i64) {
    let Ok(Value::Object(data)) = serde_json::from_str::<Value>(body) else {
        return;
    };
    let id_str = data
        .get("conversation_id")
        .or_else(|| data.get("session_id"))
        .and_then(Value::as_str);
    let Some(id) = id_str.filter(|s| is_agy_id(s)) else {
        return;
    };
    if let Some(prod) = data.get("product")
        && prod.as_str() != Some("antigravity")
    {
        return;
    }
    let window = data
        .get("context_window")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let model_obj = data
        .get("model")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let current = window
        .get("current_usage")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let size = token_number(window.get("context_window_size")).filter(|&v| v > 0);
    let used = token_number(window.get("total_input_tokens")).filter(|&v| v > 0);
    let input = token_number(current.get("input_tokens"));
    let usage = match (used, input) {
        (Some(u), Some(i)) => {
            let fmt = |v: Option<u64>| v.map(|n| n.to_string()).unwrap_or_default();
            Some(format!(
                "{u}:{i}:{}:{}",
                fmt(token_number(current.get("output_tokens"))),
                fmt(token_number(current.get("cache_read_input_tokens")))
            ))
        }
        _ => None,
    };

    let quota = agy_quota(data.get("quota"), now_ms);
    let model = {
        let a = display_limit(model_obj.get("id").and_then(Value::as_str), 200);
        if !a.is_empty() {
            a
        } else {
            display_limit(model_obj.get("display_name").and_then(Value::as_str), 200)
        }
    };
    let effort = display_limit(model_obj.get("effort").and_then(Value::as_str), 32);
    let launch_dir = display_limit(data.get("cwd").and_then(Value::as_str), 1024);
    let at_iso = DateTime::<Utc>::from_timestamp_millis(now_ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    let mut live = AgyLive {
        id: id.to_owned(),
        at: at_iso.clone(),
        context_at: None,
        model: model.clone(),
        size,
        percent: size
            .and_then(|_| percentage_number(window.get("used_percentage")).filter(|&p| p > 0.0)),
        usage: usage.clone(),
        quota: (!quota.is_empty()).then_some(quota),
        telemetry: Some(SessionTelemetry {
            effort: (!effort.is_empty()).then_some(effort),
            launch_dir: (!launch_dir.is_empty()).then_some(launch_dir),
            ..SessionTelemetry::default()
        }),
    };

    if live.size.is_none()
        && let Some(ref cur_usage) = usage
    {
        let probe_info = SessionInfo {
            id: id.to_owned(),
            client: Client::Agy,
            surface: Some(SessionSurface::Cli),
            model,
            cwd: String::new(),
            updated_at: at_iso,
            parent_id: None,
            title: None,
            model_name: None,
        };
        if let Some(prev) = read_agy_live_in(home, &probe_info, None, now_ms)
            && prev.size.is_some()
            && prev.usage.as_deref() == Some(cur_usage.as_str())
        {
            live.size = prev.size;
            live.percent = prev.percent;
            live.context_at = prev.context_at.or(Some(prev.at));
        }
    }

    let _ = atomic_json(&agy_live_path(home, id), &live);
}

pub fn read_agy_live(info: &SessionInfo, last_context_at: Option<&str>) -> Option<AgyLive> {
    read_agy_live_in(
        &lens_home(),
        info,
        last_context_at,
        Utc::now().timestamp_millis(),
    )
}

pub fn read_agy_live_in(
    home: &Path,
    info: &SessionInfo,
    last_context_at: Option<&str>,
    now_ms: i64,
) -> Option<AgyLive> {
    if info.surface != Some(SessionSurface::Cli) || !is_agy_id(&info.id) {
        return None;
    }
    let file = agy_live_path(home, &info.id);
    let stat = regular_meta(&file)?;
    if stat.len() > 32 * 1024 {
        return None;
    }
    let text = fs::read_to_string(&file).ok()?;
    let mut live: AgyLive = serde_json::from_str(&text).ok()?;
    if live.id != info.id {
        return None;
    }
    let at = parse_iso_ms(Some(&live.at))?;
    if at > now_ms + 60_000 {
        return None;
    }
    let context_at = match live.context_at.as_deref() {
        Some(c) => parse_iso_ms(Some(c))?,
        None => at,
    };
    let model_matches = live.model == info.model
        || info
            .model_name
            .as_deref()
            .is_some_and(|mn| live.model == mn);
    let last_ctx_ok = match last_context_at {
        None => true,
        Some(l) => parse_iso_ms(Some(l)).is_some_and(|lms| context_at >= lms),
    };
    let current_window = model_matches && context_at <= at && last_ctx_ok;
    let size = if current_window {
        live.size.filter(|&v| v > 0 && v <= 9_007_199_254_740_991)
    } else {
        None
    };
    let percent = size.and_then(|_| {
        live.percent
            .filter(|p| p.is_finite() && *p > 0.0 && *p <= 100.0)
    });
    live.size = size;
    live.percent = percent;
    Some(live)
}
