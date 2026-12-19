use crate::types::StdinData;
use regex::Regex;
use std::sync::LazyLock;
use url::Url;

static RE_ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)?|\x1b[ -/]*[0-~]?|[\x00-\x1f\x7f-\x9f\u{061C}\u{200E}\u{200F}\u{202A}-\u{202E}\u{2066}-\u{2069}]",
    )
    .unwrap_or_else(|_| unreachable!())
});

static RE_SGR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\x1b\[[0-9;]*m$").unwrap_or_else(|_| unreachable!()));

static RE_OSC8: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)^\x1b\]8;;(.*)\x1b\\$").unwrap_or_else(|_| unreachable!()));

static RE_GITHUB_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]+$").unwrap_or_else(|_| unreachable!()));

/// Filters every line printed to the terminal for the session in `stdin`.
/// Keeps only SGR color sequences and OSC 8 hyperlinks to `file:` URLs or
/// pages of the GitHub repo reported in `stdin.workspace.repo`.
pub fn terminal_filter(stdin: Option<&StdinData>, line: &str) -> String {
    let repo = stdin
        .and_then(|s| s.workspace.as_ref())
        .and_then(|w| w.repo.as_ref());
    let pages: Option<String> = repo.and_then(|r| {
        if r.host.as_deref() == Some("github.com") {
            let owner = r.owner.as_deref().unwrap_or("");
            let name = r.name.as_deref().unwrap_or("");
            if RE_GITHUB_NAME.is_match(owner) && RE_GITHUB_NAME.is_match(name) {
                return Some(format!("https://github.com/{owner}/{name}/"));
            }
        }
        None
    });

    let link_allowed = |target: &str| -> bool {
        if target.is_empty() {
            return true;
        }
        let Ok(url) = Url::parse(target) else {
            return false;
        };
        if url.scheme() == "file" {
            return true;
        }
        if let Some(ref prefix) = pages {
            return url.as_str() == target && target.starts_with(prefix.as_str());
        }
        false
    };

    RE_ESCAPES
        .replace_all(line, |caps: &regex::Captures<'_>| {
            let seq = caps.get(0).map(|m| m.as_str()).unwrap_or("");
            if RE_SGR.is_match(seq) {
                return seq.to_owned();
            }
            if let Some(link_caps) = RE_OSC8.captures(seq)
                && let Some(target) = link_caps.get(1)
                && link_allowed(target.as_str())
            {
                return seq.to_owned();
            }
            String::new()
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{GitRepoIdentity, WorkspaceData};

    #[test]
    fn allows_sgr_and_repo_links_only() {
        let stdin = StdinData {
            workspace: Some(WorkspaceData {
                repo: Some(GitRepoIdentity {
                    host: Some("github.com".into()),
                    owner: Some("Chin-Jing1998".into()),
                    name: Some("context-lens".into()),
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        let good = "\x1b[32mOK\x1b[0m \x1b]8;;https://github.com/Chin-Jing1998/context-lens/tree/main\x1b\\main\x1b]8;;\x1b\\";
        assert_eq!(terminal_filter(Some(&stdin), good), good);

        let evil = "\x1b[2J\x1b]8;;https://evil.example/x\x1b\\click\x1b]8;;\x1b\\\u{202E}txt";
        assert_eq!(
            terminal_filter(Some(&stdin), evil),
            "click\x1b]8;;\x1b\\txt"
        );
    }
}
