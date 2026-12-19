use std::cell::RefCell;
use std::collections::HashMap;

use lens_types::{ActiveResult, ContextView, CostReport, HudSnapshot, SessionDetailsResponse};
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{Animation, HtmlDetailsElement, HtmlDialogElement, HtmlElement};

use crate::api::{encode_query, fetch_json};
use crate::bridge::{
    animate_slide, cancel_animation, focus_no_scroll, get_root_dataset, has_bridge,
    is_element_visible, now_perf_ms, post_bridge_pairs, prefers_reduced_motion,
    reduced_motion_active, set_root_dataset, storage_get, storage_set, timing_std_ms,
};
use crate::format::{local_timezone, today_iso};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiThemePreset {
    pub id: &'static str,
    pub name: &'static str,
    pub chinese: &'static str,
    pub bold: bool,
    pub italic: bool,
    pub motion: &'static str,
    pub palette: [&'static str; 4],
}

pub const UI_THEMES: [UiThemePreset; 9] = [
    UiThemePreset {
        id: "native",
        name: "原生玻璃",
        chinese: "system",
        bold: false,
        italic: false,
        motion: "native",
        palette: ["#fafafc", "#202124", "#dedee3", "#007aff"],
    },
    UiThemePreset {
        id: "glass",
        name: "清透玻璃",
        chinese: "song",
        bold: false,
        italic: false,
        motion: "settle",
        palette: ["#f7fbff", "#193a58", "#c6d6e6", "#287ee3"],
    },
    UiThemePreset {
        id: "graphite",
        name: "石墨仪表",
        chinese: "fangsong",
        bold: true,
        italic: false,
        motion: "magnetic",
        palette: ["#252e3a", "#eaf3ff", "#48576b", "#74b8ff"],
    },
    UiThemePreset {
        id: "porcelain",
        name: "白瓷柔光",
        chinese: "kai",
        bold: false,
        italic: false,
        motion: "settle",
        palette: ["#fffef8", "#2d4c40", "#cad9ce", "#43876d"],
    },
    UiThemePreset {
        id: "spectrum",
        name: "光谱轨道",
        chinese: "song",
        bold: true,
        italic: false,
        motion: "sequence",
        palette: ["#1d253f", "#f1f1ff", "#435071", "#aa9bff"],
    },
    UiThemePreset {
        id: "contrast",
        name: "墨芯玻璃",
        chinese: "song",
        bold: false,
        italic: true,
        motion: "magnetic",
        palette: ["#f7fbff", "#193a58", "#c6d6e6", "#287ee3"],
    },
    UiThemePreset {
        id: "ink",
        name: "水墨宋韵",
        chinese: "song",
        bold: false,
        italic: false,
        motion: "instant",
        palette: ["#fffff7", "#252b28", "#c4ccc3", "#424e41"],
    },
    UiThemePreset {
        id: "bronze",
        name: "青铜书卷",
        chinese: "fangsong",
        bold: true,
        italic: true,
        motion: "settle",
        palette: ["#fbf4e6", "#44321f", "#d1bea1", "#9c713e"],
    },
    UiThemePreset {
        id: "cobalt",
        name: "青蓝刻度",
        chinese: "kai",
        bold: true,
        italic: false,
        motion: "sequence",
        palette: ["#0d3454", "#f0f4ff", "#3f6884", "#75dbf1"],
    },
];

pub fn find_ui_theme(id: &str) -> UiThemePreset {
    UI_THEMES
        .iter()
        .copied()
        .find(|t| t.id == id)
        .unwrap_or(UI_THEMES[0])
}

pub fn chinese_font_family(code: &str) -> &'static str {
    match code {
        "system" => "\"PingFang SC\",\"Microsoft YaHei\",sans-serif",
        "song" => "\"Songti SC\",STSong,SimSun,serif",
        "fangsong" => "STFangsong,FangSong,\"仿宋\",serif",
        "kai" => "\"Kaiti SC\",STKaiti,KaiTi,\"楷体\",serif",
        _ => "\"Songti SC\",STSong,SimSun,serif",
    }
}

