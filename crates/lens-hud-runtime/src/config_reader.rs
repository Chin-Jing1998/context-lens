use crate::paths::LogicPaths;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_RULE_ENTRIES: usize = 10_000;
const MAX_RULE_DIRECTORIES: usize = 1_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ConfigCounts {
    pub claude_md_count: usize,
    pub rules_count: usize,
    pub mcp_count: usize,
    pub hooks_count: usize,
}

fn read_json_obj(path: &Path) -> Option<Map<String, Value>> {
    let raw = fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.as_object().cloned()
}

fn keys_of(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_object)
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default()
}

fn strings_of(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

struct WalkState {
    visited: HashSet<PathBuf>,
    entries: usize,
    directories: usize,
}

fn count_rules_rec(dir: &Path, state: &mut WalkState) -> usize {
    let Ok(root) = fs::canonicalize(dir) else {
        return 0;
    };
    if state.visited.contains(&root) || state.directories >= MAX_RULE_DIRECTORIES {
        return 0;
    }
    state.visited.insert(root.clone());
    state.directories += 1;

    let Ok(read_dir) = fs::read_dir(&root) else {
        return 0;
    };
    let mut count = 0;
    for entry in read_dir.flatten() {
        state.entries += 1;
        if state.entries > MAX_RULE_ENTRIES {
            break;
        }
        let name = entry.file_name();
        let Ok(target) = fs::canonicalize(root.join(&name)) else {
            continue;
        };
        if state.visited.contains(&target) {
            continue;
        }
        let Ok(meta) = fs::metadata(&target) else {
            continue;
        };
        if meta.is_dir() {
            count += count_rules_rec(&target, state);
        } else if meta.is_file() && name.to_string_lossy().ends_with(".md") {
            state.visited.insert(target);
            count += 1;
        }
    }
    count
}

fn count_rules(dir: &Path) -> usize {
    let mut state = WalkState {
        visited: HashSet::new(),
        entries: 0,
        directories: 0,
    };
    count_rules_rec(dir, &mut state)
}

pub fn count_configs(paths: &LogicPaths) -> ConfigCounts {
    let user_settings = read_json_obj(&paths.user.settings);
    let claude_json = read_json_obj(&paths.claude_json);

    let mut user_mcp: HashSet<String> = HashSet::new();
    for k in keys_of(user_settings.as_ref().and_then(|m| m.get("mcpServers"))) {
        user_mcp.insert(k);
    }
    for k in keys_of(claude_json.as_ref().and_then(|m| m.get("mcpServers"))) {
        user_mcp.insert(k);
    }
    for disabled in strings_of(
        claude_json
            .as_ref()
            .and_then(|m| m.get("disabledMcpServers")),
    ) {
        user_mcp.remove(&disabled);
    }

    let mut claude_md_count = usize::from(paths.user.claude_md.exists());
    let mut rules_count = count_rules(&paths.user.rules);
    let mut hooks_count = keys_of(user_settings.as_ref().and_then(|m| m.get("hooks"))).len();
    let mut project_mcp: HashSet<String> = HashSet::new();

    if let Some(proj) = &paths.project {
        claude_md_count += usize::from(proj.claude_md.exists())
            + usize::from(proj.local_md.exists())
            + usize::from(proj.dot_claude_md.as_ref().is_some_and(|p| p.exists()))
            + usize::from(proj.dot_local_md.exists());

        if let Some(rules) = &proj.rules {
            rules_count += count_rules(rules);
        }
        let project_settings = proj.settings.as_deref().and_then(read_json_obj);
        for k in keys_of(project_settings.as_ref().and_then(|m| m.get("mcpServers"))) {
            project_mcp.insert(k);
        }
        hooks_count += keys_of(project_settings.as_ref().and_then(|m| m.get("hooks"))).len();

        let local_settings = read_json_obj(&proj.local_settings);
        for k in keys_of(local_settings.as_ref().and_then(|m| m.get("mcpServers"))) {
            project_mcp.insert(k);
        }
        hooks_count += keys_of(local_settings.as_ref().and_then(|m| m.get("hooks"))).len();

        let disabled_mcp_json: HashSet<String> = strings_of(
            local_settings
                .as_ref()
                .and_then(|m| m.get("disabledMcpjsonServers")),
        )
        .into_iter()
        .collect();

        let mcp_json = read_json_obj(&proj.mcp_json);
        for k in keys_of(mcp_json.as_ref().and_then(|m| m.get("mcpServers"))) {
            if !disabled_mcp_json.contains(&k) {
                project_mcp.insert(k);
            }
        }
    }

    ConfigCounts {
        claude_md_count,
        rules_count,
        mcp_count: user_mcp.len() + project_mcp.len(),
        hooks_count,
    }
}
