use std::collections::BTreeMap;

use lens_types::{HudConfigKeySchema, HudConfigPatchRequest, HudConfigResponse};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use wasm_bindgen::JsCast;
use web_sys::{HtmlInputElement, HtmlSelectElement};

use crate::api::{fetch_json, post_json};
use crate::state::{AppState, SettingsPage};

const COMMON_KEYS: &[(&str, &str)] = &[
    ("language", "HUD 语言"),
    ("lineLayout", "行布局"),
    ("display.showLastTurnTokens", "显示上一轮词元"),
    ("display.showAgentCount", "显示运行中子代理数"),
    ("display.showWorkflowCount", "显示运行中工作流数"),
    ("display.usageCautionThreshold", "警戒阈值 (%)"),
    ("display.usageWarningThreshold", "警告阈值 (%)"),
    ("display.usageCriticalThreshold", "临界阈值 (%)"),
    ("gitStatus.protectedBranches", "受保护分支"),
    ("display.showGitStatus", "显示 Git 状态"),
    ("display.showSessionDuration", "显示会话时长"),
    ("display.showCost", "显示会话费用"),
    ("display.showMcp", "显示 MCP 状态"),
    ("display.showSkills", "显示技能状态"),
];

fn common_label(key: &str) -> Option<&'static str> {
    COMMON_KEYS
        .iter()
        .find_map(|&(k, label)| (k == key).then_some(label))
}

fn value_to_input_text(kind: &str, value: &Value) -> String {
    match kind {
        "string" => value.as_str().unwrap_or_default().to_owned(),
        "nullable" => match value {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        },
        "number" => value
            .as_f64()
            .map(|n| {
                if (n - n.round()).abs() < 1e-9 {
                    format!("{}", n.round() as i64)
                } else {
                    n.to_string()
                }
            })
            .unwrap_or_default(),
        "array" => {
            if let Some(arr) = value.as_array()
                && arr.iter().all(Value::is_string)
            {
                return arr
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
            }
            serde_json::to_string(value).unwrap_or_default()
        }
        _ => serde_json::to_string(value).unwrap_or_default(),
    }
}

fn parse_input_value(kind: &str, raw: &str, default_val: &Value) -> Result<Value, String> {
    let trimmed = raw.trim();
    match kind {
        "number" => trimmed
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .and_then(|n| {
                if default_val.is_i64() || default_val.is_u64() {
                    serde_json::Number::from_f64(n).map(|num| {
                        if (n - n.round()).abs() < 1e-9 {
                            Value::Number(serde_json::Number::from(n.round() as i64))
                        } else {
                            Value::Number(num)
                        }
                    })
                } else {
                    serde_json::Number::from_f64(n).map(Value::Number)
                }
            })
            .ok_or_else(|| "请输入有效数字".to_owned()),
        "string" => Ok(Value::String(raw.to_owned())),
        "nullable" => {
            if trimmed.is_empty() {
                Ok(Value::Null)
            } else {
                Ok(Value::String(trimmed.to_owned()))
            }
        }
        "array" => {
            if trimmed.starts_with('[') {
                serde_json::from_str::<Value>(trimmed)
                    .ok()
                    .filter(Value::is_array)
                    .ok_or_else(|| "请输入有效 JSON 数组或逗号分隔列表".to_owned())
            } else if trimmed.is_empty() {
                Ok(Value::Array(Vec::new()))
            } else {
                let items = trimmed
                    .split([',', '，'])
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| Value::String(s.to_owned()))
                    .collect();
                Ok(Value::Array(items))
            }
        }
        "object" => serde_json::from_str::<Value>(trimmed)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| "请输入有效 JSON 对象".to_owned()),
        _ => Ok(Value::String(raw.to_owned())),
    }
}

