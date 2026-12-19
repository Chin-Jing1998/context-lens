use crate::geometry::{
    Point, Rect, Size, clamped_origin, fitted_frame, island_text_origins, menu_anchor,
};
use crate::identity::{
    AX_CHILDREN, AX_DOCUMENT, AX_DOM_IDENTIFIER, AX_FOCUSED_UI_ELEMENT, AX_FOCUSED_WINDOW,
    AX_IDENTIFIER, AX_MAIN_WINDOW, AX_MINIMIZED, AX_PARENT, AX_ROLE, AX_SELECTED, AX_TITLE, AX_URL,
    AntigravityAXGate, AxErrorKind, AxNodeReader, AxValue, FrontmostSession, agent_client,
    antigravity_session_id, can_open_github, navigation_session, terminal_host, valid_session,
    visible_session_id,
};
use crate::model::{
    LensIsland, LensMaterial, LensUIStyle, LensUITheme, OrbitGeometry, context_percent_value,
    context_reading,
};
use crate::prefs::DesktopPrefs;
use crate::visibility::{DesktopState, LensVisibility};
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

fn check(cond: bool, msg: &str) -> Result<()> {
    if !cond {
        eprintln!("[self-test] FAILED: {msg}");
        bail!("{msg}");
    }
    Ok(())
}

struct MockAxTree {
    nodes: Vec<HashMap<String, AxValue<usize>>>,
    errors: HashMap<String, AxErrorKind>,
    calls: Vec<String>,
    active_pid: i32,
    clock: f64,
    timeout_at: String,
    switch_at: String,
    manual_ax_requests: usize,
}

impl MockAxTree {
    fn new() -> Self {
        Self {
            nodes: Vec::new(),
            errors: HashMap::new(),
            calls: Vec::new(),
            active_pid: 42,
            clock: 0.0,
            timeout_at: String::new(),
            switch_at: String::new(),
            manual_ax_requests: 0,
        }
    }

    fn add_node(&mut self, fields: Vec<(&str, AxValue<usize>)>) -> usize {
        let id = self.nodes.len();
        let mut map = HashMap::new();
        for (k, v) in fields {
            map.insert(k.to_owned(), v);
        }
        self.nodes.push(map);
        id
    }

    fn key(node: usize, attr: &str) -> String {
        format!("{node}:{attr}")
    }

    fn set(&mut self, node: usize, attr: &str, val: Option<AxValue<usize>>) {
        match val {
            Some(v) => {
                self.nodes[node].insert(attr.to_owned(), v);
            }
            None => {
                self.nodes[node].remove(attr);
            }
        }
    }

    fn children(&mut self, node: usize, kids: Vec<usize>) {
        self.set(node, AX_CHILDREN, Some(AxValue::Elements(kids)));
    }

    fn place(&mut self, window: usize, leaf: usize, depth: usize, parent_role: &str) {
        let mut cur = self.add_node(vec![
            (AX_ROLE, AxValue::String(parent_role.to_owned())),
            (AX_CHILDREN, AxValue::Elements(vec![leaf])),
        ]);
        if depth > 2 {
            for _ in 0..(depth - 2) {
                cur = self.add_node(vec![
                    (AX_ROLE, AxValue::String("AXGroup".to_owned())),
                    (AX_CHILDREN, AxValue::Elements(vec![cur])),
                ]);
            }
        }
        self.children(window, vec![cur]);
    }

    fn reset(&mut self, root: usize, window: usize, title: &str) {
        self.nodes[window].clear();
        self.nodes[window].insert(AX_ROLE.to_owned(), AxValue::String("AXWindow".to_owned()));
        self.nodes[window].insert(AX_TITLE.to_owned(), AxValue::String(title.to_owned()));
        self.nodes[root].clear();
        self.nodes[root].insert(AX_FOCUSED_WINDOW.to_owned(), AxValue::Element(window));
        self.errors.clear();
        self.calls.clear();
        self.active_pid = 42;
        self.clock = 0.0;
        self.timeout_at.clear();
        self.switch_at.clear();
        self.manual_ax_requests = 0;
    }

    fn collect(&mut self, root: usize, client: &str) -> FrontmostSession {
        let app_name = if client == "codex" { "Codex" } else { "Claude" };
        navigation_session(&root, 42, Some(client), app_name, self)
    }
}

impl AxNodeReader for MockAxTree {
    type Element = usize;

    fn read(&mut self, element: &usize, attr: &str) -> (AxErrorKind, Option<AxValue<usize>>) {
        let k = Self::key(*element, attr);
        self.calls.push(k.clone());
        if k == self.timeout_at {
            self.clock = 1.0;
        }
        if k == self.switch_at {
            self.active_pid = 99;
        }
        if let Some(&err) = self.errors.get(&k) {
            return (err, None);
        }
        if let Some(val) = self.nodes[*element].get(attr) {
            return (AxErrorKind::Success, Some(val.clone()));
        }
        (AxErrorKind::AttributeUnsupported, None)
    }

    fn foreground_pid(&mut self) -> Option<i32> {
        Some(self.active_pid)
    }

    fn now(&mut self) -> f64 {
        self.clock
    }

