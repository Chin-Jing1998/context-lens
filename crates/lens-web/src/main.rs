mod api;
mod bridge;
mod components;
mod format;
mod state;

use std::cell::Cell;
use std::rc::Rc;

use gloo_timers::callback::Interval;
use gloo_timers::future::TimeoutFuture;
use js_sys::Reflect;
use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{
    BeforeUnloadEvent, CustomEvent, Event, EventSource, HtmlInputElement, HtmlSelectElement,
    HtmlTextAreaElement, KeyboardEvent, MediaQueryListEvent, MessageEvent, MutationObserver,
    MutationObserverInit, ResizeObserver,
};

use crate::bridge::{
    attach_auto_scrollbar, document_root, expose_escape_handler, get_root_dataset, has_bridge,
    match_reduced_motion, register_desktop_host_forwarder, set_root_dataset, show_toast,
};
use crate::components::SymbolLibrary;
use crate::components::activity_panel::ActivityPanels;
use crate::components::context_panel::ContextPanel;
use crate::components::cost_panel::CostPanel;
use crate::components::runtime_panel::RuntimePanel;
use crate::components::settings_dialog::SettingsDialog;
use crate::components::toolbar::Toolbar;
use crate::components::usage_panel::UsagePanel;
use crate::state::{AppState, CostPage, Island, UI_THEMES};

fn js_str(obj: &JsValue, key: &str) -> Option<String> {
    Reflect::get(obj, &JsValue::from_str(key))
        .ok()
        .and_then(|v| v.as_string())
}

fn js_bool(obj: &JsValue, key: &str) -> bool {
    Reflect::get(obj, &JsValue::from_str(key))
        .ok()
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn add_window_listener<E: JsCast + 'static>(event_name: &str, handler: impl Fn(E) + 'static) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let cb = Closure::<dyn Fn(Event)>::new(move |ev: Event| {
        if let Ok(typed) = ev.dyn_into::<E>() {
            handler(typed);
        }
    });
    let _ = window.add_event_listener_with_callback(event_name, cb.as_ref().unchecked_ref());
    cb.forget();
}

