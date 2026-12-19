/// Round positive values using half-away-from-zero semantics to match JS `Number.toFixed`.
pub fn format_fixed_js(value: f64, decimals: usize) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let scale = 10_f64.powi(decimals as i32);
    let rounded = if value >= 0.0 {
        (value * scale + 0.5 + 1e-12).floor() / scale
    } else {
        (value * scale - 0.5 - 1e-12).ceil() / scale
    };
    let clean = if rounded == 0.0 { 0.0 } else { rounded };
    format!("{clean:.decimals$}")
}

/// Format token count as `1.2M`, `45k`, or `800`.
pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{}M", format_fixed_js(n as f64 / 1_000_000.0, 1))
    } else if n >= 1_000 {
        format!("{}k", format_fixed_js(n as f64 / 1_000.0, 0))
    } else {
        n.to_string()
    }
}

/// Format desktop/orbit short count as `1.2M`, `36.7k`, or plain integer.
pub fn short_number(n: f64) -> String {
    if !n.is_finite() || n < 0.0 {
        return "—".to_owned();
    }
    if n >= 1_000_000.0 {
        format!("{}M", format_fixed_js(n / 1_000_000.0, 1))
    } else if n >= 1_000.0 {
        format!("{}k", format_fixed_js(n / 1_000.0, 1))
    } else {
        format!("{}", n.round() as u64)
    }
}

/// Format session duration milliseconds as `<1m`, `15m`, or `1h 30m`.
pub fn format_session_duration(ms: Option<f64>) -> String {
    let Some(ms) = ms else {
        return String::new();
    };
    if !ms.is_finite() || ms < 0.0 {
        return String::new();
    }
    let mins = (ms / 60_000.0).floor() as u64;
    if mins < 1 {
        "<1m".to_owned()
    } else if mins < 60 {
        format!("{mins}m")
    } else {
        format!("{}h {}m", mins / 60, mins % 60)
    }
}

/// Format bytes in base-1024 units (`B`, `KB`, `MB`, `GB`, `TB`).
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 10.0 || unit == 0 {
        format!("{} {}", format_fixed_js(value, 0), UNITS[unit])
    } else {
        format!("{} {}", format_fixed_js(value, 1), UNITS[unit])
    }
}

/// Format USD cost matching `src/cost.ts`: >=1 -> 2dp, >=0.1 -> 3dp, <0.1 -> 4dp.
pub fn format_usd(amount: f64) -> String {
    let decimals = if amount >= 1.0 {
        2
    } else if amount >= 0.1 {
        3
    } else {
        4
    };
    format!("${}", format_fixed_js(amount, decimals))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_tokens_matches_js_rounding() {
        assert_eq!(format_tokens(0), "0");
        assert_eq!(format_tokens(999), "999");
        assert_eq!(format_tokens(1_000), "1k");
        assert_eq!(format_tokens(1_500), "2k");
        assert_eq!(format_tokens(2_500), "3k");
        assert_eq!(format_tokens(45_000), "45k");
        assert_eq!(format_tokens(1_250_000), "1.3M");
    }

    #[test]
    fn format_usd_thresholds() {
        assert_eq!(format_usd(0.0), "$0.0000");
        assert_eq!(format_usd(0.0523), "$0.0523");
        assert_eq!(format_usd(0.25), "$0.250");
        assert_eq!(format_usd(1.23), "$1.23");
    }

    #[test]
    fn format_duration_ranges() {
        assert_eq!(format_session_duration(None), "");
        assert_eq!(format_session_duration(Some(10_000.0)), "<1m");
        assert_eq!(format_session_duration(Some(900_000.0)), "15m");
        assert_eq!(format_session_duration(Some(5_400_000.0)), "1h 30m");
    }
}
