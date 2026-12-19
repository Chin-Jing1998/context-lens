use lens_types::{DiagnosticStatus, DiagnosticsResponse};
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::api::fetch_json;
use crate::format::local_time;
use crate::state::{AppState, SettingsPage};

fn diag_status_str(status: DiagnosticStatus) -> &'static str {
    match status {
        DiagnosticStatus::Ok => "ok",
        DiagnosticStatus::Warning => "warning",
        DiagnosticStatus::Error => "error",
        DiagnosticStatus::Info => "info",
    }
}

#[component]
pub fn DiagnosticsPane() -> impl IntoView {
    let app = expect_context::<AppState>();

    let report = RwSignal::new(Option::<DiagnosticsResponse>::None);
    let busy = RwSignal::new(false);
    let error_msg = RwSignal::new(String::new());

    let run_check = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error_msg.set(String::new());
        spawn_local(async move {
            match fetch_json::<DiagnosticsResponse>("/api/diagnostics").await {
                Ok(data) => {
                    report.set(Some(data));
                    error_msg.set(String::new());
                }
                Err(err) => {
                    error_msg.set(err);
                }
            }
            busy.set(false);
        });
    };

    Effect::new(move |prev: Option<u64>| {
        let nonce = app.settings_load_diag_nonce.get();
        if prev.is_some() {
            run_check();
        }
        nonce
    });

    let all_issues = Memo::new(move |_| {
        report.with(|opt| {
            let Some(r) = opt.as_ref() else {
                return Vec::<String>::new();
            };
            let mut list = r.config_problems.clone();
            list.extend(r.findings.iter().cloned());
            list
        })
    });

    view! {
        <section
            id="diagnostics-settings"
            role="tabpanel"
            aria-labelledby="diagnostics-tab"
            hidden=move || app.settings_page.get() != SettingsPage::Diagnostics
        >
            <div class="diag-toolbar">
                <div class="diag-meta">
                    <strong class="number">
                        {move || {
                            report
                                .with(|r| r.as_ref().map(|d| format!("v{}", d.version)))
                                .unwrap_or_else(|| "—".to_owned())
                        }}
                    </strong>
                    <span class="caption number">
                        {move || {
                            report
                                .with(|r| {
                                    r.as_ref()
                                        .map(|d| local_time(Some(&d.captured_at)))
                                })
                                .unwrap_or_default()
                        }}
                    </span>
                </div>
                <button
                    id="diag-refresh-btn"
                    type="button"
                    disabled=move || busy.get()
                    on:click=move |_| run_check()
                >
                    {move || if busy.get() { "检测中…" } else { "重新检测" }}
                </button>
            </div>
            <p
                class="diag-error"
                role="status"
                hidden=move || error_msg.get().is_empty()
            >
                {move || error_msg.get()}
            </p>
            <dl class="diag-list">
                {move || {
                    report.with(|opt| {
                        let Some(r) = opt.as_ref() else {
                            return Vec::new();
                        };
                        r.items
                            .iter()
                            .map(|item| {
                                let label = item.label.clone();
                                let value = item.value.clone();
                                let detail = item.detail.clone();
                                let state = diag_status_str(item.status);
                                view! {
                                    <div class="diag-row" data-status=state>
                                        <dt>
                                            <span class="diag-dot" aria-hidden="true" />
                                            <span>{label}</span>
                                        </dt>
                                        <dd>
                                            <span class="number">{value}</span>
                                            {detail.map(|d| {
                                                view! { <span class="diag-detail">{d}</span> }
                                            })}
                                        </dd>
                                    </div>
                                }
                            })
                            .collect()
                    })
                }}
            </dl>
            <div class="diag-issues" hidden=move || all_issues.with(Vec::is_empty)>
                <h3>"诊断项"</h3>
                <ul>
                    {move || {
                        all_issues
                            .get()
                            .into_iter()
                            .map(|msg| view! { <li>{msg}</li> })
                            .collect_view()
                    }}
                </ul>
            </div>
        </section>
    }
}
