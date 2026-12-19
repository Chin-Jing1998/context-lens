use std::collections::HashSet;

use lens_types::{ActivityAction, ActivityKind, ActivityScope, ActivitySummary};
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent};

use crate::bridge::{animate_slide, attach_auto_scrollbar, reduced_motion_active};
use crate::components::detail_ledger::DetailLedger;
use crate::format::{
    activity_status_label, activity_status_str, count_u64, elapsed_ms, local_time,
};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivityPage {
    Groups,
    Recent,
}

fn kind_str(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Commands => "commands",
        ActivityKind::Skills => "skills",
        ActivityKind::Mcp => "mcp",
    }
}

fn kind_name(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Commands => "命令行",
        ActivityKind::Skills => "技能",
        ActivityKind::Mcp => "MCP",
    }
}

fn kind_unit(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Commands => "次执行",
        ActivityKind::Skills => "次调用 / 读取",
        ActivityKind::Mcp => "次调用",
    }
}

fn kind_secondary_label(kind: ActivityKind) -> &'static str {
    match kind {
        ActivityKind::Skills => "技能数",
        ActivityKind::Commands | ActivityKind::Mcp => "累计耗时",
    }
}

fn extract_activity(
    snap: &Option<lens_types::HudSnapshot>,
    kind: ActivityKind,
) -> Option<(ActivitySummary, bool)> {
    let act = snap.as_ref()?.activity.as_ref()?;
    let summary = match kind {
        ActivityKind::Commands => act.commands.clone(),
        ActivityKind::Skills => act.skills.clone(),
        ActivityKind::Mcp => act.mcp.clone(),
    };
    Some((summary, act.complete))
}

