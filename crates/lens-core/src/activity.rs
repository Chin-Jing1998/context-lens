use chrono::{DateTime, Utc};
use lens_types::{
    ActivityAction, ActivityCall, ActivityCounts, ActivityGroup, ActivityKind, ActivityScope,
    ActivityStatus, ActivitySummary, Client, SessionActivity, SessionInfo, sanitize_display_text,
};
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

static RE_CMD_HEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^\s*(?:[A-Za-z_]\w*=(?:'[^']*'|"[^"]*"|\S+)\s+)*(?:([\w./~-]+)|'([^']+)'|"([^"]+)")"#,
    )
    .unwrap_or_else(|_| unreachable!())
});
static RE_SH_C: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^-.*c$").unwrap_or_else(|_| unreachable!()));
static RE_EXIT_CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:Process exited with code|exit_code["']?\s*:)\s*(-?\d+)"#)
        .unwrap_or_else(|_| unreachable!())
});
static RE_PROC_SID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Process running with session ID (\d+)").unwrap_or_else(|_| unreachable!())
});
static RE_MCP_FUNC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:functions\.)?mcp__(.+?)__(.+)$").unwrap_or_else(|_| unreachable!())
});

#[derive(Debug, Clone, Default)]
pub struct ActivityLog {
    pub calls: Vec<ActivityCall>,
    pub complete: bool,
}

fn clean(val: Option<&Value>, max: usize) -> String {
    let Some(s) = val.and_then(Value::as_str) else {
        return String::new();
    };
    sanitize_display_text(s).trim().chars().take(max).collect()
}

fn clean_str(s: &str, max: usize) -> String {
    sanitize_display_text(s).trim().chars().take(max).collect()
}

fn finite_nonneg(val: Option<&Value>) -> Option<f64> {
    let n = val?.as_f64()?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn instant(val: Option<&Value>) -> Option<String> {
    let s = val?.as_str()?;
    DateTime::parse_from_rfc3339(s).ok().map(|d| {
        d.with_timezone(&Utc)
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    })
}

fn parse_obj(val: Option<&Value>) -> Map<String, Value> {
    let Some(v) = val else {
        return Map::new();
    };
    if let Some(s) = v.as_str() {
        return serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|x| x.as_object().cloned())
            .unwrap_or_default();
    }
    v.as_object().cloned().unwrap_or_default()
}

fn is_user_rejection_text(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    low.contains("user rejected tool use")
        || low.contains("the user doesn't want to proceed with this tool use")
        || low.contains("rejected by user")
        || low.contains("user declined")
        || low.contains("declined by user")
        || low.contains("approval declined")
        || low.contains("execution declined")
}

fn value_rejected(val: Option<&Value>, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    if let Some(s) = val.and_then(Value::as_str)
        && is_user_rejection_text(s)
    {
        return true;
    }
    let obj = parse_obj(val);
    if matches!(
        obj.get("status").and_then(Value::as_str),
        Some("declined" | "rejected" | "user_rejected")
    ) {
        return true;
    }
    if obj
        .get("error")
        .and_then(Value::as_str)
        .is_some_and(is_user_rejection_text)
    {
        return true;
    }
    if obj.get("structuredContent").is_some()
        && value_rejected(obj.get("structuredContent"), depth + 1)
    {
        return true;
    }
    if let Some(arr) = obj.get("content").and_then(Value::as_array) {
        return arr
            .iter()
            .any(|block| value_rejected(block.as_object().and_then(|b| b.get("text")), depth + 1));
    }
    false
}

fn value_failed(val: Option<&Value>, depth: usize) -> bool {
    if depth > 4 {
        return false;
    }
    let obj = parse_obj(val);
    if obj.get("isError").and_then(Value::as_bool) == Some(true)
        || obj.get("is_error").and_then(Value::as_bool) == Some(true)
        || obj.get("ok").and_then(Value::as_bool) == Some(false)
        || obj.get("status").and_then(Value::as_str) == Some("failed")
    {
        return true;
    }
    if obj.get("structuredContent").is_some()
        && value_failed(obj.get("structuredContent"), depth + 1)
    {
        return true;
    }
    if let Some(arr) = obj.get("content").and_then(Value::as_array) {
        return arr
            .iter()
            .any(|block| value_failed(block.as_object().and_then(|b| b.get("text")), depth + 1));
    }
    false
}

fn duration_ms(val: Option<&Value>) -> Option<u64> {
    let obj = val?.as_object()?;
    let secs = finite_nonneg(obj.get("secs"))?;
    let nanos = finite_nonneg(obj.get("nanos")).unwrap_or(0.0);
    Some((secs * 1000.0 + nanos / 1e6).round() as u64)
}

