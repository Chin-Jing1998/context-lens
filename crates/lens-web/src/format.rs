use js_sys::{Array, Date, Intl, Number, Object, Reflect};
use lens_types::{
    ActivityStatus, Category, MessageKind, TokenKey, Totals, format::format_fixed_js,
};
use wasm_bindgen::JsValue;

fn set_prop(obj: &Object, key: &str, val: JsValue) {
    let _ = Reflect::set(obj, &JsValue::from_str(key), &val);
}

pub fn format_zh_int(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    Number::from(value)
        .to_locale_string("zh-CN")
        .as_string()
        .unwrap_or_else(|| format!("{}", value as i64))
}

pub fn format_zh_max2(value: f64) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    let locales = Array::of1(&JsValue::from_str("zh-CN"));
    let opts = Object::new();
    set_prop(&opts, "maximumFractionDigits", JsValue::from_f64(2.0));
    let fmt = Intl::NumberFormat::new(&locales, &opts);
    fmt.format()
        .call1(&fmt, &JsValue::from_f64(value))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| format_fixed_js(value, 2))
}

pub fn format_en_amount(value: f64, max_digits: u32) -> String {
    if !value.is_finite() {
        return "—".to_owned();
    }
    let locales = Array::of1(&JsValue::from_str("en-US"));
    let opts = Object::new();
    set_prop(&opts, "minimumFractionDigits", JsValue::from_f64(2.0));
    set_prop(
        &opts,
        "maximumFractionDigits",
        JsValue::from_f64(f64::from(max_digits)),
    );
    let fmt = Intl::NumberFormat::new(&locales, &opts);
    fmt.format()
        .call1(&fmt, &JsValue::from_f64(value))
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| format_fixed_js(value, max_digits as usize))
}

pub fn count_u64(n: Option<u64>) -> String {
    match n {
        None => "—".to_owned(),
        Some(v) if v >= 1_000_000 => format!("{}M", format_fixed_js(v as f64 / 1_000_000.0, 2)),
        Some(v) if v >= 1_000 => format!("{}k", format_fixed_js(v as f64 / 1_000.0, 1)),
        Some(v) => format_zh_int(v as f64),
    }
}

pub fn count_f64(n: Option<f64>) -> String {
    match n {
        Some(v) if v.is_finite() => {
            if v.abs() >= 1_000_000.0 {
                format!("{}M", format_fixed_js(v / 1_000_000.0, 2))
            } else if v.abs() >= 1_000.0 {
                format!("{}k", format_fixed_js(v / 1_000.0, 1))
            } else {
                format_zh_int(v)
            }
        }
        _ => "—".to_owned(),
    }
}

pub fn exact_u64(n: u64) -> String {
    format_zh_int(n as f64)
}

pub fn exact_f64(n: Option<f64>) -> Option<String> {
    n.filter(|v| v.is_finite()).map(format_zh_int)
}

pub fn pct(n: Option<f64>) -> String {
    match n {
        Some(v) if v.is_finite() => format!("{}%", format_fixed_js(v, 1)),
        _ => "—".to_owned(),
    }
}

pub fn currency_symbol(currency: &str) -> String {
    match currency {
        "USD" => "$".to_owned(),
        "CNY" | "JPY" => "¥".to_owned(),
        "EUR" => "€".to_owned(),
        "GBP" => "£".to_owned(),
        other => format!("{other} "),
    }
}

pub fn cost_number(
    amount: Option<f64>,
    complete: bool,
    unpriced: bool,
    currency: Option<&str>,
) -> String {
    let Some(val) = amount.filter(|v| v.is_finite()) else {
        return if unpriced {
            "未定价".to_owned()
        } else {
            "—".to_owned()
        };
    };
    let symbol = currency.map(currency_symbol).unwrap_or_default();
    let digits = if val > 0.0 && val < 0.000_001 {
        12
    } else if val > 0.0 && val < 0.01 {
        6
    } else {
        2
    };
    let formatted = if val > 0.0 && val < 1e-12 {
        Number::from(val)
            .to_exponential(2)
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_else(|| format!("{val:.2e}"))
    } else {
        format_en_amount(val, digits)
    };
    let prefix = if complete { "≈ " } else { "≥ " };
    format!("{prefix}{symbol}{formatted}")
}

pub fn money_json(value: Option<&serde_json::Value>) -> String {
    let Some(obj) = value.and_then(|v| v.as_object()) else {
        return "—".to_owned();
    };
    let Some(amount) = obj
        .get("amount")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
    else {
        return "—".to_owned();
    };
    let currency = obj
        .get("currency")
        .and_then(|v| v.as_str())
        .unwrap_or("USD");
    let complete = obj
        .get("complete")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let symbol = currency_symbol(currency);
    let max_digits = if amount < 0.01 { 6 } else { 2 };
    let formatted = format_en_amount(amount, max_digits);
    let prefix = if complete { "≈ " } else { "≥ " };
    format!("{prefix}{symbol}{formatted}")
}