fn setup_global_runtime(app: AppState, main_ref: NodeRef<html::Main>) {
    register_desktop_host_forwarder();

    if let Some(root) = document_root() {
        attach_auto_scrollbar(&root);
    }

    // Expose window.contextLensEscape for native desktop hosts.
    expose_escape_handler(move || app.handle_escape_stack());

    // 4-level Escape stack + single-key shortcuts ('r', 's').
    add_window_listener::<KeyboardEvent>("keydown", move |ev| {
        if ev.key() == "Escape" {
            ev.prevent_default();
            ev.stop_propagation();
            if !app.handle_escape_stack() {
                app.notify_desktop("collapse", &[]);
            }
            return;
        }
        if ev.meta_key() || ev.ctrl_key() || ev.alt_key() {
            return;
        }
        if let Some(target) = ev.target()
            && (target.is_instance_of::<HtmlInputElement>()
                || target.is_instance_of::<HtmlTextAreaElement>()
                || target.is_instance_of::<HtmlSelectElement>())
        {
            return;
        }
        match ev.key().as_str() {
            "r" => {
                ev.prevent_default();
                show_toast("刷新中…", 1_800);
                spawn_local(async move {
                    app.refresh_active().await;
                });
            }
            "s" => {
                ev.prevent_default();
                app.open_settings(false, Some("settings-trigger"));
            }
            _ => {}
        }
    });

    // Warn on unload if price edits are unsaved.
    add_window_listener::<BeforeUnloadEvent>("beforeunload", move |ev| {
        if app.price_dirty.get_untracked() {
            ev.prevent_default();
            ev.set_return_value("");
        }
    });

    // Desktop CustomEvent: context-lens-active
    add_window_listener::<CustomEvent>("context-lens-active", move |ev| {
        let detail = ev.detail();
        let session = js_str(&detail, "session").unwrap_or_default();
        let reason = js_str(&detail, "reason").unwrap_or_default();
        let orca = js_str(&detail, "orcaSession").unwrap_or_default();
        app.follow_reason.set(reason);
        app.select_session(session, orca);
    });

    // Desktop CustomEvent: context-lens-island
    add_window_listener::<CustomEvent>("context-lens-island", move |ev| {
        if let Some(raw) = ev.detail().as_string()
            && let Some(section) = Island::parse(&raw)
        {
            app.switch_island(section);
        }
    });

    // Desktop CustomEvent: context-lens-ui-style
    add_window_listener::<CustomEvent>("context-lens-ui-style", move |ev| {
        let detail = ev.detail();
        let Some(ui_theme) = js_str(&detail, "uiTheme") else {
            return;
        };
        let Some(ui_chinese) = js_str(&detail, "uiChinese") else {
            return;
        };
        let Some(ui_bold) = js_str(&detail, "uiBold") else {
            return;
        };
        let Some(ui_italic) = js_str(&detail, "uiItalic") else {
            return;
        };
        let valid_theme = UI_THEMES.iter().any(|t| t.id == ui_theme);
        let valid_chinese = matches!(ui_chinese.as_str(), "song" | "fangsong" | "kai" | "system");
        let valid_bold = matches!(ui_bold.as_str(), "true" | "false");
        let valid_italic = matches!(ui_italic.as_str(), "true" | "false");
        if !valid_theme || !valid_chinese || !valid_bold || !valid_italic {
            return;
        }
        app.set_ui_theme_local(&ui_theme);
        app.fit_desktop_detail();
    });

    // Desktop CustomEvent: context-lens-environment
    add_window_listener::<CustomEvent>("context-lens-environment", move |ev| {
        let detail = ev.detail();
        let reduce_motion = js_bool(&detail, "reduceMotion");
        let reduce_transparency = js_bool(&detail, "reduceTransparency");
        let increase_contrast = js_bool(&detail, "increaseContrast");
        set_root_dataset("reduceMotion", if reduce_motion { "true" } else { "false" });
        set_root_dataset(
            "reduceTransparency",
            if reduce_transparency { "true" } else { "false" },
        );
        set_root_dataset(
            "increaseContrast",
            if increase_contrast { "true" } else { "false" },
        );
        if reduce_motion {
            app.cancel_all_animations();
        }
        app.reduce_motion.set(reduce_motion);
        app.system_reduce_motion
            .set(js_bool(&detail, "systemReduceMotion"));
        let platform = js_str(&detail, "platform").unwrap_or_else(|| "darwin".to_owned());
        app.desktop_platform.set(platform);
        let trusted = js_bool(&detail, "accessibilityTrusted");
        app.accessibility_trusted.set(trusted);
        if trusted && app.foreground_status.get_untracked() == "等待授权" {
            app.foreground_hidden.set(true);
        }
        app.accessibility_busy.set(false);
        app.desktop_connected
            .set(js_bool(&detail, "desktopConnected"));
        app.fit_desktop_detail();
    });

    // Desktop CustomEvent: context-lens-command
    add_window_listener::<CustomEvent>("context-lens-command", move |ev| {
        if ev.detail().as_string().as_deref() == Some("settings") {
            app.open_settings(false, Some("settings-trigger"));
        }
    });

    // Desktop CustomEvent: context-lens-detection
    add_window_listener::<CustomEvent>("context-lens-detection", move |ev| {
        let detail = ev.detail();
        let Some(state_key) = js_str(&detail, "state") else {
            return;
        };
        let label = match state_key.as_str() {
            "loading" => "识别中…",
            "recognized" => "已定位当前会话",
            "waiting" => "等待前台会话",
            "permission" => "等待授权",
            "failed" => "识别失败",
            _ => return,
        };
        app.foreground_hidden.set(false);
        app.foreground_status.set(label.to_owned());
        app.accessibility_busy.set(state_key == "loading");
        app.fit_desktop_detail();
    });

    // Desktop CustomEvent: context-lens-card-transition
    add_window_listener::<CustomEvent>("context-lens-card-transition", move |ev| {
        let begin = ev.detail().as_string().as_deref() == Some("begin");
        app.local.with_value(|cell| {
            cell.borrow_mut().card_transition = begin;
        });
        if !begin {
            app.clear_last_layout();
            app.fit_desktop_detail();
        }
    });

    // Cancel running animations when reduced motion media query or root dataset toggles.
    if let Some(mql) = match_reduced_motion() {
        let cb = Closure::<dyn Fn(MediaQueryListEvent)>::new(move |ev: MediaQueryListEvent| {
            if ev.matches() {
                app.cancel_all_animations();
            }
        });
        let _ = mql.add_event_listener_with_callback("change", cb.as_ref().unchecked_ref());
        cb.forget();
    }

    if let Some(root) = document_root() {
        let cb = Closure::<dyn Fn(js_sys::Array)>::new(move |_| {
            if get_root_dataset("uiMotion").as_deref() == Some("instant")
                || get_root_dataset("reduceMotion").as_deref() == Some("true")
            {
                app.cancel_all_animations();
            }
        });
        if let Ok(observer) = MutationObserver::new(cb.as_ref().unchecked_ref()) {
            let init = MutationObserverInit::new();
            init.set_attributes(true);
            let filter = js_sys::Array::of2(
                &JsValue::from_str("data-ui-motion"),
                &JsValue::from_str("data-reduce-motion"),
            );
            init.set_attribute_filter(&filter);
            let _ = observer.observe_with_options(&root, &init);
            std::mem::forget(observer);
        }
        cb.forget();
    }

    // Desktop ResizeObserver & window resize listener.
    if has_bridge() {
        Effect::new(move |_| {
            if let Some(main_el) = main_ref.get() {
                let cb = Closure::<dyn Fn(js_sys::Array)>::new(move |_| {
                    app.fit_desktop_detail();
                });
                if let Ok(observer) = ResizeObserver::new(cb.as_ref().unchecked_ref()) {
                    observer.observe(&main_el);
                    std::mem::forget(observer);
                }
                cb.forget();
            }
        });
        add_window_listener::<Event>("resize", move |_| {
            app.clear_last_layout();
            app.fit_desktop_detail();
        });
    }

    // 1000ms runtime ticker (updates elapsed/current/active clocks while visible).
    let ticker = Interval::new(1_000, move || {
        let island = get_root_dataset("island");
        if island.is_none() || island.as_deref() == Some("runtime") {
            app.timing_tick.update(|v| *v += 1);
        }
    });
    ticker.forget();

    // Event-driven SSE push stream (`/api/events`) backed by server file watcher.
    if let Ok(es) = EventSource::new("/api/events") {
        let on_connected = Closure::<dyn Fn(MessageEvent)>::new(move |_ev: MessageEvent| {
            app.sse_connected.set(true);
        });
        let _ =
            es.add_event_listener_with_callback("connected", on_connected.as_ref().unchecked_ref());
        on_connected.forget();

        let last_push = Rc::new(Cell::new(0.0f64));
        let last_push_cb = Rc::clone(&last_push);
        let on_change = Closure::<dyn Fn(MessageEvent)>::new(move |_ev: MessageEvent| {
            let now = js_sys::Date::now();
            if now - last_push_cb.get() < 200.0 {
                return;
            }
            last_push_cb.set(now);
            spawn_local(async move {
                if !has_bridge() {
                    app.refresh_active().await;
                }
                app.refresh_snapshot().await;
                let island = get_root_dataset("island");
                if app.active_cost_page.get_untracked() == CostPage::Query
                    && (!has_bridge() || island.as_deref() == Some("cost"))
                {
                    app.refresh_costs(false).await;
                }
            });
        });
        let _ = es.add_event_listener_with_callback("change", on_change.as_ref().unchecked_ref());
        on_change.forget();

        let on_error = Closure::<dyn Fn(Event)>::new(move |_ev: Event| {
            app.sse_connected.set(false);
        });
        let _ = es.add_event_listener_with_callback("error", on_error.as_ref().unchecked_ref());
        on_error.forget();

        std::mem::forget(es);
    }

    // Startup handshake + initial active fetch + adaptive fallback polling loop.
    app.notify_desktop("ready", &[]);
    spawn_local(async move {
        app.refresh_active().await;
    });
    spawn_local(async move {
        loop {
            let delay_ms = if app.sse_connected.get_untracked() {
                12_000
            } else {
                2_000
            };
            TimeoutFuture::new(delay_ms).await;
            if !has_bridge() {
                app.refresh_active().await;
            }
            app.refresh_snapshot().await;
            let island = get_root_dataset("island");
            if app.active_cost_page.get_untracked() == CostPage::Query
                && (!has_bridge() || island.as_deref() == Some("cost"))
            {
                app.refresh_costs(false).await;
            }
        }
    });
}

#[component]
fn App() -> impl IntoView {
    let app = AppState::new();
    provide_context(app);

    let main_ref = NodeRef::<html::Main>::new();
    setup_global_runtime(app, main_ref);

    view! {
        <SymbolLibrary />
        <main node_ref=main_ref>
            <Toolbar />
            <div id="dashboard" hidden=move || app.latest.with(Option::is_none)>
                <ContextPanel />
                <UsagePanel />
            </div>
            <CostPanel />
            <ActivityPanels />
            <RuntimePanel />
        </main>
        <SettingsDialog />
    }
}

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(App);
}
