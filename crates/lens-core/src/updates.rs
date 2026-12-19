use anyhow::{Result, bail};
use lens_types::{UpdateInfo, UpdateState};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
use std::time::Duration;

pub const UPDATE_SOURCE: &str = "https://github.com/Chin-Jing1998/context-lens";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

static RE_SEMVER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^v?(\d+)\.(\d+)\.(\d+)$").unwrap_or_else(|_| unreachable!()));

pub fn newer_version(candidate: &str, current: &str) -> bool {
    let parse = |val: &str| -> Option<[u64; 3]> {
        let caps = RE_SEMVER.captures(val)?;
        Some([
            caps.get(1)?.as_str().parse().ok()?,
            caps.get(2)?.as_str().parse().ok()?,
            caps.get(3)?.as_str().parse().ok()?,
        ])
    };
    let (Some(next), Some(installed)) = (parse(candidate), parse(current)) else {
        return false;
    };
    next > installed
}

pub fn update_info() -> UpdateInfo {
    UpdateInfo {
        current: CURRENT_VERSION.to_owned(),
        latest: None,
        available: false,
        state: UpdateState::Idle,
        source: UPDATE_SOURCE.to_owned(),
        release: None,
        published_at: None,
    }
}

pub fn parse_release_response(status: u16, body: Option<&Value>) -> Result<UpdateInfo> {
    let mut result = update_info();
    if status == 404 {
        result.state = UpdateState::Unpublished;
        return Ok(result);
    }
    if !(200..300).contains(&status) {
        if status == 403 || status == 429 {
            bail!("GitHub 查询暂受限制，请稍后重试");
        }
        bail!("暂时无法连接 GitHub，请重试");
    }
    let Some(release) = body.and_then(Value::as_object) else {
        bail!("GitHub 版本记录无效");
    };
    let draft = release.get("draft").and_then(Value::as_bool) == Some(true);
    let prerelease = release.get("prerelease").and_then(Value::as_bool) == Some(true);
    let tag_name = release
        .get("tag_name")
        .and_then(Value::as_str)
        .unwrap_or("");
    let html_url = release
        .get("html_url")
        .and_then(Value::as_str)
        .unwrap_or("");
    let expected_url = format!("{UPDATE_SOURCE}/releases/tag/{tag_name}");
    if draft || prerelease || !RE_SEMVER.is_match(tag_name) || html_url != expected_url {
        bail!("GitHub 版本记录无效");
    }
    let available = newer_version(tag_name, CURRENT_VERSION);
    result.latest = Some(tag_name.strip_prefix('v').unwrap_or(tag_name).to_owned());
    result.available = available;
    result.state = if available {
        UpdateState::Available
    } else {
        UpdateState::Current
    };
    result.release = Some(html_url.to_owned());
    result.published_at = release
        .get("published_at")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Ok(result)
}

pub async fn check_updates() -> Result<UpdateInfo> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let resp = client
        .get("https://api.github.com/repos/Chin-Jing1998/context-lens/releases/latest")
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", format!("Context-Lens/{CURRENT_VERSION}"))
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("暂时无法连接 GitHub，请重试"))?;
    let status = resp.status().as_u16();
    if status == 404 {
        return parse_release_response(404, None);
    }
    if !(200..300).contains(&status) {
        return parse_release_response(status, None);
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|_| anyhow::anyhow!("GitHub 版本记录无效"))?;
    parse_release_response(status, Some(&body))
}