pub fn chinese_font_label(code: &str) -> &'static str {
    match code {
        "system" => "系统中文",
        "song" => "宋体",
        "fangsong" => "仿宋",
        "kai" => "楷体",
        _ => "宋体",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Island {
    Context,
    Usage,
    Cost,
    Commands,
    Skills,
    Mcp,
    Runtime,
}

impl Island {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "context" => Some(Self::Context),
            "usage" => Some(Self::Usage),
            "cost" => Some(Self::Cost),
            "commands" => Some(Self::Commands),
            "skills" => Some(Self::Skills),
            "mcp" => Some(Self::Mcp),
            "runtime" => Some(Self::Runtime),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Usage => "usage",
            Self::Cost => "cost",
            Self::Commands => "commands",
            Self::Skills => "skills",
            Self::Mcp => "mcp",
            Self::Runtime => "runtime",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostPage {
    Current,
    Query,
    Requests,
}

impl CostPage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::Query => "query",
            Self::Requests => "requests",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    Display,
    Desktop,
    Prices,
    Hud,
    Diagnostics,
    Updates,
}

impl SettingsPage {
    pub const ALL: [Self; 6] = [
        Self::Display,
        Self::Desktop,
        Self::Prices,
        Self::Hud,
        Self::Diagnostics,
        Self::Updates,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Display => "display",
            Self::Desktop => "desktop",
            Self::Prices => "prices",
            Self::Hud => "hud",
            Self::Diagnostics => "diagnostics",
            Self::Updates => "updates",
        }
    }

    pub const fn pane_id(self) -> &'static str {
        match self {
            Self::Display => "display-settings",
            Self::Desktop => "desktop-settings",
            Self::Prices => "price-settings",
            Self::Hud => "hud-settings",
            Self::Diagnostics => "diagnostics-settings",
            Self::Updates => "updates-settings",
        }
    }

    pub const fn tab_id(self) -> &'static str {
        match self {
            Self::Display => "display-tab",
            Self::Desktop => "desktop-tab",
            Self::Prices => "prices-tab",
            Self::Hud => "hud-tab",
            Self::Diagnostics => "diagnostics-tab",
            Self::Updates => "updates-tab",
        }
    }
}

#[derive(Default)]
pub struct LocalDomState {
    pub layout_frame: Option<i32>,
    pub last_layout: String,
    pub card_transition: bool,
    pub card_animation: Option<Animation>,
    pub cost_tab_animation: Option<Animation>,
    pub settings_tab_animation: Option<Animation>,
    pub activity_animations: HashMap<&'static str, Animation>,
    pub detail_animations: Vec<Animation>,
    pub layer_trigger: Option<HtmlElement>,
    pub snapshot_version: u64,
    pub cost_version: u64,
    pub cost_at: f64,
    pub timing_received_at: f64,
    pub timing_delta: f64,
    pub stops_revision: u64,
    pub stops_at: f64,
    pub stops_loading: bool,
}

#[derive(Clone, Copy)]
pub struct AppState {
    pub selected: RwSignal<String>,
    pub orca_session: RwSignal<String>,
    pub view_mode: RwSignal<ContextView>,
    pub theme: RwSignal<String>,
    pub ui_style: RwSignal<UiThemePreset>,
    pub latest: RwSignal<Option<HudSnapshot>>,
    pub connection_text: RwSignal<String>,
    pub connection_offline: RwSignal<bool>,
    pub follow_reason: RwSignal<String>,
    pub empty_message: RwSignal<String>,
    pub context_notice_override: RwSignal<Option<String>>,

    pub active_island: RwSignal<Option<Island>>,
    pub active_cost_page: RwSignal<CostPage>,
    pub settings_page: RwSignal<SettingsPage>,
    pub settings_open: RwSignal<bool>,
    pub settings_load_prices_nonce: RwSignal<u64>,
    pub settings_load_hud_nonce: RwSignal<u64>,
    pub settings_load_diag_nonce: RwSignal<u64>,
    pub settings_load_updates_nonce: RwSignal<u64>,
    pub sse_connected: RwSignal<bool>,

    pub reduce_motion: RwSignal<bool>,
    pub system_reduce_motion: RwSignal<bool>,
    pub desktop_platform: RwSignal<String>,
    pub accessibility_trusted: RwSignal<bool>,
    pub desktop_connected: RwSignal<bool>,
    pub foreground_status: RwSignal<String>,
    pub foreground_hidden: RwSignal<bool>,
    pub accessibility_busy: RwSignal<bool>,

    pub active_context_segment: RwSignal<Option<String>>,
    pub context_segment_anchor: RwSignal<Option<f64>>,

    pub timing_tick: RwSignal<u64>,
    pub stops_available: RwSignal<bool>,

    pub ledger_refresh_nonce: RwSignal<u64>,
    pub ledger_clear_nonce: RwSignal<u64>,

    pub price_dirty: RwSignal<bool>,