pub fn elapsed_ms(ms: Option<u64>, complete: bool) -> String {
    let Some(val) = ms else {
        return "—".to_owned();
    };
    let prefix = if complete { "" } else { "≥" };
    let v = val as f64;
    if val >= 3_600_000 {
        format!("{prefix}{} h", format_fixed_js(v / 3_600_000.0, 1))
    } else if val >= 60_000 {
        format!("{prefix}{} min", format_fixed_js(v / 60_000.0, 1))
    } else if val < 10_000 {
        format!("{prefix}{} s", format_fixed_js(v / 1_000.0, 2))
    } else {
        format!("{prefix}{} s", format_fixed_js(v / 1_000.0, 1))
    }
}

pub fn duration_ms_f64(ms: Option<f64>) -> String {
    let Some(val) = ms.filter(|v| v.is_finite()) else {
        return "—".to_owned();
    };
    if val >= 60_000.0 {
        format!("{} min", format_fixed_js(val / 60_000.0, 1))
    } else if val < 10_000.0 {
        format!("{} s", format_fixed_js(val / 1_000.0, 2))
    } else {
        format!("{} s", format_fixed_js(val / 1_000.0, 1))
    }
}

pub fn clock_ms(ms: Option<f64>) -> String {
    let Some(val) = ms.filter(|v| v.is_finite()) else {
        return "—".to_owned();
    };
    let seconds = (val.max(0.0) / 1_000.0).floor() as u64;
    let h = seconds / 3600;
    let m = (seconds / 60) % 60;
    let s = seconds % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn parse_iso_ms(iso: &str) -> Option<f64> {
    let ms = Date::parse(iso);
    ms.is_finite().then_some(ms)
}

pub fn time_shanghai(iso: Option<&str>) -> String {
    let Some(raw) = iso else {
        return "—".to_owned();
    };
    let Some(ms) = parse_iso_ms(raw) else {
        return "—".to_owned();
    };
    let locales = Array::of1(&JsValue::from_str("zh-CN"));
    let opts = Object::new();
    set_prop(&opts, "timeZone", JsValue::from_str("Asia/Shanghai"));
    set_prop(&opts, "month", JsValue::from_str("numeric"));
    set_prop(&opts, "day", JsValue::from_str("numeric"));
    set_prop(&opts, "hour", JsValue::from_str("2-digit"));
    set_prop(&opts, "minute", JsValue::from_str("2-digit"));
    set_prop(&opts, "second", JsValue::from_str("2-digit"));
    set_prop(&opts, "hour12", JsValue::from_bool(false));
    let fmt = Intl::DateTimeFormat::new(&locales, &opts);
    let date = Date::new(&JsValue::from_f64(ms));
    fmt.format()
        .call1(&fmt, &date)
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_else(|| "—".to_owned())
}

pub fn cost_request_time(iso: &str) -> String {
    let Some(ms) = parse_iso_ms(iso) else {
        return String::new();
    };
    let locales = Array::of1(&JsValue::from_str("zh-CN"));
    let opts = Object::new();
    set_prop(&opts, "month", JsValue::from_str("numeric"));
    set_prop(&opts, "day", JsValue::from_str("numeric"));
    set_prop(&opts, "hour", JsValue::from_str("2-digit"));
    set_prop(&opts, "minute", JsValue::from_str("2-digit"));
    set_prop(&opts, "hour12", JsValue::from_bool(false));
    let fmt = Intl::DateTimeFormat::new(&locales, &opts);
    let date = Date::new(&JsValue::from_f64(ms));
    fmt.format()
        .call1(&fmt, &date)
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default()
}

pub fn local_datetime(iso: Option<&str>) -> String {
    let Some(raw) = iso else {
        return "—".to_owned();
    };
    let Some(ms) = parse_iso_ms(raw) else {
        return "—".to_owned();
    };
    let date = Date::new(&JsValue::from_f64(ms));
    let opts = Object::new();
    set_prop(&opts, "hour12", JsValue::from_bool(false));
    date.to_locale_string("zh-CN", &opts)
        .as_string()
        .unwrap_or_else(|| "—".to_owned())
}

pub fn local_time(iso: Option<&str>) -> String {
    let Some(raw) = iso else {
        return "—".to_owned();
    };
    let Some(ms) = parse_iso_ms(raw) else {
        return "—".to_owned();
    };
    let date = Date::new(&JsValue::from_f64(ms));
    let opts = Object::new();
    set_prop(&opts, "hour12", JsValue::from_bool(false));
    date.to_locale_time_string("zh-CN")
        .as_string()
        .and_then(|_| {
            Reflect::get(&date, &JsValue::from_str("toLocaleTimeString"))
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
                .and_then(|f| f.call2(&date, &JsValue::from_str("zh-CN"), &opts).ok())
                .and_then(|v| v.as_string())
        })
        .unwrap_or_else(|| "—".to_owned())
}

pub fn today_iso() -> String {
    let locales = Array::of1(&JsValue::from_str("en-CA"));
    let opts = Object::new();
    set_prop(&opts, "year", JsValue::from_str("numeric"));
    set_prop(&opts, "month", JsValue::from_str("2-digit"));
    set_prop(&opts, "day", JsValue::from_str("2-digit"));
    let fmt = Intl::DateTimeFormat::new(&locales, &opts);
    let now = Date::new_0();
    let parts = fmt.format_to_parts(&now);
    let mut year = String::new();
    let mut month = String::new();
    let mut day = String::new();
    for part in parts.iter() {
        let kind = Reflect::get(&part, &JsValue::from_str("type"))
            .ok()
            .and_then(|v| v.as_string());
        let val = Reflect::get(&part, &JsValue::from_str("value"))
            .ok()
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        match kind.as_deref() {
            Some("year") => year = val,
            Some("month") => month = val,
            Some("day") => day = val,
            _ => {}
        }
    }
    if !year.is_empty() && !month.is_empty() && !day.is_empty() {
        format!("{year}-{month}-{day}")
    } else {
        let y = now.get_full_year();
        let m = now.get_month() + 1;
        let d = now.get_date();
        format!("{y:04}-{m:02}-{d:02}")
    }
}

pub fn local_timezone() -> String {
    let fmt = Intl::DateTimeFormat::new(&Array::new(), &Object::new());
    let resolved = fmt.resolved_options();
    Reflect::get(&resolved, &JsValue::from_str("timeZone"))
        .ok()
        .and_then(|v| v.as_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "UTC".to_owned())
}

pub fn client_name(value: &str) -> &str {
    match value {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "agy" => "Antigravity",
        "opencode" => "OpenCode",
        "mimocode" => "MiMo Code",
        "deepseek" => "DeepSeek",
        "zcode" => "ZCode",
        other => other,
    }
}

pub fn category_name(cat: Category) -> &'static str {
    match cat {
        Category::McpTools => "MCP 工具",
        Category::SystemTools => "系统工具",
        Category::Skills => "技能",
        Category::SystemPrompt => "系统提示词",
        Category::MemoryFiles => "记忆文件",
        Category::McpInstructions => "MCP 服务指令",
        Category::Rules => "规则",
        Category::Subagents => "子代理",
        Category::Workflows => "工作流",
        Category::Plugins => "插件",
        Category::Flows => "自动化流程",
        Category::Messages => "对话内容",
        Category::Unclassified => "未分类占用",
        Category::Buffer => "压缩缓冲",
        Category::Free => "可用空间",
    }
}

