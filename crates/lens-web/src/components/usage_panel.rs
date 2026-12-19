use lens_types::{CacheStatus, TokenKey, Totals};
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent};

use crate::bridge::attach_auto_scrollbar;
use crate::components::Icon;
use crate::components::detail_ledger::DetailLedger;
use crate::format::{
    count_u64, format_window_minutes, format_zh_int, format_zh_max2, pct, time_shanghai,
    usage_token_value,
};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsagePage {
    Overview,
    Quota,
    Agents,
}

impl UsagePage {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Quota => "quota",
            Self::Agents => "agents",
        }
    }

    const fn tab_id(self) -> &'static str {
        match self {
            Self::Overview => "usage-overview-tab",
            Self::Quota => "usage-quota-tab",
            Self::Agents => "usage-agents-tab",
        }
    }

    const fn page_id(self) -> &'static str {
        match self {
            Self::Overview => "usage-overview-page",
            Self::Quota => "usage-quota-page",
            Self::Agents => "usage-agents-page",
        }
    }
}

#[derive(Clone, Copy)]
enum UsageRowKey {
    Token(TokenKey),
    UncachedInput,
    CacheReadRequests,
    HitRate,
    Requests,
}

const USAGE_ROWS: [(&str, UsageRowKey); 11] = [
    ("输入总量", UsageRowKey::Token(TokenKey::Input)),
    ("未缓存输入", UsageRowKey::UncachedInput),
    ("输出总量", UsageRowKey::Token(TokenKey::Output)),
    ("缓存读取", UsageRowKey::Token(TokenKey::CacheRead)),
    ("读取次数", UsageRowKey::CacheReadRequests),
    ("缓存写入", UsageRowKey::Token(TokenKey::CacheWrite)),
    ("写入 5 分钟", UsageRowKey::Token(TokenKey::CacheWrite5m)),
    ("写入 1 小时", UsageRowKey::Token(TokenKey::CacheWrite1h)),
    ("命中率", UsageRowKey::HitRate),
    ("推理输出", UsageRowKey::Token(TokenKey::Reasoning)),
    ("请求次数", UsageRowKey::Requests),
];

fn format_usage_cell(totals: &Totals, key: UsageRowKey) -> (String, String) {
    let suffix = if totals.complete {
        ""
    } else {
        " · 记录不完整"
    };
    match key {
        UsageRowKey::Token(tk) => {
            let val = usage_token_value(totals, tk);
            let display = count_u64(val);
            let title = format!(
                "{}{suffix}",
                val.map(|v| format_zh_int(v as f64))
                    .unwrap_or_else(|| "无法确定".to_owned())
            );
            (display, title)
        }
        UsageRowKey::UncachedInput => {
            let val = totals.uncached_input;
            let display = count_u64(val);
            let title = format!(
                "{}{suffix}",
                val.map(|v| format_zh_int(v as f64))
                    .unwrap_or_else(|| "无法确定".to_owned())
            );
            (display, title)
        }
        UsageRowKey::CacheReadRequests => {
            let val = totals.cache_read_requests;
            let display = count_u64(val);
            let title = format!(
                "{}{suffix}",
                val.map(|v| format_zh_int(v as f64))
                    .unwrap_or_else(|| "无法确定".to_owned())
            );
            (display, title)
        }
        UsageRowKey::Requests => {
            let val = totals.requests;
            let display = count_u64(val);
            let title = format!(
                "{}{suffix}",
                val.map(|v| format_zh_int(v as f64))
                    .unwrap_or_else(|| "无法确定".to_owned())
            );
            (display, title)
        }
        UsageRowKey::HitRate => {
            let val = totals.hit_rate;
            let display = pct(val.map(|v| v * 100.0));
            let title = format!(
                "{}{suffix}",
                val.map(|v| {
                    js_sys::Number::from(v)
                        .to_locale_string("zh-CN")
                        .as_string()
                        .unwrap_or_else(|| format!("{v}"))
                })
                .unwrap_or_else(|| "无法确定".to_owned())
            );
            (display, title)
        }
    }
}