    fn enable_manual_accessibility(&mut self) {
        self.manual_ax_requests += 1;
    }
}

pub fn check_navigation_fixtures() -> Result<()> {
    let mut tree = MockAxTree::new();
    let window = tree.add_node(vec![(AX_ROLE, AxValue::String("AXWindow".to_owned()))]);
    let root = tree.add_node(vec![]);

    tree.reset(root, window, "Window fallback");
    check(
        tree.collect(root, "codex").title == "Window fallback",
        "The direct window title remains a fallback",
    )?;

    tree.errors.insert(
        MockAxTree::key(root, AX_FOCUSED_WINDOW),
        AxErrorKind::NoValue,
    );
    tree.set(root, AX_MAIN_WINDOW, Some(AxValue::Element(window)));
    tree.set(window, AX_MINIMIZED, Some(AxValue::Bool(false)));
    let res = tree.collect(root, "codex");
    let main_reads = tree
        .calls
        .iter()
        .filter(|c| **c == MockAxTree::key(root, AX_MAIN_WINDOW))
        .count();
    check(
        res.title == "Window fallback" && main_reads == 1,
        "Focused noValue permits exactly one valid MainWindow read",
    )?;

    for bad_min in [Some(AxValue::Bool(true)), None, Some(AxValue::Number(0))] {
        tree.set(window, AX_MINIMIZED, bad_min);
        check(
            tree.collect(root, "codex").title.is_empty(),
            "MainWindow must explicitly report Boolean false for minimized",
        )?;
    }

    tree.set(window, AX_MINIMIZED, Some(AxValue::Bool(false)));
    tree.set(window, AX_ROLE, Some(AxValue::String("AXGroup".to_owned())));
    check(
        tree.collect(root, "codex").title.is_empty(),
        "MainWindow must have AXWindow role",
    )?;
    tree.set(
        window,
        AX_ROLE,
        Some(AxValue::String("AXWindow".to_owned())),
    );
    tree.set(
        root,
        AX_MAIN_WINDOW,
        Some(AxValue::String("not an element".to_owned())),
    );
    check(
        tree.collect(root, "codex").title.is_empty(),
        "A non-element MainWindow is rejected",
    )?;

    for err in [
        AxErrorKind::ApiDisabled,
        AxErrorKind::CannotComplete,
        AxErrorKind::AttributeUnsupported,
    ] {
        tree.reset(root, window, "Window fallback");
        tree.errors
            .insert(MockAxTree::key(root, AX_FOCUSED_WINDOW), err);
        tree.set(root, AX_MAIN_WINDOW, Some(AxValue::Element(window)));
        let r = tree.collect(root, "codex");
        check(
            r.title.is_empty() && !tree.calls.contains(&MockAxTree::key(root, AX_MAIN_WINDOW)),
            "Focused errors do not enumerate or fall back to MainWindow",
        )?;
    }

    tree.reset(root, window, "Window fallback");
    tree.set(
        root,
        AX_FOCUSED_WINDOW,
        Some(AxValue::String("wrong type".to_owned())),
    );
    check(
        tree.collect(root, "codex").title.is_empty(),
        "A non-element FocusedWindow is rejected",
    )?;

    // Claude web route & shell exclusion
    let web = tree.add_node(vec![(AX_ROLE, AxValue::String("AXWebArea".to_owned()))]);
    for val in [
        AxValue::Url("https://claude.ai/code/local_url".to_owned()),
        AxValue::String("/code/local_string".to_owned()),
        AxValue::Url("app://claude/epitaxy/local_epitaxy".to_owned()),
        AxValue::String("/epitaxy/local_string?view=code".to_owned()),
    ] {
        tree.reset(root, window, "Window fallback");
        tree.set(web, AX_URL, Some(val));
        tree.children(window, vec![web]);
        check(
            tree.collect(root, "claude").id.starts_with("local_"),
            "Main WebArea accepts CFURL and String route values",
        )?;
    }

    for route in [
        "/epitaxy/local_valid",
        "/epitaxy/local_valid/",
        "/epitaxy/local_valid?view=code",
        "/epitaxy/local_valid#details",
    ] {
        check(
            visible_session_id(route).as_deref() == Some("local_valid"),
            "epitaxy route keeps strict local session ID",
        )?;
    }
    let long_ep = format!("/epitaxy/local_{}", "x".repeat(95));
    for route in [
        "/epitaxy/invalid",
        "/epitaxy/local_",
        "/epitaxy/local_valid/extra",
        "/epitaxy/local_valid\n",
        "/epitaxy/invalid?redirect=/code/local_query",
        "/code/invalid#redirect=/epitaxy/local_fragment",
        long_ep.as_str(),
    ] {
        check(
            visible_session_id(route).is_none(),
            "epitaxy route rejects invalid/oversized/nested session IDs",
        )?;
    }

    let shell_url = "file:///Applications/Claude.app/Contents/Resources/app.asar/.vite/renderer/main_window/index.html";
    let shell_heading = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXHeading".to_owned())),
        (
            AX_IDENTIFIER,
            AxValue::String("/code/local_shell".to_owned()),
        ),
    ]);
    let shell = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXWebArea".to_owned())),
        (AX_URL, AxValue::String(shell_url.to_owned())),
        (AX_CHILDREN, AxValue::Elements(vec![shell_heading])),
    ]);
    tree.reset(root, window, "Claude");
    tree.set(
        web,
        AX_URL,
        Some(AxValue::String(
            "app://claude/epitaxy/local_active".to_owned(),
        )),
    );
    for order in [vec![shell, web], vec![web, shell]] {
        tree.children(window, order);
        let r = tree.collect(root, "claude");
        check(
            r.id == "local_active"
                && !tree
                    .calls
                    .contains(&MockAxTree::key(shell_heading, AX_ROLE)),
            "Claude local shell is excluded from identity selection",
        )?;
    }
    check(
        tree.collect(root, "codex").id.is_empty(),
        "Shell exclusion applies only to Claude",
    )?;
    for addr in [
        "file:///tmp/index.html",
        "https://example.invalid/Contents/Resources/app.asar/.vite/renderer/main_window/index.html",
    ] {
        tree.set(shell, AX_URL, Some(AxValue::String(addr.to_owned())));
        check(
            tree.collect(root, "claude").id.is_empty(),
            "Ordinary file or remote webpage cannot impersonate Claude desktop shell",
        )?;
    }
    tree.set(shell, AX_URL, Some(AxValue::String(shell_url.to_owned())));
    let other = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXWebArea".to_owned())),
        (AX_URL, AxValue::String("/epitaxy/local_other".to_owned())),
    ]);
    tree.children(window, vec![shell, web, other]);
    let r = tree.collect(root, "claude");
    check(
        r.id.is_empty() && r.title.is_empty(),
        "Two real Claude session WebAreas remain rejected",
    )?;

    // Deep body pruning for Claude
    let mut body = tree.add_node(vec![(AX_ROLE, AxValue::String("AXGroup".to_owned()))]);
    for _ in 0..25 {
        body = tree.add_node(vec![
            (AX_ROLE, AxValue::String("AXGroup".to_owned())),
            (AX_CHILDREN, AxValue::Elements(vec![body])),
        ]);
    }
    tree.reset(root, window, "Claude");
    tree.children(web, vec![body]);
    tree.children(window, vec![web]);
    check(
        tree.collect(root, "claude").id == "local_active"
            && !tree.calls.contains(&MockAxTree::key(body, AX_ROLE)),
        "Confirmed Claude WebArea prunes conversation body subtree",
    )?;
    tree.children(web, vec![]);

    // Nested preview WebArea rejected
    let nested = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXWebArea".to_owned())),
        (AX_URL, AxValue::String("/code/local_nested".to_owned())),
    ]);
    tree.reset(root, window, "Window fallback");
    tree.set(
        web,
        AX_URL,
        Some(AxValue::String("app://-/index.html".to_owned())),
    );
    tree.children(web, vec![nested]);
    tree.children(window, vec![web]);
    check(
        tree.collect(root, "claude").id.is_empty()
            && !tree.calls.contains(&MockAxTree::key(nested, AX_URL)),
        "Embedded preview WebAreas are never identity sources",
    )?;

    // Codex depth-17 selected chat tab
    let tab = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXRadioButton".to_owned())),
        (AX_SELECTED, AxValue::Bool(true)),
        (
            AX_DOM_IDENTIFIER,
            AxValue::String("_r_ubc_-chat-tab".to_owned()),
        ),
        (AX_TITLE, AxValue::String("Current chat".to_owned())),
    ]);
    tree.reset(root, window, "Codex");
    tree.place(window, tab, 17, "AXTabGroup");
    check(
        tree.collect(root, "codex").title == "Current chat",
        "Strict selected Codex chat tab is readable at depth 17",
    )?;

    // Whitespace normalization
    tree.reset(root, window, " \tCurrent \t chat \n");
    tree.place(window, tab, 17, "AXTabGroup");
    tree.set(
        tab,
        AX_TITLE,
        Some(AxValue::String(" \nCurrent  chat\t ".to_owned())),
    );
    check(
        tree.collect(root, "codex").title == "Current chat",
        "Whitespace-equivalent chat and window titles share normalized identity",
    )?;
    tree.set(
        tab,
        AX_TITLE,
        Some(AxValue::String("Current chat".to_owned())),
    );

    // Truncated children (>120) and deadline timeout
    tree.reset(root, window, "Window fallback");
    tree.set(
        web,
        AX_URL,
        Some(AxValue::String("/code/local_url".to_owned())),
    );
    tree.children(web, vec![]);
    let mut wide = vec![web];
    for _ in 0..121 {
        wide.push(tree.add_node(vec![(AX_ROLE, AxValue::String("AXGroup".to_owned()))]));
    }
    tree.children(window, wide);
    let capped = tree.collect(root, "claude");
    check(
        capped.id.is_empty() && capped.title == "Window fallback",
        "Partial child scan cannot declare first WebArea globally unique",
    )?;

    let timed_sibling = tree.add_node(vec![(AX_ROLE, AxValue::String("AXGroup".to_owned()))]);
    tree.reset(root, window, "Window fallback");
    tree.children(window, vec![web, timed_sibling]);
    tree.timeout_at = MockAxTree::key(timed_sibling, AX_CHILDREN);
    let timed = tree.collect(root, "claude");
    check(
        timed.id.is_empty() && timed.title == "Window fallback",
        "Time-truncated tree retains only direct window metadata",
    )?;

    // Antigravity AX checks & AXManualAccessibility cooldown
    let agy_id = "20000000-0000-0000-0000-000000000001";
    let agy_route = format!("http://127.0.0.1:64882/c/{agy_id}?project=1");
    let agy_web = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXWebArea".to_owned())),
        (AX_URL, AxValue::String(agy_route)),
        (AX_PARENT, AxValue::Element(window)),
    ]);
    let agy_input = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXTextArea".to_owned())),
        (AX_PARENT, AxValue::Element(agy_web)),
    ]);
    let agy_btn = tree.add_node(vec![(AX_ROLE, AxValue::String("AXMenuButton".to_owned()))]);
    tree.reset(root, window, "Antigravity");
    tree.children(window, vec![agy_btn, agy_web]);
    tree.errors.insert(
        MockAxTree::key(window, AX_DOCUMENT),
        AxErrorKind::CannotComplete,
    );
    tree.errors.insert(
        MockAxTree::key(agy_btn, AX_CHILDREN),
        AxErrorKind::CannotComplete,
    );
    let agy_res = tree.collect(root, "agy");
    check(
        agy_res.id == agy_id
            && !tree.calls.contains(&MockAxTree::key(agy_btn, AX_CHILDREN))
            && tree.manual_ax_requests == 0,
        "Antigravity ignores native window control and optional document errors",
    )?;

    // Focus parent chain fallback when tree scan times out
    tree.reset(root, window, "Antigravity");
    tree.children(window, vec![agy_web, timed_sibling]);
    tree.set(
        root,
        AX_FOCUSED_UI_ELEMENT,
        Some(AxValue::Element(agy_input)),
    );
    tree.timeout_at = MockAxTree::key(timed_sibling, AX_CHILDREN);
    check(
        tree.collect(root, "agy").id == agy_id && tree.manual_ax_requests == 0,
        "Antigravity same-window focus confirms session even if sibling scan times out",
    )?;

    // Deep focus parent chain (40 hops)
    let mut deep_focus = agy_web;
    for _ in 0..40 {
        deep_focus = tree.add_node(vec![
            (AX_ROLE, AxValue::String("AXGroup".to_owned())),
            (AX_PARENT, AxValue::Element(deep_focus)),
        ]);
    }
    let deep_input = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXTextArea".to_owned())),
        (AX_PARENT, AxValue::Element(deep_focus)),
    ]);
    tree.reset(root, window, "Antigravity");
    tree.children(window, vec![agy_web, timed_sibling]);
    tree.set(
        root,
        AX_FOCUSED_UI_ELEMENT,
        Some(AxValue::Element(deep_input)),
    );
    tree.timeout_at = MockAxTree::key(timed_sibling, AX_CHILDREN);
    check(
        tree.collect(root, "agy").id == agy_id,
        "Antigravity 40-hop deep focus chain resolves to conversation WebArea",
    )?;

    // Background window focus rejected
    let background = tree.add_node(vec![(AX_ROLE, AxValue::String("AXWindow".to_owned()))]);
    tree.reset(root, window, "Antigravity");
    tree.children(window, vec![agy_web, timed_sibling]);
    tree.set(
        root,
        AX_FOCUSED_UI_ELEMENT,
        Some(AxValue::Element(agy_input)),
    );
    tree.timeout_at = MockAxTree::key(timed_sibling, AX_CHILDREN);
    tree.set(agy_web, AX_PARENT, Some(AxValue::Element(background)));
    check(
        tree.collect(root, "agy").id.is_empty(),
        "Antigravity rejects focus from another window",
    )?;
    tree.set(agy_web, AX_PARENT, Some(AxValue::Element(window)));

    // Missing local web area triggers AXManualAccessibility request
    tree.reset(root, window, "Antigravity");
    tree.children(window, vec![agy_btn]);
    check(
        tree.collect(root, "agy").id.is_empty() && tree.manual_ax_requests == 1,
        "Antigravity requests AXManualAccessibility when no local WebArea exposed",
    )?;

    // Data URL curtain still requests AXManualAccessibility
    let curtain = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXWebArea".to_owned())),
        (
            AX_URL,
            AxValue::String("data:text/html,<html></html>".to_owned()),
        ),
        (AX_PARENT, AxValue::Element(window)),
    ]);
    tree.reset(root, window, "Antigravity");
    tree.children(window, vec![curtain]);
    check(
        tree.collect(root, "agy").id.is_empty() && tree.manual_ax_requests == 1,
        "Antigravity data URL curtain still requests AXManualAccessibility",
    )?;

    // Local home WebArea does NOT request AXManualAccessibility
    let agy_home = tree.add_node(vec![
        (AX_ROLE, AxValue::String("AXWebArea".to_owned())),
        (
            AX_URL,
            AxValue::String("https://127.0.0.1:63197/".to_owned()),
        ),
        (AX_PARENT, AxValue::Element(window)),
    ]);
    tree.reset(root, window, "Antigravity");
    tree.children(window, vec![agy_home]);
    check(
        tree.collect(root, "agy").id.is_empty() && tree.manual_ax_requests == 0,
        "Antigravity local home WebArea skips AXManualAccessibility request",
    )?;

    // AntigravityAXGate cooldown checks
    let mut gate = AntigravityAXGate::default();
    check(
        gate.should_request(100, Some(10.0), 0.0),
        "First AX request allowed",
    )?;
    check(
        !gate.should_request(100, Some(10.0), 2.0),
        "2s poll suppressed",
    )?;
    check(
        !gate.should_request(100, Some(10.0), 14.9),
        "Cooldown suppressed",
    )?;
    check(
        gate.should_request(100, Some(10.0), 15.0),
        "Retry allowed after 15s",
    )?;
    check(
        gate.should_request(200, Some(20.0), 2.0),
        "New PID allowed immediately",
    )?;
    check(
        gate.should_request(100, Some(25.0), 2.0),
        "Reused PID with new launch time allowed",
    )?;

    // Foreground PID guards
    tree.reset(root, window, "Window fallback");
    tree.active_pid = 99;
    check(
        tree.collect(root, "codex").title.is_empty() && tree.calls.is_empty(),
        "Different initial foreground PID prevents all AX reads",
    )?;
    tree.reset(root, window, "Window fallback");
    tree.switch_at = MockAxTree::key(window, AX_TITLE);
    check(
        tree.collect(root, "codex").title.is_empty(),
        "Foreground PID change mid-scan discards identity",
    )?;

    Ok(())
}