pub fn skill_name(value: Option<&Value>, cwd: Option<&str>) -> String {
    let mut file = clean(value, 4096).replace('\\', "/");
    if file == "SKILL.md"
        && let Some(c) = cwd
    {
        file = format!("{}/SKILL.md", c.replace('\\', "/"));
    }
    if !file.to_ascii_lowercase().ends_with("/skill.md") {
        return String::new();
    }
    let trimmed = &file[..file.len() - "/SKILL.md".len()];
    let parent = trimmed.rsplit('/').next().unwrap_or("");
    clean_str(parent, 160)
}

fn shell_source_text(value: Option<&Value>) -> String {
    let cmd_parts: Vec<String> = match value {
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect(),
        _ => vec![clean(value, 16_384)],
    };
    if cmd_parts.len() > 2 && RE_SH_C.is_match(&cmd_parts[1]) {
        cmd_parts[2].clone()
    } else {
        cmd_parts.join(" ")
    }
}

fn expand_simple_braces(token: &str) -> Vec<String> {
    let Some(open) = token.find('{') else {
        return vec![token.to_owned()];
    };
    let rest = &token[open + 1..];
    let Some(close_rel) = rest.find('}') else {
        return vec![token.to_owned()];
    };
    let inner = &rest[..close_rel];
    if !inner.contains(',') || inner.contains('{') {
        return vec![token.to_owned()];
    }
    let prefix = &token[..open];
    let suffix = &rest[close_rel + 1..];
    inner
        .split(',')
        .take(32)
        .filter(|part| !part.is_empty())
        .map(|part| format!("{prefix}{part}{suffix}"))
        .collect()
}

fn strip_heredocs(script: &str) -> String {
    let mut out = String::with_capacity(script.len());
    let mut active_delim: Option<String> = None;
    for line in script.lines() {
        if let Some(ref delim) = active_delim {
            if line.trim() == delim.as_str() {
                active_delim = None;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
        // Detect unquoted `<<` heredoc operator (ignoring `<<<` here-string).
        let bytes = line.as_bytes();
        let mut in_single = false;
        let mut in_double = false;
        let mut i = 0;
        while i + 1 < bytes.len() {
            match bytes[i] {
                b'\\' if !in_single => {
                    i += 2;
                    continue;
                }
                b'\'' if !in_double => in_single = !in_single,
                b'"' if !in_single => in_double = !in_double,
                b'<' if !in_single && !in_double && bytes[i + 1] == b'<' => {
                    if i + 2 < bytes.len() && bytes[i + 2] == b'<' {
                        i += 3;
                        continue;
                    }
                    let mut j = i + 2;
                    if j < bytes.len() && bytes[j] == b'-' {
                        j += 1;
                    }
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let tail = &line[j..];
                    let delim: String = if let Some(rest) = tail.strip_prefix('\'') {
                        rest.split('\'').next().unwrap_or("").to_owned()
                    } else if let Some(rest) = tail.strip_prefix('"') {
                        rest.split('"').next().unwrap_or("").to_owned()
                    } else {
                        tail.chars()
                            .take_while(|c| {
                                !c.is_ascii_whitespace() && !matches!(c, ';' | '|' | '&' | ')')
                            })
                            .collect()
                    };
                    if !delim.is_empty() {
                        active_delim = Some(delim);
                        break;
                    }
                    i = j;
                    continue;
                }
                _ => {}
            }
            i += 1;
        }
    }
    out
}

fn split_shell_segments(script: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut chars = script.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' && !in_single {
            cur.push(ch);
            if let Some(next) = chars.next() {
                cur.push(next);
            }
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            cur.push(ch);
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            cur.push(ch);
            continue;
        }
        if !in_single && !in_double && matches!(ch, ';' | '\n' | '|' | '&') {
            if matches!(ch, '|' | '&') && chars.peek() == Some(&ch) {
                chars.next();
            }
            let trimmed = cur.trim();
            if !trimmed.is_empty() {
                segments.push(trimmed.to_owned());
            }
            cur.clear();
            continue;
        }
        cur.push(ch);
    }
    let trimmed = cur.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_owned());
    }
    segments
}

