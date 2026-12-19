use regex::Regex;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::LazyLock;
use url::Url;

static RE_VALID_SESSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(claude|codex|agy|orca|opencode|mimocode|deepseek|zcode):[a-zA-Z0-9_-]{1,100}$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_CODE_ROUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"/(?:code|epitaxy)/(local_[a-zA-Z0-9_-]{1,94})/?$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_GENERIC_ROUTE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:/(?:threads?|sessions?|chats?|conversations?)/|(?:thread|session|chat)[-_:])([a-zA-Z0-9_-]{1,100})(?:[/?#]|$)")
        .unwrap_or_else(|_| unreachable!())
});
static RE_AGY_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^/c/[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}/?$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_TTY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"ttys?\d{1,6}").unwrap_or_else(|_| unreachable!()));
static RE_UUID_CHAT_TAB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12})-chat-tab$")
        .unwrap_or_else(|_| unreachable!())
});
static RE_WS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").unwrap_or_else(|_| unreachable!()));

pub fn valid_session(value: &str) -> bool {
    RE_VALID_SESSION.is_match(value)
}

pub fn agent_client(bundle: &str, name: &str) -> Option<&'static str> {
    if bundle == "com.openai.codex" {
        return Some("codex");
    }
    if bundle == "com.anthropic.claudefordesktop" {
        return Some("claude");
    }
    if bundle == "com.google.antigravity" {
        return Some("agy");
    }
    let lower: String = name
        .to_ascii_lowercase()
        .chars()
        .filter(|c| *c != ' ')
        .collect();
    match lower.as_str() {
        "opencode" => Some("opencode"),
        "mimocode" => Some("mimocode"),
        "deepseekharness" | "dsh" => Some("deepseek"),
        "zcode" => Some("zcode"),
        _ => None,
    }
}

pub fn windows_tool_for(name: &str, title: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("Antigravity") {
        return Some("agy");
    }
    let combined = format!("{name} {title}").to_ascii_lowercase();
    [
        "codex", "claude", "opencode", "mimocode", "deepseek", "zcode",
    ]
    .into_iter()
    .find(|&tool| combined.contains(tool))
}

pub fn terminal_host(bundle: &str) -> bool {
    matches!(
        bundle,
        "com.apple.Terminal"
            | "com.googlecode.iterm2"
            | "com.mitchellh.ghostty"
            | "dev.warp.Warp-Stable"
            | "net.kovidgoyal.kitty"
            | "org.alacritty"
            | "com.stablyai.orca"
    )
}

