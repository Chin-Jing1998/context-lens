use lens_types::{ModelCostEntry, TokenKey};
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;
use web_sys::{HtmlInputElement, HtmlSelectElement, KeyboardEvent, SubmitEvent};

use crate::bridge::attach_auto_scrollbar;
use crate::components::detail_ledger::DetailLedger;
use crate::format::{
    client_name, cost_number, cost_request_time, count_u64, pct, today_iso, usage_token_value,
};
use crate::state::{AppState, CostPage};

#[component]
pub fn CostPanel() -> impl IntoView {
    let app = expect_context::<AppState>();

    let model_scroller_ref = NodeRef::<html::Div>::new();
    let session_scroller_ref = NodeRef::<html::Div>::new();
    let start_input_ref = NodeRef::<html::Input>::new();
    let end_input_ref = NodeRef::<html::Input>::new();

    Effect::new(move |_| {
        if let Some(el) = model_scroller_ref.get() {
            attach_auto_scrollbar(&el);
        }
        if let Some(el) = session_scroller_ref.get() {
            attach_auto_scrollbar(&el);
        }
    });

    let requests_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .is_some_and(|s| s.has_request_details == Some(true))
        })
    });

    let on_tabs_keydown = move |ev: KeyboardEvent| {
        let key = ev.key();
        if !matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
            return;
        }
        ev.prevent_default();
        let mut visible = vec![CostPage::Current, CostPage::Query];
        if requests_available.get_untracked() {
            visible.push(CostPage::Requests);
        }
        let cur = app.active_cost_page.get_untracked();
        let idx = visible.iter().position(|&p| p == cur).unwrap_or(0);
        let len = visible.len();
        let next_idx = match key.as_str() {
            "Home" => 0,
            "End" => len.saturating_sub(1),
            "ArrowRight" => (idx + 1) % len,
            _ => (idx + len - 1) % len,
        };
        if let Some(&target) = visible.get(next_idx) {
            app.show_cost_page(target, true);
        }
    };

    let current_model = Memo::new(move |_| {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return String::new();
            };
            if let Some(name) = s.session.model_name.as_deref().filter(|v| !v.is_empty()) {
                return name.to_owned();
            }
            if !s.session.model.is_empty() && s.session.model != "unknown" {
                return s.session.model.clone();
            }
            if let Some(sel) = s
                .session
                .selected_model
                .as_deref()
                .filter(|v| !v.is_empty())
            {
                return format!("所选模型 {sel}");
            }
            String::new()
        })
    });

    let is_cumulative = Memo::new(move |_| app.cost_period.get() == "all");

    let filtered_models = Memo::new(move |_| {
        let cumulative = is_cumulative.get();
        app.cost_report.with(|rep| {
            let Some(data) = rep.as_ref() else {
                return Vec::<ModelCostEntry>::new();
            };
            let mut items: Vec<ModelCostEntry> = data
                .models
                .iter()
                .filter(|item| {
                    item.cumulative.requests > 0
                        && (cumulative || item.period.requests > 0 || !item.period.complete)
                })
                .cloned()
                .collect();
            items.sort_by(|a, b| {
                let amt_a = if cumulative {
                    a.cumulative.amount.unwrap_or(-1.0)
                } else {
                    a.period.amount.unwrap_or(-1.0)
                };
                let amt_b = if cumulative {
                    b.cumulative.amount.unwrap_or(-1.0)
                } else {
                    b.period.amount.unwrap_or(-1.0)
                };
                amt_b.total_cmp(&amt_a).then_with(|| a.model.cmp(&b.model))
            });
            items
        })
    });

    let sessions_available = Memo::new(move |_| {
        app.cost_report.with(|rep| {
            rep.as_ref()
                .is_some_and(|r| !r.loading && r.session_count > 0)
        })
    });

    let showing_sessions =
        Memo::new(move |_| sessions_available.get() && app.cost_breakdown.get() == "sessions");

    let range_text = Memo::new(move |_| {
        let cumulative = is_cumulative.get();
        app.cost_report.with(|rep| {
            let Some(data) = rep.as_ref() else {
                return String::new();
            };
            if cumulative {
                format!("截至 {}", data.range.end)
            } else if data.range.start == data.range.end {
                data.range.end.clone()
            } else {
                format!("{} — {}", data.range.start, data.range.end)
            }
        })
    });

    let cost_status_text = Memo::new(move |_| {
        if let Some(err) = app.cost_error.get() {
            return err;
        }
        let report_loading = app
            .cost_report
            .with(|rep| rep.as_ref().is_none_or(|r| r.loading));
        if report_loading {
            "读取费用记录…".to_owned()
        } else if filtered_models.get().is_empty() {
            "暂无费用记录".to_owned()
        } else {
            String::new()
        }
    });

    let cost_status_hidden = Memo::new(move |_| {
        if app.cost_error.get().is_some() {
            return false;
        }
        let loaded = app
            .cost_report
            .with(|rep| rep.as_ref().is_some_and(|r| !r.loading));
        loaded && !filtered_models.get().is_empty()
    });

    let model_table_hidden = Memo::new(move |_| {
        let loading = app
            .cost_report
            .with(|rep| rep.as_ref().is_none_or(|r| r.loading));
        loading || filtered_models.get().is_empty()
    });

    let move_cost_page = move |delta: i64| {
        let next = app.cost_report.with_untracked(|rep| {
            let r = rep.as_ref()?;
            let candidate = r.page as i64 + delta;
            if candidate < 1 || candidate > r.pages as i64 {
                None
            } else {
                Some(candidate as u64)
            }
        });
        let Some(target) = next else {
            return;
        };
        app.cost_session_page.set(target);
        if let Some(el) = session_scroller_ref.get_untracked() {
            el.set_scroll_top(0);
        }
        spawn_local(async move {
            app.refresh_costs(true).await;
        });
    };

    let on_dates_submit = move |ev: SubmitEvent| {
        ev.prevent_default();
        let start_el = start_input_ref.get_untracked();
        let end_el = end_input_ref.get_untracked();
        let (Some(start), Some(end)) = (start_el, end_el) else {
            return;
        };
        let error = if !start.check_validity() || !end.check_validity() {
            "请选择有效的起止日期"
        } else if start.value() > end.value() {
            "开始日期不能晚于结束日期"
        } else {
            ""
        };
        app.cost_date_error.set(error.to_owned());
        if error.is_empty() {
            app.change_cost_filter();
        }
    };

    let requests_visible = Signal::derive(move || app.active_cost_page.get() == CostPage::Requests);

    view! {
        <section class="cost-panel surface" aria-labelledby="cost-title">
            <h2 id="cost-title" class="sr-only">"API 费用"</h2>
            <div
                id="cost-tabs"
                class="cost-tabs"
                role="tablist"
                aria-label="费用页面"
                on:keydown=on_tabs_keydown
            >
                <button
                    id="cost-current-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.active_cost_page.get() == CostPage::Current { "true" } else { "false" }
                    tabindex=move || if app.active_cost_page.get() == CostPage::Current { "0" } else { "-1" }
                    aria-controls="cost-current-page"
                    data-cost-page="current"
                    on:click=move |_| app.show_cost_page(CostPage::Current, false)
                >
                    "当前会话"
                </button>
                <button
                    id="cost-query-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.active_cost_page.get() == CostPage::Query { "true" } else { "false" }
                    tabindex=move || if app.active_cost_page.get() == CostPage::Query { "0" } else { "-1" }
                    aria-controls="cost-query-page"
                    data-cost-page="query"
                    on:click=move |_| app.show_cost_page(CostPage::Query, false)
                >
                    "累计查询"
                </button>
                <button
                    id="cost-requests-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if app.active_cost_page.get() == CostPage::Requests { "true" } else { "false" }
                    tabindex=move || if app.active_cost_page.get() == CostPage::Requests { "0" } else { "-1" }
                    aria-controls="cost-requests-page"
                    data-cost-page="requests"
                    hidden=move || !requests_available.get()
                    on:click=move |_| app.show_cost_page(CostPage::Requests, false)
                >
                    "逐请求账单"
                </button>
            </div>
            <div class="cost-pages">
                <section
                    id="cost-current-page"
                    class="cost-current-page"
                    role="tabpanel"
                    aria-labelledby="cost-current-tab"
                    hidden=move || app.active_cost_page.get() != CostPage::Current
                >
                    <div class="cost-current-hero">
                        <strong
                            id="cost"
                            class="cost-value"
                            class:number=move || {
                                app.latest
                                    .with(|snap| snap.as_ref().is_none_or(|s| s.cost.amount.is_some()))
                            }
                            title=move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .and_then(|s| s.cost.amount.map(|a| format!("{a} {}", s.cost.currency)))
                                        .unwrap_or_default()
                                })
                            }
                        >
                            {move || {
                                app.latest.with(|snap| {
                                    let Some(s) = snap.as_ref() else {
                                        return "—".to_owned();
                                    };
                                    if s.cost.amount.is_none() && !s.cost.unpriced_models.is_empty() {
                                        "未定价".to_owned()
                                    } else {
                                        cost_number(
                                            s.cost.amount,
                                            s.cost.complete,
                                            !s.cost.unpriced_models.is_empty(),
                                            Some(&s.cost.currency),
                                        )
                                    }
                                })
                            }}
                        </strong>
                        <span id="cost-current-currency" class="caption">
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| s.cost.currency.clone())
                                        .unwrap_or_else(|| "—".to_owned())
                                })
                            }}
                        </span>
                    </div>
                    <div class="cost-session-identity">
                        <strong
                            id="cost-session-title"
                            title=move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| {
                                            s.session
                                                .title
                                                .as_deref()
                                                .filter(|v| !v.is_empty())
                                                .unwrap_or(&s.session.id)
                                                .to_owned()
                                        })
                                        .unwrap_or_default()
                                })
                            }
                        >
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| {
                                            s.session
                                                .title
                                                .as_deref()
                                                .filter(|v| !v.is_empty())
                                                .unwrap_or(&s.session.id)
                                                .to_owned()
                                        })
                                        .unwrap_or_else(|| "暂无活跃对话".to_owned())
                                })
                            }}
                        </strong>
                        <div>
                            <span
                                id="cost-session-model"
                                title=move || {
                                    app.latest.with(|snap| {
                                        snap.as_ref()
                                            .map(|s| s.session.model.clone())
                                            .unwrap_or_default()
                                    })
                                }
                            >
                                {move || {
                                    let m = current_model.get();
                                    if m.is_empty() { "—".to_owned() } else { m }
                                }}
                            </span>
                            <span id="cost-session-client">
                                {move || {
                                    app.latest.with(|snap| match snap.as_ref() {
                                        Some(s) => client_name(
                                            s.session.agent.as_deref().unwrap_or(&s.session.client),
                                        )
                                        .to_owned(),
                                        None => "—".to_owned(),
                                    })
                                }}
                            </span>
                        </div>
                    </div>
                    <div class="metric-pair cost-current-metrics">
                        <div>
                            <span class="caption">"输入总量"</span>
                            <strong id="cost-session-input" class="number">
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
                            <strong id="cost-session-output" class="number">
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
                    <dl class="cost-session-facts">
                        <div>
                            <dt>"未缓存输入"</dt>
                            <dd id="cost-session-uncached" class="number">
                                {move || {
                                    app.latest.with(|snap| {
                                        snap.as_ref()
                                            .map(|s| count_u64(s.totals.all.uncached_input))
                                            .unwrap_or_else(|| "—".to_owned())
                                    })
                                }}
                            </dd>
                        </div>
                        <div>
                            <dt>"缓存读取"</dt>
                            <dd id="cost-session-cache-read" class="number">
                                {move || {
                                    app.latest.with(|snap| {
                                        snap.as_ref()
                                            .map(|s| count_u64(usage_token_value(&s.totals.all, TokenKey::CacheRead)))
                                            .unwrap_or_else(|| "—".to_owned())
                                    })
                                }}
                            </dd>
                        </div>
                        <div>
                            <dt>"请求次数"</dt>
                            <dd id="cost-session-requests" class="number">
                                {move || {
                                    app.latest.with(|snap| {
                                        snap.as_ref()
                                            .map(|s| count_u64(s.totals.all.requests))
                                            .unwrap_or_else(|| "—".to_owned())
                                    })
                                }}
                            </dd>
                        </div>
                        <div>
                            <dt>"缓存命中"</dt>
                            <dd id="cost-session-hit" class="number">
                                {move || {
                                    app.latest.with(|snap| {
                                        snap.as_ref()
                                            .map(|s| pct(s.totals.all.hit_rate.map(|r| r * 100.0)))
                                            .unwrap_or_else(|| "—".to_owned())
                                    })
                                }}
                            </dd>
                        </div>
                    </dl>
                </section>

                <section
                    id="cost-query-page"
                    class="cost-query-page"
                    role="tabpanel"
                    aria-labelledby="cost-query-tab"
                    hidden=move || app.active_cost_page.get() != CostPage::Query
                >
                    <div class="cost-query-controls">
                        <label class="sr-only" for="cost-periods">"费用日期区间"</label>
                        <select
                            id="cost-periods"
                            aria-label="费用日期区间"
                            attr:aria-busy=move || if app.cost_busy.get() { Some("true") } else { None }
                            prop:value=move || app.cost_period.get()
                            on:change=move |ev| {
                                if let Some(sel) = ev
                                    .target()
                                    .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
                                {
                                    app.select_cost_period(sel.value());
                                }
                            }
                        >
                            <option value="all">"累计"</option>
                            <option value="today">"当天"</option>
                            <option value="week">"本周"</option>
                            <option value="7d">"近 7 天"</option>
                            <option value="14d">"近 14 天"</option>
                            <option value="month">"本月"</option>
                            <option value="quarter">"本季度"</option>
                            <option value="year">"本年"</option>
                            <option value="custom">"自定义"</option>
                        </select>
                        <label class="sr-only" for="cost-tool">"Agent 工具"</label>
                        <select
                            id="cost-tool"
                            aria-label="Agent 工具"
                            prop:value=move || app.cost_tool.get()
                            on:change=move |ev| {
                                if let Some(sel) = ev
                                    .target()
                                    .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
                                {
                                    app.cost_tool.set(sel.value());
                                    app.change_cost_filter();
                                }
                            }
                        >
                            <option value="" selected=move || app.cost_tool.get().is_empty()>"全部工具"</option>
                            {move || {
                                let selected_tool = app.cost_tool.get();
                                app.cost_report.with(|rep| {
                                    rep.as_ref()
                                        .map(|r| {
                                            r.tools
                                                .iter()
                                                .map(|t| {
                                                    let id = t.id.clone();
                                                    let is_sel = selected_tool == id;
                                                    let name = t.name.clone();
                                                    view! { <option value=id selected=is_sel>{name}</option> }
                                                })
                                                .collect_view()
                                        })
                                })
                            }}
                        </select>
                    </div>
                    <div class="cost-range-slot">
                        <form
                            id="cost-dates"
                            class="cost-dates"
                            novalidate
                            hidden=move || app.cost_period.get() != "custom"
                            on:submit=on_dates_submit
                        >
                            <label>
                                <span class="sr-only">"开始日期"</span>
                                <input
                                    node_ref=start_input_ref
                                    id="cost-start"
                                    type="date"
                                    aria-label="开始日期"
                                    max=today_iso
                                    required
                                    prop:value=move || app.cost_start.get()
                                    on:input=move |ev| {
                                        if let Some(inp) = ev
                                            .target()
                                            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                        {
                                            app.cost_start.set(inp.value());
                                            app.cost_date_error.set(String::new());
                                        }
                                    }
                                />
                            </label>
                            <label>
                                <span class="sr-only">"结束日期"</span>
                                <input
                                    node_ref=end_input_ref
                                    id="cost-end"
                                    type="date"
                                    aria-label="结束日期"
                                    max=today_iso
                                    required
                                    prop:value=move || app.cost_end.get()
                                    on:input=move |ev| {
                                        if let Some(inp) = ev
                                            .target()
                                            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                        {
                                            app.cost_end.set(inp.value());
                                            app.cost_date_error.set(String::new());
                                        }
                                    }
                                />
                            </label>
                            <button type="submit">"查询"</button>
                        </form>
                        <p
                            id="cost-range"
                            class="cost-range"
                            hidden=move || !app.cost_date_error.get().is_empty()
                        >
                            {move || range_text.get()}
                        </p>
                        <p
                            id="cost-date-error"
                            class="field-error"
                            role="alert"
                            hidden=move || app.cost_date_error.get().is_empty()
                        >
                            {move || app.cost_date_error.get()}
                        </p>
                    </div>
                    <div class="cost-query-total">
                        <span class="caption">"查询合计"</span>
                        <strong id="cost-period-total" class="number">
                            {move || {
                                let cumulative = is_cumulative.get();
                                app.cost_report.with(|rep| {
                                    let Some(data) = rep.as_ref().filter(|r| !r.loading) else {
                                        return "—".to_owned();
                                    };
                                    let amt = if cumulative {
                                        &data.totals.cumulative
                                    } else {
                                        &data.totals.period
                                    };
                                    cost_number(
                                        amt.amount,
                                        amt.complete,
                                        amt.unpriced == Some(true),
                                        Some(&data.currency),
                                    )
                                })
                            }}
                        </strong>
                    </div>
                    <div class="cost-model-heading">
                        <strong id="cost-breakdown-heading">
                            {move || if showing_sessions.get() { "会话费用" } else { "模型费用" }}
                        </strong>
                        <select
                            id="cost-breakdown"
                            aria-label="费用分类"
                            hidden=move || !sessions_available.get()
                            prop:value=move || app.cost_breakdown.get()
                            on:change=move |ev| {
                                if let Some(sel) = ev
                                    .target()
                                    .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
                                {
                                    app.cost_breakdown.set(sel.value());
                                    app.fit_desktop_detail();
                                }
                            }
                        >
                            <option value="models">"按模型"</option>
                            <option value="sessions">"按会话"</option>
                        </select>
                        <span>
                            <span id="cost-model-count">
                                {move || {
                                    if showing_sessions.get() {
                                        app.cost_report.with(|rep| {
                                            rep.as_ref()
                                                .map(|r| format!("{} 个会话", count_u64(Some(r.session_count))))
                                                .unwrap_or_else(|| "—".to_owned())
                                        })
                                    } else {
                                        let loading = app
                                            .cost_report
                                            .with(|rep| rep.as_ref().is_none_or(|r| r.loading));
                                        if loading {
                                            "—".to_owned()
                                        } else {
                                            format!("{} 个模型", filtered_models.get().len())
                                        }
                                    }
                                }}
                            </span>
                            <span id="cost-query-currency">
                                {move || {
                                    app.cost_report.with(|rep| {
                                        rep.as_ref()
                                            .map(|r| r.currency.clone())
                                            .unwrap_or_else(|| "—".to_owned())
                                    })
                                }}
                            </span>
                        </span>
                    </div>
                    <div
                        node_ref=model_scroller_ref
                        id="model-cost-details"
                        class="cost-model-scroller"
                        tabindex="0"
                        role="region"
                        aria-label="模型费用列表"
                        hidden=move || showing_sessions.get()
                    >
                        <p
                            id="cost-status"
                            class="context-notice"
                            role="status"
                            hidden=move || cost_status_hidden.get()
                        >
                            {move || cost_status_text.get()}
                        </p>
                        <table
                            id="model-cost-table"
                            class="cost-table"
                            hidden=move || model_table_hidden.get()
                        >
                            <caption class="sr-only">"查询区间内每个模型的 API 费用"</caption>
                            <thead>
                                <tr>
                                    <th scope="col">"模型"</th>
                                    <th scope="col">"费用"</th>
                                </tr>
                            </thead>
                            <tbody id="model-cost-rows">
                                {move || {
                                    let cumulative = is_cumulative.get();
                                    let currency = app.cost_report.with(|rep| {
                                        rep.as_ref().map(|r| r.currency.clone()).unwrap_or_default()
                                    });
                                    filtered_models
                                        .get()
                                        .into_iter()
                                        .map(|item| {
                                            let amt = if cumulative {
                                                item.cumulative
                                            } else {
                                                item.period
                                            };
                                            let val_text = cost_number(
                                                amt.amount,
                                                amt.complete,
                                                amt.unpriced == Some(true),
                                                None,
                                            );
                                            let title = amt
                                                .amount
                                                .map(|a| format!("{a} {currency}"))
                                                .unwrap_or_default();
                                            view! {
                                                <tr>
                                                    <th scope="row">{item.model}</th>
                                                    <td title=title>{val_text}</td>
                                                </tr>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </tbody>
                        </table>
                    </div>
                    <div
                        id="session-cost-details"
                        class="session-cost-details"
                        hidden=move || !showing_sessions.get()
                    >
                        <div
                            node_ref=session_scroller_ref
                            id="session-cost-list"
                            class="cost-model-scroller"
                            tabindex="0"
                            role="region"
                            aria-label="会话费用列表"
                        >
                            <table class="cost-table session-cost-table">
                                <thead>
                                    <tr>
                                        <th scope="col">"会话"</th>
                                        <th
                                            id="session-period-heading"
                                            scope="col"
                                            hidden=move || is_cumulative.get()
                                        >
                                            "当期"
                                        </th>
                                        <th scope="col">"累计"</th>
                                    </tr>
                                </thead>
                                <tbody id="session-cost-rows">
                                    {move || {
                                        let cumulative = is_cumulative.get();
                                        let sessions = app.cost_report.with(|rep| {
                                            rep.as_ref().map(|r| r.sessions.clone()).unwrap_or_default()
                                        });
                                        sessions
                                            .into_iter()
                                            .map(|session| {
                                                let recorded = session
                                                    .title
                                                    .as_deref()
                                                    .map(str::trim)
                                                    .filter(|t| !t.is_empty() && *t != "未命名对话");
                                                let display_title =
                                                    recorded.unwrap_or(&session.id).to_owned();
                                                let title_attr = if display_title == session.id {
                                                    session.id.clone()
                                                } else {
                                                    format!("{display_title}\n{}", session.id)
                                                };
                                                let reading = if cumulative {
                                                    &session.cumulative
                                                } else {
                                                    &session.period
                                                };
                                                let time_str = cost_request_time(&session.last_at);
                                                let mut meta = vec![
                                                    session.tool_name.clone(),
                                                    format!("{} 次请求", count_u64(Some(reading.requests))),
                                                ];
                                                if !time_str.is_empty() {
                                                    meta.push(time_str);
                                                }
                                                let period_cell = if session.period.amount.is_some() {
                                                    cost_number(
                                                        session.period.amount,
                                                        session.period.complete,
                                                        session.period.unpriced == Some(true),
                                                        None,
                                                    )
                                                } else {
                                                    String::new()
                                                };
                                                let cum_cell = if session.cumulative.amount.is_some() {
                                                    cost_number(
                                                        session.cumulative.amount,
                                                        session.cumulative.complete,
                                                        session.cumulative.unpriced == Some(true),
                                                        None,
                                                    )
                                                } else {
                                                    String::new()
                                                };
                                                view! {
                                                    <tr>
                                                        <th scope="row">
                                                            <strong title=title_attr>{display_title}</strong>
                                                            <span>{meta.join(" · ")}</span>
                                                        </th>
                                                        {(!cumulative).then(|| view! { <td>{period_cell}</td> })}
                                                        <td>{cum_cell}</td>
                                                    </tr>
                                                }
                                            })
                                            .collect_view()
                                    }}
                                </tbody>
                            </table>
                        </div>
                        <div
                            id="session-cost-pager"
                            class="detail-pager"
                            hidden=move || {
                                app.cost_report
                                    .with(|rep| rep.as_ref().is_none_or(|r| r.pages <= 1))
                            }
                        >
                            <button
                                id="session-cost-previous"
                                type="button"
                                aria-label="上一页会话费用"
                                disabled=move || {
                                    app.cost_busy.get()
                                        || app
                                            .cost_report
                                            .with(|rep| rep.as_ref().is_none_or(|r| r.page <= 1))
                                }
                                on:click=move |_| move_cost_page(-1)
                            >
                                "上一页"
                            </button>
                            <span id="session-cost-position" class="number">
                                {move || {
                                    app.cost_report.with(|rep| {
                                        rep.as_ref()
                                            .map(|r| format!("{} / {}", r.page, r.pages))
                                            .unwrap_or_default()
                                    })
                                }}
                            </span>
                            <button
                                id="session-cost-next"
                                type="button"
                                aria-label="下一页会话费用"
                                disabled=move || {
                                    app.cost_busy.get()
                                        || app.cost_report.with(|rep| {
                                            rep.as_ref().is_none_or(|r| r.page >= r.pages)
                                        })
                                }
                                on:click=move |_| move_cost_page(1)
                            >
                                "下一页"
                            </button>
                        </div>
                    </div>
                </section>

                <section
                    id="cost-requests-page"
                    class="cost-requests-page"
                    role="tabpanel"
                    aria-labelledby="cost-requests-tab"
                    hidden=move || app.active_cost_page.get() != CostPage::Requests
                >
                    <DetailLedger
                        id="request-ledger"
                        section="requests"
                        default_scope="all"
                        page_size=4
                        visible_trigger=requests_visible
                    />
                </section>
            </div>
            <div class="cost-page-footer">
                <button
                    id="configure-prices"
                    class="text-button"
                    type="button"
                    on:click=move |_| app.open_settings(true, Some("configure-prices"))
                >
                    "设置价格"
                </button>
            </div>
        </section>
    }
}