pub fn message_kind_name(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::User => "用户消息",
        MessageKind::Assistant => "助手回复",
        MessageKind::Thinking => "明文推理",
        MessageKind::ToolCall => "工具调用",
        MessageKind::ToolResult => "工具返回",
        MessageKind::Tools => "工具调用与返回",
        MessageKind::System => "系统消息",
        MessageKind::File => "文件正文",
        MessageKind::Plan => "计划正文",
        MessageKind::Summary => "压缩摘要",
        MessageKind::Other => "其他文本",
    }
}

pub fn activity_status_label(status: ActivityStatus) -> &'static str {
    match status {
        ActivityStatus::Succeeded => "成功",
        ActivityStatus::Failed => "失败",
        ActivityStatus::Rejected => "已拒绝",
        ActivityStatus::Running => "运行中",
        ActivityStatus::Unknown => "结果未知",
    }
}

pub fn activity_status_str(status: ActivityStatus) -> &'static str {
    match status {
        ActivityStatus::Succeeded => "succeeded",
        ActivityStatus::Failed => "failed",
        ActivityStatus::Rejected => "rejected",
        ActivityStatus::Running => "running",
        ActivityStatus::Unknown => "unknown",
    }
}

pub fn detail_state_label(status: &str) -> &'static str {
    match status {
        "succeeded" => "成功",
        "failed" => "失败",
        "rejected" => "已拒绝",
        "running" => "运行中",
        "unknown" => "状态未知",
        "completed" => "已完成",
        "pending" => "待执行",
        "in_progress" => "进行中",
        _ => "状态未知",
    }
}

pub fn usage_token_value(totals: &Totals, key: TokenKey) -> Option<u64> {
    if totals
        .missing_tokens
        .as_ref()
        .is_some_and(|missing| missing.contains(&key))
    {
        return None;
    }
    Some(match key {
        TokenKey::Input => totals.input,
        TokenKey::Output => totals.output,
        TokenKey::CacheRead => totals.cache_read,
        TokenKey::CacheWrite => totals.cache_write,
        TokenKey::CacheWrite5m => totals.cache_write_5m,
        TokenKey::CacheWrite1h => totals.cache_write_1h,
        TokenKey::Reasoning => totals.reasoning,
    })
}

pub fn format_window_minutes(window: Option<u64>) -> String {
    let Some(mins) = window.filter(|&w| w > 0) else {
        return String::new();
    };
    if mins.is_multiple_of(1440) {
        format!("{} 天", mins / 1440)
    } else if mins.is_multiple_of(60) {
        format!("{} 小时", mins / 60)
    } else {
        format!("{mins} 分钟")
    }
}

use wasm_bindgen::JsCast;