fn tokenize_shell_segment(seg: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut chars = seg.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' && !in_single {
            if let Some(next) = chars.next() {
                cur.push(next);
                has_token = true;
            }
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            has_token = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            has_token = true;
            continue;
        }
        if !in_single && !in_double && ch.is_ascii_whitespace() {
            if has_token {
                tokens.push(std::mem::take(&mut cur));
                has_token = false;
            }
            continue;
        }
        if !in_single && !in_double && ch == '#' && !has_token {
            break;
        }
        cur.push(ch);
        has_token = true;
    }
    if has_token {
        tokens.push(cur);
    }
    tokens
}

fn is_env_assignment(tok: &str) -> bool {
    let Some((key, _)) = tok.split_once('=') else {
        return false;
    };
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn is_redirection_op(tok: &str) -> bool {
    let stripped = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    matches!(stripped, ">" | ">>" | "<" | "<>" | ">&" | "<&")
}

fn is_attached_redirection(tok: &str) -> bool {
    let stripped = tok.trim_start_matches(|c: char| c.is_ascii_digit());
    stripped.starts_with('>') || stripped.starts_with('<')
}

pub fn extract_shell_skill_reads(value: Option<&Value>, cwd: Option<&str>) -> Vec<String> {
    let script = shell_source_text(value);
    if !script.to_ascii_lowercase().contains("skill.md") {
        return Vec::new();
    }
    let cleaned = strip_heredocs(&script);
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for seg in split_shell_segments(&cleaned) {
        if !seg.to_ascii_lowercase().contains("skill.md") {
            continue;
        }
        let tokens = tokenize_shell_segment(&seg);
        let mut idx = 0;
        while idx < tokens.len() && is_env_assignment(&tokens[idx]) {
            idx += 1;
        }
        while idx < tokens.len() {
            match tokens[idx].as_str() {
                "command" | "env" => {
                    idx += 1;
                    while idx < tokens.len()
                        && (tokens[idx].starts_with('-') || is_env_assignment(&tokens[idx]))
                    {
                        idx += 1;
                    }
                }
                _ => break,
            }
        }
        let Some(cmd_raw) = tokens.get(idx) else {
            continue;
        };
        let exe = cmd_raw.rsplit('/').next().unwrap_or(cmd_raw.as_str());
        if !matches!(
            exe,
            "cat" | "head" | "tail" | "sed" | "nl" | "less" | "more" | "bat" | "awk"
        ) {
            continue;
        }
        idx += 1;

        let mut has_script_flag = false;
        let mut saw_inline_program = false;
        let mut end_of_opts = false;
        let mut i = idx;
        while i < tokens.len() {
            let tok = tokens[i].as_str();
            if is_redirection_op(tok) {
                i += 2;
                continue;
            }
            if is_attached_redirection(tok) {
                i += 1;
                continue;
            }
            if !end_of_opts && tok == "--" {
                end_of_opts = true;
                i += 1;
                continue;
            }
            if !end_of_opts && tok.starts_with('-') && tok.len() > 1 {
                let takes_value = match exe {
                    "head" | "tail" => matches!(tok, "-n" | "-c"),
                    "sed" => {
                        if matches!(tok, "-e" | "-f") {
                            has_script_flag = true;
                            true
                        } else {
                            tok == "-i"
                        }
                    }
                    "awk" => {
                        if tok == "-f" {
                            has_script_flag = true;
                            true
                        } else {
                            matches!(tok, "-F" | "-v")
                        }
                    }
                    "nl" => matches!(
                        tok,
                        "-b" | "-d" | "-f" | "-h" | "-i" | "-l" | "-n" | "-s" | "-v" | "-w"
                    ),
                    "bat" => matches!(
                        tok,
                        "-r" | "-l" | "-H" | "--line-range" | "--theme" | "--style"
                    ),
                    _ => false,
                };
                i += if takes_value { 2 } else { 1 };
                continue;
            }
            if matches!(exe, "sed" | "awk") && !has_script_flag && !saw_inline_program {
                saw_inline_program = true;
                i += 1;
                continue;
            }
            if tok.to_ascii_lowercase().contains("skill.md") {
                for expanded in expand_simple_braces(tok) {
                    let sname = skill_name(Some(&Value::String(expanded)), cwd);
                    if !sname.is_empty()
                        && !sname.starts_with('$')
                        && !sname
                            .chars()
                            .any(|c| matches!(c, '*' | '?' | '{' | '}' | '[' | ']'))
                        && seen.insert(sname.clone())
                    {
                        out.push(sname);
                    }
                }
            }
            i += 1;
        }
    }
    out
}

pub fn command_name(value: Option<&Value>) -> String {
    let source = shell_source_text(value);
    if let Some(caps) = RE_CMD_HEAD.captures(&source) {
        let raw_exe = caps
            .get(1)
            .or_else(|| caps.get(2))
            .or_else(|| caps.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        let base = raw_exe.rsplit('/').next().unwrap_or(raw_exe);
        if !base.is_empty() && !matches!(base, "for" | "if" | "while" | "function" | "do" | "case")
        {
            return clean_str(base, 160);
        }
    }
    "shell".to_owned()
}

pub fn mcp_target(
    server: Option<&Value>,
    tool: Option<&Value>,
    args: Option<&Value>,
) -> (String, String) {
    let input = parse_obj(args);
    let srv = clean(server, 160);
    let tl = clean(tool, 160);
    if srv == "hub" && tl == "call_tool" {
        let inner_s = clean(input.get("server"), 160);
        let inner_t = clean(input.get("tool"), 160);
        if !inner_s.is_empty() && !inner_t.is_empty() {
            return (inner_s, inner_t);
        }
    }
    (
        if srv.is_empty() {
            "MCP".to_owned()
        } else {
            srv
        },
        tl,
    )
}

pub struct ActivityReader {
    client: Client,
    session_id: String,
    calls_order: Vec<String>,
    calls: HashMap<String, ActivityCall>,
    native_ids: HashSet<String>,
    processes: HashMap<String, String>,
    continuations: HashMap<String, String>,
    asynchronous: HashSet<String>,
    reads: HashMap<String, Vec<String>>,
    native: bool,
    wrappers: bool,
}

impl ActivityReader {
    pub fn new(info: &SessionInfo) -> Self {
        Self {
            client: info.client,
            session_id: info.id.clone(),
            calls_order: Vec::new(),
            calls: HashMap::new(),
            native_ids: HashSet::new(),
            processes: HashMap::new(),
            continuations: HashMap::new(),
            asynchronous: HashSet::new(),
            reads: HashMap::new(),
            native: false,
            wrappers: false,
        }
    }

    fn key(&self, id: &str) -> String {
        format!("{}:{id}", self.client.as_str())
    }

    fn ensure_call(
        &mut self,
        id: &str,
        kind: ActivityKind,
        name: String,
        detail: String,
        action: ActivityAction,
        at: Option<String>,
    ) -> String {
        let key = self.key(id);
        if !self.calls.contains_key(&key) {
            self.calls_order.push(key.clone());
            self.calls.insert(
                key.clone(),
                ActivityCall {
                    id: key.clone(),
                    kind,
                    name,
                    detail,
                    action,
                    status: ActivityStatus::Running,
                    at,
                    duration_ms: None,
                    exit_code: None,
                    scope: None,
                },
            );
        }
        key
    }

    fn finish_reads(&mut self, raw_id: &str, key: &str) {
        let Some(call) = self.calls.get(key) else {
            return;
        };
        if call.status != ActivityStatus::Succeeded {
            return;
        }
        let at = call.at.clone();
        let names = self.reads.get(raw_id).cloned().unwrap_or_default();
        for name in names {
            let k = self.ensure_call(
                &format!("{raw_id}:skill:{name}"),
                ActivityKind::Skills,
                name,
                "SKILL.md".to_owned(),
                ActivityAction::Read,
                at.clone(),
            );
            if let Some(c) = self.calls.get_mut(&k) {
                c.status = ActivityStatus::Succeeded;
            }
        }
    }

    fn handle_result(&mut self, id: &str, value: Option<&Value>, rejected_hint: bool) {
        let target = self
            .continuations
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_owned());
        if self.native_ids.contains(&target) {
            return;
        }
        let key = self.key(&target);
        if !self.calls.contains_key(&key) {
            return;
        }
        let v = parse_obj(value);
        let blocks: Vec<Value> = match value {
            Some(Value::Array(arr)) => arr.clone(),
            _ => v
                .get("content")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        };
        let output = match value.and_then(Value::as_str) {
            Some(s) => s.to_owned(),
            None => blocks
                .iter()
                .map(|b| clean(b.as_object().and_then(|o| o.get("text")), 32_000))
                .collect::<Vec<_>>()
                .join("\n"),
        };
        let rejected = rejected_hint
            || value_rejected(value, 0)
            || is_user_rejection_text(&output)
            || blocks
                .iter()
                .any(|b| value_rejected(b.as_object().and_then(|o| o.get("text")), 0));
        let exit = v
            .get("exit_code")
            .and_then(Value::as_i64)
            .map(|x| x as i32)
            .or_else(|| {
                RE_EXIT_CODE
                    .captures(&output)
                    .and_then(|c| c.get(1))
                    .and_then(|m| m.as_str().parse::<i32>().ok())
            });
        let proc_id = v
            .get("session_id")
            .or_else(|| v.get("process_id"))
            .and_then(|x| match x {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .or_else(|| {
                RE_PROC_SID
                    .captures(&output)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_owned())
            });

        let kind = self.calls.get(&key).map(|c| c.kind);
        if kind == Some(ActivityKind::Commands) {
            if rejected {
                if let Some(call) = self.calls.get_mut(&key) {
                    call.status = ActivityStatus::Rejected;
                    call.duration_ms = None;
                }
                self.finish_reads(&target, &key);
                return;
            }
            if let Some(pid) = proc_id
                && exit.is_none()
            {
                self.processes.insert(pid, target.clone());
                self.asynchronous.insert(target);
                if let Some(call) = self.calls.get_mut(&key) {
                    call.status = ActivityStatus::Running;
                    call.duration_ms = None;
                }
                return;
            }
            let is_async = self.asynchronous.contains(&target);
            let wall_ms =
                finite_nonneg(v.get("wall_time_seconds")).map(|s| (s * 1000.0).round() as u64);
            let failed_flag = value_failed(value, 0);
            if let Some(call) = self.calls.get_mut(&key) {
                call.exit_code = exit;
                call.status = if failed_flag || exit.is_some_and(|e| e != 0) {
                    ActivityStatus::Failed
                } else if exit == Some(0) {
                    ActivityStatus::Succeeded
                } else {
                    ActivityStatus::Unknown
                };
                call.duration_ms = if is_async { None } else { wall_ms };
            }
        } else {
            let block_fail = blocks
                .iter()
                .any(|b| value_failed(b.as_object().and_then(|o| o.get("text")), 0));
            let failed_flag = value_failed(value, 0) || block_fail;
            if let Some(call) = self.calls.get_mut(&key) {
                call.status = if rejected {
                    ActivityStatus::Rejected
                } else if failed_flag {
                    ActivityStatus::Failed
                } else {
                    ActivityStatus::Succeeded
                };
            }
        }
        self.finish_reads(&target, &key);
    }

    fn handle_tool(&mut self, id: &str, name: &str, input: Option<&Value>, at: Option<String>) {
        if id.is_empty() {
            return;
        }
        let args = parse_obj(input);
        let short = name.strip_prefix("functions.").unwrap_or(name);
        if matches!(short, "exec_command" | "shell_command" | "shell" | "Bash") {
            let cmd_val = args.get("cmd").or_else(|| args.get("command"));
            let cmd = command_name(cmd_val);
            self.ensure_call(
                id,
                ActivityKind::Commands,
                cmd,
                String::new(),
                ActivityAction::Run,
                at,
            );
            if self.client == Client::Codex {
                let cwd_str = clean(args.get("workdir").or_else(|| args.get("cwd")), 4096);
                let read_skills = extract_shell_skill_reads(
                    cmd_val,
                    (!cwd_str.is_empty()).then_some(cwd_str.as_str()),
                );
                if !read_skills.is_empty() {
                    self.reads.insert(id.to_owned(), read_skills);
                }
            }
        } else if short == "write_stdin" {
            let sid = args.get("session_id").map(|v| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            });
            if let Some(s) = sid
                && let Some(orig) = self.processes.get(&s).cloned()
            {
                self.continuations.insert(id.to_owned(), orig);
            }
        } else if matches!(short, "Skill" | "skill") {
            let sname = clean(args.get("skill").or_else(|| args.get("name")), 160);
            if !sname.is_empty() {
                self.ensure_call(
                    id,
                    ActivityKind::Skills,
                    sname,
                    String::new(),
                    ActivityAction::Invoke,
                    at,
                );
            }
        } else if matches!(short, "Read" | "read_file") {
            let sname = skill_name(args.get("file_path").or_else(|| args.get("path")), None);
            if !sname.is_empty() {
                self.ensure_call(
                    id,
                    ActivityKind::Skills,
                    sname,
                    "SKILL.md".to_owned(),
                    ActivityAction::Read,
                    at,
                );
            }
        } else if let Some(caps) = RE_MCP_FUNC.captures(name) {
            let srv = caps.get(1).map(|m| Value::String(m.as_str().to_owned()));
            let tl = caps.get(2).map(|m| Value::String(m.as_str().to_owned()));
            let (t_name, t_detail) = mcp_target(srv.as_ref(), tl.as_ref(), input);
            self.ensure_call(
                id,
                ActivityKind::Mcp,
                t_name,
                t_detail,
                ActivityAction::Invoke,
                at,
            );
        }
    }

    pub fn accept(&mut self, entry: &Map<String, Value>, own_turn: bool) {
        let at = instant(entry.get("timestamp"));
        let etype = entry.get("type").and_then(Value::as_str).unwrap_or("");

        if self.client == Client::Claude {
            let message = entry.get("message").and_then(Value::as_object);
            if entry.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
                || entry
                    .get("error")
                    .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
                || message.and_then(|m| m.get("model")).and_then(Value::as_str)
                    == Some("<synthetic>")
            {
                return;
            }
            let Some(blocks) = message
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
            else {
                return;
            };
            for raw in blocks {
                let Some(block) = raw.as_object() else {
                    continue;
                };
                let btype = block.get("type").and_then(Value::as_str).unwrap_or("");
                if etype == "assistant" && btype == "tool_use" {
                    let bid = clean(block.get("id"), 240);
                    let bname = clean(block.get("name"), 160);
                    self.handle_tool(&bid, &bname, block.get("input"), at.clone());
                } else if etype == "user" && btype == "tool_result" {
                    let tuid = clean(block.get("tool_use_id"), 240);
                    let content_arr = match block.get("content") {
                        Some(Value::Array(arr)) => arr.clone(),
                        Some(other) => vec![json!({ "text": other })],
                        None => Vec::new(),
                    };
                    let tur_val = entry.get("toolUseResult");
                    let tur = tur_val.and_then(Value::as_object);
                    let rejected_hint = value_rejected(tur_val, 0);
                    let exit_code = tur
                        .and_then(|r| r.get("exitCode").or_else(|| r.get("exit_code")))
                        .and_then(Value::as_i64);
                    let mut wrapped = Map::new();
                    wrapped.insert("content".to_owned(), Value::Array(content_arr));
                    if let Some(ie) = block.get("is_error") {
                        wrapped.insert("is_error".to_owned(), ie.clone());
                    }
                    if let Some(ec) = exit_code {
                        wrapped.insert("exit_code".to_owned(), json!(ec));
                    }
                    self.handle_result(&tuid, Some(&Value::Object(wrapped)), rejected_hint);
                    let key = self.key(&tuid);
                    if let Some(call) = self.calls.get_mut(&key)
                        && call.kind == ActivityKind::Commands
                        && call.status == ActivityStatus::Unknown
                    {
                        call.status = if rejected_hint {
                            ActivityStatus::Rejected
                        } else if block.get("is_error").and_then(Value::as_bool) == Some(true) {
                            ActivityStatus::Failed
                        } else {
                            ActivityStatus::Succeeded
                        };
                    }
                }
            }
            return;
        }

        // Codex
        let Some(payload) = entry.get("payload").and_then(Value::as_object) else {
            return;
        };
        if let Some(tid) = payload.get("thread_id").and_then(Value::as_str)
            && tid != self.session_id
        {
            return;
        }
        let ptype = payload.get("type").and_then(Value::as_str).unwrap_or("");
        if etype == "event_msg"
            && matches!(ptype, "item_started" | "item_completed")
            && (own_turn
                || payload.get("thread_id").and_then(Value::as_str)
                    == Some(self.session_id.as_str()))
            && let Some(item) = payload.get("item").and_then(Value::as_object)
        {
            let id = clean(item.get("id"), 240);
            if !id.is_empty() {
                let itype = item.get("type").and_then(Value::as_str).unwrap_or("");
                if itype == "CommandExecution" {
                    self.native = true;
                    let proc_str = item.get("process_id").map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    });
                    let prev = if item.get("source").and_then(Value::as_str)
                        == Some("unified_exec_interaction")
                    {
                        proc_str
                            .as_deref()
                            .and_then(|p| self.processes.get(p).cloned())
                    } else {
                        None
                    };
                    let call_id = prev.unwrap_or(id);
                    self.native_ids.insert(call_id.clone());
                    let key = self.ensure_call(
                        &call_id,
                        ActivityKind::Commands,
                        command_name(item.get("command")),
                        String::new(),
                        ActivityAction::Run,
                        at.clone(),
                    );
                    if let Some(pid) = proc_str {
                        self.processes.insert(pid, call_id.clone());
                    }
                    let cwd_str = clean(item.get("cwd"), 4096);
                    let cwd_opt = (!cwd_str.is_empty()).then_some(cwd_str.as_str());
                    let mut read_skills = Vec::new();
                    let mut seen_sk = HashSet::new();
                    if let Some(parsed_arr) = item.get("parsed_cmd").and_then(Value::as_array) {
                        for p_item in parsed_arr {
                            if let Some(po) = p_item.as_object()
                                && po.get("type").and_then(Value::as_str) == Some("read")
                            {
                                let sn = skill_name(po.get("path"), cwd_opt);
                                if !sn.is_empty() && seen_sk.insert(sn.clone()) {
                                    read_skills.push(sn);
                                }
                            }
                        }
                    }
                    for sn in extract_shell_skill_reads(item.get("command"), cwd_opt) {
                        if seen_sk.insert(sn.clone()) {
                            read_skills.push(sn);
                        }
                    }
                    self.reads.insert(call_id.clone(), read_skills);

                    let exit_code = item
                        .get("exit_code")
                        .and_then(Value::as_i64)
                        .map(|x| x as i32);
                    let istatus = item.get("status").and_then(Value::as_str).unwrap_or("");
                    let status = if matches!(istatus, "declined" | "rejected" | "user_rejected") {
                        ActivityStatus::Rejected
                    } else if matches!(istatus, "failed" | "cancelled" | "canceled" | "interrupted")
                        || exit_code.is_some_and(|c| c != 0)
                    {
                        ActivityStatus::Failed
                    } else if exit_code == Some(0) {
                        ActivityStatus::Succeeded
                    } else if matches!(istatus, "inProgress" | "in_progress" | "running")
                        || ptype == "item_started"
                    {
                        ActivityStatus::Running
                    } else {
                        ActivityStatus::Unknown
                    };
                    let dur = duration_ms(item.get("duration"));
                    if let Some(call) = self.calls.get_mut(&key) {
                        call.exit_code = exit_code;
                        call.status = status;
                        call.duration_ms = dur;
                    }
                    self.finish_reads(&call_id, &key);
                } else if itype == "McpToolCall" {
                    self.native = true;
                    self.native_ids.insert(id.clone());
                    let (t_name, t_detail) =
                        mcp_target(item.get("server"), item.get("tool"), item.get("arguments"));
                    let key = self.ensure_call(
                        &id,
                        ActivityKind::Mcp,
                        t_name,
                        t_detail,
                        ActivityAction::Invoke,
                        at.clone(),
                    );
                    let istatus = item.get("status").and_then(Value::as_str).unwrap_or("");
                    let has_err = item
                        .get("error")
                        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false));
                    let is_rejected = matches!(istatus, "declined" | "rejected" | "user_rejected")
                        || value_rejected(item.get("result"), 0)
                        || value_rejected(item.get("error"), 0);
                    let status = if is_rejected {
                        ActivityStatus::Rejected
                    } else if matches!(istatus, "failed" | "cancelled" | "canceled" | "interrupted")
                        || value_failed(item.get("result"), 0)
                        || has_err
                    {
                        ActivityStatus::Failed
                    } else if istatus == "completed" {
                        ActivityStatus::Succeeded
                    } else {
                        ActivityStatus::Running
                    };
                    let dur = duration_ms(item.get("duration"));
                    if let Some(call) = self.calls.get_mut(&key) {
                        call.status = status;
                        call.duration_ms = dur;
                    }
                }
            }
        }

        if etype != "response_item" || !own_turn {
            return;
        }
        match ptype {
            "function_call" => {
                let name = clean(payload.get("name"), 160);
                let ns = clean(payload.get("namespace"), 160);
                let full_name = if !ns.is_empty() && !name.starts_with(&ns) {
                    let sep = if ns == "functions" { "." } else { "__" };
                    format!("{ns}{sep}{name}")
                } else {
                    name
                };
                let cid = clean(payload.get("call_id"), 240);
                self.handle_tool(&cid, &full_name, payload.get("arguments"), at);
            }
            "custom_tool_call" => {
                if matches!(
                    payload.get("name").and_then(Value::as_str),
                    Some("exec" | "functions.exec")
                ) {
                    self.wrappers = true;
                }
            }
            "function_call_output" | "custom_tool_call_output" => {
                let cid = clean(payload.get("call_id"), 240);
                self.handle_result(&cid, payload.get("output"), false);
            }
            _ => {}
        }
    }

    pub fn finish(mut self, complete: bool) -> ActivityLog {
        let calls: Vec<ActivityCall> = self
            .calls_order
            .into_iter()
            .filter_map(|k| self.calls.remove(&k))
            .collect();
        ActivityLog {
            calls,
            complete: complete && !(self.wrappers && !self.native),
        }
    }
}

