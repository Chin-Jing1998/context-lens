pub mod activity_panel;
pub mod context_panel;
pub mod cost_panel;
pub mod detail_ledger;
pub mod diagnostics_pane;
pub mod hud_config_pane;
pub mod runtime_panel;
pub mod settings_dialog;
pub mod toolbar;
pub mod usage_panel;

use leptos::prelude::*;

#[component]
pub fn SymbolLibrary() -> impl IntoView {
    view! {
        <svg class="symbol-library" xmlns="http://www.w3.org/2000/svg" aria-hidden="true">
            <defs>
                <symbol id="i-lens" viewBox="0 0 24 24">
                    <circle cx="12" cy="12" r="8"/>
                    <circle cx="12" cy="12" r="3"/>
                    <path d="M12 2v3m0 14v3M2 12h3m14 0h3"/>
                </symbol>
                <symbol id="i-chevron" viewBox="0 0 24 24">
                    <path d="m8 10 4 4 4-4"/>
                </symbol>
                <symbol id="i-refresh" viewBox="0 0 24 24">
                    <path d="M20 7v5h-5M4 17v-5h5M6 7a7 7 0 0 1 12-1l2 3M4 15l2 3a7 7 0 0 0 12-1"/>
                </symbol>
                <symbol id="i-settings" viewBox="0 0 24 24">
                    <path d="M4 7h16M4 17h16"/>
                    <circle cx="9" cy="7" r="3"/>
                    <circle cx="15" cy="17" r="3"/>
                </symbol>
                <symbol id="i-close" viewBox="0 0 24 24">
                    <path d="m7 7 10 10M7 17 17 7"/>
                </symbol>
                <symbol id="i-search" viewBox="0 0 24 24">
                    <circle cx="10.5" cy="10.5" r="6.5"/>
                    <path d="m16 16 5 5"/>
                </symbol>
                <symbol id="i-plus" viewBox="0 0 24 24">
                    <path d="M12 5v14M5 12h14"/>
                </symbol>
            </defs>
        </svg>
    }
}

#[component]
pub fn Icon(name: &'static str) -> impl IntoView {
    let href = format!("#i-{name}");
    view! {
        <svg class="icon" aria-hidden="true">
            <use href=href />
        </svg>
    }
}
