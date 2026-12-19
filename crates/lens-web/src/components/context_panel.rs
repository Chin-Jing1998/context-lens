use lens_types::{Accuracy, ContextView, Segment, UsageThresholds};
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent};

use crate::components::Icon;
use crate::components::detail_ledger::DetailLedger;
use crate::format::{category_name, count_u64, exact_u64, message_kind_name, pct};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextPage {
    Overview,
    Messages,
    Compactions,
}

impl ContextPage {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Messages => "messages",
            Self::Compactions => "compactions",
        }
    }

    fn tab_id(self) -> &'static str {
        match self {
            Self::Overview => "context-overview-tab",
            Self::Messages => "context-messages-tab",
            Self::Compactions => "context-compactions-tab",
        }
    }

    fn page_id(self) -> &'static str {
        match self {
            Self::Overview => "context-overview-page",
            Self::Messages => "context-messages-page",
            Self::Compactions => "context-compactions-page",
        }
    }
}

fn is_visible_segment(seg: &Segment) -> bool {
    seg.tokens.is_some_and(|t| t > 0)
}

#[component]
pub fn ContextPanel() -> impl IntoView {
    let app = expect_context::<AppState>();
    let active_page = RwSignal::new(ContextPage::Overview);

    let segments_ref = NodeRef::<html::Div>::new();
    let tooltip_ref = NodeRef::<html::Div>::new();

    // Reset sub-tab on session change.
    Effect::new(move |prev: Option<u64>| {
        let nonce = app.ledger_clear_nonce.get();
        if prev.is_some() {
            active_page.set(ContextPage::Overview);
        }
        nonce
    });

    let messages_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.context.message_breakdown.as_ref())
                .is_some_and(|list| list.iter().any(|m| m.tokens.is_some_and(|t| t > 0)))
        })
    });

    let compactions_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.insights.as_ref())
                .and_then(|i| i.compactions.as_ref())
                .is_some_and(|c| c.count > 0)
        })
    });

    let tabs_hidden = Memo::new(move |_| {
        let count =
            1 + usize::from(messages_available.get()) + usize::from(compactions_available.get());
        count <= 1
    });

    // If active sub-tab becomes unavailable, fall back to Overview.
    Effect::new(move |_| {
        let cur = active_page.get();
        if (cur == ContextPage::Messages && !messages_available.get())
            || (cur == ContextPage::Compactions && !compactions_available.get())
        {
            active_page.set(ContextPage::Overview);
        }
    });

    let show_page = move |next: ContextPage, focus: bool| {
        let avail = match next {
            ContextPage::Overview => true,
            ContextPage::Messages => messages_available.get_untracked(),
            ContextPage::Compactions => compactions_available.get_untracked(),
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
            let order = |p: ContextPage| match p {
                ContextPage::Overview => 0,
                ContextPage::Messages => 1,
                ContextPage::Compactions => 2,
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
        let mut visible = vec![ContextPage::Overview];
        if messages_available.get_untracked() {
            visible.push(ContextPage::Messages);
        }
        if compactions_available.get_untracked() {
            visible.push(ContextPage::Compactions);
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

    // Position the tooltip whenever active_context_segment or anchor or snapshot updates.
    Effect::new(move |_| {
        let active_id = app.active_context_segment.get();
        let anchor = app.context_segment_anchor.get();
        let _snap = app.latest.get();

        let Some(tooltip) = tooltip_ref.get() else {
            return;
        };
        let Some(track_el) = segments_ref.get() else {
            return;
        };
        let Some(id) = active_id else {
            return;
        };

        let seg_valid = app.latest.with_untracked(|snap| {
            snap.as_ref().is_some_and(|s| {
                s.context
                    .segments
                    .iter()
                    .any(|seg| seg.id.id() == id && is_visible_segment(seg))
            })
        });
        if !seg_valid {
            app.hide_context_segment();
            return;
        }

        let selector = format!("[data-category=\"{id}\"]");
        let Ok(Some(bar_el)) = track_el.query_selector(&selector) else {
            app.hide_context_segment();
            return;
        };
        let track = track_el.get_bounding_client_rect();
        let bounds = bar_el.get_bounding_client_rect();
        if bounds.width() <= 0.0 || track.width() <= 0.0 {
            app.hide_context_segment();
            return;
        }
        let x = (anchor.unwrap_or_else(|| bounds.left() + bounds.width() / 2.0) - track.left())
            .clamp(0.0, track.width());
        let width = tooltip.get_bounding_client_rect().width();
        let left = (x - width / 2.0).clamp(0.0, (track.width() - width).max(0.0));
        let arrow_x = (x - left).clamp(9.0, (width - 9.0).max(9.0));
        let style = HtmlElement::style(&tooltip);
        let _ = style.set_property("left", &format!("{left}px"));
        let _ = style.set_property("--arrow-x", &format!("{arrow_x}px"));
    });

    let primary_percent = Memo::new(move |_| {
        app.latest.with(|snap| {
            let s = snap.as_ref()?;
            if s.session.client == "claude" {
                s.context.window_percent
            } else {
                s.context.percent
            }
        })
    });

    let usage_band = Memo::new(move |_| {
        let p = primary_percent.get()?;
        let th = app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.telemetry.as_ref())
                .and_then(|t| t.usage_thresholds)
                .unwrap_or_else(UsageThresholds::default_bands)
        });
        Some(th.band(p))
    });

    let protected_branch = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.telemetry.as_ref())
                .and_then(|t| t.protected_branch)
                == Some(true)
        })
    });

    let context_title = move || {
        app.latest.with(|snap| match snap.as_ref() {
            Some(s) if s.session.client == "claude" => "上下文窗口",
            Some(s) if s.session.client == "agy" => {
                if s.context.view == ContextView::Model {
                    "上下文窗口"
                } else {
                    "上下文预算"
                }
            }
            _ => "上下文",
        })
    };

    let context_model = Memo::new(move |_| {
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

    let percent_text = move || {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return "—".to_owned();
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
            match primary {
                None => count_u64(c.used_tokens),
                Some(p) => format!("{approx}{}", pct(Some(p))),
            }
        })
    };

    let used_text = move || {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return "—".to_owned();
            };
            let c = &s.context;
            let prefix = if c.window_estimated == Some(true) && c.used_tokens.is_some() {
                "≈"
            } else {
                ""
            };
            format!("{prefix}{}", count_u64(c.used_tokens))
        })
    };

    let limit_tokens = Memo::new(move |_| {
        app.latest.with(|snap| {
            let s = snap.as_ref()?;
            if s.session.client == "claude" {
                s.context.model_tokens
            } else {
                s.context.denominator
            }
        })
    });

    let remaining_text = Memo::new(move |_| {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return String::new();
            };
            let mut parts = Vec::new();
            if let Some(rw) = s.context.remaining_window_tokens {
                parts.push(format!("窗口剩余 {}", exact_u64(rw)));
            }
            if let Some(rc) = s.context.remaining_before_compaction {
                parts.push(format!("距自动压缩 {}", exact_u64(rc)));
            }
            if let Some(turn_tok) = s.telemetry.as_ref().and_then(|t| t.last_turn_tokens) {
                parts.push(format!("上一轮 {}", count_u64(Some(turn_tok))));
            }
            parts.join(" · ")
        })
    });

    let is_claude = Memo::new(move |_| {
        app.latest
            .with(|snap| snap.as_ref().is_some_and(|s| s.session.client == "claude"))
    });

    let budget_info_text = move || {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref().filter(|s| s.session.client == "claude") else {
                return String::new();
            };
            let b = &s.context.budget;
            if b.disabled == Some(true) {
                "自动压缩：关闭".to_owned()
            } else {
                let budget_str = match b.tokens {
                    None => "—".to_owned(),
                    Some(t) => format!(
                        "{}{} tokens",
                        if b.accuracy == Accuracy::Estimated {
                            "≈ "
                        } else {
                            ""
                        },
                        count_u64(Some(t))
                    ),
                };
                format!("压缩预算：{budget_str}")
            }
        })
    };

    let visible_segments = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .map(|s| {
                    s.context
                        .segments
                        .iter()
                        .filter(|seg| is_visible_segment(seg))
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });

    let segments_aria_label = move || {
        let segs = visible_segments.get();
        if segs.is_empty() {
            return "暂无分类数据".to_owned();
        }
        segs.iter()
            .map(|s| {
                format!(
                    "{} {}{} tokens {}",
                    category_name(s.id),
                    if s.accuracy == Accuracy::Estimated {
                        "≈"
                    } else {
                        ""
                    },
                    count_u64(s.tokens),
                    pct(s.percent)
                )
            })
            .collect::<Vec<_>>()
            .join("；")
    };

    let notice_text = Memo::new(move |_| {
        if let Some(override_msg) = app.context_notice_override.get() {
            return override_msg;
        }
        let mut notices = Vec::new();
        if primary_percent.get().is_some_and(|p| p > 100.0) {
            notices.push("已超出当前口径的容量");
        }
        if visible_segments.get().is_empty() {
            notices.push("暂无分类数据");
        }
        notices.join(" · ")
    });

    let active_segment_data = Memo::new(move |_| {
        let id = app.active_context_segment.get()?;
        visible_segments.get().into_iter().find(|s| s.id.id() == id)
    });

    let message_rows_data = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.context.message_breakdown.as_ref())
                .map(|list| {
                    list.iter()
                        .filter(|m| m.tokens.is_some_and(|t| t > 0))
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });

    let compactions_visible = Signal::derive(move || active_page.get() == ContextPage::Compactions);

    view! {
        <section
            class="context-panel surface"
            class:state-caution=move || usage_band.get() == Some("caution")
            class:state-warning=move || usage_band.get() == Some("warning")
            class:state-critical=move || usage_band.get() == Some("critical")
            data-detail-page=move || active_page.get().as_str()
            aria-labelledby="context-title"
        >
            <div class="section-heading">
                <h1 id="context-title">{context_title}</h1>
                <div class="section-heading-meta">
                    <span
                        id="context-protected"
                        class="protected-badge"
                        hidden=move || !protected_branch.get()
                    >
                        "受保护分支"
                    </span>
                    <span
                        id="context-model"
                        class="caption"
                        hidden=move || context_model.get().is_empty()
                        title=move || context_model.get()
                    >
                        {move || context_model.get()}
                    </span>
                </div>
            </div>
            <div class="context-value">
                <strong id="context-percent" class="number hero-number">
                    {percent_text}
                </strong>
                <div class="context-budget">
                    <p class="budget-total">
                        <span id="context-used" class="number">{used_text}</span>
                        <span
                            id="context-capacity"
                            hidden=move || limit_tokens.get().is_none_or(|v| v == 0)
                        >
                            <span class="muted">" / "</span>
                            <span id="context-limit" class="number">
                                {move || count_u64(limit_tokens.get())}
                            </span>
                        </span>
                        <span class="caption">" tokens"</span>
                    </p>
                </div>
            </div>
            <p
                id="context-remaining"
                class="budget-total"
                hidden=move || remaining_text.get().is_empty()
            >
                {move || remaining_text.get()}
            </p>
            <p id="context-budget-info" class="budget-total" hidden=move || !is_claude.get()>
                {budget_info_text}
            </p>
            <div class="context-allocation" hidden=move || visible_segments.get().is_empty()>
                <div
                    node_ref=segments_ref
                    id="segments"
                    class="segments"
                    role="group"
                    aria-label=segments_aria_label
                    on:pointerleave=move |_| {
                        let focused_cat = web_sys::window()
                            .and_then(|w| w.document())
                            .and_then(|d| d.active_element())
                            .and_then(|el| {
                                let parent = el.parent_element()?;
                                if parent.id() == "segments" {
                                    el.get_attribute("data-category")
                                } else {
                                    None
                                }
                            });
                        if let Some(cat) = focused_cat {
                            app.active_context_segment.set(Some(cat));
                            app.context_segment_anchor.set(None);
                        } else {
                            app.hide_context_segment();
                        }
                    }
                    on:keydown=move |ev: KeyboardEvent| {
                        if ev.key() == "Escape" {
                            app.hide_context_segment();
                            ev.stop_propagation();
                        }
                    }
                >
                    <For
                        each=move || visible_segments.get()
                        key=|s| s.id.id()
                        children=move |seg| {
                            let id = seg.id.id();
                            let seg_memo = Memo::new(move |_| {
                                visible_segments
                                    .get()
                                    .into_iter()
                                    .find(|item| item.id.id() == id)
                            });
                            let is_active = move || {
                                app.active_context_segment.get().as_deref() == Some(id)
                            };
                            let bar_style = move || {
                                seg_memo
                                    .get()
                                    .map(|s| {
                                        format!(
                                            "background-color:{};width:{}%",
                                            s.color,
                                            s.percent.unwrap_or(0.0).max(0.0)
                                        )
                                    })
                                    .unwrap_or_default()
                            };
                            let aria_label = move || {
                                seg_memo
                                    .get()
                                    .map(|s| {
                                        let approx = if s.accuracy == Accuracy::Estimated {
                                            "≈"
                                        } else {
                                            ""
                                        };
                                        format!(
                                            "{} {}{} Tokens，{}{}",
                                            category_name(s.id),
                                            approx,
                                            s.tokens.map(exact_u64).unwrap_or_else(|| "—".to_owned()),
                                            approx,
                                            pct(s.percent)
                                        )
                                    })
                                    .unwrap_or_default()
                            };
                            view! {
                                <span
                                    data-category=id
                                    tabindex="0"
                                    role="img"
                                    aria-describedby="context-segment-tooltip"
                                    aria-label=aria_label
                                    style=bar_style
                                    attr:data-active=move || if is_active() { Some("true") } else { None }
                                    on:pointerenter=move |ev| {
                                        app.active_context_segment.set(Some(id.to_owned()));
                                        app.context_segment_anchor.set(Some(f64::from(ev.client_x())));
                                    }
                                    on:pointermove=move |ev| {
                                        app.active_context_segment.set(Some(id.to_owned()));
                                        app.context_segment_anchor.set(Some(f64::from(ev.client_x())));
                                    }
                                    on:focus=move |_| {
                                        app.active_context_segment.set(Some(id.to_owned()));
                                        app.context_segment_anchor.set(None);
                                    }
                                    on:blur=move |_| app.hide_context_segment()
                                    on:click=move |_| {
                                        app.active_context_segment.set(Some(id.to_owned()));
                                        app.context_segment_anchor.set(None);
                                    }
                                />
                            }
                        }
                    />
                </div>
                <div
                    node_ref=tooltip_ref
                    id="context-segment-tooltip"
                    class="segment-tooltip"
                    role="tooltip"
                    hidden=move || active_segment_data.get().is_none()
                >
                    <span class="segment-tooltip-heading">
                        <span
                            id="segment-tooltip-swatch"
                            class="swatch"
                            aria-hidden="true"
                            style:background-color=move || {
                                active_segment_data.get().map(|s| s.color).unwrap_or_default()
                            }
                        />
                        <strong id="segment-tooltip-name">
                            {move || {
                                active_segment_data
                                    .get()
                                    .map(|s| category_name(s.id))
                                    .unwrap_or("")
                            }}
                        </strong>
                    </span>
                    <span class="segment-tooltip-value">
                        <strong id="segment-tooltip-tokens" class="number">
                            {move || {
                                active_segment_data
                                    .get()
                                    .and_then(|s| {
                                        let tok = s.tokens?;
                                        let prefix = if s.accuracy == Accuracy::Estimated {
                                            "≈"
                                        } else {
                                            ""
                                        };
                                        Some(format!("{prefix}{}", exact_u64(tok)))
                                    })
                                    .unwrap_or_default()
                            }}
                        </strong>
                        <span>"Tokens"</span>
                    </span>
                </div>
            </div>
            <p
                id="context-notice"
                class="context-notice"
                role="status"
                hidden=move || notice_text.get().is_empty()
            >
                {move || notice_text.get()}
            </p>
            <div
                id="context-tabs"
                class="detail-tabs"
                role="tablist"
                aria-label="上下文页面"
                hidden=move || tabs_hidden.get()
                on:keydown=on_tabs_keydown
            >
                <button
                    id="context-overview-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == ContextPage::Overview { "true" } else { "false" }
                    tabindex=move || if active_page.get() == ContextPage::Overview { "0" } else { "-1" }
                    aria-controls="context-overview-page"
                    data-detail-page="overview"
                    on:click=move |_| show_page(ContextPage::Overview, false)
                >
                    "分类占用"
                </button>
                <button
                    id="context-messages-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == ContextPage::Messages { "true" } else { "false" }
                    tabindex=move || if active_page.get() == ContextPage::Messages { "0" } else { "-1" }
                    aria-controls="context-messages-page"
                    data-detail-page="messages"
                    hidden=move || !messages_available.get()
                    on:click=move |_| show_page(ContextPage::Messages, false)
                >
                    "对话细分"
                </button>
                <button
                    id="context-compactions-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == ContextPage::Compactions { "true" } else { "false" }
                    tabindex=move || if active_page.get() == ContextPage::Compactions { "0" } else { "-1" }
                    aria-controls="context-compactions-page"
                    data-detail-page="compactions"
                    hidden=move || !compactions_available.get()
                    on:click=move |_| show_page(ContextPage::Compactions, false)
                >
                    "压缩记录"
                </button>
            </div>
            <div
                id="context-overview-page"
                role="tabpanel"
                aria-labelledby="context-overview-tab"
                hidden=move || active_page.get() != ContextPage::Overview
            >
                <details
                    id="context-details"
                    class="disclosure"
                    open
                    hidden=move || visible_segments.get().is_empty()
                    on:toggle=move |_| app.fit_desktop_detail()
                >
                    <summary>
                        "上下文分类"
                        <Icon name="chevron" />
                    </summary>
                    <div class="disclosure-body">
                        <table
                            id="category-table"
                            class="breakdown"
                            hidden=move || visible_segments.get().is_empty()
                        >
                            <caption class="sr-only">"上下文分类、tokens 与占比"</caption>
                            <thead>
                                <tr>
                                    <th>"分类"</th>
                                    <th>"Tokens"</th>
                                    <th>"占比"</th>
                                </tr>
                            </thead>
                            <tbody id="category-rows">
                                <For
                                    each=move || visible_segments.get()
                                    key=|s| s.id.id()
                                    children=move |seg| {
                                        let id = seg.id.id();
                                        let seg_memo = Memo::new(move |_| {
                                            visible_segments
                                                .get()
                                                .into_iter()
                                                .find(|item| item.id.id() == id)
                                        });
                                        let is_active = move || {
                                            app.active_context_segment.get().as_deref() == Some(id)
                                        };
                                        view! {
                                            <tr
                                                attr:data-active=move || if is_active() { Some("true") } else { None }
                                                on:pointerenter=move |_| {
                                                    app.active_context_segment.set(Some(id.to_owned()));
                                                    app.context_segment_anchor.set(None);
                                                }
                                                on:pointerleave=move |_| app.hide_context_segment()
                                            >
                                                <th scope="row">
                                                    <span class="category-summary" data-category=id>
                                                        <span
                                                            class="swatch"
                                                            aria-hidden="true"
                                                            style:background-color=move || {
                                                                seg_memo
                                                                    .get()
                                                                    .map(|s| s.color)
                                                                    .unwrap_or_default()
                                                            }
                                                        />
                                                        <span>
                                                            {move || {
                                                                seg_memo
                                                                    .get()
                                                                    .map(|s| category_name(s.id))
                                                                    .unwrap_or("")
                                                            }}
                                                        </span>
                                                    </span>
                                                </th>
                                                <td title=move || {
                                                    seg_memo
                                                        .get()
                                                        .map(|s| match s.tokens {
                                                            None => "—".to_owned(),
                                                            Some(t) => format!(
                                                                "{}{}",
                                                                if s.accuracy == Accuracy::Estimated {
                                                                    "≈"
                                                                } else {
                                                                    ""
                                                                },
                                                                exact_u64(t)
                                                            ),
                                                        })
                                                        .unwrap_or_else(|| "—".to_owned())
                                                }>
                                                    {move || {
                                                        seg_memo
                                                            .get()
                                                            .map(|s| {
                                                                let prefix = if s.accuracy == Accuracy::Estimated
                                                                    && s.tokens.is_some()
                                                                {
                                                                    "≈"
                                                                } else {
                                                                    ""
                                                                };
                                                                format!("{prefix}{}", count_u64(s.tokens))
                                                            })
                                                            .unwrap_or_else(|| "—".to_owned())
                                                    }}
                                                </td>
                                                <td>
                                                    {move || {
                                                        seg_memo
                                                            .get()
                                                            .map(|s| {
                                                                let prefix = if s.percent.is_some()
                                                                    && s.accuracy == Accuracy::Estimated
                                                                {
                                                                    "≈"
                                                                } else {
                                                                    ""
                                                                };
                                                                format!("{prefix}{}", pct(s.percent))
                                                            })
                                                            .unwrap_or_else(|| "—".to_owned())
                                                    }}
                                                </td>
                                            </tr>
                                        }
                                    }
                                />
                            </tbody>
                        </table>
                    </div>
                </details>
            </div>
            <section
                id="context-messages-page"
                class="message-breakdown-page"
                role="tabpanel"
                aria-labelledby="context-messages-tab"
                hidden=move || active_page.get() != ContextPage::Messages
            >
                <div class="detail-total">
                    <span>"对话占用"</span>
                    <strong id="message-total" class="number">
                        {move || {
                            let items = message_rows_data.get();
                            let sum: u64 = items.iter().filter_map(|m| m.tokens).sum();
                            let approx = if items.iter().any(|m| m.accuracy == Accuracy::Estimated) {
                                "≈"
                            } else {
                                ""
                            };
                            format!("{approx}{}", count_u64(Some(sum)))
                        }}
                    </strong>
                </div>
                <table class="breakdown">
                    <thead>
                        <tr>
                            <th>"内容"</th>
                            <th>"Tokens"</th>
                            <th>"对话占比"</th>
                        </tr>
                    </thead>
                    <tbody id="message-rows">
                        {move || {
                            let items = message_rows_data.get();
                            let sum: u64 = items.iter().filter_map(|m| m.tokens).sum();
                            items
                                .into_iter()
                                .map(|item| {
                                    let approx = if item.accuracy == Accuracy::Estimated {
                                        "≈"
                                    } else {
                                        ""
                                    };
                                    let tok_str = format!("{approx}{}", count_u64(item.tokens));
                                    let pct_str = if sum > 0 {
                                        let ratio = item.tokens.unwrap_or(0) as f64 / sum as f64 * 100.0;
                                        format!("{approx}{}", pct(Some(ratio)))
                                    } else {
                                        "—".to_owned()
                                    };
                                    view! {
                                        <tr>
                                            <th scope="row">{message_kind_name(item.id)}</th>
                                            <td class="number">{tok_str}</td>
                                            <td class="number">{pct_str}</td>
                                        </tr>
                                    }
                                })
                                .collect_view()
                        }}
                    </tbody>
                </table>
            </section>
            <section
                id="context-compactions-page"
                role="tabpanel"
                aria-labelledby="context-compactions-tab"
                hidden=move || active_page.get() != ContextPage::Compactions
            >
                <DetailLedger
                    id="compaction-ledger"
                    section="compactions"
                    default_scope="main"
                    page_size=4
                    visible_trigger=compactions_visible
                />
            </section>
        </section>
    }
}