fn compute_counts(calls: &[&ActivityCall]) -> ActivityCounts {
    let mut succeeded = 0u64;
    let mut failed = 0u64;
    let mut rejected = 0u64;
    let mut running = 0u64;
    let mut unknown = 0u64;
    let mut measured = 0usize;
    let mut dur_sum = 0u64;

    for c in calls {
        match c.status {
            ActivityStatus::Succeeded => succeeded += 1,
            ActivityStatus::Failed => failed += 1,
            ActivityStatus::Rejected => rejected += 1,
            ActivityStatus::Running => running += 1,
            ActivityStatus::Unknown => unknown += 1,
        }
        if let Some(d) = c.duration_ms {
            measured += 1;
            dur_sum = dur_sum.saturating_add(d);
        }
    }
    let duration_ms = if measured > 0 {
        Some(dur_sum)
    } else if calls.is_empty() {
        Some(0)
    } else {
        None
    };

    ActivityCounts {
        total: calls.len() as u64,
        succeeded,
        failed,
        rejected,
        running,
        unknown,
        duration_ms,
        duration_complete: measured == calls.len(),
    }
}

pub fn summarize_activity(main: &ActivityLog, agents: &[ActivityLog]) -> SessionActivity {
    let mut order: Vec<String> = Vec::new();
    let mut unique: HashMap<String, ActivityCall> = HashMap::new();

    for (idx, log) in std::iter::once(main).chain(agents.iter()).enumerate() {
        let scope = if idx == 0 {
            ActivityScope::Main
        } else {
            ActivityScope::Agent
        };
        for call in &log.calls {
            if !unique.contains_key(&call.id) {
                order.push(call.id.clone());
                let mut cloned = call.clone();
                cloned.scope = Some(scope);
                unique.insert(call.id.clone(), cloned);
            }
        }
    }

    let all_calls: Vec<ActivityCall> = order
        .into_iter()
        .filter_map(|id| unique.remove(&id))
        .collect();

    let summarize_kind = |kind: ActivityKind| -> ActivitySummary {
        let mut kind_calls: Vec<&ActivityCall> =
            all_calls.iter().filter(|c| c.kind == kind).collect();
        let cnt = compute_counts(&kind_calls);
        let main_cnt = kind_calls
            .iter()
            .filter(|c| c.scope == Some(ActivityScope::Main))
            .count() as u64;
        let agent_cnt = kind_calls
            .iter()
            .filter(|c| c.scope == Some(ActivityScope::Agent))
            .count() as u64;
        let invoked = kind_calls
            .iter()
            .filter(|c| c.action == ActivityAction::Invoke)
            .count() as u64;
        let reads = kind_calls
            .iter()
            .filter(|c| c.action == ActivityAction::Read)
            .count() as u64;

        let mut grp_map: HashMap<(String, String, ActivityAction), Vec<&ActivityCall>> =
            HashMap::new();
        for c in &kind_calls {
            grp_map
                .entry((c.name.clone(), c.detail.clone(), c.action))
                .or_default()
                .push(*c);
        }
        let mut groups: Vec<ActivityGroup> = grp_map
            .into_iter()
            .map(|((name, detail, action), rows)| {
                let gc = compute_counts(&rows);
                ActivityGroup {
                    name,
                    detail,
                    action,
                    total: gc.total,
                    succeeded: gc.succeeded,
                    failed: gc.failed,
                    rejected: gc.rejected,
                    running: gc.running,
                    unknown: gc.unknown,
                    duration_ms: gc.duration_ms,
                    duration_complete: gc.duration_complete,
                }
            })
            .collect();
        groups.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.name.cmp(&b.name)));

        kind_calls.sort_by(|a, b| {
            b.at.as_deref()
                .unwrap_or("")
                .cmp(a.at.as_deref().unwrap_or(""))
        });
        let recent: Vec<ActivityCall> = kind_calls.into_iter().take(60).cloned().collect();

        ActivitySummary {
            total: cnt.total,
            succeeded: cnt.succeeded,
            failed: cnt.failed,
            rejected: cnt.rejected,
            running: cnt.running,
            unknown: cnt.unknown,
            duration_ms: cnt.duration_ms,
            duration_complete: cnt.duration_complete,
            main: main_cnt,
            agents: agent_cnt,
            invoked,
            reads,
            groups,
            recent,
        }
    };

    SessionActivity {
        complete: main.complete && agents.iter().all(|a| a.complete),
        commands: summarize_kind(ActivityKind::Commands),
        skills: summarize_kind(ActivityKind::Skills),
        mcp: summarize_kind(ActivityKind::Mcp),
    }
}