#[component]
fn ActivityCard(kind: ActivityKind) -> impl IntoView {
    let app = expect_context::<AppState>();
    let k_str = kind_str(kind);
    let k_name = kind_name(kind);
    let page = RwSignal::new(ActivityPage::Groups);
    let list_ref = NodeRef::<html::Div>::new();

    Effect::new(move |_| {
        if let Some(el) = list_ref.get() {
            attach_auto_scrollbar(&el);
        }
    });

    let groups_tab_id = match kind {
        ActivityKind::Commands => "commands-groups",
        ActivityKind::Skills => "skills-groups",
        ActivityKind::Mcp => "mcp-groups",
    };
    let recent_tab_id = match kind {
        ActivityKind::Commands => "commands-recent",
        ActivityKind::Skills => "skills-recent",
        ActivityKind::Mcp => "mcp-recent",
    };
    let list_id = match kind {
        ActivityKind::Commands => "commands-list",
        ActivityKind::Skills => "skills-list",
        ActivityKind::Mcp => "mcp-list",
    };
    let history_id = match kind {
        ActivityKind::Commands => "commands-history",
        ActivityKind::Skills => "skills-history",
        ActivityKind::Mcp => "mcp-history",
    };
    let title_id = match kind {
        ActivityKind::Commands => "commands-title",
        ActivityKind::Skills => "skills-title",
        ActivityKind::Mcp => "mcp-title",
    };
    let panel_class = format!("activity-panel surface {k_str}-panel");
    let tablist_aria = format!("{k_name}统计视图");

    let switch_page = move |next: ActivityPage, focus: bool| {
        if page.get_untracked() == next {
            return;
        }
        page.set(next);
        if focus && let Some(doc) = web_sys::window().and_then(|w| w.document()) {
            let tid = if next == ActivityPage::Groups {
                groups_tab_id
            } else {
                recent_tab_id
            };
            if let Some(el) = doc
                .get_element_by_id(tid)
                .and_then(|e| e.dyn_into::<HtmlElement>().ok())
            {
                let _ = el.focus();
            }
        }
        if let Some(list_el) = list_ref.get_untracked() {
            list_el.set_scroll_top(0);
            app.local.with_value(|cell| {
                if let Some(prev) = cell.borrow_mut().activity_animations.remove(k_str) {
                    prev.cancel();
                }
            });
            let motion = app.ui_style.get_untracked().motion;
            if !reduced_motion_active(motion)
                && let Some(anim) =
                    animate_slide(&list_el, 0.0, "translateY(3px)", "none", 180.0, "ease-out")
            {
                app.local.with_value(|cell| {
                    cell.borrow_mut().activity_animations.insert(k_str, anim);
                });
            }
        }
    };

    let on_tabs_keydown = move |ev: KeyboardEvent| {
        let key = ev.key();
        if !matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
            return;
        }
        ev.prevent_default();
        let next = match key.as_str() {
            "Home" => ActivityPage::Groups,
            "End" => ActivityPage::Recent,
            _ => {
                if page.get_untracked() == ActivityPage::Groups {
                    ActivityPage::Recent
                } else {
                    ActivityPage::Groups
                }
            }
        };
        switch_page(next, true);
    };

    let activity_data = Memo::new(move |_| app.latest.with(|snap| extract_activity(snap, kind)));

    let is_history = Signal::derive(move || page.get() == ActivityPage::Recent);
    let history_hidden = Signal::derive(move || page.get() != ActivityPage::Recent);

    let total_text = move || {
        activity_data.with(|opt| match opt {
            Some((data, complete)) if data.total > 0 || *complete => {
                format!(
                    "{}{}",
                    if *complete { "" } else { "≥" },
                    count_u64(Some(data.total))
                )
            }
            _ => "—".to_owned(),
        })
    };

    let secondary_text = move || {
        activity_data.with(|opt| match opt {
            None => "—".to_owned(),
            Some((data, _)) => {
                if kind == ActivityKind::Skills {
                    let unique: HashSet<&str> =
                        data.groups.iter().map(|g| g.name.as_str()).collect();
                    count_u64(Some(unique.len() as u64))
                } else {
                    elapsed_ms(data.duration_ms, data.duration_complete)
                }
            }
        })
    };

    let metrics_items = Memo::new(move |_| {
        activity_data.with(|opt| {
            let data = opt.as_ref().map(|(d, _)| d);
            let mut items: Vec<(&'static str, Option<u64>, &'static str)> =
                if kind == ActivityKind::Skills {
                    vec![
                        ("显式调用", data.map(|d| d.invoked), ""),
                        ("技能读取", data.map(|d| d.reads), ""),
                        ("失败", data.map(|d| d.failed), "failed"),
                    ]
                } else {
                    vec![
                        ("成功", data.map(|d| d.succeeded), "succeeded"),
                        ("失败", data.map(|d| d.failed), "failed"),
                        ("运行中", data.map(|d| d.running), "running"),
                    ]
                };
            if let Some(d) = data
                && d.rejected > 0
            {
                items.push(("已拒绝", Some(d.rejected), "rejected"));
            }
            if kind != ActivityKind::Skills
                && let Some(d) = data
                && d.unknown > 0
            {
                items.push(("结果未知", Some(d.unknown), "unknown"));
            }
            items
        })
    });

    let empty_text = move || {
        if app.latest.with(Option::is_none) {
            "等待会话记录"
        } else if activity_data.with(Option::is_none) {
            "暂无调用数据"
        } else if kind == ActivityKind::Skills {
            "暂无技能调用或读取记录"
        } else {
            "暂无执行记录"
        }
    };

    let has_rows = Memo::new(move |_| {
        activity_data.with(|opt| match (opt, page.get()) {
            (Some((data, _)), ActivityPage::Groups) => !data.groups.is_empty(),
            (Some((data, _)), ActivityPage::Recent) => !data.recent.is_empty(),
            _ => false,
        })
    });

    view! {
        <section class=panel_class data-kind=k_str aria-labelledby=title_id>
            <div class="activity-heading">
                <h2 id=title_id>{k_name}</h2>
                <span class="activity-scope caption">"当前会话"</span>
            </div>
            <div class="activity-hero">
                <div>
                    <strong class="activity-total number">{total_text}</strong>
                    <span class="activity-unit caption">{kind_unit(kind)}</span>
                </div>
                <div class="activity-secondary">
                    <span class="caption">{kind_secondary_label(kind)}</span>
                    <strong class="number">{secondary_text}</strong>
                </div>
            </div>
            <dl class="activity-metrics">
                {move || {
                    metrics_items
                        .get()
                        .into_iter()
                        .map(|(name, value, status)| {
                            let state_attr = if value.is_some_and(|v| v > 0) {
                                status
                            } else {
                                ""
                            };
                            view! {
                                <div data-state=state_attr>
                                    <dt>{name}</dt>
                                    <dd class="number">{count_u64(value)}</dd>
                                </div>
                            }
                        })
                        .collect_view()
                }}
            </dl>
            <div
                class="activity-tabs segmented"
                role="tablist"
                aria-label=tablist_aria
                on:keydown=on_tabs_keydown
            >
                <button
                    id=groups_tab_id
                    type="button"
                    role="tab"
                    aria-selected=move || if page.get() == ActivityPage::Groups { "true" } else { "false" }
                    tabindex=move || if page.get() == ActivityPage::Groups { "0" } else { "-1" }
                    aria-controls=list_id
                    data-page="groups"
                    on:click=move |_| switch_page(ActivityPage::Groups, false)
                >
                    "分类统计"
                </button>
                <button
                    id=recent_tab_id
                    type="button"
                    role="tab"
                    aria-selected=move || if page.get() == ActivityPage::Recent { "true" } else { "false" }
                    tabindex=move || if page.get() == ActivityPage::Recent { "0" } else { "-1" }
                    aria-controls=history_id
                    data-page="recent"
                    on:click=move |_| switch_page(ActivityPage::Recent, false)
                >
                    "调用记录"
                </button>
            </div>
            <div
                node_ref=list_ref
                id=list_id
                class="activity-list"
                tabindex="0"
                role="tabpanel"
                aria-labelledby=move || {
                    if page.get() == ActivityPage::Groups {
                        groups_tab_id
                    } else {
                        recent_tab_id
                    }
                }
                hidden=move || page.get() == ActivityPage::Recent
            >
                <p class="activity-empty" role="status" hidden=move || has_rows.get()>
                    {empty_text}
                </p>
                <div class="activity-rows">
                    {move || {
                        let cur_page = page.get();
                        activity_data.with(|opt| {
                            let Some((data, _)) = opt.as_ref() else {
                                return Vec::new();
                            };
                            if cur_page == ActivityPage::Groups {
                                let denom = data.total.max(1) as f64;
                                data.groups
                                    .iter()
                                    .map(|group| {
                                        let name = group.name.clone();
                                        let name_title = name.clone();
                                        let detail = if kind == ActivityKind::Skills {
                                            if group.action == ActivityAction::Read {
                                                "技能读取".to_owned()
                                            } else {
                                                "显式调用".to_owned()
                                            }
                                        } else {
                                            group.detail.clone()
                                        };
                                        let detail_title = detail.clone();
                                        let has_detail = !detail.is_empty();
                                        let total_str = count_u64(Some(group.total));
                                        let failed = group.failed;
                                        let rejected = group.rejected;
                                        let share_ratio = group.total as f64 / denom;
                                        let share_pct = format!("{}%", (share_ratio * 100.0).round() as i64);
                                        let track_style = format!("--share:{share_ratio}");
                                        view! {
                                            <div class="activity-row">
                                                <div class="activity-row-copy">
                                                    <strong title=name_title>{name}</strong>
                                                    {has_detail.then(|| {
                                                        view! {
                                                            <span class="activity-row-detail" title=detail_title>
                                                                {detail}
                                                            </span>
                                                        }
                                                    })}
                                                </div>
                                                <div class="activity-row-value">
                                                    <strong class="number">{total_str}</strong>
                                                    {if failed > 0 {
                                                        view! {
                                                            <span class="activity-error">
                                                                {format!("失败 {}", count_u64(Some(failed)))}
                                                            </span>
                                                        }
                                                        .into_any()
                                                    } else if rejected > 0 {
                                                        view! {
                                                            <span class="activity-rejected">
                                                                {format!("已拒绝 {}", count_u64(Some(rejected)))}
                                                            </span>
                                                        }
                                                        .into_any()
                                                    } else {
                                                        view! { <span class="number">{share_pct}</span> }.into_any()
                                                    }}
                                                </div>
                                                <span class="activity-row-track" style=track_style />
                                            </div>
                                        }
                                        .into_any()
                                    })
                                    .collect()
                            } else {
                                data.recent
                                    .iter()
                                    .map(|call| {
                                        let label = if kind == ActivityKind::Mcp && !call.detail.is_empty() {
                                            format!("{} · {}", call.name, call.detail)
                                        } else {
                                            call.name.clone()
                                        };
                                        let label_title = label.clone();
                                        let scope_str = if call.scope == Some(ActivityScope::Agent) {
                                            "子代理"
                                        } else {
                                            "主会话"
                                        };
                                        let mut parts = vec![
                                            local_time(call.at.as_deref()),
                                            scope_str.to_owned(),
                                        ];
                                        if kind == ActivityKind::Skills {
                                            parts.push(
                                                if call.action == ActivityAction::Read {
                                                    "技能读取"
                                                } else {
                                                    "显式调用"
                                                }
                                                .to_owned(),
                                            );
                                        } else if let Some(code) = call.exit_code {
                                            parts.push(format!("exit {code}"));
                                        }
                                        let meta = parts.join(" · ");
                                        let state_str = activity_status_str(call.status);
                                        let state_label = activity_status_label(call.status);
                                        let dur = elapsed_ms(call.duration_ms, true);
                                        view! {
                                            <div
                                                class="activity-row activity-recent-row"
                                                data-state=state_str
                                            >
                                                <div class="activity-row-copy">
                                                    <strong title=label_title>{label}</strong>
                                                    <span class="activity-row-detail">{meta}</span>
                                                </div>
                                                <div class="activity-row-value">
                                                    <span>{state_label}</span>
                                                    {(kind != ActivityKind::Skills).then(|| {
                                                        view! { <span class="number">{dur}</span> }
                                                    })}
                                                </div>
                                            </div>
                                        }
                                        .into_any()
                                    })
                                    .collect()
                            }
                        })
                    }}
                </div>
            </div>
            <DetailLedger
                id=history_id
                section="activity"
                kind=k_str
                default_scope="all"
                page_size=6
                extra_class="activity-history"
                role="tabpanel"
                labelled_by=recent_tab_id
                hidden_sig=history_hidden
                visible_trigger=is_history
            />
            <div class="activity-footer">
                <span>
                    "主会话 "
                    <strong class="activity-main number">
                        {move || {
                            activity_data.with(|opt| {
                                opt.as_ref()
                                    .map(|(d, _)| count_u64(Some(d.main)))
                                    .unwrap_or_else(|| "—".to_owned())
                            })
                        }}
                    </strong>
                </span>
                <span>
                    "子代理 "
                    <strong class="activity-agents number">
                        {move || {
                            activity_data.with(|opt| {
                                opt.as_ref()
                                    .map(|(d, _)| count_u64(Some(d.agents)))
                                    .unwrap_or_else(|| "—".to_owned())
                            })
                        }}
                    </strong>
                </span>
            </div>
        </section>
    }
}

#[component]
pub fn ActivityPanels() -> impl IntoView {
    view! {
        <div id="activity-panels">
            <ActivityCard kind=ActivityKind::Commands />
            <ActivityCard kind=ActivityKind::Skills />
            <ActivityCard kind=ActivityKind::Mcp />
        </div>
    }
}