    pub cost_report: RwSignal<Option<CostReport>>,
    pub cost_period: RwSignal<String>,
    pub cost_tool: RwSignal<String>,
    pub cost_breakdown: RwSignal<String>,
    pub cost_session_page: RwSignal<u64>,
    pub cost_error: RwSignal<Option<String>>,
    pub cost_busy: RwSignal<bool>,
    pub cost_start: RwSignal<String>,
    pub cost_end: RwSignal<String>,
    pub cost_date_error: RwSignal<String>,

    pub local: StoredValue<RefCell<LocalDomState>, LocalStorage>,
}

impl AppState {
    pub fn new() -> Self {
        let is_desktop = has_bridge();

        let initial_view = web_sys::window()
            .and_then(|w| w.location().search().ok())
            .and_then(|s| web_sys::UrlSearchParams::new_with_str(&s).ok())
            .and_then(|p| p.get("view"))
            .filter(|v| v == "model")
            .map(|_| ContextView::Model)
            .unwrap_or(ContextView::Budget);

        let stored_theme = storage_get("theme").unwrap_or_else(|| "auto".to_owned());
        let initial_theme = match stored_theme.as_str() {
            "auto" | "light" | "dark" => stored_theme,
            _ => "auto".to_owned(),
        };

        let stored_ui = storage_get("ui-theme").unwrap_or_else(|| "native".to_owned());
        let initial_ui_style = find_ui_theme(&stored_ui);

        let initial_reduce_motion = if !is_desktop {
            storage_get("reduce-motion").as_deref() == Some("true") || prefers_reduced_motion()
        } else {
            false
        };

        let state = Self {
            selected: RwSignal::new(String::new()),
            orca_session: RwSignal::new(String::new()),
            view_mode: RwSignal::new(initial_view),
            theme: RwSignal::new(initial_theme.clone()),
            ui_style: RwSignal::new(initial_ui_style),
            latest: RwSignal::new(None),
            connection_text: RwSignal::new("连接中".to_owned()),
            connection_offline: RwSignal::new(false),
            follow_reason: RwSignal::new(String::new()),
            empty_message: RwSignal::new("等待当前活跃对话。".to_owned()),
            context_notice_override: RwSignal::new(None),

            active_island: RwSignal::new(if is_desktop {
                Some(Island::Context)
            } else {
                None
            }),
            active_cost_page: RwSignal::new(CostPage::Current),
            settings_page: RwSignal::new(SettingsPage::Display),
            settings_open: RwSignal::new(false),
            settings_load_prices_nonce: RwSignal::new(0),
            settings_load_hud_nonce: RwSignal::new(0),
            settings_load_diag_nonce: RwSignal::new(0),
            settings_load_updates_nonce: RwSignal::new(0),
            sse_connected: RwSignal::new(false),

            reduce_motion: RwSignal::new(initial_reduce_motion),
            system_reduce_motion: RwSignal::new(false),
            desktop_platform: RwSignal::new("darwin".to_owned()),
            accessibility_trusted: RwSignal::new(false),
            desktop_connected: RwSignal::new(false),
            foreground_status: RwSignal::new(String::new()),
            foreground_hidden: RwSignal::new(true),
            accessibility_busy: RwSignal::new(true),

            active_context_segment: RwSignal::new(None),
            context_segment_anchor: RwSignal::new(None),

            timing_tick: RwSignal::new(0),
            stops_available: RwSignal::new(false),

            ledger_refresh_nonce: RwSignal::new(0),
            ledger_clear_nonce: RwSignal::new(0),

            price_dirty: RwSignal::new(false),

            cost_report: RwSignal::new(None),
            cost_period: RwSignal::new("all".to_owned()),
            cost_tool: RwSignal::new(String::new()),
            cost_breakdown: RwSignal::new("models".to_owned()),
            cost_session_page: RwSignal::new(1),
            cost_error: RwSignal::new(None),
            cost_busy: RwSignal::new(false),
            cost_start: RwSignal::new(String::new()),
            cost_end: RwSignal::new(String::new()),
            cost_date_error: RwSignal::new(String::new()),

            local: StoredValue::new_local(RefCell::new(LocalDomState::default())),
        };

        set_root_dataset("theme", &initial_theme);
        state.apply_ui_style_to_root(initial_ui_style);
        if !is_desktop {
            set_root_dataset(
                "reduceMotion",
                if initial_reduce_motion {
                    "true"
                } else {
                    "false"
                },
            );
        } else {
            set_root_dataset("desktop", "true");
            set_root_dataset("island", "context");
        }

        state
    }