pub fn can_open_github(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && matches!(url.port(), None | Some(443))
        && url.username().is_empty()
        && url.password().is_none()
        && (url.path() == "/Chin-Jing1998/context-lens"
            || url.path().starts_with("/Chin-Jing1998/context-lens/"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrontmostSession {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub tty: String,
}

impl FrontmostSession {
    pub fn query_pairs(&self) -> Vec<(&'static str, &str)> {
        let mut out = Vec::new();
        if !self.id.is_empty() {
            out.push(("visibleId", self.id.as_str()));
        }
        if !self.title.is_empty() {
            out.push(("visibleTitle", self.title.as_str()));
        }
        if !self.cwd.is_empty() {
            out.push(("cwd", self.cwd.as_str()));
        }
        if !self.tty.is_empty() {
            out.push(("tty", self.tty.as_str()));
        }
        out
    }
}

pub fn visible_session_id(value: &str) -> Option<String> {
    if value.len() > 8192 {
        return None;
    }
    let route = value.split(['?', '#']).next().unwrap_or(value);
    let code_route = route.contains("/code/") || route.contains("/epitaxy/");
    if code_route && value.chars().any(|c| c.is_control()) {
        return None;
    }
    let candidate = if code_route { route } else { value };
    let re = if code_route {
        &*RE_CODE_ROUTE
    } else {
        &*RE_GENERIC_ROUTE
    };
    re.captures(candidate)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
}

pub fn antigravity_local_origin(value: &str) -> Option<Url> {
    if value.is_empty() || value.len() > 8192 || value.chars().any(|c| c.is_control()) {
        return None;
    }
    let url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]")) {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    Some(url)
}

pub fn antigravity_session_id(value: &str) -> Option<String> {
    let url = antigravity_local_origin(value)?;
    let path = url.path();
    if !RE_AGY_PATH.is_match(path) {
        return None;
    }
    let id = &path[3..39];
    Some(id.to_ascii_lowercase())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AxProcessKey {
    pub pid: i32,
    pub launched_at_ms: Option<i64>,
}

/// Cooldown gate for enabling Electron's `AXManualAccessibility` on macOS 14+ without resetting its 2s debounce.
#[derive(Debug, Default)]
pub struct AntigravityAXGate {
    requested: HashMap<AxProcessKey, f64>,
}

impl AntigravityAXGate {
    pub const RETRY_INTERVAL: f64 = 15.0;

    pub fn should_request(&mut self, pid: i32, launched_at: Option<f64>, now: f64) -> bool {
        let key = AxProcessKey {
            pid,
            launched_at_ms: launched_at.map(|t| (t * 1000.0).round() as i64),
        };
        if let Some(&last) = self.requested.get(&key)
            && now - last < Self::RETRY_INTERVAL
        {
            return false;
        }
        if self.requested.len() >= 8
            && !self.requested.contains_key(&key)
            && let Some(oldest) = self
                .requested
                .iter()
                .min_by(|a, b| a.1.total_cmp(b.1))
                .map(|(k, _)| *k)
        {
            self.requested.remove(&oldest);
        }
        self.requested.insert(key, now);
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxErrorKind {
    Success,
    NoValue,
    AttributeUnsupported,
    ApiDisabled,
    CannotComplete,
    Other,
}

#[derive(Debug, Clone)]
pub enum AxValue<E> {
    String(String),
    Url(String),
    Bool(bool),
    Number(i64),
    Element(E),
    Elements(Vec<E>),
}

pub trait AxNodeReader {
    type Element: Clone + Eq;

    fn read(
        &mut self,
        element: &Self::Element,
        attr: &str,
    ) -> (AxErrorKind, Option<AxValue<Self::Element>>);
    fn foreground_pid(&mut self) -> Option<i32>;
    fn now(&mut self) -> f64;
    fn enable_manual_accessibility(&mut self) {}
}

pub const AX_ROLE: &str = "AXRole";
pub const AX_TITLE: &str = "AXTitle";
pub const AX_DOCUMENT: &str = "AXDocument";
pub const AX_URL: &str = "AXURL";
pub const AX_IDENTIFIER: &str = "AXIdentifier";
pub const AX_DOM_IDENTIFIER: &str = "AXDOMIdentifier";
pub const AX_SELECTED: &str = "AXSelected";
pub const AX_CHILDREN: &str = "AXChildren";
pub const AX_PARENT: &str = "AXParent";
pub const AX_FOCUSED_WINDOW: &str = "AXFocusedWindow";
pub const AX_MAIN_WINDOW: &str = "AXMainWindow";
pub const AX_MINIMIZED: &str = "AXMinimized";
pub const AX_FOCUSED_UI_ELEMENT: &str = "AXFocusedUIElement";

/// Bounded accessibility navigation reader matching `ContextLens.swift::navigationSession`
/// (180 ms deadline, 900 visited nodes, depth 24, max 120 children per node, zero message-content reads).
pub fn navigation_session<R: AxNodeReader>(
    root: &R::Element,
    pid: i32,
    client: Option<&str>,
    app_name: &str,
    reader: &mut R,
) -> FrontmostSession {
    if reader.foreground_pid() != Some(pid) {
        return FrontmostSession::default();
    }
    let deadline = reader.now() + 0.18;
    let mut incomplete = false;

    let read_attr = |reader: &mut R, incomplete: &mut bool, el: &R::Element, name: &str| {
        if reader.now() >= deadline {
            *incomplete = true;
            return (AxErrorKind::CannotComplete, None);
        }
        let res = reader.read(el, name);
        if !matches!(
            res.0,
            AxErrorKind::Success | AxErrorKind::NoValue | AxErrorKind::AttributeUnsupported
        ) {
            *incomplete = true;
        }
        res
    };

    let read_val = |reader: &mut R, incomplete: &mut bool, el: &R::Element, name: &str| {
        let (err, val) = read_attr(reader, incomplete, el, name);
        if err == AxErrorKind::Success {
            val
        } else {
            None
        }
    };

    let read_str = |reader: &mut R, incomplete: &mut bool, el: &R::Element, name: &str| -> String {
        match read_val(reader, incomplete, el, name) {
            Some(AxValue::String(s)) => s,
            _ => String::new(),
        }
    };

    let read_url = |reader: &mut R, incomplete: &mut bool, el: &R::Element, name: &str| -> String {
        match read_val(reader, incomplete, el, name) {
            Some(AxValue::Url(s)) | Some(AxValue::String(s)) => s,
            _ => String::new(),
        }
    };

    let read_bool =
        |reader: &mut R, incomplete: &mut bool, el: &R::Element, name: &str| -> Option<bool> {
            match read_val(reader, incomplete, el, name) {
                Some(AxValue::Bool(b)) => Some(b),
                _ => None,
            }
        };

    let read_elem = |reader: &mut R,
                     incomplete: &mut bool,
                     el: &R::Element,
                     name: &str|
     -> Option<R::Element> {
        match read_val(reader, incomplete, el, name) {
            Some(AxValue::Element(e)) => Some(e),
            _ => None,
        }
    };

    let nav_id = |address: &str| -> Option<String> {
        if client == Some("agy") {
            return antigravity_session_id(address);
        }
        let id = visible_session_id(address)?;
        if client == Some("codex") && id.starts_with("local_") {
            return None;
        }
        Some(id)
    };

    let clean_title = |raw: &str| -> String {
        let normalized = RE_WS.replace_all(raw, " ").trim().to_owned();
        if normalized.is_empty()
            || raw.chars().count() > 200
            || normalized.eq_ignore_ascii_case(app_name)
        {
            return String::new();
        }
        normalized
    };

    let (focused_err, focused_val) = read_attr(reader, &mut incomplete, root, AX_FOCUSED_WINDOW);
    let window = if focused_err == AxErrorKind::NoValue {
        if reader.foreground_pid() != Some(pid) {
            return FrontmostSession::default();
        }
        let Some(main_win) = read_elem(reader, &mut incomplete, root, AX_MAIN_WINDOW) else {
            return FrontmostSession::default();
        };
        if read_str(reader, &mut incomplete, &main_win, AX_ROLE) != "AXWindow" {
            return FrontmostSession::default();
        }
        if read_bool(reader, &mut incomplete, &main_win, AX_MINIMIZED) != Some(false) {
            return FrontmostSession::default();
        }
        main_win
    } else {
        if focused_err != AxErrorKind::Success {
            return FrontmostSession::default();
        }
        let Some(AxValue::Element(found)) = focused_val else {
            return FrontmostSession::default();
        };
        if read_str(reader, &mut incomplete, &found, AX_ROLE) != "AXWindow" {
            return FrontmostSession::default();
        }
        found
    };

    let mut result = FrontmostSession::default();
    let mut saw_agy_web_area = false;
    let window_scan_incomplete = incomplete;
    let document = read_url(reader, &mut incomplete, &window, AX_DOCUMENT);
    let document_id = nav_id(&document);
    if client == Some("agy") {
        incomplete = window_scan_incomplete;
    }

    let focused_agy_id = if client == Some("agy") && document_id.is_none() {
        let prev_inc = incomplete;
        let mut focus = read_elem(reader, &mut incomplete, root, AX_FOCUSED_UI_ELEMENT);
        let mut outer_route: Option<String> = None;
        let mut found = None;
        for _ in 0..64 {
            let Some(node) = focus else {
                break;
            };
            if node == window {
                found = outer_route;
                break;
            }
            let role = read_str(reader, &mut incomplete, &node, AX_ROLE);
            if role.is_empty() || role == "AXWindow" {
                break;
            }
            if role == "AXWebArea" {
                let addr = read_url(reader, &mut incomplete, &node, AX_URL);
                if antigravity_local_origin(&addr).is_some() {
                    saw_agy_web_area = true;
                }
                outer_route = nav_id(&addr);
            }
            focus = read_elem(reader, &mut incomplete, &node, AX_PARENT);
        }
        incomplete = prev_inc;
        found
    } else {
        None
    };

    if let Ok(u) = Url::parse(&document)
        && u.scheme() == "file"
        && let Ok(p) = u.to_file_path()
    {
        result.cwd = p.display().to_string();
    }

    let raw_window_title = if client == Some("agy") {
        String::new()
    } else {
        read_str(reader, &mut incomplete, &window, AX_TITLE)
    };
    if let Some(m) = RE_TTY.find(&raw_window_title) {
        result.tty = m.as_str().to_owned();
    }
    let mut window_title = raw_window_title;
    for sep in [" — ", " - "] {
        let suffix = format!("{sep}{app_name}");
        if let Some(stripped) = window_title.strip_suffix(&suffix) {
            window_title = stripped.to_owned();
        }
    }
    let window_title = if client.is_none() {
        String::new()
    } else {
        clean_title(&window_title)
    };

    let mut ids: HashSet<String> = document_id.iter().cloned().collect();
    let mut selected_titles: HashSet<String> = HashSet::new();
    let mut headings: HashSet<String> = HashSet::new();
    let mut chat_tabs: Vec<String> = Vec::new();
    let mut queue: VecDeque<(R::Element, usize, String, bool)> = VecDeque::new();
    queue.push_back((window, 0, String::new(), false));
    let mut visited = 0usize;
    let mut main_web_areas = 0usize;

    while let Some((node, depth, parent_role, inside_web)) = queue.pop_front() {
        if visited >= 900 || reader.now() >= deadline {
            incomplete = true;
            break;
        }
        visited += 1;
        let role = read_str(reader, &mut incomplete, &node, AX_ROLE);
        if role.is_empty() {
            incomplete = true;
            continue;
        }
        if matches!(
            role.as_str(),
            "AXTextArea" | "AXTextField" | "AXSecureTextField" | "AXStaticText" | "AXLink"
        ) || (role == "AXHeading" && (depth > 10 || inside_web))
        {
            continue;
        }
        if client == Some("agy")
            && matches!(
                role.as_str(),
                "AXMenuButton"
                    | "AXPopUpButton"
                    | "AXMenu"
                    | "AXMenuBar"
                    | "AXMenuItem"
                    | "AXButton"
            )
        {
            continue;
        }

        let mut in_web = inside_web;
        if role == "AXWebArea" {
            if inside_web {
                continue;
            }
            let address = read_url(reader, &mut incomplete, &node, AX_URL);
            if client == Some("agy") {
                if antigravity_local_origin(&address).is_some() {
                    saw_agy_web_area = true;
                }
                if let Some(id) = nav_id(&address) {
                    ids.insert(id);
                }
                continue;
            }
            if client == Some("claude")
                && let Ok(u) = Url::parse(&address)
                && u.scheme() == "file"
                && u.path().ends_with(
                    ".app/Contents/Resources/app.asar/.vite/renderer/main_window/index.html",
                )
                && u.query().is_none()
                && u.fragment().is_none()
            {
                continue;
            }
            if client != Some("codex") {
                main_web_areas += 1;
            }
            in_web = true;
            if let Some(id) = nav_id(&address) {
                ids.insert(id);
                if client == Some("codex") {
                    main_web_areas += 1;
                }
                if client == Some("claude") {
                    continue;
                }
            }
        }

        if client == Some("codex")
            && role == "AXRadioButton"
            && parent_role == "AXTabGroup"
            && read_bool(reader, &mut incomplete, &node, AX_SELECTED) == Some(true)
        {
            let dom_id = read_str(reader, &mut incomplete, &node, AX_DOM_IDENTIFIER);
            if dom_id.ends_with("-chat-tab") {
                if let Some(caps) = RE_UUID_CHAT_TAB.captures(&dom_id)
                    && let Some(m) = caps.get(1)
                {
                    ids.insert(m.as_str().to_owned());
                }
                let tab_title = clean_title(&read_str(reader, &mut incomplete, &node, AX_TITLE));
                chat_tabs.push(tab_title);
            }
        }

        if depth <= 10 && client != Some("agy") {
            let identifier = read_str(reader, &mut incomplete, &node, AX_IDENTIFIER);
            let selected = read_bool(reader, &mut incomplete, &node, AX_SELECTED) == Some(true);
            if let Some(id) = nav_id(&identifier)
                && (selected || (role == "AXHeading" && !in_web))
            {
                ids.insert(id);
            }
            if selected
                && (role == "AXRow"
                    || parent_role == "AXOutline"
                    || identifier.to_ascii_lowercase().contains("thread"))
            {
                let cur = clean_title(&read_str(reader, &mut incomplete, &node, AX_TITLE));
                if !cur.is_empty() {
                    selected_titles.insert(cur);
                }
            }
            if role == "AXHeading" && !in_web {
                let cur = clean_title(&read_str(reader, &mut incomplete, &node, AX_TITLE));
                if !cur.is_empty() {
                    headings.insert(cur);
                }
            }
        }

        if let Some(AxValue::Elements(children)) =
            read_val(reader, &mut incomplete, &node, AX_CHILDREN)
            && !children.is_empty()
        {
            if depth >= 24 {
                incomplete = true;
                continue;
            }
            if children.len() > 120 {
                incomplete = true;
            }
            for child in children.into_iter().take(120) {
                queue.push_back((child, depth + 1, role.clone(), in_web));
            }
        }
    }

    if !queue.is_empty() || reader.now() >= deadline {
        incomplete = true;
    }
    if reader.foreground_pid() != Some(pid) {
        return FrontmostSession::default();
    }

    if client == Some("agy") {
        if let Some(ref fid) = focused_agy_id {
            ids.insert(fid.clone());
        }
        if ids.len() == 1
            && (document_id.is_some() || focused_agy_id.is_some() || !incomplete)
            && let Some(only) = ids.iter().next().cloned()
        {
            result.id = only;
        } else if ids.is_empty() && !saw_agy_web_area {
            reader.enable_manual_accessibility();
        }
        return result;
    }

    if main_web_areas > 1 || chat_tabs.len() > 1 || ids.len() > 1 {
        return FrontmostSession::default();
    }
    if ids.is_empty()
        && let Some(tab) = chat_tabs.first()
        && !tab.is_empty()
        && !window_title.is_empty()
        && tab != &window_title
    {
        return FrontmostSession::default();
    }
    if incomplete {
        result.id = document_id.clone().unwrap_or_default();
        result.title = if document_id.is_none() {
            if client == Some("codex") {
                chat_tabs.first().cloned().unwrap_or(window_title)
            } else {
                window_title
            }
        } else {
            String::new()
        };
        return result;
    }

    if let Some(id) = ids.into_iter().next() {
        result.id = id;
    } else if let Some(tab) = chat_tabs.into_iter().next().filter(|t| !t.is_empty()) {
        result.title = tab;
    } else if selected_titles.len() == 1
        && let Some(t) = selected_titles.into_iter().next()
    {
        result.title = t;
    } else if !window_title.is_empty() {
        result.title = window_title;
    } else if headings.len() == 1
        && let Some(h) = headings.into_iter().next()
    {
        result.title = h;
    }
    result
}
