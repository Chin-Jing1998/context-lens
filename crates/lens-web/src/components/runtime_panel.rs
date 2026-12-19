use lens_types::{ActiveAccuracy, SessionSurface, StartAccuracy, TimingStatus, TrackedFileType};
use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent};

use crate::bridge::{attach_auto_scrollbar, now_perf_ms};
use crate::components::detail_ledger::DetailLedger;
use crate::format::{client_name, clock_ms, count_u64, local_datetime};
use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimePage {
    Overview,
    Workspace,
    Hooks,
    Stops,
    Files,
    Tasks,
}

impl RuntimePage {
    const ALL: [Self; 6] = [
        Self::Overview,
        Self::Workspace,
        Self::Hooks,
        Self::Stops,
        Self::Files,
        Self::Tasks,
    ];

    const fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Workspace => "workspace",
            Self::Hooks => "hooks",
            Self::Stops => "stops",
            Self::Files => "files",
            Self::Tasks => "tasks",
        }
    }

    const fn tab_id(self) -> &'static str {
        match self {
            Self::Overview => "runtime-overview-tab",
            Self::Workspace => "runtime-workspace-tab",
            Self::Hooks => "runtime-hooks-tab",
            Self::Stops => "runtime-stops-tab",
            Self::Files => "runtime-files-tab",
            Self::Tasks => "runtime-tasks-tab",
        }
    }

    const fn page_id(self) -> &'static str {
        match self {
            Self::Overview => "runtime-overview-page",
            Self::Workspace => "runtime-workspace-page",
            Self::Hooks => "runtime-hooks-page",
            Self::Stops => "runtime-stops-page",
            Self::Files => "runtime-files-page",
            Self::Tasks => "runtime-tasks-page",
        }
    }

    const fn order(self) -> usize {
        match self {
            Self::Overview => 0,
            Self::Workspace => 1,
            Self::Hooks => 2,
            Self::Stops => 3,
            Self::Files => 4,
            Self::Tasks => 5,
        }
    }
}