    pub fn apply_ui_style_to_root(&self, style: UiThemePreset) {
        set_root_dataset("uiTheme", style.id);
        set_root_dataset("chinese", style.chinese);
        set_root_dataset("typeBold", if style.bold { "true" } else { "false" });
        set_root_dataset("typeItalic", if style.italic { "true" } else { "false" });
        set_root_dataset("uiMotion", style.motion);
    }

    pub fn notify_desktop(&self, action: &str, extras: &[(&str, &str)]) {
        if !has_bridge() {
            return;
        }
        let view_str = self.view_mode.get_untracked().as_str();
        let theme_str = self.theme.get_untracked();
        let mut pairs: Vec<(&str, &str)> = Vec::with_capacity(3 + extras.len());
        pairs.push(("action", action));
        pairs.push(("view", view_str));
        pairs.push(("theme", &theme_str));
        pairs.extend_from_slice(extras);
        post_bridge_pairs(&pairs);
    }

    pub fn cancel_all_animations(&self) {
        self.local.with_value(|cell| {
            let mut local = cell.borrow_mut();
            cancel_animation(&mut local.card_animation);
            cancel_animation(&mut local.cost_tab_animation);
            cancel_animation(&mut local.settings_tab_animation);
            for (_, anim) in local.activity_animations.drain() {
                anim.cancel();
            }
            for anim in local.detail_animations.drain(..) {
                anim.cancel();
            }
        });
    }

    pub fn animate_detail_target(&self, target: &web_sys::Element, forward: bool) {
        let motion = self.ui_style.get_untracked().motion;
        if reduced_motion_active(motion) {
            return;
        }
        let from_x = if forward {
            "translateX(4px)"
        } else {
            "translateX(-4px)"
        };
        let duration = timing_std_ms(180.0);
        if let Some(anim) = animate_slide(
            target,
            0.0,
            from_x,
            "none",
            duration,
            "cubic-bezier(.22,.8,.3,1)",
        ) {
            self.local.with_value(|cell| {
                let mut local = cell.borrow_mut();
                if local.detail_animations.len() > 24 {
                    local.detail_animations.drain(..12);
                }
                local.detail_animations.push(anim);
            });
        }
    }

    pub fn clear_last_layout(&self) {
        self.local.with_value(|cell| {
            cell.borrow_mut().last_layout.clear();
        });
    }

    pub fn fit_desktop_detail(&self) {
        if !has_bridge() {
            return;
        }
        let should_schedule = self.local.with_value(|cell| {
            let local = cell.borrow();
            local.layout_frame.is_none() && !local.card_transition
        });
        if !should_schedule {
            return;
        }
        let Some(window) = web_sys::window() else {
            return;
        };
        let state = *self;
        let cb = Closure::once(move || {
            state.local.with_value(|cell| {
                cell.borrow_mut().layout_frame = None;
            });
            let in_transition = state.local.with_value(|cell| cell.borrow().card_transition);
            if in_transition || state.settings_open.get_untracked() {
                return;
            }
            let Some(island) = get_root_dataset("island").filter(|s| !s.is_empty()) else {
                return;
            };
            let Some(win) = web_sys::window() else {
                return;
            };
            let Some(doc) = win.document() else {
                return;
            };
            let dialog_open = doc
                .get_element_by_id("settings-dialog")
                .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
                .is_some_and(|d| d.open());
            if dialog_open {
                return;
            }
            let height = if island == "usage" {
                "520".to_owned()
            } else {
                let Ok(Some(main_el)) = doc.query_selector("main") else {
                    return;
                };
                format!(
                    "{}",
                    main_el.get_bounding_client_rect().height().ceil() as i64
                )
            };
            let width = win
                .inner_width()
                .ok()
                .and_then(|v| v.as_f64())
                .map(|w| format!("{}", w as i64))
                .unwrap_or_else(|| "0".to_owned());
            let layout = format!("{island}:{width}:{height}");
            let changed = state.local.with_value(|cell| {
                let mut local = cell.borrow_mut();
                if local.last_layout == layout {
                    false
                } else {
                    local.last_layout = layout;
                    true
                }
            });
            if changed {
                post_bridge_pairs(&[
                    ("action", "layout"),
                    ("island", &island),
                    ("height", &height),
                    ("width", &width),
                ]);
            }
        });
        if let Ok(id) = window.request_animation_frame(cb.as_ref().unchecked_ref()) {
            self.local.with_value(|cell| {
                cell.borrow_mut().layout_frame = Some(id);
            });
        }
        cb.forget();
    }

    pub fn hide_context_segment(&self) {
        self.active_context_segment.set(None);
        self.context_segment_anchor.set(None);
    }

