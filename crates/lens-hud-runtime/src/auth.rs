use lens_hud_core::AuthInfo;
use lens_hud_core::parsers::derive_auth_info;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub fn has_api_key(env: &HashMap<String, String>) -> bool {
    env.get("ANTHROPIC_API_KEY")
        .is_some_and(|v| !v.trim().is_empty())
}

pub fn read_auth_info(claude_json: &Path, env: &HashMap<String, String>) -> AuthInfo {
    if has_api_key(env) {
        return derive_auth_info(None, true);
    }
    let parsed: Option<Value> = fs::read_to_string(claude_json)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    derive_auth_info(parsed.as_ref(), false)
}
