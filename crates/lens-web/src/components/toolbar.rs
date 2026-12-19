use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::Icon;
use crate::state::AppState;

#[component]
pub fn Toolbar() -> impl IntoView {
    let app = expect_context::<AppState>();
    let refreshing = RwSignal::new(false);

    let session_label = move || {
        app.latest.with(|snap| {
            if let Some(s) = snap.as_ref()
                && let Some(title) = s.session.title.as_deref().filter(|t| !t.is_empty())
            {
                return title.to_owned();
            }
            if !app.selected.get().is_empty() {
                "正在读取对话".to_owned()
            } else {
                "暂无活跃对话".to_owned()
            }
        })
    };

    let session_title_attr = move || {
        app.latest.with(|snap| {
            snap.as_ref()
                .and_then(|s| s.session.title.clone())
                .unwrap_or_default()
        })
    };

    let session_id_text = move || {
        app.latest.with(|snap| match snap.as_ref() {
            Some(s) => format!("{} · {}", s.session.client.to_uppercase(), s.session.id),
            None => String::new(),
        })
    };

    view! {
        <header class="toolbar glass" aria-label="会话与工具">
            <div class="session-current">
                <span class="app-mark">
                    <Icon name="lens" />
                </span>
                <span class="session-copy">
                    <span id="session-label" title=session_title_attr>
                        {session_label}
                    </span>
                    <span id="session-id">{session_id_text}</span>
                </span>
            </div>
            <div class="toolbar-actions">
                <button
                    id="refresh"
                    class="icon-button"
                    type="button"
                    aria-label="刷新会话与统计"
                    title="刷新会话与统计"
                    disabled=move || refreshing.get()
                    on:click=move |_| {
                        if refreshing.get_untracked() {
                            return;
                        }
                        refreshing.set(true);
                        spawn_local(async move {
                            app.refresh_active().await;
                            refreshing.set(false);
                        });
                    }
                >
                    <Icon name="refresh" />
                </button>
                <button
                    id="settings-trigger"
                    class="icon-button"
                    type="button"
                    aria-label="设置"
                    title="设置"
                    aria-haspopup="dialog"
                    aria-controls="settings-dialog"
                    on:click=move |_| app.open_settings(false, Some("settings-trigger"))
                >
                    <Icon name="settings" />
                </button>
            </div>
        </header>
        <div class="status-line">
            <span id="follow-state" title=move || app.follow_reason.get()>
                "自动跟随"
            </span>
            <span
                id="connection"
                role="status"
                data-state=move || if app.connection_offline.get() { "offline" } else { "online" }
            >
                {move || app.connection_text.get()}
            </span>
        </div>
        <section
            id="empty"
            class="empty surface"
            aria-labelledby="empty-title"
            hidden=move || app.latest.with(Option::is_some)
        >
            <span class="empty-mark">
                <Icon name="lens" />
            </span>
            <h1 id="empty-title">"会话，一目了然"</h1>
            <p id="empty-message">{move || app.empty_message.get()}</p>
        </section>
    }
}