    pub fn select_session(&self, key: String, host: String) {
        if key == self.selected.get_untracked() && host == self.orca_session.get_untracked() {
            return;
        }
        self.selected.set(key);
        self.orca_session.set(host);
        self.latest.set(None);
        self.context_notice_override.set(None);
        self.stops_available.set(false);
        self.hide_context_segment();
        self.cancel_all_animations();
        self.local.with_value(|cell| {
            let mut local = cell.borrow_mut();
            local.snapshot_version += 1;
            local.timing_received_at = now_perf_ms();
            local.timing_delta = 0.0;
            local.stops_revision += 1;
            local.stops_at = 0.0;
            local.stops_loading = false;
        });
        self.timing_tick.update(|v| *v += 1);
        self.ledger_clear_nonce.update(|v| *v += 1);
        if self.active_cost_page.get_untracked() == CostPage::Requests {
            self.show_cost_page(CostPage::Current, false);
        }
        self.empty_message.set("正在读取所选会话…".to_owned());
        let state = *self;
        spawn_local(async move {
            state.refresh_snapshot().await;
        });
    }

    pub async fn refresh_snapshot(&self) {
        let key = self.selected.get_untracked();
        let mode = self.view_mode.get_untracked();
        let host = self.orca_session.get_untracked();
        let req_ver = self.local.with_value(|cell| {
            let mut local = cell.borrow_mut();
            local.snapshot_version += 1;
            local.snapshot_version
        });

        if key.is_empty() {
            self.hide_context_segment();
            self.empty_message.set("等待当前活跃对话。".to_owned());
            return;
        }

        let mut query_pairs = vec![("session", key.as_str()), ("view", mode.as_str())];
        if !host.is_empty() {
            query_pairs.push(("orcaSession", host.as_str()));
        }
        let url = format!("/api/snapshot?{}", encode_query(&query_pairs));
        match fetch_json::<HudSnapshot>(&url).await {
            Ok(data) => {
                let current_ver = self.local.with_value(|c| c.borrow().snapshot_version);
                if req_ver != current_ver
                    || key != self.selected.get_untracked()
                    || mode != self.view_mode.get_untracked()
                    || format!("{}:{}", data.session.client, data.session.id) != key
                {
                    return;
                }
                let has_hooks = data
                    .insights
                    .as_ref()
                    .and_then(|i| i.hooks.as_ref())
                    .is_some();
                let has_requests = data.has_request_details == Some(true);

                self.latest.set(Some(data));
                self.context_notice_override.set(None);
                self.local.with_value(|cell| {
                    let mut local = cell.borrow_mut();
                    local.timing_received_at = now_perf_ms();
                    local.timing_delta = 0.0;
                });
                self.timing_tick.update(|v| *v += 1);
                self.connection_text.set("已连接 · 本机".to_owned());
                self.connection_offline.set(false);

                if !has_requests && self.active_cost_page.get_untracked() == CostPage::Requests {
                    self.show_cost_page(CostPage::Current, false);
                }

                self.ledger_refresh_nonce.update(|v| *v += 1);
                if has_hooks {
                    self.probe_hook_stops(&key);
                }
                self.fit_desktop_detail();
            }
            Err(_) => {
                let current_ver = self.local.with_value(|c| c.borrow().snapshot_version);
                if req_ver != current_ver {
                    return;
                }
                let existing = self.latest.get_untracked();
                self.connection_text.set(
                    if existing.is_some() {
                        "连接中断 · 保留上次结果"
                    } else {
                        "会话暂不可读"
                    }
                    .to_owned(),
                );
                self.connection_offline.set(true);
                if let Some(snap) = existing {
                    if snap.context.view != mode {
                        self.context_notice_override
                            .set(Some("口径切换尚未完成，当前保留上次结果。".to_owned()));
                    }
                } else {
                    self.empty_message
                        .set("当前对话暂不可读，正在重新连接。".to_owned());
                }
            }
        }
    }