#[component]
pub fn HudConfigPane() -> impl IntoView {
    let app = expect_context::<AppState>();

    let payload = RwSignal::new(Option::<HudConfigResponse>::None);
    let dirty = RwSignal::new(BTreeMap::<String, Value>::new());
    let text_drafts = RwSignal::new(BTreeMap::<String, String>::new());
    let filter_text = RwSignal::new(String::new());
    let common_only = RwSignal::new(true);
    let busy = RwSignal::new(false);
    let status_text = RwSignal::new(String::new());
    let status_error = RwSignal::new(false);

    let load_config = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        status_text.set("读取中…".to_owned());
        status_error.set(false);
        spawn_local(async move {
            match fetch_json::<HudConfigResponse>("/api/hud-config").await {
                Ok(resp) => {
                    payload.set(Some(resp));
                    dirty.set(BTreeMap::new());
                    text_drafts.set(BTreeMap::new());
                    status_text.set(String::new());
                    status_error.set(false);
                }
                Err(err) => {
                    status_text.set(err);
                    status_error.set(true);
                }
            }
            busy.set(false);
        });
    };

    Effect::new(move |prev: Option<u64>| {
        let nonce = app.settings_load_hud_nonce.get();
        if prev.is_some() && payload.get_untracked().is_none() {
            load_config();
        }
        nonce
    });

    let visible_keys = Memo::new(move |_| {
        let Some(resp) = payload.get() else {
            return Vec::<HudConfigKeySchema>::new();
        };
        let query = filter_text.get().trim().to_ascii_lowercase();
        let only_common = common_only.get();

        if !query.is_empty() {
            return resp
                .keys
                .into_iter()
                .filter(|item| {
                    let key_l = item.key.to_ascii_lowercase();
                    let label_match = common_label(&item.key)
                        .is_some_and(|l| l.to_ascii_lowercase().contains(&query));
                    let desc_match = item
                        .description
                        .as_deref()
                        .is_some_and(|d| d.to_ascii_lowercase().contains(&query));
                    key_l.contains(&query) || label_match || desc_match
                })
                .collect();
        }

        if only_common {
            let mut out = Vec::new();
            for &(key, _) in COMMON_KEYS {
                if let Some(found) = resp.keys.iter().find(|k| k.key == key) {
                    out.push(found.clone());
                }
            }
            out
        } else {
            resp.keys
        }
    });

    let save_changes = move || {
        if busy.get_untracked() {
            return;
        }
        let updates = dirty.get_untracked();
        if updates.is_empty() {
            return;
        }
        let req = HudConfigPatchRequest {
            updates,
            undo: false,
        };
        let Ok(body) = serde_json::to_string(&req) else {
            return;
        };
        busy.set(true);
        status_text.set("保存中…".to_owned());
        status_error.set(false);
        spawn_local(async move {
            match post_json::<HudConfigResponse>("/api/hud-config", &body).await {
                Ok(resp) => {
                    payload.set(Some(resp));
                    dirty.set(BTreeMap::new());
                    text_drafts.set(BTreeMap::new());
                    status_text.set("已保存".to_owned());
                    status_error.set(false);
                    app.refresh_snapshot().await;
                }
                Err(err) => {
                    status_text.set(err);
                    status_error.set(true);
                }
            }
            busy.set(false);
        });
    };

    let undo_changes = move || {
        if busy.get_untracked() {
            return;
        }
        let req = HudConfigPatchRequest {
            updates: BTreeMap::new(),
            undo: true,
        };
        let Ok(body) = serde_json::to_string(&req) else {
            return;
        };
        busy.set(true);
        status_text.set("撤销中…".to_owned());
        status_error.set(false);
        spawn_local(async move {
            match post_json::<HudConfigResponse>("/api/hud-config", &body).await {
                Ok(resp) => {
                    payload.set(Some(resp));
                    dirty.set(BTreeMap::new());
                    text_drafts.set(BTreeMap::new());
                    status_text.set("已撤销上次保存".to_owned());
                    status_error.set(false);
                    app.refresh_snapshot().await;
                }
                Err(err) => {
                    status_text.set(err);
                    status_error.set(true);
                }
            }
            busy.set(false);
        });
    };

    view! {
        <section
            id="hud-settings"
            role="tabpanel"
            aria-labelledby="hud-tab"
            hidden=move || app.settings_page.get() != SettingsPage::Hud
        >
            <div class="hud-config-toolbar">
                <input
                    id="hud-search"
                    type="search"
                    placeholder="筛选配置项…"
                    aria-label="筛选终端 HUD 配置项"
                    prop:value=move || filter_text.get()
                    on:input=move |ev| {
                        if let Some(inp) = ev
                            .target()
                            .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                        {
                            filter_text.set(inp.value());
                        }
                    }
                />
                <div class="segmented hud-scope-toggle" role="group" aria-label="显示范围">
                    <button
                        type="button"
                        aria-pressed=move || if common_only.get() { "true" } else { "false" }
                        on:click=move |_| common_only.set(true)
                    >
                        "常用"
                    </button>
                    <button
                        type="button"
                        aria-pressed=move || if !common_only.get() { "true" } else { "false" }
                        on:click=move |_| common_only.set(false)
                    >
                        "全部"
                    </button>
                </div>
            </div>
            <div class="hud-config-list">
                <For
                    each=move || visible_keys.get()
                    key=|item| item.key.clone()
                    children=move |item| {
                        let key = item.key.clone();
                        let kind = item.kind.clone();
                        let read_only = item.read_only;
                        let overridden = item.overridden;
                        let allowed = item.allowed.clone();
                        let default_val = item.default.clone();
                        let base_val = item.value.clone();
                        let display_label = common_label(&key)
                            .map(str::to_owned)
                            .unwrap_or_else(|| key.clone());
                        let show_subkey = common_label(&key).is_some();

                        let key_for_val = key.clone();
                        let base_for_val = base_val.clone();
                        let current_value = move || {
                            dirty
                                .with(|d| d.get(&key_for_val).cloned())
                                .unwrap_or_else(|| base_for_val.clone())
                        };

                        let control = match kind.as_str() {
                            "boolean" => {
                                let k = key.clone();
                                let cur = current_value.clone();
                                view! {
                                    <label class="settings-switch">
                                        <input
                                            type="checkbox"
                                            aria-label=display_label.clone()
                                            prop:checked=move || cur().as_bool().unwrap_or(false)
                                            prop:disabled=read_only
                                            on:change=move |ev| {
                                                let checked = ev
                                                    .target()
                                                    .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                                    .is_some_and(|i| i.checked());
                                                dirty.update(|m| {
                                                    m.insert(k.clone(), Value::Bool(checked));
                                                });
                                                status_text.set("未保存的更改".to_owned());
                                                status_error.set(false);
                                            }
                                        />
                                        <span aria-hidden="true" />
                                    </label>
                                }
                                .into_any()
                            }
                            "enum" => {
                                let k = key.clone();
                                let cur = current_value.clone();
                                view! {
                                    <select
                                        class="hud-select"
                                        aria-label=display_label.clone()
                                        prop:value=move || cur().as_str().unwrap_or_default().to_owned()
                                        prop:disabled=read_only
                                        on:change=move |ev| {
                                            if let Some(sel) = ev
                                                .target()
                                                .and_then(|t| t.dyn_into::<HtmlSelectElement>().ok())
                                            {
                                                dirty.update(|m| {
                                                    m.insert(k.clone(), Value::String(sel.value()));
                                                });
                                                status_text.set("未保存的更改".to_owned());
                                                status_error.set(false);
                                            }
                                        }
                                    >
                                        {allowed
                                            .into_iter()
                                            .map(|opt| {
                                                let label = opt.clone();
                                                view! { <option value=opt>{label}</option> }
                                            })
                                            .collect_view()}
                                    </select>
                                }
                                .into_any()
                            }
                            _ => {
                                let k_read = key.clone();
                                let k_write = key.clone();
                                let kind_read = kind.clone();
                                let kind_write = kind.clone();
                                let cur = current_value.clone();
                                let def = default_val.clone();
                                let input_type = if kind == "number" { "number" } else { "text" };
                                view! {
                                    <input
                                        class="hud-input"
                                        type=input_type
                                        aria-label=display_label.clone()
                                        prop:disabled=read_only
                                        prop:value=move || {
                                            text_drafts
                                                .with(|m| m.get(&k_read).cloned())
                                                .unwrap_or_else(|| value_to_input_text(&kind_read, &cur()))
                                        }
                                        on:change=move |ev| {
                                            if let Some(inp) = ev
                                                .target()
                                                .and_then(|t| t.dyn_into::<HtmlInputElement>().ok())
                                            {
                                                let raw = inp.value();
                                                text_drafts.update(|m| {
                                                    m.insert(k_write.clone(), raw.clone());
                                                });
                                                match parse_input_value(&kind_write, &raw, &def) {
                                                    Ok(parsed) => {
                                                        dirty.update(|m| {
                                                            m.insert(k_write.clone(), parsed);
                                                        });
                                                        status_text.set("未保存的更改".to_owned());
                                                        status_error.set(false);
                                                    }
                                                    Err(msg) => {
                                                        status_text.set(msg);
                                                        status_error.set(true);
                                                    }
                                                }
                                            }
                                        }
                                    />
                                }
                                .into_any()
                            }
                        };

                        view! {
                            <div class="hud-config-row">
                                <div class="hud-config-copy">
                                    <span class="hud-config-label">{display_label}</span>
                                    <div class="hud-config-meta">
                                        {show_subkey.then(|| {
                                            let k_text = key.clone();
                                            view! { <code class="hud-key-code">{k_text}</code> }
                                        })}
                                        {overridden.then(|| view! { <span class="hud-tag">"工作区覆盖"</span> })}
                                        {read_only.then(|| view! { <span class="hud-tag">"只读"</span> })}
                                    </div>
                                </div>
                                <div class="hud-config-control">{control}</div>
                            </div>
                        }
                    }
                />
            </div>
            <div class="hud-config-actions">
                <output
                    id="hud-save-status"
                    role="status"
                    aria-live="polite"
                    data-state=move || if status_error.get() { "failed" } else { "" }
                >
                    {move || status_text.get()}
                </output>
                <div class="hud-action-buttons">
                    <button
                        id="hud-undo-btn"
                        type="button"
                        disabled=move || busy.get()
                        on:click=move |_| undo_changes()
                    >
                        "撤销"
                    </button>
                    <button
                        id="hud-save-btn"
                        type="button"
                        class="primary"
                        disabled=move || busy.get() || dirty.with(BTreeMap::is_empty)
                        on:click=move |_| save_changes()
                    >
                        "保存"
                    </button>
                </div>
            </div>
        </section>
    }
}