#[component]
pub fn UsagePanel() -> impl IntoView {
    let app = expect_context::<AppState>();
    let active_page = RwSignal::new(UsagePage::Overview);
    let quota_list_ref = NodeRef::<html::Div>::new();

    Effect::new(move |_| {
        if let Some(el) = quota_list_ref.get() {
            attach_auto_scrollbar(&el);
        }
    });

    Effect::new(move |prev: Option<u64>| {
        let nonce = app.ledger_clear_nonce.get();
        if prev.is_some() {
            active_page.set(UsagePage::Overview);
            if let Some(el) = quota_list_ref.get_untracked() {
                el.set_scroll_top(0);
            }
        }
        nonce
    });

    let quota_items = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.quota.clone())
                .unwrap_or_default()
        })
    });

    let quota_available = Memo::new(move |_| !quota_items.get().is_empty());

    let agents_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref().is_some_and(|s| {
                s.totals.agent_count > 0
                    || s.insights
                        .as_ref()
                        .and_then(|i| i.agents.as_ref())
                        .is_some_and(|a| a.total > 0)
            })
        })
    });

    let tabs_hidden = Memo::new(move |_| {
        let count = 1 + usize::from(quota_available.get()) + usize::from(agents_available.get());
        count <= 1
    });

    Effect::new(move |_| {
        let cur = active_page.get();
        if (cur == UsagePage::Quota && !quota_available.get())
            || (cur == UsagePage::Agents && !agents_available.get())
        {
            active_page.set(UsagePage::Overview);
        }
    });

    let show_page = move |next: UsagePage, focus: bool| {
        let avail = match next {
            UsagePage::Overview => true,
            UsagePage::Quota => quota_available.get_untracked(),
            UsagePage::Agents => agents_available.get_untracked(),
        };
        if !avail {
            return;
        }
        let old = active_page.get_untracked();
        active_page.set(next);
        if focus
            && let Some(el) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id(next.tab_id()))
                .and_then(|e| e.dyn_into::<HtmlElement>().ok())
        {
            let _ = el.focus();
        }
        if old != next
            && let Some(pane) = web_sys::window()
                .and_then(|w| w.document())
                .and_then(|d| d.get_element_by_id(next.page_id()))
        {
            let order = |p: UsagePage| match p {
                UsagePage::Overview => 0,
                UsagePage::Quota => 1,
                UsagePage::Agents => 2,
            };
            app.animate_detail_target(&pane, order(next) > order(old));
        }
        app.fit_desktop_detail();
    };

    let on_tabs_keydown = move |ev: KeyboardEvent| {
        let key = ev.key();
        if !matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
            return;
        }
        ev.prevent_default();
        let mut visible = vec![UsagePage::Overview];
        if quota_available.get_untracked() {
            visible.push(UsagePage::Quota);
        }
        if agents_available.get_untracked() {
            visible.push(UsagePage::Agents);
        }
        let cur = active_page.get_untracked();
        let idx = visible.iter().position(|&p| p == cur).unwrap_or(0);
        let len = visible.len();
        let next_idx = match key.as_str() {
            "Home" => 0,
            "End" => len.saturating_sub(1),
            "ArrowRight" => (idx + 1) % len,
            _ => (idx + len - 1) % len,
        };
        if let Some(&target) = visible.get(next_idx) {
            show_page(target, true);
        }
    };

    let cache_state_attr = move || {
        app.latest
            .with(|snap| match snap.as_ref().map(|s| s.cache.state) {
                Some(CacheStatus::Warm) => "warm",
                Some(CacheStatus::Cold) => "cold",
                Some(CacheStatus::Expired) => "expired",
                _ => "unknown",
            })
    };

    let cache_status_text = move || {
        let label = match cache_state_attr() {
            "warm" => "有效",
            "cold" => "未建立",
            "expired" => "已过期",
            _ => "未知",
        };
        format!("主会话缓存：{label}")
    };

    let cache_expiry_text = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.cache.expires_at.as_deref())
                .filter(|v| !v.is_empty())
                .map(|exp| format!("缓存到期 {}", time_shanghai(Some(exp))))
                .unwrap_or_default()
        })
    });

    let quota_has_reset = Memo::new(move |_| {
        quota_items
            .get()
            .iter()
            .any(|q| q.reset_at.as_deref().is_some_and(|r| !r.is_empty()))
    });

    let agents_visible = Signal::derive(move || active_page.get() == UsagePage::Agents);

    view! {
        <section
            class="usage-panel surface"
            data-detail-page=move || active_page.get().as_str()
            aria-labelledby="usage-title"
        >
            <div class="section-heading">
                <h2 id="usage-title">"累计用量"</h2>
            </div>
            <div
                id="usage-tabs"
                class="detail-tabs"
                role="tablist"
                aria-label="用量页面"
                hidden=move || tabs_hidden.get()
                on:keydown=on_tabs_keydown
            >
                <button
                    id="usage-overview-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == UsagePage::Overview { "true" } else { "false" }
                    tabindex=move || if active_page.get() == UsagePage::Overview { "0" } else { "-1" }
                    aria-controls="usage-overview-page"
                    data-detail-page="overview"
                    on:click=move |_| show_page(UsagePage::Overview, false)
                >
                    "累计用量"
                </button>
                <button
                    id="usage-quota-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == UsagePage::Quota { "true" } else { "false" }
                    tabindex=move || if active_page.get() == UsagePage::Quota { "0" } else { "-1" }
                    aria-controls="usage-quota-page"
                    data-detail-page="quota"
                    hidden=move || !quota_available.get()
                    on:click=move |_| show_page(UsagePage::Quota, false)
                >
                    "订阅额度"
                </button>
                <button
                    id="usage-agents-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == UsagePage::Agents { "true" } else { "false" }
                    tabindex=move || if active_page.get() == UsagePage::Agents { "0" } else { "-1" }
                    aria-controls="usage-agents-page"
                    data-detail-page="agents"
                    hidden=move || !agents_available.get()
                    on:click=move |_| show_page(UsagePage::Agents, false)
                >
                    "Agent 详情"
                </button>
            </div>
            <div
                id="usage-overview-page"
                role="tabpanel"
                aria-labelledby="usage-overview-tab"
                hidden=move || active_page.get() != UsagePage::Overview
            >
                <div class="metric-pair">
                    <div>
                        <span class="caption">"输入总量"</span>
                        <strong id="input-total" class="number metric-number">
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| count_u64(usage_token_value(&s.totals.all, TokenKey::Input)))
                                        .unwrap_or_else(|| "—".to_owned())
                                })
                            }}
                        </strong>
                    </div>
                    <div>
                        <span class="caption">"输出总量"</span>
                        <strong id="output-total" class="number metric-number">
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| count_u64(usage_token_value(&s.totals.all, TokenKey::Output)))
                                        .unwrap_or_else(|| "—".to_owned())
                                })
                            }}
                        </strong>
                    </div>
                </div>
                <div class="cache-line">
                    <span id="cache-status" class="badge" data-state=cache_state_attr>
                        {cache_status_text}
                    </span>
                    <span>
                        <span class="caption">"累计命中 "</span>
                        <span id="cache-rate" class="number">
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| pct(s.totals.all.hit_rate.map(|r| r * 100.0)))
                                        .unwrap_or_else(|| "—".to_owned())
                                })
                            }}
                        </span>
                    </span>
                </div>
                <p
                    id="cache-expiry"
                    class="cache-expiry"
                    hidden=move || cache_expiry_text.get().is_empty()
                >
                    {move || cache_expiry_text.get()}
                </p>
                <details
                    id="usage-details"
                    class="disclosure"
                    open
                    on:toggle=move |_| app.fit_desktop_detail()
                >
                    <summary>
                        "用量明细"
                        <Icon name="chevron" />
                    </summary>
                    <div class="disclosure-body">
                        <table class="usage">
                            <caption class="sr-only">"主会话、子代理和合计的累计指标"</caption>
                            <thead>
                                <tr>
                                    <th>"指标"</th>
                                    <th>"主会话"</th>
                                    <th id="agents-heading">
                                        {move || {
                                            app.latest.with(|snap| match snap.as_ref() {
                                                Some(s) => format!("子代理 ({})", s.totals.agent_count),
                                                None => "子代理".to_owned(),
                                            })
                                        }}
                                    </th>
                                    <th>"合计"</th>
                                </tr>
                            </thead>
                            <tbody id="usage-rows">
                                {USAGE_ROWS
                                    .iter()
                                    .map(|&(label, key)| {
                                        let cell = move |col: usize| {
                                            app.latest.with(|snap| {
                                                let Some(s) = snap.as_ref() else {
                                                    return ("—".to_owned(), String::new());
                                                };
                                                let totals = match col {
                                                    0 => &s.totals.main,
                                                    1 => &s.totals.agents,
                                                    _ => &s.totals.all,
                                                };
                                                format_usage_cell(totals, key)
                                            })
                                        };
                                        view! {
                                            <tr>
                                                <th scope="row">{label}</th>
                                                <td title=move || cell(0).1>{move || cell(0).0}</td>
                                                <td title=move || cell(1).1>{move || cell(1).0}</td>
                                                <td title=move || cell(2).1>{move || cell(2).0}</td>
                                            </tr>
                                        }
                                    })
                                    .collect_view()}
                            </tbody>
                        </table>
                    </div>
                </details>
            </div>
            <section
                id="usage-quota-page"
                role="tabpanel"
                aria-labelledby="usage-quota-tab"
                hidden=move || active_page.get() != UsagePage::Quota
            >
                <div
                    node_ref=quota_list_ref
                    id="quota-list"
                    class="detail-list"
                    tabindex="0"
                    aria-label="订阅额度"
                >
                    <table class="quota-table">
                        <thead>
                            <tr>
                                <th scope="col">"额度窗口"</th>
                                <th scope="col">"剩余"</th>
                                <th
                                    id="quota-reset-heading"
                                    scope="col"
                                    hidden=move || !quota_has_reset.get()
                                >
                                    "重置时间"
                                </th>
                            </tr>
                        </thead>
                        <tbody id="quota-rows">
                            {move || {
                                let has_reset = quota_has_reset.get();
                                quota_items
                                    .get()
                                    .into_iter()
                                    .map(|limit| {
                                        let window_len = format_window_minutes(limit.window_minutes);
                                        let label = if window_len.is_empty() {
                                            limit.name
                                        } else {
                                            format!("{} · {window_len}", limit.name)
                                        };
                                        let reading = if let Some(p) = limit.remaining_percent {
                                            format!("{}%", format_zh_max2(p))
                                        } else if let Some(a) = limit.remaining_amount {
                                            format_zh_max2(a)
                                        } else {
                                            "—".to_owned()
                                        };
                                        let reset = limit
                                            .reset_at
                                            .as_deref()
                                            .map(|r| time_shanghai(Some(r)))
                                            .unwrap_or_default();
                                        view! {
                                            <tr>
                                                <th scope="row">{label}</th>
                                                <td class="number">{reading}</td>
                                                {has_reset.then(|| view! { <td class="number">{reset}</td> })}
                                            </tr>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </tbody>
                    </table>
                </div>
            </section>
            <section
                id="usage-agents-page"
                role="tabpanel"
                aria-labelledby="usage-agents-tab"
                hidden=move || active_page.get() != UsagePage::Agents
            >
                <DetailLedger
                    id="agent-ledger"
                    section="agents"
                    default_scope="main"
                    page_size=4
                    visible_trigger=agents_visible
                />
            </section>
        </section>
    }
}