    fn probe_hook_stops(&self, session_key: &str) {
        let runtime_visible = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.query_selector(".runtime-panel").ok().flatten())
            .is_some_and(|el| is_element_visible(&el));
        if !runtime_visible {
            return;
        }
        let now = js_sys::Date::now();
        let revision = self.local.with_value(|cell| {
            let mut local = cell.borrow_mut();
            if local.stops_loading || now - local.stops_at < 5_000.0 {
                return None;
            }
            local.stops_revision += 1;
            local.stops_loading = true;
            Some(local.stops_revision)
        });
        let Some(rev) = revision else {
            return;
        };
        let key = session_key.to_owned();
        let state = *self;
        spawn_local(async move {
            let url = format!(
                "/api/details?{}",
                encode_query(&[
                    ("session", &key),
                    ("section", "hookStops"),
                    ("scope", "main"),
                    ("pageSize", "1"),
                ])
            );
            if let Ok(resp) = fetch_json::<SessionDetailsResponse>(&url).await {
                let valid = state.local.with_value(|c| c.borrow().stops_revision == rev)
                    && key == state.selected.get_untracked();
                if valid {
                    state.stops_available.set(resp.total > 0);
                    state.fit_desktop_detail();
                }
            }
            state.local.with_value(|cell| {
                let mut local = cell.borrow_mut();
                if local.stops_revision == rev {
                    local.stops_loading = false;
                    local.stops_at = js_sys::Date::now();
                }
            });
        });
    }

    pub async fn refresh_active(&self) {
        if has_bridge() {
            self.notify_desktop("refresh", &[]);
            return;
        }
        match fetch_json::<ActiveResult>("/api/active").await {
            Ok(data) => {
                self.follow_reason.set(data.reason);
                self.select_session(
                    data.selected.unwrap_or_default(),
                    data.orca_session.unwrap_or_default(),
                );
            }
            Err(_) => {
                self.follow_reason.set("自动定位连接中断".to_owned());
            }
        }
    }

    pub fn show_cost_page(&self, page: CostPage, focus: bool) {
        let changed = self.active_cost_page.get_untracked() != page;
        self.active_cost_page.set(page);

        if focus && let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            let tab_id = match page {
                CostPage::Current => "cost-current-tab",
                CostPage::Query => "cost-query-tab",
                CostPage::Requests => "cost-requests-tab",
            };
            if let Some(el) = doc
                .get_element_by_id(tab_id)
                .and_then(|e| e.dyn_into::<HtmlElement>().ok())
            {
                let _ = el.focus();
            }
        }

        self.local.with_value(|cell| {
            cancel_animation(&mut cell.borrow_mut().cost_tab_animation);
        });
        let motion = self.ui_style.get_untracked().motion;
        if changed
            && !reduced_motion_active(motion)
            && let Some(doc) = web_sys::window().and_then(|w| w.document())
        {
            let pane_id = format!("cost-{}-page", page.as_str());
            if let Some(pane) = doc.get_element_by_id(&pane_id) {
                let from = if page == CostPage::Query {
                    "translateX(4px)"
                } else {
                    "translateX(-4px)"
                };
                let anim = animate_slide(
                    &pane,
                    0.0,
                    from,
                    "none",
                    timing_std_ms(200.0),
                    "cubic-bezier(.22,.8,.3,1)",
                );
                self.local.with_value(|cell| {
                    cell.borrow_mut().cost_tab_animation = anim;
                });
            }
        }

        if page == CostPage::Query {
            let state = *self;
            spawn_local(async move {
                state.refresh_costs(false).await;
            });
        } else if page == CostPage::Requests {
            self.ledger_refresh_nonce.update(|v| *v += 1);
        }
        self.fit_desktop_detail();
    }

    pub fn change_cost_filter(&self) {
        self.cost_report.set(None);
        self.cost_session_page.set(1);
        self.cost_error.set(None);
        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            for id in ["session-cost-list", "model-cost-details"] {
                if let Some(el) = doc.get_element_by_id(id) {
                    el.set_scroll_top(0);
                }
            }
        }
        let state = *self;
        spawn_local(async move {
            state.refresh_costs(true).await;
        });
    }

    pub async fn refresh_costs(&self, force: bool) {
        let now = js_sys::Date::now();
        let is_loading = self.cost_report.get_untracked().is_some_and(|r| r.loading);
        let min_interval = if is_loading { 1_500.0 } else { 10_000.0 };
        let last_at = self.local.with_value(|c| c.borrow().cost_at);
        if !force && now - last_at < min_interval {
            return;
        }
        let req_ver = self.local.with_value(|cell| {
            let mut local = cell.borrow_mut();
            local.cost_at = now;
            local.cost_version += 1;
            local.cost_version
        });

        let period = self.cost_period.get_untracked();
        let api_period = if period == "all" {
            "today"
        } else {
            period.as_str()
        };
        let tz = local_timezone();
        let tool = self.cost_tool.get_untracked();
        let page = self.cost_session_page.get_untracked().to_string();
        let session_scope = if period == "all" {
            "cumulative"
        } else {
            "period"
        };
        let start = self.cost_start.get_untracked();
        let end = self.cost_end.get_untracked();

        let mut pairs = vec![
            ("period", api_period),
            ("timeZone", tz.as_str()),
            ("tool", tool.as_str()),
            ("page", page.as_str()),
            ("sessionScope", session_scope),
        ];
        if period == "custom" {
            pairs.push(("start", start.as_str()));
            pairs.push(("end", end.as_str()));
        }

        self.cost_busy.set(true);
        let url = format!("/api/costs?{}", encode_query(&pairs));
        match fetch_json::<CostReport>(&url).await {
            Ok(data) => {
                if self.local.with_value(|c| c.borrow().cost_version) != req_ver {
                    return;
                }
                if !tool.is_empty() && !data.tools.iter().any(|t| t.id == tool) {
                    self.cost_tool.set(String::new());
                }
                self.cost_session_page.set(data.page);
                self.cost_error.set(None);
                self.cost_report.set(Some(data));
                self.cost_busy.set(false);
                self.fit_desktop_detail();
            }
            Err(_) => {
                if self.local.with_value(|c| c.borrow().cost_version) != req_ver {
                    return;
                }
                self.cost_error.set(Some("费用暂不可读".to_owned()));
                self.cost_busy.set(false);
            }
        }
    }

    pub fn select_cost_period(&self, period: String) {
        self.cost_period.set(period.clone());
        self.cost_date_error.set(String::new());
        if period == "custom" {
            let today = today_iso();
            let report = self.cost_report.get_untracked();
            if self.cost_start.get_untracked().is_empty() {
                let start = report
                    .as_ref()
                    .map(|r| r.range.start.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| today.clone());
                self.cost_start.set(start);
            }
            if self.cost_end.get_untracked().is_empty() {
                let end = report
                    .as_ref()
                    .map(|r| r.range.end.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(today);
                self.cost_end.set(end);
            }
        }
        self.change_cost_filter();
        self.fit_desktop_detail();
    }

    pub fn switch_island(&self, section: Island) {
        let changed = self.active_island.get_untracked() != Some(section);
        self.hide_context_segment();
        self.active_island.set(Some(section));
        set_root_dataset("island", section.as_str());

        self.local.with_value(|cell| {
            cancel_animation(&mut cell.borrow_mut().card_animation);
        });
        let motion = self.ui_style.get_untracked().motion;
        if changed
            && !reduced_motion_active(motion)
            && let Some(doc) = web_sys::window().and_then(|w| w.document())
        {
            let selector = format!(".{}-panel", section.as_str());
            if let Ok(Some(card)) = doc.query_selector(&selector) {
                let duration = match motion {
                    "magnetic" => 320.0,
                    "sequence" => 330.0,
                    "native" => 220.0,
                    _ => 260.0,
                };
                let anim = animate_slide(
                    &card,
                    0.0,
                    "translateY(4px)",
                    "translateY(0)",
                    duration,
                    "cubic-bezier(.22,.8,.3,1)",
                );
                self.local.with_value(|cell| {
                    cell.borrow_mut().card_animation = anim;
                });
            }
        }

        if section == Island::Cost && changed {
            self.show_cost_page(CostPage::Current, false);
        }
        self.ledger_refresh_nonce.update(|v| *v += 1);
        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            for id in ["context-details", "usage-details"] {
                if let Some(details) = doc
                    .get_element_by_id(id)
                    .and_then(|e| e.dyn_into::<HtmlDetailsElement>().ok())
                {
                    details.set_open(true);
                }
            }
        }
        self.clear_last_layout();
        if let Some(win) = web_sys::window() {
            win.scroll_to_with_x_and_y(0.0, 0.0);
        }
        self.fit_desktop_detail();
    }

    pub fn set_settings_tab(&self, page: SettingsPage) {
        let changed = self.settings_page.get_untracked() != page;
        self.settings_page.set(page);

        if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            if changed
                && let Ok(Some(scroller)) = doc.query_selector("#settings-dialog .settings-scroll")
            {
                scroller.set_scroll_top(0);
            }
            self.local.with_value(|cell| {
                cancel_animation(&mut cell.borrow_mut().settings_tab_animation);
            });
            let motion = self.ui_style.get_untracked().motion;
            let dialog_open = doc
                .get_element_by_id("settings-dialog")
                .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
                .is_some_and(|d| d.open());
            if changed
                && dialog_open
                && !reduced_motion_active(motion)
                && let Some(pane) = doc.get_element_by_id(page.pane_id())
            {
                let anim = animate_slide(
                    &pane,
                    0.4,
                    "translateX(4px)",
                    "none",
                    timing_std_ms(200.0),
                    "cubic-bezier(.22,.8,.3,1)",
                );
                self.local.with_value(|cell| {
                    cell.borrow_mut().settings_tab_animation = anim;
                });
            }
        }

        if page == SettingsPage::Prices && !self.price_dirty.get_untracked() {
            self.settings_load_prices_nonce.update(|v| *v += 1);
        }
        if page == SettingsPage::Hud {
            self.settings_load_hud_nonce.update(|v| *v += 1);
        }
        if page == SettingsPage::Diagnostics {
            self.settings_load_diag_nonce.update(|v| *v += 1);
        }
        if page == SettingsPage::Updates {
            self.settings_load_updates_nonce.update(|v| *v += 1);
        }
    }

    pub fn open_settings(&self, prices: bool, trigger_id: Option<&str>) {
        self.hide_context_segment();
        self.notify_desktop("settings-open", &[]);
        self.set_settings_tab(if prices {
            SettingsPage::Prices
        } else {
            SettingsPage::Display
        });
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let trigger = trigger_id
            .or(Some("settings-trigger"))
            .and_then(|id| doc.get_element_by_id(id))
            .and_then(|e| e.dyn_into::<HtmlElement>().ok());
        self.close_layer();
        self.local.with_value(|cell| {
            cell.borrow_mut().layer_trigger = trigger;
        });
        if let Some(dialog) = doc
            .get_element_by_id("settings-dialog")
            .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
        {
            let _ = dialog.show_modal();
            self.settings_open.set(true);
        }
    }

    pub fn close_layer(&self) -> bool {
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
            return false;
        };
        let Ok(Some(dialog_el)) = doc.query_selector("dialog[open]") else {
            return false;
        };
        let Ok(dialog) = dialog_el.dyn_into::<HtmlDialogElement>() else {
            return false;
        };
        dialog.close();
        self.settings_open.set(false);
        self.local.with_value(|cell| {
            if let Some(trigger) = cell.borrow().layer_trigger.as_ref()
                && is_element_visible(trigger)
            {
                focus_no_scroll(trigger);
            }
        });
        true
    }

    pub fn close_price_editor(&self) -> bool {
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
            return false;
        };
        let dialog_open = doc
            .get_element_by_id("settings-dialog")
            .and_then(|e| e.dyn_into::<HtmlDialogElement>().ok())
            .is_some_and(|d| d.open());
        if !dialog_open || self.settings_page.get_untracked() != SettingsPage::Prices {
            return false;
        }
        let Ok(Some(card_el)) = doc.query_selector("#price-rows details[open]:not([hidden])")
        else {
            return false;
        };
        let Ok(card) = card_el.dyn_into::<HtmlDetailsElement>() else {
            return false;
        };
        card.set_open(false);
        set_price_editor_controls(false, None);
        if let Ok(Some(summary)) = card.query_selector("summary")
            && let Ok(summary_el) = summary.dyn_into::<HtmlElement>()
        {
            focus_no_scroll(&summary_el);
        }
        true
    }

    pub fn handle_escape_stack(&self) -> bool {
        if self.active_context_segment.get_untracked().is_some() {
            self.hide_context_segment();
            return true;
        }
        self.close_price_editor() || self.close_layer()
    }

    pub fn set_ui_theme_local(&self, theme_id: &str) {
        let preset = find_ui_theme(theme_id);
        self.ui_style.set(preset);
        storage_set("ui-theme", preset.id);
        self.apply_ui_style_to_root(preset);
        if preset.motion == "instant" {
            self.cancel_all_animations();
        }
    }
}

pub fn set_price_editor_controls(inert: bool, active: Option<&HtmlDetailsElement>) {
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let Some(dialog) = doc.get_element_by_id("settings-dialog") else {
        return;
    };
    if let Ok(nodes) = dialog.query_selector_all(
        ".dialog-heading,.settings-tabs,.price-toolbar,.settings-model-heading,.form-actions",
    ) {
        for i in 0..nodes.length() {
            if let Some(node) = nodes.item(i)
                && let Ok(el) = node.dyn_into::<web_sys::Element>()
            {
                crate::bridge::set_inert(&el, inert);
            }
        }
    }
    if let Some(rows) = doc.get_element_by_id("price-rows")
        && let Ok(cards) = rows.query_selector_all("details")
    {
        for i in 0..cards.length() {
            if let Some(node) = cards.item(i)
                && let Ok(card) = node.dyn_into::<HtmlDetailsElement>()
            {
                let is_active = active.is_some_and(|a| a == &card);
                crate::bridge::set_inert(&card, inert && !is_active);
                if let Ok(Some(summary)) = card.query_selector("summary") {
                    crate::bridge::set_inert(&summary, inert);
                }
            }
        }
    }
}