pub fn check_drag_lifecycle() -> Result<()> {
    let screen = Rect::new(0.0, 24.0, 1440.0, 876.0);
    let mut st = DesktopState::default();
    st.visibility.restore();
    st.ball_origin = Point::new(700.0, 420.0);

    // 1. Missing-identity guard for desktop clients
    for client in ["codex", "claude", "agy"] {
        st.target_client = Some(client.to_owned());
        check(
            st.should_clear_unidentified_desktop("", ""),
            "Missing desktop identity clears previous selection",
        )?;
        check(
            !st.should_clear_unidentified_desktop("known", ""),
            "Known id keeps desktop selection",
        )?;
        check(
            !st.should_clear_unidentified_desktop("", "Known title"),
            "Known title keeps desktop selection",
        )?;
    }
    for client in [
        None,
        Some("opencode"),
        Some("mimocode"),
        Some("deepseek"),
        Some("zcode"),
    ] {
        st.target_client = client.map(ToOwned::to_owned);
        check(
            !st.should_clear_unidentified_desktop("", ""),
            "Terminal and other client fallback remains available",
        )?;
    }

    // 2. Non-snapping drag lifecycle + orbit realignment
    check(st.show_orbit(screen), "Orbit opens before drag")?;
    st.begin_ball_drag();
    check(
        st.positioning && !st.orbit_open && !st.visibility.panel,
        "Drag start closes orbit and takes ownership",
    )?;
    check(
        !st.show_orbit(screen),
        "Orbit cannot open while positioning",
    )?;
    st.move_ball_during_drag(Point::new(500.0, 360.0), screen);
    let snapped = st.end_ball_drag(screen, true, 1.0);
    check(
        !snapped && !st.positioning,
        "Non-snapping drag finishes immediately",
    )?;
    check(
        st.saved_position == Some(Point::new(500.0, 360.0)),
        "Settled position saved",
    )?;
    check(st.show_orbit(screen), "Orbit reopens after drag")?;
    let bf = st.ball_frame();
    let of = st.orbit_frame();
    check(
        (bf.mid_x() - of.mid_x()).abs() <= 0.5 && (bf.mid_y() - of.mid_y()).abs() <= 0.5,
        "Ball and reopened orbit share center",
    )?;
    st.close_orbit(true);
    check(
        st.ball_origin == Point::new(500.0, 360.0),
        "Collapsing restores dragged position",
    )?;

    // 3. Edge-snap ownership, partial snap non-persistence, preemption by newer drag
    st.begin_ball_drag();
    st.move_ball_during_drag(Point::new(screen.min_x() + 11.0, screen.mid_y()), screen);
    let snapped = st.end_ball_drag(screen, true, 10.0);
    check(
        snapped && st.positioning && st.position_snap.is_some(),
        "Near-edge drag starts snap animation",
    )?;
    let old_rev = st.position_revision;
    let old_target = st.position_snap.map(|s| s.to).unwrap_or(Point::ZERO);
    let saved_before = st.saved_position;
    check(
        !st.advance_ball_position(old_rev, 10.14, screen),
        "Halfway tick keeps snap active",
    )?;
    check(
        st.saved_position == saved_before,
        "Partial snap does not persist intermediate position",
    )?;
    check(
        !st.show_orbit(screen),
        "Orbit blocked during snap animation",
    )?;

    // Newer drag cancels older snap
    st.begin_ball_drag();
    let new_rev = st.position_revision;
    check(
        new_rev > old_rev && st.position_snap.is_none(),
        "New drag invalidates previous snap",
    )?;
    st.move_ball_during_drag(Point::new(600.0, 380.0), screen);
    let after_new_move = st.ball_origin;
    st.advance_ball_position(old_rev, 11.0, screen);
    st.finish_ball_position(old_target, old_rev, screen);
    check(
        st.positioning && st.ball_origin == after_new_move && st.saved_position == saved_before,
        "Old snap ticks and completion cannot disturb newer drag",
    )?;
    st.end_ball_drag(screen, true, 11.0);
    check(
        !st.positioning && st.saved_position == Some(after_new_move),
        "Second drag wins",
    )?;

    // 4. All 6 edges & corners snap inside screen
    let w = DesktopState::BALL_SIZE.width;
    let h = DesktopState::BALL_SIZE.height;
    for pt in [
        Point::new(screen.min_x() + 15.0, screen.mid_y()),
        Point::new(screen.max_x() - w - 15.0, screen.mid_y()),
        Point::new(screen.mid_x(), screen.min_y() + 15.0),
        Point::new(screen.mid_x(), screen.max_y() - h - 15.0),
        Point::new(screen.min_x() + 15.0, screen.min_y() + 15.0),
        Point::new(screen.max_x() - w - 15.0, screen.max_y() - h - 15.0),
    ] {
        st.begin_ball_drag();
        st.move_ball_during_drag(pt, screen);
        check(
            st.end_ball_drag(screen, true, 20.0),
            "Edge keeps snap active",
        )?;
        let rev = st.position_revision;
        let expected = st.position_snap.map(|s| s.to).unwrap_or(Point::ZERO);
        check(
            st.advance_ball_position(rev, 21.0, screen),
            "Snap completes",
        )?;
        check(
            !st.positioning
                && st.ball_origin == expected
                && st.saved_position == Some(expected)
                && screen.contains_rect(st.ball_frame()),
            "Completed snap persists target inside screen",
        )?;
    }

    // 5. Instant theme & reduced motion skip animation
    for (theme, allowed) in [(LensUITheme::Ink, true), (LensUITheme::Native, false)] {
        st.ui_style = LensUIStyle::new(theme);
        st.begin_ball_drag();
        st.move_ball_during_drag(Point::new(screen.min_x() + 15.0, screen.mid_y()), screen);
        check(
            !st.end_ball_drag(screen, allowed, 30.0)
                && !st.positioning
                && st.position_snap.is_none(),
            "Instant and reduced motion snap immediately",
        )?;
    }

    Ok(())
}

