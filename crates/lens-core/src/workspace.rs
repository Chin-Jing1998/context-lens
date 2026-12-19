use chrono::Utc;
use lens_hud_core::HudConfig;
use lens_hud_runtime::paths::{UsagePaths, current_env_map};
use lens_hud_runtime::probes::{SystemProbeRunner, resolve_vcs_status};
use lens_types::GitStatus;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::{LazyLock, Mutex};

const CACHE_TTL_MS: i64 = 8_000;
const MAX_CACHE_ENTRIES: usize = 32;

struct GitCache {
    order: VecDeque<String>,
    map: HashMap<String, (i64, Option<GitStatus>)>,
}

impl GitCache {
    fn new() -> Self {
        Self {
            order: VecDeque::new(),
            map: HashMap::new(),
        }
    }
}

static GIT_CACHE: LazyLock<Mutex<GitCache>> = LazyLock::new(|| Mutex::new(GitCache::new()));

pub fn read_workspace_git(cwd: &str) -> Option<GitStatus> {
    if !Path::new(cwd).is_absolute() {
        return None;
    }
    let now = Utc::now().timestamp_millis();
    if let Ok(cache) = GIT_CACHE.lock()
        && let Some((at, val)) = cache.map.get(cwd)
        && now - *at < CACHE_TTL_MS
    {
        return val.clone();
    }

    let env = current_env_map();
    let probes = SystemProbeRunner::new(Some(cwd), &[], env, UsagePaths::default());
    let mut cfg = HudConfig::default();
    cfg.git_status.enabled = true;
    cfg.git_status.show_file_stats = true;
    cfg.jj_status.enabled = false;
    let status = resolve_vcs_status(&cfg, &probes, Some(cwd), None);

    if let Ok(mut cache) = GIT_CACHE.lock() {
        if !cache.map.contains_key(cwd) {
            if cache.map.len() >= MAX_CACHE_ENTRIES
                && let Some(oldest) = cache.order.pop_front()
            {
                cache.map.remove(&oldest);
            }
            cache.order.push_back(cwd.to_owned());
        }
        cache.map.insert(cwd.to_owned(), (now, status.clone()));
    }
    status
}