#[component]
pub fn RuntimePanel() -> impl IntoView {
    let app = expect_context::<AppState>();
    let active_page = RwSignal::new(RuntimePage::Overview);
    let workspace_files_ref = NodeRef::<html::Div>::new();

    Effect::new(move |_| {
        if let Some(el) = workspace_files_ref.get() {
            attach_auto_scrollbar(&el);
        }
    });

    Effect::new(move |prev: Option<u64>| {
        let nonce = app.ledger_clear_nonce.get();
        if prev.is_some() {
            active_page.set(RuntimePage::Overview);
            if let Some(el) = workspace_files_ref.get_untracked() {
                el.set_scroll_top(0);
            }
        }
        nonce
    });

    let workspace_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return false;
            };
            let cwd = &s.session.cwd;
            let launch_differs = s
                .telemetry
                .as_ref()
                .and_then(|t| t.launch_dir.as_deref())
                .is_some_and(|dir| !dir.is_empty() && dir != cwd);
            let has_worktree = s
                .telemetry
                .as_ref()
                .and_then(|t| t.worktree.as_deref())
                .is_some_and(|w| !w.is_empty());
            let has_added = s
                .telemetry
                .as_ref()
                .and_then(|t| t.added_dirs.as_ref())
                .is_some_and(|dirs| !dirs.is_empty());
            let is_protected = s.telemetry.as_ref().and_then(|t| t.protected_branch) == Some(true);
            s.git.is_some() || launch_differs || has_worktree || has_added || is_protected
        })
    });

    let hooks_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.insights.as_ref())
                .and_then(|i| i.hooks.as_ref())
                .is_some_and(|h| h.total > 0)
        })
    });

    let files_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.insights.as_ref())
                .and_then(|i| i.files.as_ref())
                .is_some_and(|f| f.operations > 0)
        })
    });

    let tasks_available = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.insights.as_ref())
                .and_then(|i| i.tasks.as_ref())
                .is_some_and(|t| t.total > 0)
        })
    });

    let is_page_available = move |p: RuntimePage| match p {
        RuntimePage::Overview => true,
        RuntimePage::Workspace => workspace_available.get(),
        RuntimePage::Hooks => hooks_available.get(),
        RuntimePage::Stops => app.stops_available.get(),
        RuntimePage::Files => files_available.get(),
        RuntimePage::Tasks => tasks_available.get(),
    };

    let tabs_hidden = Memo::new(move |_| {
        let count = RuntimePage::ALL
            .iter()
            .filter(|&&p| is_page_available(p))
            .count();
        count <= 1
    });

    Effect::new(move |_| {
        let cur = active_page.get();
        if !is_page_available(cur) {
            active_page.set(RuntimePage::Overview);
        }
    });

    let show_page = move |next: RuntimePage, focus: bool| {
        let avail = match next {
            RuntimePage::Overview => true,
            RuntimePage::Workspace => workspace_available.get_untracked(),
            RuntimePage::Hooks => hooks_available.get_untracked(),
            RuntimePage::Stops => app.stops_available.get_untracked(),
            RuntimePage::Files => files_available.get_untracked(),
            RuntimePage::Tasks => tasks_available.get_untracked(),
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
            app.animate_detail_target(&pane, next.order() > old.order());
        }
        app.fit_desktop_detail();
    };

    let on_tabs_keydown = move |ev: KeyboardEvent| {
        let key = ev.key();
        if !matches!(key.as_str(), "ArrowLeft" | "ArrowRight" | "Home" | "End") {
            return;
        }
        ev.prevent_default();
        let visible: Vec<RuntimePage> = RuntimePage::ALL
            .into_iter()
            .filter(|&p| match p {
                RuntimePage::Overview => true,
                RuntimePage::Workspace => workspace_available.get_untracked(),
                RuntimePage::Hooks => hooks_available.get_untracked(),
                RuntimePage::Stops => app.stops_available.get_untracked(),
                RuntimePage::Files => files_available.get_untracked(),
                RuntimePage::Tasks => tasks_available.get_untracked(),
            })
            .collect();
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

    let current_timing_delta = move || {
        let _tick = app.timing_tick.get();
        let offline = app.connection_offline.get();
        app.local.with_value(|cell| {
            let mut local = cell.borrow_mut();
            let age = now_perf_ms() - local.timing_received_at;
            if age < 8_000.0 && !offline {
                local.timing_delta = age.max(0.0);
            }
            local.timing_delta
        })
    };

    let status_state_attr = move || {
        app.latest.with(|snap| {
            match snap
                .as_ref()
                .and_then(|s| s.timing.as_ref())
                .map(|t| t.status)
            {
                Some(TimingStatus::Running) => "running",
                Some(TimingStatus::Waiting) => "waiting",
                Some(TimingStatus::Interrupted) => "interrupted",
                Some(TimingStatus::Unknown) => "unknown",
                None => "",
            }
        })
    };

    let status_text = move || {
        let offline = app.connection_offline.get();
        app.latest.with(|snap| {
            if snap.is_some() && offline {
                return "连接中断";
            }
            match snap
                .as_ref()
                .and_then(|s| s.timing.as_ref())
                .map(|t| t.status)
            {
                Some(TimingStatus::Running) => "运行中",
                Some(TimingStatus::Waiting) => "等待输入",
                Some(TimingStatus::Interrupted) => "已中断",
                Some(TimingStatus::Unknown) => "状态未知",
                None => "—",
            }
        })
    };

    let runtime_extra_rows = Memo::new(move |_| {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return Vec::<(&'static str, String)>::new();
            };
            let telemetry = s.telemetry.as_ref();
            let insights = s.insights.as_ref();
            let hooks = insights.and_then(|i| i.hooks.as_ref());
            let files = insights.and_then(|i| i.files.as_ref());
            let tasks = insights.and_then(|i| i.tasks.as_ref());
            let agents = insights.and_then(|i| i.agents.as_ref());

            let candidates: [(&'static str, Option<String>); 15] = [
                ("推理强度", telemetry.and_then(|t| t.effort.clone())),
                (
                    "输出速度",
                    telemetry
                        .and_then(|t| t.output_speed)
                        .filter(|v| v.is_finite())
                        .map(|v| format!("{v:.1} tok/s")),
                ),
                (
                    "上一轮词元",
                    telemetry
                        .and_then(|t| t.last_turn_tokens)
                        .map(|n| count_u64(Some(n))),
                ),
                (
                    "运行中子代理",
                    telemetry
                        .and_then(|t| t.running_agents)
                        .filter(|&n| n > 0)
                        .map(|n| count_u64(Some(n))),
                ),
                (
                    "运行中工作流",
                    telemetry
                        .and_then(|t| t.running_workflows)
                        .filter(|&n| n > 0)
                        .map(|n| count_u64(Some(n))),
                ),
                (
                    "分支保护",
                    telemetry
                        .and_then(|t| t.protected_branch)
                        .filter(|&p| p)
                        .map(|_| "受保护".to_owned()),
                ),
                ("顾问模型", telemetry.and_then(|t| t.advisor_model.clone())),
                ("输出风格", telemetry.and_then(|t| t.output_style.clone())),
                ("认证／套餐", telemetry.and_then(|t| t.auth_method.clone())),
                ("账号", telemetry.and_then(|t| t.auth_user.clone())),
                (
                    "任务完成",
                    tasks.map(|t| {
                        format!(
                            "{} / {}",
                            count_u64(Some(t.completed)),
                            count_u64(Some(t.total))
                        )
                    }),
                ),
                (
                    "Hook 失败",
                    hooks.filter(|h| h.total > 0).map(|h| {
                        format!(
                            "{} / {}",
                            count_u64(Some(h.failed)),
                            count_u64(Some(h.total))
                        )
                    }),
                ),
                (
                    "停止拦截",
                    hooks
                        .filter(|h| h.blocked_stops > 0)
                        .map(|h| count_u64(Some(h.blocked_stops))),
                ),
                ("涉及文件", files.map(|f| count_u64(Some(f.unique_paths)))),
                (
                    "子代理完成",
                    agents.map(|a| {
                        format!(
                            "{} / {}",
                            count_u64(Some(a.completed)),
                            count_u64(Some(a.total))
                        )
                    }),
                ),
            ];
            candidates
                .into_iter()
                .filter_map(|(k, v)| v.filter(|s| !s.is_empty()).map(|s| (k, s)))
                .collect()
        })
    });

    let workspace_info_rows = Memo::new(move |_| {
        app.latest.with(|snap| {
            let Some(s) = snap.as_ref() else {
                return Vec::<(&'static str, String)>::new();
            };
            let cwd = &s.session.cwd;
            let telemetry = s.telemetry.as_ref();
            let git = s.git.as_ref();
            let stats = git.and_then(|g| g.file_stats.as_ref());
            let launch_dir = telemetry
                .and_then(|t| t.launch_dir.as_deref())
                .filter(|dir| !dir.is_empty() && *dir != cwd)
                .map(str::to_owned);
            let added_dirs = telemetry
                .and_then(|t| t.added_dirs.as_ref())
                .filter(|d| !d.is_empty())
                .map(|d| d.join("\n"));

            let candidates: [(&'static str, Option<String>); 10] = [
                ("工作目录", (!cwd.is_empty()).then(|| cwd.clone())),
                ("启动目录", launch_dir),
                ("附加目录", added_dirs),
                ("工作树", telemetry.and_then(|t| t.worktree.clone())),
                ("Git 分支", git.map(|g| g.branch.clone())),
                (
                    "分支保护",
                    telemetry
                        .and_then(|t| t.protected_branch)
                        .filter(|&p| p)
                        .map(|_| "受保护".to_owned()),
                ),
                (
                    "领先提交",
                    git.filter(|g| g.ahead > 0)
                        .map(|g| count_u64(Some(g.ahead))),
                ),
                (
                    "落后提交",
                    git.filter(|g| g.behind > 0)
                        .map(|g| count_u64(Some(g.behind))),
                ),
                (
                    "增删行",
                    git.and_then(|g| g.line_diff.as_ref()).map(|d| {
                        format!(
                            "+{} / −{}",
                            count_u64(Some(d.added)),
                            count_u64(Some(d.deleted))
                        )
                    }),
                ),
                (
                    "未跟踪文件",
                    stats
                        .filter(|st| st.untracked > 0)
                        .map(|st| count_u64(Some(st.untracked))),
                ),
            ];
            candidates
                .into_iter()
                .filter_map(|(k, v)| v.filter(|s| !s.is_empty()).map(|s| (k, s)))
                .collect()
        })
    });

    let tracked_files = Memo::new(move |_| {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.git.as_ref())
                .and_then(|g| g.file_stats.as_ref())
                .map(|st| st.tracked_files.clone())
                .unwrap_or_default()
        })
    });

    let tracked_has_diff =
        Memo::new(move |_| tracked_files.get().iter().any(|f| f.line_diff.is_some()));

    let hooks_visible = Signal::derive(move || active_page.get() == RuntimePage::Hooks);
    let stops_visible = Signal::derive(move || active_page.get() == RuntimePage::Stops);
    let files_visible = Signal::derive(move || active_page.get() == RuntimePage::Files);
    let tasks_visible = Signal::derive(move || active_page.get() == RuntimePage::Tasks);

    view! {
        <section
            class="runtime-panel surface"
            data-detail-page=move || active_page.get().as_str()
            aria-labelledby="runtime-title"
        >
            <div class="activity-heading">
                <h2 id="runtime-title">"会话"</h2>
                <span id="runtime-status" class="caption" data-state=status_state_attr>
                    {status_text}
                </span>
            </div>
            <div
                id="runtime-tabs"
                class="detail-tabs"
                role="tablist"
                aria-label="会话页面"
                hidden=move || tabs_hidden.get()
                on:keydown=on_tabs_keydown
            >
                <button
                    id="runtime-overview-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == RuntimePage::Overview { "true" } else { "false" }
                    tabindex=move || if active_page.get() == RuntimePage::Overview { "0" } else { "-1" }
                    aria-controls="runtime-overview-page"
                    data-detail-page="overview"
                    on:click=move |_| show_page(RuntimePage::Overview, false)
                >
                    "运行"
                </button>
                <button
                    id="runtime-workspace-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == RuntimePage::Workspace { "true" } else { "false" }
                    tabindex=move || if active_page.get() == RuntimePage::Workspace { "0" } else { "-1" }
                    aria-controls="runtime-workspace-page"
                    data-detail-page="workspace"
                    hidden=move || !workspace_available.get()
                    on:click=move |_| show_page(RuntimePage::Workspace, false)
                >
                    "工作区"
                </button>
                <button
                    id="runtime-hooks-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == RuntimePage::Hooks { "true" } else { "false" }
                    tabindex=move || if active_page.get() == RuntimePage::Hooks { "0" } else { "-1" }
                    aria-controls="runtime-hooks-page"
                    data-detail-page="hooks"
                    hidden=move || !hooks_available.get()
                    on:click=move |_| show_page(RuntimePage::Hooks, false)
                >
                    "Hook"
                </button>
                <button
                    id="runtime-stops-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == RuntimePage::Stops { "true" } else { "false" }
                    tabindex=move || if active_page.get() == RuntimePage::Stops { "0" } else { "-1" }
                    aria-controls="runtime-stops-page"
                    data-detail-page="stops"
                    hidden=move || !app.stops_available.get()
                    on:click=move |_| show_page(RuntimePage::Stops, false)
                >
                    "停止检查"
                </button>
                <button
                    id="runtime-files-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == RuntimePage::Files { "true" } else { "false" }
                    tabindex=move || if active_page.get() == RuntimePage::Files { "0" } else { "-1" }
                    aria-controls="runtime-files-page"
                    data-detail-page="files"
                    hidden=move || !files_available.get()
                    on:click=move |_| show_page(RuntimePage::Files, false)
                >
                    "文件"
                </button>
                <button
                    id="runtime-tasks-tab"
                    type="button"
                    role="tab"
                    aria-selected=move || if active_page.get() == RuntimePage::Tasks { "true" } else { "false" }
                    tabindex=move || if active_page.get() == RuntimePage::Tasks { "0" } else { "-1" }
                    aria-controls="runtime-tasks-page"
                    data-detail-page="tasks"
                    hidden=move || !tasks_available.get()
                    on:click=move |_| show_page(RuntimePage::Tasks, false)
                >
                    "任务"
                </button>
            </div>
            <div
                id="runtime-overview-page"
                class="runtime-overview-page"
                role="tabpanel"
                aria-labelledby="runtime-overview-tab"
                hidden=move || active_page.get() != RuntimePage::Overview
            >
                <div class="runtime-hero">
                    <span class="caption">"会话时长"</span>
                    <strong id="runtime-total" class="number">
                        {move || {
                            let delta = current_timing_delta();
                            app.latest.with(|snap| {
                                let Some(t) = snap.as_ref().and_then(|s| s.timing.as_ref()) else {
                                    return "—".to_owned();
                                };
                                let Some(ms) = t.elapsed_ms else {
                                    return "—".to_owned();
                                };
                                let prefix = if t.start_accuracy == StartAccuracy::Observed {
                                    "≈"
                                } else {
                                    ""
                                };
                                format!("{prefix}{}", clock_ms(Some(ms as f64 + delta)))
                            })
                        }}
                    </strong>
                </div>
                <dl class="activity-metrics runtime-metrics">
                    <div>
                        <dt>"本轮运行"</dt>
                        <dd id="runtime-current" class="number">
                            {move || {
                                let timing_delta = current_timing_delta();
                                app.latest.with(|snap| {
                                    let Some(t) = snap.as_ref().and_then(|s| s.timing.as_ref()) else {
                                        return "—".to_owned();
                                    };
                                    let delta = if t.status == TimingStatus::Running {
                                        timing_delta
                                    } else {
                                        0.0
                                    };
                                    clock_ms(t.current_turn_ms.map(|ms| ms as f64 + delta))
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>"累计运行"</dt>
                        <dd id="runtime-active" class="number">
                            {move || {
                                let timing_delta = current_timing_delta();
                                app.latest.with(|snap| {
                                    let Some(t) = snap.as_ref().and_then(|s| s.timing.as_ref()) else {
                                        return "—".to_owned();
                                    };
                                    let Some(ms) = t.active_ms else {
                                        return "—".to_owned();
                                    };
                                    let delta = if t.status == TimingStatus::Running {
                                        timing_delta
                                    } else {
                                        0.0
                                    };
                                    let prefix = if !t.complete {
                                        "≥"
                                    } else if t.active_accuracy == ActiveAccuracy::Derived {
                                        "≈"
                                    } else {
                                        ""
                                    };
                                    format!("{prefix}{}", clock_ms(Some(ms as f64 + delta)))
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>"完成轮次"</dt>
                        <dd id="runtime-turns" class="number">
                            {move || {
                                app.latest.with(|snap| {
                                    let Some(t) = snap.as_ref().and_then(|s| s.timing.as_ref()) else {
                                        return "—".to_owned();
                                    };
                                    let Some(turns) = t.completed_turns else {
                                        return "—".to_owned();
                                    };
                                    let prefix = if t.complete { "" } else { "≥" };
                                    format!("{prefix}{}", count_u64(Some(turns)))
                                })
                            }}
                        </dd>
                    </div>
                </dl>
                <p
                    id="runtime-session-title"
                    class="runtime-session-title"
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
                                .unwrap_or_else(|| "暂无活跃会话".to_owned())
                        })
                    }}
                </p>
                <dl class="runtime-info">
                    <div>
                        <dt>"开始时间"</dt>
                        <dd id="runtime-start" class="number">
                            {move || {
                                app.latest.with(|snap| {
                                    let t = snap.as_ref().and_then(|s| s.timing.as_ref());
                                    let prefix = if t.is_some_and(|x| x.start_accuracy == StartAccuracy::Observed) {
                                        "≈"
                                    } else {
                                        ""
                                    };
                                    format!(
                                        "{prefix}{}",
                                        local_datetime(t.and_then(|x| x.started_at.as_deref()))
                                    )
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>"最近活动"</dt>
                        <dd id="runtime-last" class="number">
                            {move || {
                                app.latest.with(|snap| {
                                    let last = snap
                                        .as_ref()
                                        .and_then(|s| s.timing.as_ref())
                                        .and_then(|t| t.last_activity_at.as_deref());
                                    local_datetime(last)
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>"客户端"</dt>
                        <dd id="runtime-client">
                            {move || {
                                app.latest.with(|snap| match snap.as_ref() {
                                    Some(s) => {
                                        let base = client_name(
                                            s.session.agent.as_deref().unwrap_or(&s.session.client),
                                        );
                                        let suffix = if s.session.surface == Some(SessionSurface::Cli) {
                                            " CLI"
                                        } else {
                                            ""
                                        };
                                        format!("{base}{suffix}")
                                    }
                                    None => "—".to_owned(),
                                })
                            }}
                        </dd>
                    </div>
                    <div>
                        <dt>"模型"</dt>
                        <dd
                            id="runtime-model"
                            title=move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| s.session.model.clone())
                                        .unwrap_or_default()
                                })
                            }
                        >
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| s.session.model.as_str())
                                        .filter(|m| !m.is_empty())
                                        .unwrap_or("—")
                                        .to_owned()
                                })
                            }}
                        </dd>
                    </div>
                    <div
                        id="runtime-version-row"
                        hidden=move || {
                            app.latest.with(|snap| {
                                snap.as_ref()
                                    .and_then(|s| s.insights.as_ref())
                                    .and_then(|i| i.metadata.as_ref())
                                    .and_then(|m| m.version.as_ref())
                                    .is_none_or(|e| e.value.is_empty())
                            })
                        }
                    >
                        <dt>"版本"</dt>
                        <dd id="runtime-version" class="number">
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .and_then(|s| s.insights.as_ref())
                                        .and_then(|i| i.metadata.as_ref())
                                        .and_then(|m| m.version.as_ref())
                                        .map(|e| e.value.clone())
                                        .unwrap_or_default()
                                })
                            }}
                        </dd>
                    </div>
                    <div
                        id="runtime-branch-row"
                        hidden=move || {
                            app.latest.with(|snap| {
                                snap.as_ref()
                                    .and_then(|s| s.insights.as_ref())
                                    .and_then(|i| i.metadata.as_ref())
                                    .and_then(|m| m.git_branch.as_ref())
                                    .is_none_or(|e| e.value.is_empty())
                            })
                        }
                    >
                        <dt>"Git 分支"</dt>
                        <dd id="runtime-branch" class="number">
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .and_then(|s| s.insights.as_ref())
                                        .and_then(|i| i.metadata.as_ref())
                                        .and_then(|m| m.git_branch.as_ref())
                                        .map(|e| e.value.clone())
                                        .unwrap_or_default()
                                })
                            }}
                        </dd>
                    </div>
                    <div
                        id="runtime-permission-row"
                        hidden=move || {
                            app.latest.with(|snap| {
                                snap.as_ref()
                                    .and_then(|s| s.insights.as_ref())
                                    .and_then(|i| i.metadata.as_ref())
                                    .and_then(|m| m.permission_mode.as_ref())
                                    .is_none_or(|e| e.value.is_empty())
                            })
                        }
                    >
                        <dt>"权限模式"</dt>
                        <dd id="runtime-permission">
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .and_then(|s| s.insights.as_ref())
                                        .and_then(|i| i.metadata.as_ref())
                                        .and_then(|m| m.permission_mode.as_ref())
                                        .map(|e| e.value.clone())
                                        .unwrap_or_default()
                                })
                            }}
                        </dd>
                    </div>
                    <div class="runtime-directory">
                        <dt>"工作目录"</dt>
                        <dd
                            id="runtime-directory"
                            title=move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| s.session.cwd.clone())
                                        .unwrap_or_default()
                                })
                            }
                        >
                            {move || {
                                app.latest.with(|snap| {
                                    snap.as_ref()
                                        .map(|s| s.session.cwd.as_str())
                                        .filter(|c| !c.is_empty())
                                        .unwrap_or("—")
                                        .to_owned()
                                })
                            }}
                        </dd>
                    </div>
                </dl>
                <dl
                    id="runtime-extra"
                    class="runtime-info runtime-extra"
                    hidden=move || runtime_extra_rows.get().is_empty()
                >
                    {move || {
                        runtime_extra_rows
                            .get()
                            .into_iter()
                            .map(|(label, val)| {
                                let val_title = val.clone();
                                view! {
                                    <div>
                                        <dt>{label}</dt>
                                        <dd title=val_title>{val}</dd>
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                </dl>
            </div>

            <section
                id="runtime-workspace-page"
                role="tabpanel"
                aria-labelledby="runtime-workspace-tab"
                hidden=move || active_page.get() != RuntimePage::Workspace
            >
                <dl
                    id="workspace-info"
                    class="runtime-info"
                    hidden=move || workspace_info_rows.get().is_empty()
                >
                    {move || {
                        workspace_info_rows
                            .get()
                            .into_iter()
                            .map(|(label, val)| {
                                let val_title = val.clone();
                                view! {
                                    <div>
                                        <dt>{label}</dt>
                                        <dd title=val_title>{val}</dd>
                                    </div>
                                }
                            })
                            .collect_view()
                    }}
                </dl>
                <div
                    node_ref=workspace_files_ref
                    id="workspace-files"
                    class="detail-list"
                    tabindex="0"
                    aria-label="Git 变更文件"
                    hidden=move || tracked_files.get().is_empty()
                >
                    <table class="workspace-table">
                        <thead>
                            <tr>
                                <th scope="col">"变更文件"</th>
                                <th scope="col">"状态"</th>
                                <th
                                    id="workspace-diff-heading"
                                    scope="col"
                                    hidden=move || !tracked_has_diff.get()
                                >
                                    "增删行"
                                </th>
                            </tr>
                        </thead>
                        <tbody id="workspace-file-rows">
                            {move || {
                                let has_diff = tracked_has_diff.get();
                                tracked_files
                                    .get()
                                    .into_iter()
                                    .map(|file| {
                                        let kind_label = match file.kind {
                                            TrackedFileType::Added => "新增",
                                            TrackedFileType::Deleted => "删除",
                                            TrackedFileType::Modified => "修改",
                                        };
                                        let diff_str = file
                                            .line_diff
                                            .map(|d| {
                                                format!(
                                                    "+{} / −{}",
                                                    count_u64(Some(d.added)),
                                                    count_u64(Some(d.deleted))
                                                )
                                            })
                                            .unwrap_or_default();
                                        let path_title = file.full_path.clone();
                                        view! {
                                            <tr>
                                                <th scope="row" title=path_title>{file.full_path}</th>
                                                <td>{kind_label}</td>
                                                {has_diff.then(|| view! { <td class="number">{diff_str}</td> })}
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
                id="runtime-hooks-page"
                role="tabpanel"
                aria-labelledby="runtime-hooks-tab"
                hidden=move || active_page.get() != RuntimePage::Hooks
            >
                <DetailLedger
                    id="hook-ledger"
                    section="hooks"
                    default_scope="main"
                    page_size=6
                    visible_trigger=hooks_visible
                />
            </section>
            <section
                id="runtime-stops-page"
                role="tabpanel"
                aria-labelledby="runtime-stops-tab"
                hidden=move || active_page.get() != RuntimePage::Stops
            >
                <DetailLedger
                    id="hook-stop-ledger"
                    section="hookStops"
                    default_scope="main"
                    page_size=6
                    visible_trigger=stops_visible
                />
            </section>
            <section
                id="runtime-files-page"
                role="tabpanel"
                aria-labelledby="runtime-files-tab"
                hidden=move || active_page.get() != RuntimePage::Files
            >
                <DetailLedger
                    id="file-ledger"
                    section="files"
                    default_scope="main"
                    page_size=6
                    visible_trigger=files_visible
                />
            </section>
            <section
                id="runtime-tasks-page"
                role="tabpanel"
                aria-labelledby="runtime-tasks-tab"
                hidden=move || active_page.get() != RuntimePage::Tasks
            >
                <DetailLedger
                    id="task-ledger"
                    section="tasks"
                    default_scope="main"
                    page_size=6
                    visible_trigger=tasks_visible
                />
            </section>
        </section>
    }
}
