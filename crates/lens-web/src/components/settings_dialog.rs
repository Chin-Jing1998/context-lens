use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};

use gloo_timers::callback::Timeout;
use lens_types::{
    Accuracy, ContextView, CostReport, LensConfig, PricingResponse, Rate, UpdateInfo, UpdateState,
    price_model_ids,
};
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;
use web_sys::{
    Event, HtmlAnchorElement, HtmlDetailsElement, HtmlElement, HtmlInputElement, KeyboardEvent,
    MouseEvent, PointerEvent, SubmitEvent,
};

use crate::api::{encode_query, fetch_json, put_json};
use crate::bridge::{
    attach_auto_scrollbar, focus_no_scroll, has_bridge, is_element_visible, post_bridge_pairs,
    set_root_dataset, storage_set,
};
use crate::components::Icon;
use crate::components::diagnostics_pane::DiagnosticsPane;
use crate::components::hud_config_pane::HudConfigPane;
use crate::format::{count_u64, local_timezone};
use crate::state::{
    AppState, CostPage, SettingsPage, UI_THEMES, chinese_font_family, chinese_font_label,
    set_price_editor_controls,
};

const RATE_FIELDS: [(&str, &str); 7] = [
    ("input", "未缓存输入"),
    ("output", "输出"),
    ("cacheRead", "缓存读取"),
    ("cacheWrite", "缓存写入"),
    ("cacheWrite5m", "写入 5 分钟"),
    ("cacheWrite1h", "写入 1 小时"),
    ("cacheWrite12h", "写入 12 小时"),
];

fn rate_to_strings(rate: &Rate) -> [String; 7] {
    [
        rate.input.map(|v| v.to_string()).unwrap_or_default(),
        rate.output.map(|v| v.to_string()).unwrap_or_default(),
        rate.cache_read.map(|v| v.to_string()).unwrap_or_default(),
        rate.cache_write.map(|v| v.to_string()).unwrap_or_default(),
        rate.cache_write_5m
            .map(|v| v.to_string())
            .unwrap_or_default(),
        rate.cache_write_1h
            .map(|v| v.to_string())
            .unwrap_or_default(),
        rate.cache_write_12h
            .map(|v| v.to_string())
            .unwrap_or_default(),
    ]
}

fn rate_signature(model: &str, rate: &Rate) -> String {
    serde_json::to_string(&(
        model,
        rate.input,
        rate.output,
        rate.cache_read,
        rate.cache_write,
        rate.cache_write_5m,
        rate.cache_write_1h,
        rate.cache_write_12h,
    ))
    .unwrap_or_default()
}

fn lookup_auto_rates(official: &BTreeMap<String, Rate>, model: &str) -> Option<Rate> {
    for candidate in price_model_ids(model) {
        if let Some(rate) = official.get(&candidate) {
            return Some(rate.clone());
        }
    }
    None
}

#[derive(Clone, Copy)]
struct PriceRowState {
    id: u64,
    model: RwSignal<String>,
    rates: [RwSignal<String>; 7],
    hidden: RwSignal<bool>,
    open: RwSignal<bool>,
    automatic_sig: RwSignal<Option<String>>,
    model_error: RwSignal<String>,
    rate_errors: [RwSignal<String>; 7],
}

impl PriceRowState {
    fn new(
        id: u64,
        model: String,
        rate: &Rate,
        expanded: bool,
        automatic: bool,
        hidden: bool,
    ) -> Self {
        let strs = rate_to_strings(rate);
        let auto_sig = automatic.then(|| rate_signature(&model, rate));
        Self {
            id,
            model: RwSignal::new(model),
            rates: strs.map(RwSignal::new),
            hidden: RwSignal::new(hidden),
            open: RwSignal::new(expanded),
            automatic_sig: RwSignal::new(auto_sig),
            model_error: RwSignal::new(String::new()),
            rate_errors: [(); 7].map(|()| RwSignal::new(String::new())),
        }
    }
}

#[derive(Default)]
struct PriceMeta {
    next_id: u64,
    edit_version: u64,
    load_version: u64,
    official_rates: BTreeMap<String, Rate>,
    outside_pointer_down: bool,
}

fn is_valid_currency(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase())
}

fn is_valid_model_id(s: &str) -> bool {
    if s.is_empty() || s.chars().count() > 160 {
        return false;
    }
    if matches!(s, "__proto__" | "constructor" | "prototype") {
        return false;
    }
    !s.bytes().any(|b| b < 0x20 || b == 0x7f)
}