pub fn run_all_self_tests() -> Result<()> {
    eprintln!("[self-test] context readings");
    let mut ctx = Map::new();
    ctx.insert("windowPercent".to_owned(), json!(12.5));
    ctx.insert("percent".to_owned(), json!(50.0));
    check(
        context_percent_value(&ctx, "claude") == Some(12.5),
        "claude windowPercent",
    )?;
    check(
        context_percent_value(&ctx, "codex") == Some(50.0),
        "codex percent",
    )?;
    let mut no_wp = Map::new();
    no_wp.insert("percent".to_owned(), json!(50.0));
    check(
        context_percent_value(&no_wp, "claude").is_none(),
        "claude requires windowPercent",
    )?;
    let mut null_wp = Map::new();
    null_wp.insert("windowPercent".to_owned(), Value::Null);
    null_wp.insert("percent".to_owned(), json!(50.0));
    check(
        context_percent_value(&null_wp, "claude").is_none(),
        "claude null windowPercent",
    )?;
    check(
        context_reading(None, Some(170_461.0)) == "170.5k",
        "token fallback",
    )?;
    check(
        context_reading(Some(16.26), Some(170_461.0)) == "16.3%",
        "percent priority",
    )?;
    check(context_reading(None, None) == "—", "unknown dash")?;
    check(context_reading(None, Some(f64::NAN)) == "—", "nan dash")?;
    check(context_reading(None, Some(-1.0)) == "—", "negative dash")?;

    #[cfg(target_os = "macos")]
    {
        eprintln!("[self-test] actual ball rendering (macOS CoreGraphics + CoreText)");
        crate::platform::macos::self_test_native_rendering()?;
    }

    eprintln!("[self-test] island geometry");
    check(LensUITheme::ALL.len() == 9, "9 themes")?;
    check(LensIsland::ALL.len() == 7, "7 islands")?;
    check(
        (LensIsland::Usage.height() - 520.0).abs() < 1e-6
            && (LensIsland::Cost.height() - 420.0).abs() < 1e-6,
        "island heights",
    )?;
    let total_span: f64 = LensIsland::ALL.iter().map(|i| i.span_deg()).sum();
    check((total_span - 360.0).abs() < 0.001, "360-degree span")?;
    for mat in LensMaterial::ALL {
        for island in LensIsland::ALL {
            check(
                LensIsland::at(island.label_point(), mat) == Some(island),
                "island hit test at labelPoint",
            )?;
        }
        check(
            LensIsland::at(OrbitGeometry::CENTER, mat).is_none(),
            "central ball reachable",
        )?;
        check(
            LensIsland::at(Point::new(1.0, 1.0), mat).is_none(),
            "transparent corners pass through",
        )?;
    }
    check(
        LensIsland::at(
            Point::new(OrbitGeometry::CENTER.x, OrbitGeometry::CENTER.y + 70.0),
            LensMaterial::Native,
        )
        .is_none(),
        "gaps between islands are not buttons",
    )?;

    eprintln!("[self-test] theme persistence & typography");
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_prefs = std::env::temp_dir().join(format!("context-lens-selftest-{ts}.json"));
    let mut style = LensUIStyle::default();
    check(
        style.theme == LensUITheme::Native && style.warning_pulse(),
        "default native theme",
    )?;
    let mut faces = HashSet::new();
    for preset in LensUITheme::ALL {
        let mut msg = Map::new();
        msg.insert("uiTheme".to_owned(), json!(preset.as_str()));
        check(style.apply(&msg), "apply preset")?;
        let prefs = DesktopPrefs {
            ui_theme: style.theme.as_str().to_owned(),
            ..Default::default()
        };
        prefs.save_to(&tmp_prefs)?;
        let reloaded = DesktopPrefs::load_from(&tmp_prefs);
        check(
            reloaded.ui_theme_enum() == preset && style.motion().enter() >= style.motion().exit(),
            "theme persistence and motion timing",
        )?;
        let face = style.typography().number_font_name();
        check(face.starts_with("TimesNewRoman"), "Times New Roman face")?;
        faces.insert(face);
    }
    let _ = fs::remove_file(&tmp_prefs);
    check(faces.len() == 4, "all 4 Times New Roman faces covered")?;
    let before = style.message();
    let mut bad_msg = before.clone();
    bad_msg.insert("uiTheme".to_owned(), json!("unknown-theme"));
    check(
        !style.apply(&bad_msg) && style.message() == before,
        "unknown theme rejected",
    )?;

    // Verify dual-line 5pt gap origin math
    let title_box = Rect::new(0.0, 0.0, 32.0, 11.0);
    let value_box = Rect::new(0.0, 0.0, 40.0, 14.0);
    let bounds = Rect::new(0.0, 0.0, 64.0, 40.0);
    let (tp, vp) = island_text_origins(title_box, value_box, bounds);
    check(
        ((tp.y + title_box.min_y()) - (vp.y + value_box.max_y()) - 5.0).abs() < 0.001,
        "5pt vertical gap between island title and value",
    )?;
    check(
        vp.y + value_box.min_y() >= 0.0 && tp.y + title_box.max_y() <= 40.0,
        "island labels fit inside 64x40 frame",
    )?;

    eprintln!("[self-test] identity and window bounds");
    check(valid_session("codex:abc-123"), "valid codex session")?;
    check(
        valid_session("deepseek:session_123"),
        "valid deepseek session",
    )?;
    check(!valid_session("codex:../credentials"), "reject traversal")?;
    check(!valid_session("https://example.com"), "reject URL session")?;
    check(
        visible_session_id("codex://threads/abc-123?view=chat").as_deref() == Some("abc-123"),
        "codex thread url",
    )?;
    check(
        visible_session_id("codex://threads/abc-123?return=/code/local_other").as_deref()
            == Some("abc-123"),
        "codex query does not hijack",
    )?;
    check(
        visible_session_id("/code/local_a-123").as_deref() == Some("local_a-123"),
        "claude local code route",
    )?;
    check(
        visible_session_id("https://claude.ai/code/local_a-123/?view=code#tab").as_deref()
            == Some("local_a-123"),
        "claude full code url",
    )?;
    let long_code = format!("/code/local_{}", "a".repeat(95));
    for bad in [
        "/code/other",
        "/code/local_",
        "/code/local_../",
        "/code/local_a/../secret",
        "/code/local_a\n",
        long_code.as_str(),
        "file:///Users/workspace",
    ] {
        check(
            visible_session_id(bad).is_none(),
            "reject invalid visibleSessionId",
        )?;
    }
    check(
        agent_client("com.openai.codex", "Codex") == Some("codex"),
        "agent_client codex",
    )?;
    check(
        agent_client("com.google.antigravity", "Antigravity") == Some("agy"),
        "agent_client agy",
    )?;
    check(terminal_host("com.stablyai.orca"), "terminal_host orca")?;
    let agy_fix = "20000000-0000-0000-0000-000000000001";
    check(
        antigravity_session_id(&format!("http://127.0.0.1:53492/c/{agy_fix}?project=1")).as_deref()
            == Some(agy_fix),
        "antigravity loopback session id",
    )?;
    check(
        antigravity_session_id(&format!("https://example.com/c/{agy_fix}")).is_none(),
        "reject non-loopback antigravity",
    )?;
    check(
        antigravity_session_id(&format!("http://127.0.0.1/c/{agy_fix}/preview")).is_none(),
        "reject nested antigravity path",
    )?;
    check(
        can_open_github("https://github.com/Chin-Jing1998/context-lens/releases"),
        "allow project github url",
    )?;
    check(
        !can_open_github("https://evil.example/"),
        "reject non-github url",
    )?;

    check(
        clamped_origin(
            Point::new(-10.0, 200.0),
            Size::new(56.0, 56.0),
            Rect::new(0.0, 0.0, 100.0, 100.0),
        ) == Point::new(0.0, 44.0),
        "clamped origin positive screen",
    )?;
    check(
        clamped_origin(
            Point::new(-1400.0, -200.0),
            Size::new(420.0, 620.0),
            Rect::new(-1920.0, 0.0, 1920.0, 1080.0),
        ) == Point::new(-1400.0, 0.0),
        "clamped origin negative screen",
    )?;
    check(
        fitted_frame(
            Rect::new(800.0, 300.0, 1440.0, 1200.0),
            Rect::new(0.0, 24.0, 1024.0, 744.0),
        ) == Rect::new(0.0, 24.0, 1024.0, 744.0),
        "fitted frame oversize",
    )?;
    let menu_screen = Rect::new(-1200.0, 40.0, 1200.0, 900.0);
    let menu_size = Size::new(220.0, 250.0);
    check(
        menu_anchor(Point::new(-6.0, 54.0), menu_size, menu_screen, false)
            == Point::new(-220.0, 290.0),
        "menu anchor LTR",
    )?;
    check(
        menu_anchor(Point::new(-1197.0, 1100.0), menu_size, menu_screen, true)
            == Point::new(-980.0, 940.0),
        "menu anchor RTL",
    )?;

    eprintln!("[self-test] visibility");
    let mut state = LensVisibility::default();
    state.activate("codex:1", true, false);
    check(state.ball && !state.panel, "supported app shows ball")?;
    state.open();
    state.activate("lens", false, true);
    check(state.ball && state.panel, "own focus preserves panel")?;
    state.activate("codex:1", true, false);
    check(
        state.ball && state.panel,
        "returning preserves open detail card",
    )?;
    state.hide();
    check(
        !state.ball && !state.panel,
        "manual hide hides ball and panel",
    )?;
    state.activate("lens", false, true);
    state.activate("codex:1", true, false);
    check(!state.ball, "menu focus return does not undo manual hiding")?;
    state.activate("finder:2", false, false);
    check(!state.ball && !state.panel, "unsupported app hides ball")?;
    state.activate("codex:1", true, false);
    check(
        state.ball && !state.panel,
        "returning to supported app shows ball",
    )?;
    state.hide();
    state.activate("claude:3", true, false);
    check(
        state.ball,
        "switching to another supported app restores ball",
    )?;
    state.open();
    state.activate("finder:2", false, false);
    check(
        !state.ball && !state.panel,
        "leaving to unsupported app closes panel",
    )?;
    state.open();
    check(
        state.ball && state.panel,
        "explicit menu open works over unrelated apps",
    )?;
    state.collapse();
    check(state.ball && !state.panel, "collapse keeps ball visible")?;
    state.activate("finder:2", false, false);
    check(
        state.ball,
        "returning to same app preserves explicit restore",
    )?;
    state.activate("preview:4", false, false);
    check(
        !state.ball,
        "switching to another unsupported app hides ball",
    )?;

    eprintln!("[self-test] bounded navigation fixtures");
    check_navigation_fixtures()?;

    eprintln!("[self-test] drag lifecycle");
    check_drag_lifecycle()?;

    #[cfg(target_os = "macos")]
    {
        eprintln!("[self-test] macOS single-instance lock & right-click menu");
        let lock_path = std::env::temp_dir().join(format!(
            "context-lens-lock-selftest-{}.lock",
            std::process::id()
        ));
        let first = crate::platform::macos::system::SingleInstanceLock::try_acquire(&lock_path)?;
        check(
            first.is_some(),
            "first instance acquires exclusive desktop lock",
        )?;
        let second = crate::platform::macos::system::SingleInstanceLock::try_acquire(&lock_path)?;
        check(
            second.is_none(),
            "second instance detects active lock contention",
        )?;
        drop(first);
        let third = crate::platform::macos::system::SingleInstanceLock::try_acquire(&lock_path)?;
        check(third.is_some(), "lock releases cleanly on drop")?;
        drop(third);
        let _ = fs::remove_file(&lock_path);

        crate::platform::macos::self_test_menu()?;
    }

    println!(
        "Context Lens desktop checks passed: seven islands, nine fixed themes, persistence, four Times New Roman faces, hit regions, identity, bounds and visibility"
    );
    Ok(())
}

/// Runs all desktop self-tests plus an in-process embedded HTTP server smoke check.
pub fn run_smoke_test() -> Result<()> {
    run_all_self_tests()?;
    let backend = crate::server_host::DesktopBackend::start(0, None, None)?;
    let health = backend.fetch_json("/api/health", std::time::Duration::from_secs(10))?;
    check(
        health.get("app").and_then(|v| v.as_str()) == Some("context-lens")
            && health.get("protocol").and_then(|v| v.as_u64()) == Some(1),
        "embedded server /api/health returns app=context-lens and protocol=1",
    )?;
    let sessions = backend.fetch_json("/api/sessions", std::time::Duration::from_secs(10))?;
    check(
        sessions.is_array(),
        "embedded server /api/sessions returns JSON array",
    )?;
    let port = backend.port;
    backend.shutdown();
    println!("Context Lens desktop smoke test passed (loopback port {port})");
    Ok(())
}
