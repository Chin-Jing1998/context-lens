use std::cell::RefCell;

use gloo_timers::future::TimeoutFuture;
use lens_types::SessionDetailsResponse;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use wasm_bindgen::JsCast;
use web_sys::HtmlSelectElement;

use crate::api::{encode_query, fetch_json};
use crate::bridge::{attach_auto_scrollbar, is_element_visible};
use crate::format::{
    count_f64, detail_state_label, duration_ms_f64, exact_f64, format_zh_int, money_json,
    parse_iso_ms, time_shanghai,
};
use crate::state::AppState;

#[derive(Clone, PartialEq)]
struct FormattedRow {
    title: String,
    subtitle: String,
    value: String,
    detail: String,
    state: String,
    row_title: Option<String>,
    is_request: bool,
    metrics: Vec<(String, String)>,
}

fn val_str<'a>(obj: &'a Value, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(|v| v.as_str())
}

fn val_f64(obj: &Value, key: &str) -> Option<f64> {
    obj.get(key)
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
}

fn val_bool(obj: &Value, key: &str) -> Option<bool> {
    obj.get(key).and_then(|v| v.as_bool())
}

fn join_non_empty(parts: &[String], sep: &str) -> String {
    parts
        .iter()
        .filter(|s| !s.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(sep)
}

fn format_detail_item(section: &str, kind: Option<&str>, item: &Value) -> FormattedRow {
    let scope = if val_str(item, "scope") == Some("agent") {
        "子代理"
    } else {
        "主会话"
    };

    match section {
        "requests" => {
            let title = val_str(item, "model")
                .filter(|s| !s.is_empty())
                .unwrap_or("模型")
                .to_owned();
            let at_str = val_str(item, "at")
                .filter(|s| !s.is_empty())
                .map(|a| time_shanghai(Some(a)))
                .unwrap_or_default();
            let subtitle = join_non_empty(&[at_str, scope.to_owned()], " · ");
            let cost = item.get("cost");
            let value = if cost
                .and_then(|c| c.get("amount"))
                .and_then(|v| v.as_f64())
                .is_some_and(f64::is_finite)
            {
                money_json(cost)
            } else if cost
                .and_then(|c| c.get("unpricedModels"))
                .and_then(|v| v.as_array())
                .is_some_and(|a| !a.is_empty())
            {
                "未定价".to_owned()
            } else {
                String::new()
            };

            let missing: Vec<&str> = item
                .get("missingTokens")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
                .unwrap_or_default();

            let mut metrics = Vec::new();
            for (label, key) in [
                ("输入总量", "input"),
                ("输出总量", "output"),
                ("未缓存输入", "uncachedInput"),
                ("缓存读取", "cacheRead"),
                ("缓存写入", "cacheWrite"),
                ("写入 5 分钟", "cacheWrite5m"),
                ("写入 1 小时", "cacheWrite1h"),
                ("推理输出", "reasoning"),
            ] {
                if missing.contains(&key) {
                    continue;
                }
                let required = matches!(key, "input" | "output" | "uncachedInput");
                if let Some(num) = val_f64(item, key)
                    && (required || num > 0.0)
                    && let Some(text) = exact_f64(Some(num))
                {
                    metrics.push((label.to_owned(), text));
                }
            }
            if let Some(tier) = val_str(item, "serviceTier").map(str::trim)
                && !tier.is_empty()
            {
                metrics.push(("服务档位".to_owned(), tier.to_owned()));
            }

            FormattedRow {
                title,
                subtitle,
                value,
                detail: String::new(),
                state: String::new(),
                row_title: None,
                is_request: true,
                metrics,
            }
        }
        "compactions" => {
            let title = match val_str(item, "trigger") {
                Some("auto") => "自动压缩",
                Some("manual") => "手动压缩",
                _ => "压缩",
            }
            .to_owned();
            let at_str = val_str(item, "at")
                .filter(|s| !s.is_empty())
                .map(|a| time_shanghai(Some(a)))
                .unwrap_or_default();
            let dur_str = val_f64(item, "durationMs")
                .map(|d| duration_ms_f64(Some(d)))
                .unwrap_or_default();
            let subtitle = join_non_empty(&[at_str, dur_str], " · ");

            let before = val_f64(item, "beforeTokens");
            let after = val_f64(item, "afterTokens");
            let value = if before.is_some() || after.is_some() {
                format!("{} → {}", count_f64(before), count_f64(after))
            } else {
                String::new()
            };
            let detail = val_f64(item, "releasedTokens")
                .map(|r| format!("释放 {} tokens", count_f64(Some(r))))
                .unwrap_or_default();

            let mut metrics = Vec::new();
            if let Some(v) = exact_f64(val_f64(item, "cumulativeDroppedTokens")) {
                metrics.push(("累计丢弃".to_owned(), v));
            }
            if let Some(v) = exact_f64(val_f64(item, "retainedMessages")) {
                metrics.push(("保留消息".to_owned(), v));
            }

            FormattedRow {
                title,
                subtitle,
                value,
                detail,
                state: String::new(),
                row_title: None,
                is_request: false,
                metrics,
            }
        }
        "hooks" => {
            let event = val_str(item, "event").unwrap_or("");
            let title = val_str(item, "name")
                .filter(|s| !s.is_empty())
                .or_else(|| (!event.is_empty()).then_some(event))
                .unwrap_or("Hook")
                .to_owned();
            let subtitle = format!("{event} · {}", time_shanghai(val_str(item, "at")));
            let value = duration_ms_f64(val_f64(item, "durationMs"));
            let status = val_str(item, "status").unwrap_or("unknown");
            let exit_suffix = val_f64(item, "exitCode")
                .map(|c| format!(" · exit {}", c as i64))
                .unwrap_or_default();
            let detail = format!("{}{exit_suffix}", detail_state_label(status));
            FormattedRow {
                title,
                subtitle,
                value,
                detail,
                state: status.to_owned(),
                row_title: None,
                is_request: false,
                metrics: Vec::new(),
            }
        }
        "hookStops" => {
            let prevented = val_bool(item, "preventedContinuation");
            let value = match prevented {
                Some(true) => "已拦截",
                Some(false) => "允许继续",
                None => "状态未知",
            }
            .to_owned();
            let detail = format!(
                "Hook {} / 错误 {}",
                count_f64(val_f64(item, "hookCount")),
                count_f64(val_f64(item, "errorCount"))
            );
            FormattedRow {
                title: "停止检查".to_owned(),
                subtitle: time_shanghai(val_str(item, "at")),
                value,
                detail,
                state: if prevented == Some(true) {
                    "failed".to_owned()
                } else {
                    String::new()
                },
                row_title: None,
                is_request: false,
                metrics: Vec::new(),
            }
        }
        "files" => {
            let raw_path = val_str(item, "path").unwrap_or("");
            let normalized = raw_path.replace('\\', "/");
            let mut parts: Vec<&str> = normalized.split('/').collect();
            let last = parts.pop().unwrap_or("");
            let name = if last.is_empty() { raw_path } else { last };
            let dir_joined = parts.join("/");
            let dir = if dir_joined.is_empty() {
                raw_path.to_owned()
            } else {
                dir_joined
            };
            let action = match val_str(item, "action") {
                Some("read") => "读取",
                Some("write") => "写入",
                Some("edit") => "编辑",
                _ => val_str(item, "tool").unwrap_or(""),
            };
            let subtitle = format!("{action} · {}", time_shanghai(val_str(item, "at")));
            let status = val_str(item, "status").unwrap_or("");
            let added = val_f64(item, "addedLines");
            let removed = val_f64(item, "removedLines");
            let value = match (added, removed) {
                (Some(a), Some(r)) => {
                    format!("+{} −{}", count_f64(Some(a)), count_f64(Some(r)))
                }
                _ => {
                    if status.is_empty() {
                        "—".to_owned()
                    } else {
                        detail_state_label(status).to_owned()
                    }
                }
            };
            FormattedRow {
                title: name.to_owned(),
                subtitle,
                value,
                detail: dir,
                state: status.to_owned(),
                row_title: Some(raw_path.to_owned()),
                is_request: false,
                metrics: Vec::new(),
            }
        }
        "tasks" => {
            let title = val_str(item, "title")
                .filter(|s| !s.is_empty())
                .or_else(|| val_str(item, "id"))
                .unwrap_or("")
                .to_owned();
            let status = val_str(item, "status").unwrap_or("unknown");
            FormattedRow {
                title,
                subtitle: time_shanghai(val_str(item, "at")),
                value: detail_state_label(status).to_owned(),
                detail: String::new(),
                state: status.to_owned(),
                row_title: None,
                is_request: false,
                metrics: Vec::new(),
            }
        }
        "agents" => {
            let totals = item.get("totals").and_then(|v| v.as_object());
            let totals_complete = totals
                .and_then(|t| t.get("complete"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let req_count = totals
                .and_then(|t| t.get("requests"))
                .and_then(|v| v.as_f64())
                .filter(|v| v.is_finite());

            let bg_label = val_bool(item, "background")
                .map(|b| if b { "后台" } else { "前台" }.to_owned())
                .unwrap_or_default();
            let req_label = req_count
                .map(|r| {
                    format!(
                        "{}{} 次请求",
                        if totals_complete { "" } else { "≥" },
                        count_f64(Some(r))
                    )
                })
                .unwrap_or_default();

            let subtitle = join_non_empty(
                &[
                    val_str(item, "model").unwrap_or("").to_owned(),
                    val_str(item, "effort").unwrap_or("").to_owned(),
                    bg_label,
                    req_label,
                ],
                " · ",
            );
            let title = val_str(item, "description")
                .filter(|s| !s.is_empty())
                .or_else(|| val_str(item, "type").filter(|s| !s.is_empty()))
                .or_else(|| val_str(item, "childSessionId").filter(|s| !s.is_empty()))
                .unwrap_or("Agent")
                .to_owned();

            let value = totals
                .map(|t| {
                    let inp = t.get("input").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let out = t.get("output").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    format!(
                        "{}{} tokens",
                        if totals_complete { "" } else { "≥" },
                        count_f64(Some(inp + out))
                    )
                })
                .unwrap_or_default();

            let status = val_str(item, "status").unwrap_or("");
            let status_text = if status.is_empty() {
                String::new()
            } else {
                detail_state_label(status).to_owned()
            };
            let cost = item.get("cost");
            let cost_text = if cost
                .and_then(|c| c.get("amount"))
                .and_then(|v| v.as_f64())
                .is_some_and(f64::is_finite)
            {
                money_json(cost)
            } else {
                String::new()
            };
            let detail = join_non_empty(&[status_text, cost_text], " · ");

            let started = val_str(item, "at").or_else(|| {
                item.get("timing")
                    .and_then(|t| t.get("startedAt"))
                    .and_then(|v| v.as_str())
            });
            let finished = val_str(item, "endedAt");
            let span = match (
                finished.and_then(parse_iso_ms),
                started.and_then(parse_iso_ms),
            ) {
                (Some(end_ms), Some(start_ms)) => Some(end_ms - start_ms),
                _ => item
                    .get("timing")
                    .and_then(|t| t.get("activeMs"))
                    .and_then(|v| v.as_f64())
                    .filter(|v| v.is_finite()),
            };

            let mut metrics = Vec::new();
            if let Some(s) = started.filter(|s| !s.is_empty()) {
                metrics.push(("启动时间".to_owned(), time_shanghai(Some(s))));
            }
            if let Some(f) = finished.filter(|s| !s.is_empty()) {
                metrics.push(("结束时间".to_owned(), time_shanghai(Some(f))));
            }
            if let Some(sp) = span.filter(|&v| v >= 0.0) {
                metrics.push(("运行时长".to_owned(), duration_ms_f64(Some(sp))));
            }

            FormattedRow {
                title,
                subtitle,
                value,
                detail,
                state: status.to_owned(),
                row_title: None,
                is_request: false,
                metrics,
            }
        }
        _ => {
            let title = val_str(item, "name").unwrap_or("").to_owned();
            let status = val_str(item, "status").unwrap_or("unknown");
            let status_label = detail_state_label(status).to_owned();
            if kind == Some("skills") {
                let action_label = if val_str(item, "action") == Some("read") {
                    "技能读取"
                } else {
                    "显式调用"
                };
                let subtitle = join_non_empty(
                    &[
                        time_shanghai(val_str(item, "at")),
                        scope.to_owned(),
                        action_label.to_owned(),
                    ],
                    " · ",
                );
                FormattedRow {
                    title,
                    subtitle,
                    value: status_label,
                    detail: String::new(),
                    state: status.to_owned(),
                    row_title: None,
                    is_request: false,
                    metrics: Vec::new(),
                }
            } else {
                let extra = if kind == Some("commands") {
                    val_f64(item, "exitCode")
                        .map(|code| format!("exit {}", code as i64))
                        .unwrap_or_default()
                } else {
                    val_str(item, "detail").unwrap_or("").to_owned()
                };
                let subtitle = join_non_empty(
                    &[time_shanghai(val_str(item, "at")), scope.to_owned(), extra],
                    " · ",
                );
                let value = duration_ms_f64(val_f64(item, "durationMs"));
                FormattedRow {
                    title,
                    subtitle,
                    value,
                    detail: status_label,
                    state: status.to_owned(),
                    row_title: None,
                    is_request: false,
                    metrics: Vec::new(),
                }
            }
        }
    }
}

#[derive(Default)]
struct LedgerMeta {
    revision: u64,
    fetched_at: f64,
    loading: bool,
    signature: String,
    response_pages: u64,
    has_response: bool,
}

#[component]
pub fn DetailLedger(
    id: &'static str,
    section: &'static str,
    #[prop(default = "main")] default_scope: &'static str,
    #[prop(default = 6)] page_size: u64,
    #[prop(optional)] kind: Option<&'static str>,
    #[prop(optional)] extra_class: Option<&'static str>,
    #[prop(optional)] role: Option<&'static str>,
    #[prop(optional)] labelled_by: Option<&'static str>,
    #[prop(optional)] hidden_sig: Option<Signal<bool>>,
    #[prop(optional)] visible_trigger: Option<Signal<bool>>,
) -> impl IntoView {
    let app = expect_context::<AppState>();

    let host_ref = NodeRef::<html::Div>::new();
    let list_ref = NodeRef::<html::Div>::new();

    let status_filter = RwSignal::new(String::new());
    let scope_filter = RwSignal::new(default_scope.to_owned());
    let sort_filter = RwSignal::new("newest".to_owned());
    let page = RwSignal::new(1u64);
    let pages = RwSignal::new(1u64);
    let total = RwSignal::new(0u64);
    let has_data = RwSignal::new(false);
    let total_label = RwSignal::new(String::new());
    let empty_text = RwSignal::new("读取记录…".to_owned());
    let empty_hidden = RwSignal::new(false);
    let retry_hidden = RwSignal::new(true);
    let busy = RwSignal::new(false);
    let pager_disabled = RwSignal::new(true);
    let rows = RwSignal::new(Vec::<FormattedRow>::new());

    let meta = StoredValue::new_local(RefCell::new(LedgerMeta::default()));

    // Attach auto-scrollbar once mounted.
    Effect::new(move |_| {
        if let Some(list_el) = list_ref.get() {
            attach_auto_scrollbar(&list_el);
        }
    });

    let reset_ledger = move || {
        meta.with_value(|c| {
            let mut m = c.borrow_mut();
            m.revision += 1;
            m.fetched_at = 0.0;
            m.loading = false;
            m.signature.clear();
            m.response_pages = 0;
            m.has_response = false;
        });
        page.set(1);
        pages.set(1);
        total.set(0);
        has_data.set(false);
        total_label.set(String::new());
        empty_text.set("读取记录…".to_owned());
        empty_hidden.set(false);
        retry_hidden.set(true);
        busy.set(false);
        pager_disabled.set(true);
        rows.set(Vec::new());
    };

    let load_ledger = move |force: bool| {
        let key = app.selected.get_untracked();
        if key.is_empty() {
            return;
        }
        let Some(host_el) = host_ref.get_untracked() else {
            return;
        };
        if !is_element_visible(&host_el) {
            return;
        }
        let now = js_sys::Date::now();
        let revision = meta.with_value(|c| {
            let mut m = c.borrow_mut();
            if !force && (m.loading || now - m.fetched_at < 5_000.0) {
                return None;
            }
            m.revision += 1;
            m.loading = true;
            Some((m.revision, !m.has_response))
        });
        let Some((rev, no_prev)) = revision else {
            return;
        };

        if force || no_prev {
            pager_disabled.set(true);
        }
        retry_hidden.set(true);
        busy.set(true);

        let cur_page = page.get_untracked().to_string();
        let cur_size = page_size.to_string();
        let cur_scope = scope_filter.get_untracked();
        let cur_sort = sort_filter.get_untracked();
        let cur_status = status_filter.get_untracked();

        let mut pairs: Vec<(&str, &str)> = vec![
            ("session", key.as_str()),
            ("section", section),
            ("pageSize", cur_size.as_str()),
            ("scope", cur_scope.as_str()),
            ("sort", cur_sort.as_str()),
            ("page", cur_page.as_str()),
        ];
        if let Some(k) = kind {
            pairs.push(("kind", k));
        }
        if !cur_status.is_empty() {
            pairs.push(("status", cur_status.as_str()));
        }
        let url = format!("/api/details?{}", encode_query(&pairs));

        spawn_local(async move {
            match fetch_json::<SessionDetailsResponse>(&url).await {
                Ok(data) => {
                    let valid = meta.with_value(|c| c.borrow().revision == rev)
                        && key == app.selected.get_untracked();
                    if !valid {
                        return;
                    }
                    let sig =
                        serde_json::to_string(&(&data.items, data.page, data.pages, data.complete))
                            .unwrap_or_default();

                    let sig_changed = meta.with_value(|c| {
                        let mut m = c.borrow_mut();
                        m.fetched_at = js_sys::Date::now();
                        m.loading = false;
                        m.has_response = true;
                        m.response_pages = data.pages;
                        if m.signature != sig {
                            m.signature = sig;
                            true
                        } else {
                            false
                        }
                    });
                    if sig_changed {
                        let formatted: Vec<FormattedRow> = data
                            .items
                            .iter()
                            .map(|item| format_detail_item(section, kind, item))
                            .collect();
                        rows.set(formatted);
                    }
                    page.set(data.page);
                    pages.set(data.pages);
                    total.set(data.total);
                    has_data.set(true);
                    empty_hidden.set(!data.items.is_empty());
                    empty_text.set("暂无记录".to_owned());
                    total_label.set(format!(
                        "{}{} 条",
                        if data.complete { "" } else { "≥" },
                        format_zh_int(data.total as f64)
                    ));
                    pager_disabled.set(false);
                    busy.set(false);
                    app.fit_desktop_detail();
                }
                Err(_) => {
                    let valid = meta.with_value(|c| c.borrow().revision == rev)
                        && key == app.selected.get_untracked();
                    if !valid {
                        return;
                    }
                    meta.with_value(|c| {
                        c.borrow_mut().loading = false;
                    });
                    busy.set(false);
                    empty_hidden.set(false);
                    empty_text.set("记录暂不可读".to_owned());
                    retry_hidden.set(false);
                    pager_disabled.set(false);
                }
            }
        });
    };

    // Reset whenever session clears.
    Effect::new(move |prev: Option<u64>| {
        let nonce = app.ledger_clear_nonce.get();
        if prev.is_some() {
            reset_ledger();
        }
        nonce
    });

    // Reload on global refresh nonce or visibility trigger.
    Effect::new(move |_| {
        let _refresh = app.ledger_refresh_nonce.get();
        let _vis = visible_trigger.map(|s| s.get());
        let hidden = hidden_sig.is_some_and(|s| s.get());
        if hidden {
            return;
        }
        // Defer past the reactive microtask queue so DOM `hidden` updates commit before getClientRects.
        let load = load_ledger;
        spawn_local(async move {
            TimeoutFuture::new(0).await;
            load(false);
        });
    });

    let has_status_select = matches!(section, "hooks" | "files" | "activity");
    let has_scope_select = section == "requests";

    let status_options: Vec<(&'static str, &'static str)> = if section == "hooks" {
        vec![
            ("", "全部状态"),
            ("failed", "仅失败"),
            ("succeeded", "仅成功"),
            ("unknown", "状态未知"),
        ]
    } else {
        vec![
            ("", "全部状态"),
            ("failed", "仅失败"),
            ("rejected", "已拒绝"),
            ("succeeded", "仅成功"),
            ("running", "运行中"),
            ("unknown", "结果未知"),
        ]
    };

    let mut sort_options: Vec<(&'static str, &'static str)> =
        vec![("newest", "时间倒序"), ("oldest", "时间正序")];
    if matches!(section, "hooks" | "activity" | "compactions") {
        sort_options.push(("duration", "耗时排序"));
    }
    if section == "requests" {
        sort_options.push(("cost", "费用排序"));
    }

    let change_page = move |delta: i64| {
        let next = (page.get_untracked() as i64 + delta).max(1) as u64;
        page.set(next);
        meta.with_value(|c| {
            c.borrow_mut().fetched_at = 0.0;
        });
        if let Some(list_el) = list_ref.get_untracked() {
            list_el.set_scroll_top(0);
            app.animate_detail_target(&list_el, delta > 0);
        }
        load_ledger(true);
    };

    let root_class = match extra_class {
        Some(c) => format!("{c} detail-ledger"),
        None => "detail-ledger".to_owned(),
    };

    view! {
        <div
            node_ref=host_ref
            id=id
            class=root_class
            role=role
            aria-labelledby=labelled_by
            hidden=move || hidden_sig.is_some_and(|s| s.get())
            attr:aria-busy=move || if busy.get() { Some("true") } else { None }
        >
            <div class="detail-toolbar">
                <span class="detail-record-count">{move || total_label.get()}</span>
                {has_status_select.then(|| {
                    view! {
                        <select
                            aria-label="记录状态"
                            prop:value=move || status_filter.get()
                            on:change=move |ev| {
                                if let Some(sel) = ev
                                    .target()
                                    .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
                                {
                                    status_filter.set(sel.value());
                                    reset_ledger();
                                    load_ledger(true);
                                }
                            }
                        >
                            {status_options
                                .iter()
                                .map(|&(val, label)| view! { <option value=val>{label}</option> })
                                .collect_view()}
                        </select>
                    }
                })}
                {has_scope_select.then(|| {
                    view! {
                        <select
                            aria-label="请求范围"
                            prop:value=move || scope_filter.get()
                            on:change=move |ev| {
                                if let Some(sel) = ev
                                    .target()
                                    .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
                                {
                                    scope_filter.set(sel.value());
                                    reset_ledger();
                                    load_ledger(true);
                                }
                            }
                        >
                            <option value="all">"全部请求"</option>
                            <option value="main">"主会话"</option>
                            <option value="agents">"子代理"</option>
                        </select>
                    }
                })}
                <select
                    aria-label="记录排序"
                    prop:value=move || sort_filter.get()
                    on:change=move |ev| {
                        if let Some(sel) = ev
                            .target()
                            .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
                        {
                            sort_filter.set(sel.value());
                            reset_ledger();
                            load_ledger(true);
                        }
                    }
                >
                    {sort_options
                        .iter()
                        .map(|&(val, label)| view! { <option value=val>{label}</option> })
                        .collect_view()}
                </select>
            </div>
            <p class="detail-status" role="status" hidden=move || empty_hidden.get()>
                {move || empty_text.get()}
            </p>
            <button
                type="button"
                class="detail-retry"
                hidden=move || retry_hidden.get()
                on:click=move |_| load_ledger(true)
            >
                "重试"
            </button>
            <div node_ref=list_ref class="detail-list" tabindex="0" aria-label="记录列表">
                {move || {
                    rows.get()
                        .into_iter()
                        .map(|item| {
                            let mut cls = String::from("detail-row");
                            if item.is_request {
                                cls.push_str(" request-row");
                            }
                            if !item.metrics.is_empty() {
                                cls.push_str(" metric-detail-row");
                            }
                            let has_metrics = !item.metrics.is_empty();
                            let title_copy = item.title.clone();
                            let subtitle_copy = item.subtitle.clone();
                            let row_title = item.row_title;
                            let state_attr = item.state;
                            view! {
                                <div class=cls data-state=state_attr title=row_title>
                                    <div class="detail-row-copy">
                                        <strong title=title_copy>{item.title}</strong>
                                        <span class="detail-row-meta" title=subtitle_copy>
                                            {item.subtitle}
                                        </span>
                                    </div>
                                    <div class="detail-row-value">
                                        <strong class="number">{item.value}</strong>
                                        <span>{item.detail}</span>
                                    </div>
                                    {has_metrics.then(|| {
                                        view! {
                                            <dl class="request-metrics">
                                                {item
                                                    .metrics
                                                    .into_iter()
                                                    .map(|(k, v)| {
                                                        view! {
                                                            <div>
                                                                <dt>{k}</dt>
                                                                <dd class="number">{v}</dd>
                                                            </div>
                                                        }
                                                    })
                                                    .collect_view()}
                                            </dl>
                                        }
                                    })}
                                </div>
                            }
                        })
                        .collect_view()
                }}
            </div>
            <div class="detail-pager" hidden=move || !has_data.get() || total.get() == 0>
                <button
                    type="button"
                    aria-label="上一页记录"
                    disabled=move || pager_disabled.get() || !has_data.get() || page.get() <= 1
                    on:click=move |_| change_page(-1)
                >
                    "上一页"
                </button>
                <span class="number">{move || format!("{} / {}", page.get(), pages.get())}</span>
                <button
                    type="button"
                    aria-label="下一页记录"
                    disabled=move || {
                        pager_disabled.get() || !has_data.get() || page.get() >= pages.get()
                    }
                    on:click=move |_| change_page(1)
                >
                    "下一页"
                </button>
            </div>
        </div>
    }
}