#[component]
pub fn SettingsDialog() -> impl IntoView {
    let app = expect_context::<AppState>();

    let dialog_ref = NodeRef::<html::Dialog>::new();
    let scroll_ref = NodeRef::<html::Div>::new();
    let price_list_ref = NodeRef::<html::Div>::new();
    let currency_ref = NodeRef::<html::Input>::new();

    Effect::new(move |_| {
        if let Some(el) = scroll_ref.get() {
            attach_auto_scrollbar(&el);
        }
        if let Some(el) = price_list_ref.get() {
            attach_auto_scrollbar(&el);
        }
    });

    // Price editor signals
    let price_rows = RwSignal::new(Vec::<PriceRowState>::new());
    let currency = RwSignal::new("USD".to_owned());
    let currency_error = RwSignal::new(String::new());
    let price_ready = RwSignal::new(false);
    let price_saving = RwSignal::new(false);
    let save_status = RwSignal::new("读取价格配置…".to_owned());
    let save_status_error = RwSignal::new(false);
    let price_empty_text = RwSignal::new("暂无使用记录".to_owned());

    // Update tab signals
    let app_version = RwSignal::new("—".to_owned());
    let update_latest = RwSignal::new(String::new());
    let update_status = RwSignal::new(String::new());
    let update_state = RwSignal::new(String::new());
    let update_release = RwSignal::new(String::new());
    let update_checking = RwSignal::new(false);

    let meta = StoredValue::new_local(RefCell::new(PriceMeta::default()));

    let mark_dirty = move || {
        app.price_dirty.set(true);
        meta.with_value(|c| c.borrow_mut().edit_version += 1);
        save_status.set("未保存的更改".to_owned());
        save_status_error.set(false);
    };

    let any_price_editor_open = move || {
        price_rows.with_untracked(|rows| {
            rows.iter()
                .any(|r| r.open.get_untracked() && !r.hidden.get_untracked())
        })
    };

    let load_prices = StoredValue::new_local(RefCell::new(None::<Box<dyn Fn()>>));
    let do_load_prices = move || {
        if any_price_editor_open() {
            return;
        }
        let (req_ver, edit_ver) = meta.with_value(|c| {
            let mut m = c.borrow_mut();
            m.load_version += 1;
            (m.load_version, m.edit_version)
        });
        spawn_local(async move {
            let tz = local_timezone();
            let cost_url = format!(
                "/api/costs?{}",
                encode_query(&[("period", "today"), ("timeZone", &tz)])
            );
            let config_res = fetch_json::<LensConfig>("/api/config").await;
            let official_res = fetch_json::<PricingResponse>("/api/pricing").await;
            let usage_opt = fetch_json::<CostReport>(&cost_url).await.ok();

            let (Ok(config), Ok(official)) = (config_res, official_res) else {
                save_status.set("价格配置无法读取，请修复配置后重新加载。".to_owned());
                save_status_error.set(true);
                return;
            };

            let still_valid = meta.with_value(|c| {
                let m = c.borrow();
                m.load_version == req_ver && m.edit_version == edit_ver
            });
            if !still_valid || app.price_dirty.get_untracked() || any_price_editor_open() {
                return;
            }

            meta.with_value(|c| {
                c.borrow_mut().official_rates = official.prices.clone();
            });
            currency.set(config.currency.clone());
            currency_error.set(String::new());

            let mut used = HashSet::<String>::new();
            if let Some(usage) = usage_opt.as_ref() {
                for item in &usage.models {
                    if item.cumulative.requests > 0 {
                        used.insert(item.model.clone());
                    }
                }
            }
            app.latest.with_untracked(|snap| {
                if let Some(s) = snap.as_ref()
                    && s.totals.all.requests.unwrap_or(0) > 0
                {
                    if !s.session.model.is_empty() {
                        used.insert(s.session.model.clone());
                    }
                    if let Some(pricing) = s.cost.pricing.as_ref() {
                        for p in pricing {
                            if !p.model.is_empty() {
                                used.insert(p.model.clone());
                            }
                        }
                    }
                }
            });

            set_price_editor_controls(false, None);

            let mut next_rows = Vec::new();
            for (model, rates) in &config.prices {
                let id = meta.with_value(|c| {
                    let mut m = c.borrow_mut();
                    m.next_id += 1;
                    m.next_id
                });
                let is_hidden = model != "*" && !used.contains(model);
                next_rows.push(PriceRowState::new(
                    id,
                    model.clone(),
                    rates,
                    false,
                    false,
                    is_hidden,
                ));
            }
            if config.currency == "USD" && !config.prices.contains_key("*") {
                let mut used_sorted: Vec<String> = used.into_iter().collect();
                used_sorted.sort();
                for model in used_sorted {
                    if !model.is_empty() && !config.prices.contains_key(&model) {
                        let auto = lookup_auto_rates(&official.prices, &model);
                        let id = meta.with_value(|c| {
                            let mut m = c.borrow_mut();
                            m.next_id += 1;
                            m.next_id
                        });
                        let (rates, is_auto) = match auto {
                            Some(r) => (r, true),
                            None => (Rate::default(), false),
                        };
                        next_rows
                            .push(PriceRowState::new(id, model, &rates, false, is_auto, false));
                    }
                }
            }
            price_rows.set(next_rows);

            let empty_msg = match usage_opt.as_ref() {
                None => "使用记录暂不可读",
                Some(u) if u.loading => "读取使用记录…",
                Some(_) => "暂无使用记录",
            };
            price_empty_text.set(empty_msg.to_owned());

            if usage_opt.is_some_and(|u| u.loading)
                && app.settings_open.get_untracked()
                && app.settings_page.get_untracked() == SettingsPage::Prices
            {
                Timeout::new(2_000, move || {
                    if !app.price_dirty.get_untracked()
                        && app.settings_open.get_untracked()
                        && app.settings_page.get_untracked() == SettingsPage::Prices
                    {
                        load_prices.with_value(|cell| {
                            if let Some(f) = cell.borrow().as_ref() {
                                f();
                            }
                        });
                    }
                })
                .forget();
            }

            price_ready.set(true);
            save_status.set(String::new());
            save_status_error.set(false);
        });
    };
    load_prices.with_value(|cell| {
        *cell.borrow_mut() = Some(Box::new(do_load_prices));
    });

    let load_update_info = move |check: bool| {
        if update_checking.get_untracked() {
            return;
        }
        update_checking.set(true);
        update_state.set("loading".to_owned());
        update_status.set(if check { "正在检测…" } else { "" }.to_owned());
        spawn_local(async move {
            let url = if check {
                "/api/updates?check=1"
            } else {
                "/api/updates"
            };
            match fetch_json::<UpdateInfo>(url).await {
                Ok(info) => {
                    app_version.set(format!("v{}", info.current));
                    update_latest.set(
                        info.latest
                            .as_deref()
                            .map(|v| format!("v{v}"))
                            .unwrap_or_default(),
                    );
                    let (state_str, status_msg) = match info.state {
                        UpdateState::Idle => ("idle", ""),
                        UpdateState::Current => ("current", "已是最新版本"),
                        UpdateState::Available => ("available", "有新版本可用"),
                        UpdateState::Unpublished => ("unpublished", "尚无发布版本"),
                    };
                    update_state.set(state_str.to_owned());
                    update_status.set(status_msg.to_owned());
                    update_release.set(info.release.unwrap_or_default());
                }
                Err(msg) => {
                    update_state.set("failed".to_owned());
                    update_status.set(if msg.is_empty() {
                        "检测失败，请重试".to_owned()
                    } else {
                        msg
                    });
                }
            }
            update_checking.set(false);
            app.fit_desktop_detail();
        });
    };

    // React to settings tab load triggers.
    Effect::new(move |prev: Option<u64>| {
        let nonce = app.settings_load_prices_nonce.get();
        if prev.is_some() && !app.price_dirty.get_untracked() {
            do_load_prices();
        }
        nonce
    });

    Effect::new(move |prev: Option<u64>| {
        let nonce = app.settings_load_updates_nonce.get();
        if prev.is_some() && app_version.get_untracked() == "—" {
            load_update_info(false);
        }
        nonce
    });

    // Orbit preview percent & usage angle derived from latest snapshot.
    let preview_metrics = Memo::new(move |_| {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return ("—".to_owned(), "—".to_owned(), "0deg".to_owned());
            };
            let c = &s.context;
            let claude = s.session.client == "claude";
            let primary = if claude { c.window_percent } else { c.percent };
            let approx = if c.window_estimated == Some(true)
                || (!claude
                    && c.view == ContextView::Budget
                    && c.budget.accuracy == Accuracy::Estimated)
            {
                "≈"
            } else {
                ""
            };
            let short = match primary {
                None => count_u64(c.used_tokens),
                Some(p) => format!("{approx}{}%", p.round() as i64),
            };
            let title = match primary {
                None => count_u64(c.used_tokens),
                Some(p) => format!("{approx}{}", crate::format::pct(Some(p))),
            };
            let deg = format!("{}deg", primary.unwrap_or(0.0).clamp(0.0, 100.0) * 3.6);
            (short, title, deg)
        })
    });

    let on_settings_tabs_keydown = move |ev: KeyboardEvent| {
        let key = ev.key();
        if !matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
            return;
        }
        ev.prevent_default();
        let cur = app.settings_page.get_untracked();
        let idx = SettingsPage::ALL
            .iter()
            .position(|&p| p == cur)
            .unwrap_or(0);
        let len = SettingsPage::ALL.len();
        let next_idx = match key.as_str() {
            "Home" => 0,
            "End" => len - 1,
            "ArrowRight" => (idx + 1) % len,
            _ => (idx + len - 1) % len,
        };
        let next = SettingsPage::ALL[next_idx];
        app.set_settings_tab(next);
        if let Some(el) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.get_element_by_id(next.tab_id()))
            .and_then(|e| e.dyn_into::<HtmlElement>().ok())
        {
            let _ = el.focus();
        }
    };

    let on_theme_grid_keydown = move |ev: KeyboardEvent| {
        let key = ev.key();
        if !matches!(
            key.as_str(),
            "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End"
        ) {
            return;
        }
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let Some(active_el) = doc.active_element() else {
            return;
        };
        let Some(theme_id) = active_el.get_attribute("data-ui-theme") else {
            return;
        };
        let Some(idx) = UI_THEMES.iter().position(|t| t.id == theme_id) else {
            return;
        };
        ev.prevent_default();
        let next = match key.as_str() {
            "Home" => 0,
            "End" => 8,
            "ArrowLeft" => (idx + 8) % 9,
            "ArrowRight" => (idx + 1) % 9,
            "ArrowUp" => (idx + 6) % 9,
            _ => (idx + 3) % 9,
        };
        let next_id = UI_THEMES[next].id;
        let selector = format!("#ui-theme-grid [data-ui-theme=\"{next_id}\"]");
        if let Ok(Some(btn)) = doc.query_selector(&selector)
            && let Ok(html_btn) = btn.dyn_into::<HtmlElement>()
        {
            let _ = html_btn.focus();
        }
    };

    let add_empty_price_row = move |expanded: bool| {
        let id = meta.with_value(|c| {
            let mut m = c.borrow_mut();
            m.next_id += 1;
            m.next_id
        });
        let row = PriceRowState::new(id, String::new(), &Rate::default(), expanded, false, false);
        price_rows.update(|list| list.push(row));
        if expanded {
            let card_id = format!("price-card-{id}");
            spawn_local(async move {
                if let Some(doc) = web_sys::window().and_then(|w| w.document())
                    && let Some(card) = doc
                        .get_element_by_id(&card_id)
                        .and_then(|e| e.dyn_into::<HtmlDetailsElement>().ok())
                {
                    set_price_editor_controls(true, Some(&card));
                    if let Ok(Some(inp)) = card.query_selector("input")
                        && let Ok(html_inp) = inp.dyn_into::<HtmlElement>()
                    {
                        let _ = html_inp.focus();
                    }
                }
            });
        }
    };

    let on_prices_submit = move |ev: SubmitEvent| {
        ev.prevent_default();
        if !price_ready.get_untracked() || price_saving.get_untracked() {
            return;
        }
        let currency_val = currency.get_untracked().trim().to_ascii_uppercase();
        let mut first_invalid: Option<(Option<u64>, String)> = None;

        if is_valid_currency(&currency_val) {
            currency_error.set(String::new());
        } else {
            currency_error.set("请输入 3 位英文字母币种。".to_owned());
            first_invalid = Some((None, "currency".to_owned()));
        }

        let doc = web_sys::window().and_then(|w| w.document());
        let rows_snapshot = price_rows.get_untracked();
        let mut seen_models = HashSet::<String>::new();
        let mut prices_map = BTreeMap::<String, Rate>::new();

        for row in &rows_snapshot {
            let model_raw = row.model.get_untracked();
            let model = model_raw.trim().to_owned();
            row.model_error.set(String::new());

            let mut rate = Rate::default();
            let mut has_rates = false;

            for (idx, &(field_key, _)) in RATE_FIELDS.iter().enumerate() {
                let raw = row.rates[idx].get_untracked();
                let input_id = format!("price-field-{}-{field_key}", row.id);
                let bad_input = doc
                    .as_ref()
                    .and_then(|d| d.get_element_by_id(&input_id))
                    .and_then(|e| e.dyn_into::<HtmlInputElement>().ok())
                    .is_some_and(|inp| inp.validity().bad_input());

                let parsed = if raw.is_empty() {
                    None
                } else {
                    raw.parse::<f64>().ok()
                };
                let invalid_num = bad_input
                    || (!raw.is_empty()
                        && !parsed.is_some_and(|n| n.is_finite() && (0.0..=1e9).contains(&n)));

                if invalid_num {
                    row.rate_errors[idx].set("请输入 0 至 10 亿之间的有效单价。".to_owned());
                    has_rates = true;
                    if first_invalid.is_none() {
                        first_invalid = Some((Some(row.id), input_id));
                    }
                } else {
                    row.rate_errors[idx].set(String::new());
                    if let Some(n) = parsed {
                        has_rates = true;
                        match idx {
                            0 => rate.input = Some(n),
                            1 => rate.output = Some(n),
                            2 => rate.cache_read = Some(n),
                            3 => rate.cache_write = Some(n),
                            4 => rate.cache_write_5m = Some(n),
                            5 => rate.cache_write_1h = Some(n),
                            6 => rate.cache_write_12h = Some(n),
                            _ => {}
                        }
                    }
                }
            }

            if model.is_empty() && !has_rates {
                continue;
            }
            let model_input_id = format!("price-field-{}-model", row.id);
            if !is_valid_model_id(&model) {
                row.model_error
                    .set("请输入有效模型 ID，或使用 * 设置默认价格。".to_owned());
                if first_invalid.is_none() {
                    first_invalid = Some((Some(row.id), model_input_id));
                }
            } else if seen_models.contains(&model) {
                row.model_error.set("模型 ID 重复。".to_owned());
                if first_invalid.is_none() {
                    first_invalid = Some((Some(row.id), model_input_id));
                }
            } else {
                seen_models.insert(model.clone());
                let auto_matches = currency_val == "USD"
                    && row.automatic_sig.get_untracked().as_deref()
                        == Some(rate_signature(&model, &rate).as_str());
                if !auto_matches {
                    prices_map.insert(model, rate);
                }
            }
        }

        if let Some((row_id, input_id)) = first_invalid {
            if let Some(rid) = row_id {
                for r in &rows_snapshot {
                    r.open.set(r.id == rid);
                }
                if let Some(d) = doc.as_ref()
                    && let Some(card) = d
                        .get_element_by_id(&format!("price-card-{rid}"))
                        .and_then(|e| e.dyn_into::<HtmlDetailsElement>().ok())
                {
                    card.set_open(true);
                    set_price_editor_controls(true, Some(&card));
                }
            }
            if let Some(d) = doc.as_ref()
                && let Some(inp) = d
                    .get_element_by_id(&input_id)
                    .and_then(|e| e.dyn_into::<HtmlElement>().ok())
            {
                let _ = inp.focus();
            }
            save_status.set("请检查标出的字段".to_owned());
            save_status_error.set(true);
            return;
        }

        let saved_version = meta.with_value(|c| c.borrow().edit_version);
        price_saving.set(true);
        save_status.set("保存中…".to_owned());
        save_status_error.set(false);

        let payload = LensConfig {
            currency: currency_val,
            prices: prices_map,
        };
        let Ok(body) = serde_json::to_string(&payload) else {
            price_saving.set(false);
            return;
        };

        spawn_local(async move {
            match put_json::<LensConfig>("/api/config", &body).await {
                Ok(_) => {
                    let cur_edit = meta.with_value(|c| c.borrow().edit_version);
                    let still_dirty = cur_edit != saved_version;
                    app.price_dirty.set(still_dirty);
                    save_status.set(
                        if still_dirty {
                            "已保存；仍有新的未保存更改"
                        } else {
                            "已保存，费用已重新计算"
                        }
                        .to_owned(),
                    );
                    save_status_error.set(false);
                    app.refresh_snapshot().await;
                    app.cost_report.set(None);
                    if app.active_cost_page.get_untracked() == CostPage::Query {
                        app.refresh_costs(true).await;
                    }
                }
                Err(_) => {
                    save_status.set("保存失败，草稿已保留。请检查连接后重试。".to_owned());
                    save_status_error.set(true);
                }
            }
            price_saving.set(false);
        });
    };

    let is_outside_dialog = move |client_x: f64, client_y: f64| -> bool {
        let Some(dlg) = dialog_ref.get_untracked() else {
            return false;
        };
        let r = dlg.get_bounding_client_rect();
        client_x < r.left() || client_x > r.right() || client_y < r.top() || client_y > r.bottom()
    };

    let open_github_link = move |ev: MouseEvent| {
        if !has_bridge() {
            return;
        }
        ev.prevent_default();
        if let Some(a) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<HtmlAnchorElement>().ok())
        {
            let href = a.href();
            app.notify_desktop("open-github", &[("url", &href)]);
        }
    };

    let has_visible_price_cards =
        Memo::new(move |_| price_rows.with(|rows| rows.iter().any(|r| !r.hidden.get())));

    view! {
        <dialog
            node_ref=dialog_ref
            id="settings-dialog"
            class="settings-dialog glass"
            aria-labelledby="settings-title"
            data-page=move || app.settings_page.get().as_str()
            on:cancel=move |ev: Event| {
                ev.prevent_default();
                app.close_layer();
            }
            on:close=move |_| {
                let is_open = dialog_ref
                    .get_untracked()
                    .is_some_and(|d| d.open());
                if is_open {
                    return;
                }
                app.settings_open.set(false);
                price_rows.with_untracked(|rows| {
                    for r in rows {
                        r.open.set(false);
                    }
                });
                set_price_editor_controls(false, None);
                app.notify_desktop("settings-close", &[]);
                app.clear_last_layout();
                app.fit_desktop_detail();
            }
            on:pointerdown=move |ev: PointerEvent| {
                let target_is_dialog = dialog_ref
                    .get_untracked()
                    .zip(ev.target())
                    .is_some_and(|(d, t)| {
                        let d_node: &web_sys::EventTarget = d.as_ref();
                        d_node == &t
                    });
                let outside = target_is_dialog
                    && is_outside_dialog(f64::from(ev.client_x()), f64::from(ev.client_y()));
                meta.with_value(|c| c.borrow_mut().outside_pointer_down = outside);
            }
            on:click=move |ev: MouseEvent| {
                let target_is_dialog = dialog_ref
                    .get_untracked()
                    .zip(ev.target())
                    .is_some_and(|(d, t)| {
                        let d_node: &web_sys::EventTarget = d.as_ref();
                        d_node == &t
                    });
                let was_outside = meta.with_value(|c| {
                    let mut m = c.borrow_mut();
                    let prev = m.outside_pointer_down;
                    m.outside_pointer_down = false;
                    prev
                });
                if was_outside
                    && target_is_dialog
                    && is_outside_dialog(f64::from(ev.client_x()), f64::from(ev.client_y()))
                {
                    app.close_layer();
                }
            }
        >
            <div class="dialog-heading">
                <h2 id="settings-title">"设置"</h2>
                <button
                    class="icon-button"
                    data-close-dialog=""
                    type="button"
                    aria-label="关闭设置"
                    title="关闭设置"
                    on:click=move |_| {
                        app.close_layer();
                    }
                >
                    <Icon name="close" />
                </button>
            </div>
            <div
                class="settings-tabs segmented"
                role="tablist"
                aria-label="设置分类"
                on:keydown=on_settings_tabs_keydown
            >
                <button
                    id="display-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.settings_page.get() == SettingsPage::Display { "true" } else { "false" }
                    tabindex=move || if app.settings_page.get() == SettingsPage::Display { "0" } else { "-1" }
                    aria-controls="display-settings"
                    data-settings-page="display"
                    on:click=move |_| app.set_settings_tab(SettingsPage::Display)
                >
                    "主题"
                </button>
                <button
                    id="desktop-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.settings_page.get() == SettingsPage::Desktop { "true" } else { "false" }
                    tabindex=move || if app.settings_page.get() == SettingsPage::Desktop { "0" } else { "-1" }
                    aria-controls="desktop-settings"
                    data-settings-page="desktop"
                    on:click=move |_| app.set_settings_tab(SettingsPage::Desktop)
                >
                    "桌面"
                </button>
                <button
                    id="prices-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.settings_page.get() == SettingsPage::Prices { "true" } else { "false" }
                    tabindex=move || if app.settings_page.get() == SettingsPage::Prices { "0" } else { "-1" }
                    aria-controls="price-settings"
                    data-settings-page="prices"
                    on:click=move |_| app.set_settings_tab(SettingsPage::Prices)
                >
                    "价格"
                </button>
                <button
                    id="hud-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.settings_page.get() == SettingsPage::Hud { "true" } else { "false" }
                    tabindex=move || if app.settings_page.get() == SettingsPage::Hud { "0" } else { "-1" }
                    aria-controls="hud-settings"
                    data-settings-page="hud"
                    on:click=move |_| app.set_settings_tab(SettingsPage::Hud)
                >
                    "HUD"
                </button>
                <button
                    id="diagnostics-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.settings_page.get() == SettingsPage::Diagnostics { "true" } else { "false" }
                    tabindex=move || if app.settings_page.get() == SettingsPage::Diagnostics { "0" } else { "-1" }
                    aria-controls="diagnostics-settings"
                    data-settings-page="diagnostics"
                    on:click=move |_| app.set_settings_tab(SettingsPage::Diagnostics)
                >
                    "诊断"
                </button>
                <button
                    id="updates-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.settings_page.get() == SettingsPage::Updates { "true" } else { "false" }
                    tabindex=move || if app.settings_page.get() == SettingsPage::Updates { "0" } else { "-1" }
                    aria-controls="updates-settings"
                    data-settings-page="updates"
                    on:click=move |_| app.set_settings_tab(SettingsPage::Updates)
                >
                    "更新"
                </button>
            </div>
            <div node_ref=scroll_ref class="settings-scroll">
                <section
                    id="display-settings"
                    role="tabpanel"
                    aria-labelledby="display-tab"
                    hidden=move || app.settings_page.get() != SettingsPage::Display
                >
                    <div class="settings-preview">
                        <div class="settings-orbit-preview" aria-hidden="true">
                            <div
                                class="settings-ball-preview"
                                style:--preview-usage=move || preview_metrics.get().2
                            >
                                <strong
                                    id="settings-preview-percent"
                                    class="number"
                                    title=move || preview_metrics.get().1
                                >
                                    {move || preview_metrics.get().0}
                                </strong>
                            </div>
                            <span>"上下文"</span>
                            <span>"用量"</span>
                            <span>"费用"</span>
                            <span>"命令行"</span>
                            <span>"技能"</span>
                            <span>"MCP"</span>
                            <span>"会话"</span>
                        </div>
                        <div class="settings-preview-caption">
                            <strong id="settings-preview-name">
                                {move || app.ui_style.get().name}
                            </strong>
                            <span id="settings-preview-font" class="caption">
                                {move || {
                                    format!(
                                        "{} · Times New Roman",
                                        chinese_font_label(app.ui_style.get().chinese)
                                    )
                                }}
                            </span>
                        </div>
                    </div>
                    <fieldset id="desktop-ui-style" class="setting-group">
                        <legend class="sr-only">"界面主题"</legend>
                        <div
                            id="ui-theme-grid"
                            class="ui-theme-grid"
                            role="group"
                            aria-label="界面主题"
                            on:keydown=on_theme_grid_keydown
                        >
                            {UI_THEMES
                                .iter()
                                .copied()
                                .map(|preset| {
                                    let style_str = format!(
                                        "--tile-paper:{};--tile-text:{};--tile-line:{};--tile-accent:{};--tile-font:{};font-weight:{};font-style:{}",
                                        preset.palette[0],
                                        preset.palette[1],
                                        preset.palette[2],
                                        preset.palette[3],
                                        chinese_font_family(preset.chinese),
                                        if preset.bold { "700" } else { "400" },
                                        if preset.italic { "italic" } else { "normal" },
                                    );
                                    view! {
                                        <button
                                            type="button"
                                            class="ui-theme-tile"
                                            data-ui-theme=preset.id
                                            aria-label=preset.name
                                            aria-pressed=move || {
                                                if app.ui_style.get().id == preset.id {
                                                    "true"
                                                } else {
                                                    "false"
                                                }
                                            }
                                            style=style_str
                                            on:click=move |_| {
                                                if has_bridge() {
                                                    post_bridge_pairs(&[
                                                        ("action", "ui-style"),
                                                        ("uiTheme", preset.id),
                                                    ]);
                                                } else {
                                                    app.set_ui_theme_local(preset.id);
                                                }
                                            }
                                        >
                                            <span class="ui-theme-swatch" aria-hidden="true" />
                                            <span>{preset.name}</span>
                                        </button>
                                    }
                                })
                                .collect_view()}
                        </div>
                    </fieldset>
                    <fieldset
                        id="appearance-settings"
                        class="setting-group"
                        hidden=move || app.ui_style.get().id != "native"
                    >
                        <legend>"外观"</legend>
                        <div id="theme" class="theme-options">
                            {[("auto", "跟随系统"), ("light", "浅色"), ("dark", "深色")]
                                .into_iter()
                                .map(|(val, label)| {
                                    view! {
                                        <label>
                                            <input
                                                type="radio"
                                                name="theme"
                                                value=val
                                                prop:checked=move || app.theme.get() == val
                                                on:change=move |_| {
                                                    app.theme.set(val.to_owned());
                                                    set_root_dataset("theme", val);
                                                    storage_set("theme", val);
                                                    app.notify_desktop("state", &[]);
                                                }
                                            />
                                            <span>{label}</span>
                                        </label>
                                    }
                                })
                                .collect_view()}
                        </div>
                    </fieldset>
                </section>

                <section
                    id="desktop-settings"
                    role="tabpanel"
                    aria-labelledby="desktop-tab"
                    hidden=move || app.settings_page.get() != SettingsPage::Desktop
                >
                    <div class="settings-behavior-row">
                        <span>"减少动效"</span>
                        <label class="settings-switch">
                            <input
                                id="reduce-motion"
                                type="checkbox"
                                aria-label="减少动效"
                                prop:checked=move || app.reduce_motion.get()
                                prop:disabled=move || app.system_reduce_motion.get()
                                on:change=move |ev| {
                                    let enabled = ev
                                        .target()
                                        .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                        .is_some_and(|inp| inp.checked());
                                    app.reduce_motion.set(enabled);
                                    let val = if enabled { "true" } else { "false" };
                                    if has_bridge() {
                                        post_bridge_pairs(&[
                                            ("action", "motion-preference"),
                                            ("reduceMotion", val),
                                        ]);
                                    } else {
                                        storage_set("reduce-motion", val);
                                        set_root_dataset("reduceMotion", val);
                                    }
                                    if enabled {
                                        app.cancel_all_animations();
                                    }
                                }
                            />
                            <span aria-hidden="true" />
                        </label>
                    </div>
                    <section
                        id="desktop-actions"
                        class="setting-group"
                        hidden=move || !app.desktop_connected.get()
                    >
                        <div class="settings-behavior-row">
                            <span>"前台会话识别"</span>
                            <span id="accessibility-state" class="caption">
                                {move || {
                                    let win = app.desktop_platform.get() == "win32";
                                    let trusted = app.accessibility_trusted.get();
                                    if win {
                                        if trusted { "可用" } else { "待检测" }
                                    } else if trusted {
                                        "已授权"
                                    } else {
                                        "未授权"
                                    }
                                }}
                            </span>
                        </div>
                        <div class="settings-detection-action">
                            <output
                                id="foreground-status"
                                role="status"
                                hidden=move || app.foreground_hidden.get()
                            >
                                {move || app.foreground_status.get()}
                            </output>
                            <button
                                id="accessibility-follow"
                                type="button"
                                disabled=move || app.accessibility_busy.get()
                                on:click=move |_| {
                                    app.accessibility_busy.set(true);
                                    app.foreground_hidden.set(false);
                                    let recognize = app.desktop_platform.get_untracked() == "win32"
                                        || app.accessibility_trusted.get_untracked();
                                    app.foreground_status.set(
                                        if recognize {
                                            "识别中…"
                                        } else {
                                            "打开权限设置…"
                                        }
                                        .to_owned(),
                                    );
                                    app.notify_desktop(
                                        if recognize { "recognize" } else { "accessibility" },
                                        &[],
                                    );
                                    app.fit_desktop_detail();
                                }
                            >
                                {move || {
                                    if app.desktop_platform.get() == "win32"
                                        || app.accessibility_trusted.get()
                                    {
                                        "重新识别"
                                    } else {
                                        "打开权限设置"
                                    }
                                }}
                            </button>
                        </div>
                        <button
                            id="hide-ball"
                            type="button"
                            on:click=move |_| {
                                app.close_layer();
                                app.notify_desktop("hide", &[]);
                            }
                        >
                            "隐藏悬浮球"
                        </button>
                    </section>
                </section>

                <HudConfigPane />
                <DiagnosticsPane />

                <section
                    id="updates-settings"
                    role="tabpanel"
                    aria-labelledby="updates-tab"
                    hidden=move || app.settings_page.get() != SettingsPage::Updates
                >
                    <div class="update-identity">
                        <img src="/app-icon.svg" alt="" width="64" height="64" />
                        <div>
                            <strong>"Context Lens"</strong>
                            <span id="app-version" class="number">
                                {move || app_version.get()}
                            </span>
                        </div>
                    </div>
                    <dl class="update-facts">
                        <div>
                            <dt>"更新源"</dt>
                            <dd>
                                <a
                                    id="update-source"
                                    href="https://github.com/Chin-Jing1998/context-lens"
                                    target="_blank"
                                    rel="noopener noreferrer"
                                    on:click=open_github_link
                                >
                                    "Chin-Jing1998 / context-lens"
                                </a>
                            </dd>
                        </div>
                        <div id="update-latest-row" hidden=move || update_latest.get().is_empty()>
                            <dt>"最新版本"</dt>
                            <dd id="update-latest" class="number">
                                {move || update_latest.get()}
                            </dd>
                        </div>
                    </dl>
                    <div class="update-actions">
                        <output
                            id="update-status"
                            role="status"
                            aria-live="polite"
                            data-state=move || update_state.get()
                        >
                            {move || update_status.get()}
                        </output>
                        <button
                            id="check-updates"
                            type="button"
                            disabled=move || update_checking.get()
                            on:click=move |_| load_update_info(true)
                        >
                            "检测更新"
                        </button>
                    </div>
                    <a
                        id="update-release"
                        class="update-release"
                        href=move || {
                            let r = update_release.get();
                            if r.is_empty() {
                                "https://github.com/Chin-Jing1998/context-lens/releases".to_owned()
                            } else {
                                r
                            }
                        }
                        target="_blank"
                        rel="noopener noreferrer"
                        hidden=move || update_release.get().is_empty()
                        on:click=open_github_link
                    >
                        "查看 GitHub 版本"
                    </a>
                </section>

                <section
                    id="price-settings"
                    role="tabpanel"
                    aria-labelledby="prices-tab"
                    hidden=move || app.settings_page.get() != SettingsPage::Prices
                >
                    <form id="prices" novalidate on:submit=on_prices_submit>
                        <div class="price-toolbar">
                            <label for="currency">
                                "币种"
                                <input
                                    node_ref=currency_ref
                                    id="currency"
                                    maxlength="3"
                                    autocomplete="off"
                                    aria-describedby="currency-error"
                                    attr:aria-invalid=move || {
                                        if currency_error.get().is_empty() {
                                            None
                                        } else {
                                            Some("true")
                                        }
                                    }
                                    required
                                    prop:value=move || currency.get()
                                    on:input=move |ev| {
                                        let Some(inp) = ev
                                            .target()
                                            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                        else {
                                            return;
                                        };
                                        let val = inp.value();
                                        currency.set(val.clone());
                                        currency_error.set(String::new());
                                        if !val.eq_ignore_ascii_case("USD") {
                                            price_rows.update(|list| {
                                                list.retain(|r| r.automatic_sig.get_untracked().is_none());
                                            });
                                            if price_rows.with_untracked(Vec::is_empty) {
                                                add_empty_price_row(true);
                                            }
                                        }
                                        mark_dirty();
                                    }
                                />
                            </label>
                            <button
                                type="button"
                                id="add-price"
                                disabled=move || !price_ready.get()
                                on:click=move |_| {
                                    add_empty_price_row(true);
                                    mark_dirty();
                                }
                            >
                                <Icon name="plus" />
                                "添加模型"
                            </button>
                        </div>
                        <p
                            id="currency-error"
                            class="field-error"
                            hidden=move || currency_error.get().is_empty()
                        >
                            {move || currency_error.get()}
                        </p>
                        <div class="settings-model-heading">
                            <span>"模型"</span>
                            <span>"价格 / 百万 Tokens"</span>
                        </div>
                        <div
                            node_ref=price_list_ref
                            id="price-list"
                            class="settings-model-list"
                            tabindex="0"
                            role="region"
                            aria-label="模型价格列表"
                        >
                            <p
                                id="price-list-empty"
                                class="caption"
                                hidden=move || has_visible_price_cards.get()
                            >
                                {move || price_empty_text.get()}
                            </p>
                            <div id="price-rows">
                                <For
                                    each=move || price_rows.get()
                                    key=|row| row.id
                                    children=move |row| {
                                        let card_ref = NodeRef::<html::Details>::new();
                                        let body_ref = NodeRef::<html::Div>::new();
                                        let card_id = format!("price-card-{}", row.id);
                                        let model_input_id = format!("price-field-{}-model", row.id);
                                        let model_err_id = format!("{model_input_id}-error");

                                        let close_card = move || {
                                            row.open.set(false);
                                            if let Some(card) = card_ref.get_untracked() {
                                                card.set_open(false);
                                                set_price_editor_controls(false, None);
                                                if let Ok(Some(sum)) = card.query_selector("summary")
                                                    && let Ok(el) = sum.dyn_into::<HtmlElement>()
                                                {
                                                    focus_no_scroll(&el);
                                                }
                                            }
                                        };

                                        let on_body_keydown = move |ev: KeyboardEvent| {
                                            if ev.key() != "Tab" {
                                                return;
                                            }
                                            let Some(body) = body_ref.get_untracked() else {
                                                return;
                                            };
                                            let Ok(nodes) = body.query_selector_all("button,input") else {
                                                return;
                                            };
                                            let mut focusable = Vec::<HtmlElement>::new();
                                            for i in 0..nodes.length() {
                                                if let Some(node) = nodes.item(i)
                                                    && let Ok(el) = node.dyn_into::<HtmlElement>()
                                                {
                                                    let disabled = el
                                                        .dyn_ref::<HtmlInputElement>()
                                                        .is_some_and(|i| i.disabled());
                                                    if is_element_visible(&el) && !disabled {
                                                        focusable.push(el);
                                                    }
                                                }
                                            }
                                            let (Some(first), Some(last)) = (focusable.first(), focusable.last()) else {
                                                return;
                                            };
                                            let active = web_sys::window()
                                                .and_then(|w| w.document())
                                                .and_then(|d| d.active_element());
                                            if ev.shift_key()
                                                && active.as_ref().is_some_and(|a| a == first.as_ref())
                                            {
                                                ev.prevent_default();
                                                let _ = last.focus();
                                            } else if !ev.shift_key()
                                                && active.as_ref().is_some_and(|a| a == last.as_ref())
                                            {
                                                ev.prevent_default();
                                                let _ = first.focus();
                                            }
                                        };

                                        view! {
                                            <details
                                                node_ref=card_ref
                                                id=card_id
                                                class="price-card"
                                                hidden=move || row.hidden.get()
                                                attr:data-automatic-price=move || row.automatic_sig.get()
                                                prop:open=move || row.open.get()
                                                on:toggle=move |_| {
                                                    let Some(card) = card_ref.get_untracked() else {
                                                        return;
                                                    };
                                                    let is_open = card.open();
                                                    row.open.set(is_open);
                                                    let dialog_open = dialog_ref
                                                        .get_untracked()
                                                        .is_some_and(|d| d.open());
                                                    if is_open
                                                        && !row.hidden.get_untracked()
                                                        && dialog_open
                                                        && app.settings_page.get_untracked() == SettingsPage::Prices
                                                    {
                                                        price_rows.with_untracked(|rows| {
                                                            for other in rows {
                                                                if other.id != row.id && other.open.get_untracked() {
                                                                    other.open.set(false);
                                                                }
                                                            }
                                                        });
                                                        set_price_editor_controls(true, Some(&card));
                                                        let active_in_body = body_ref
                                                            .get_untracked()
                                                            .zip(
                                                                web_sys::window()
                                                                    .and_then(|w| w.document())
                                                                    .and_then(|d| d.active_element()),
                                                            )
                                                            .is_some_and(|(b, a)| b.contains(Some(&a)));
                                                        if !active_in_body
                                                            && let Ok(Some(inp)) = card.query_selector("input")
                                                            && let Ok(el) = inp.dyn_into::<HtmlElement>()
                                                        {
                                                            focus_no_scroll(&el);
                                                        }
                                                    } else if !any_price_editor_open() {
                                                        set_price_editor_controls(false, None);
                                                    }
                                                }
                                            >
                                                <summary>
                                                    <span class="price-summary-text">
                                                        <span class="price-summary-name">
                                                            {move || {
                                                                let m = row.model.get();
                                                                let trimmed = m.trim();
                                                                if trimmed == "*" {
                                                                    "默认价格".to_owned()
                                                                } else if trimmed.is_empty() {
                                                                    "新模型".to_owned()
                                                                } else {
                                                                    trimmed.to_owned()
                                                                }
                                                            }}
                                                        </span>
                                                        <span class="price-summary-rates number">
                                                            {move || {
                                                                let inp = row.rates[0].get();
                                                                let out = row.rates[1].get();
                                                                let i = if inp.is_empty() { "—" } else { inp.as_str() };
                                                                let o = if out.is_empty() { "—" } else { out.as_str() };
                                                                format!("输入 {i} / 输出 {o}")
                                                            }}
                                                        </span>
                                                    </span>
                                                    <span class="price-edit-label">"编辑"</span>
                                                </summary>
                                                <div
                                                    node_ref=body_ref
                                                    class="price-fields"
                                                    on:keydown=on_body_keydown
                                                >
                                                    <div class="price-editor-heading">
                                                        <strong title=move || row.model.get().trim().to_owned()>
                                                            {move || {
                                                                let m = row.model.get();
                                                                let trimmed = m.trim();
                                                                if trimmed.is_empty() {
                                                                    "添加模型".to_owned()
                                                                } else {
                                                                    trimmed.to_owned()
                                                                }
                                                            }}
                                                        </strong>
                                                        <button
                                                            type="button"
                                                            on:click=move |_| close_card()
                                                        >
                                                            "返回列表"
                                                        </button>
                                                    </div>
                                                    <label>
                                                        "模型 ID"
                                                        <input
                                                            id=model_input_id.clone()
                                                            data-field="model"
                                                            aria-label="模型 ID"
                                                            aria-describedby=model_err_id.clone()
                                                            attr:aria-invalid=move || {
                                                                if row.model_error.get().is_empty() {
                                                                    None
                                                                } else {
                                                                    Some("true")
                                                                }
                                                            }
                                                            maxlength="160"
                                                            placeholder="实际模型 ID 或 *"
                                                            autocomplete="off"
                                                            prop:value=move || row.model.get()
                                                            on:input=move |ev| {
                                                                let Some(inp) = ev
                                                                    .target()
                                                                    .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                                                else {
                                                                    return;
                                                                };
                                                                let val = inp.value();
                                                                row.model.set(val.clone());
                                                                row.model_error.set(String::new());
                                                                let trimmed = val.trim();
                                                                let auto = if currency.get_untracked().eq_ignore_ascii_case("USD") {
                                                                    meta.with_value(|c| {
                                                                        lookup_auto_rates(&c.borrow().official_rates, trimmed)
                                                                    })
                                                                } else {
                                                                    None
                                                                };
                                                                let all_empty = row
                                                                    .rates
                                                                    .iter()
                                                                    .all(|r| r.get_untracked().is_empty());
                                                                if let Some(auto_rate) = auto
                                                                    && (row.automatic_sig.get_untracked().is_some() || all_empty)
                                                                {
                                                                    let strs = rate_to_strings(&auto_rate);
                                                                    for (i, s) in strs.into_iter().enumerate() {
                                                                        row.rates[i].set(s);
                                                                    }
                                                                    row.automatic_sig.set(Some(rate_signature(trimmed, &auto_rate)));
                                                                }
                                                                mark_dirty();
                                                            }
                                                        />
                                                        <span
                                                            id=model_err_id
                                                            class="field-error"
                                                            hidden=move || row.model_error.get().is_empty()
                                                        >
                                                            {move || row.model_error.get()}
                                                        </span>
                                                    </label>
                                                    <div class="rates-grid">
                                                        {RATE_FIELDS
                                                            .iter()
                                                            .enumerate()
                                                            .map(|(idx, &(field_key, label))| {
                                                                let fid = format!("price-field-{}-{field_key}", row.id);
                                                                let ferr_id = format!("{fid}-error");
                                                                let rate_sig = row.rates[idx];
                                                                let err_sig = row.rate_errors[idx];
                                                                view! {
                                                                    <label>
                                                                        {label}
                                                                        <input
                                                                            id=fid
                                                                            type="number"
                                                                            min="0"
                                                                            max="1000000000"
                                                                            step="any"
                                                                            placeholder="未配置"
                                                                            data-field=field_key
                                                                            aria-label=label
                                                                            aria-describedby=ferr_id.clone()
                                                                            attr:aria-invalid=move || {
                                                                                if err_sig.get().is_empty() {
                                                                                    None
                                                                                } else {
                                                                                    Some("true")
                                                                                }
                                                                            }
                                                                            prop:value=move || rate_sig.get()
                                                                            on:input=move |ev| {
                                                                                if let Some(inp) = ev
                                                                                    .target()
                                                                                    .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                                                                {
                                                                                    rate_sig.set(inp.value());
                                                                                    err_sig.set(String::new());
                                                                                    row.automatic_sig.set(None);
                                                                                    mark_dirty();
                                                                                }
                                                                            }
                                                                        />
                                                                        <span
                                                                            id=ferr_id
                                                                            class="field-error"
                                                                            hidden=move || err_sig.get().is_empty()
                                                                        >
                                                                            {move || err_sig.get()}
                                                                        </span>
                                                                    </label>
                                                                }
                                                            })
                                                            .collect_view()}
                                                    </div>
                                                    <div class="price-editor-footer">
                                                        <button
                                                            type="button"
                                                            class="remove-price"
                                                            on:click=move |_| {
                                                                let remove_id = row.id;
                                                                price_rows.update(|list| {
                                                                    list.retain(|r| r.id != remove_id);
                                                                });
                                                                set_price_editor_controls(false, None);
                                                                mark_dirty();
                                                                if let Some(btn) = web_sys::window()
                                                                    .and_then(|w| w.document())
                                                                    .and_then(|d| d.get_element_by_id("add-price"))
                                                                    .and_then(|e| e.dyn_into::<HtmlElement>().ok())
                                                                {
                                                                    let _ = btn.focus();
                                                                }
                                                            }
                                                        >
                                                            "移除模型"
                                                        </button>
                                                        <button
                                                            type="button"
                                                            on:click=move |_| close_card()
                                                        >
                                                            "完成编辑"
                                                        </button>
                                                    </div>
                                                </div>
                                            </details>
                                        }
                                    }
                                />
                            </div>
                        </div>
                        <div class="form-actions">
                            <span
                                id="save-status"
                                role="status"
                                data-state=move || if save_status_error.get() { "error" } else { "" }
                            >
                                {move || save_status.get()}
                            </span>
                            <button
                                type="submit"
                                class="primary"
                                disabled=move || !price_ready.get() || price_saving.get()
                            >
                                "保存价格"
                            </button>
                        </div>
                    </form>
                </section>
            </div>
        </dialog>
    }
}
