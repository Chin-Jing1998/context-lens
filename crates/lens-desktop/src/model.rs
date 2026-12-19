use crate::geometry::Point;
use lens_types::{HudSnapshot, StartAccuracy, TimingStatus, UsageThresholds};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub struct OrbitGeometry;

impl OrbitGeometry {
    pub const DIAMETER: f64 = 256.0;
    pub const CENTER: Point = Point { x: 128.0, y: 128.0 };
    pub const OUTER_RADIUS: f64 = 123.0;
    pub const INNER_RADIUS: f64 = 43.0;
    pub const LABEL_RADIUS: f64 = 86.0;
    pub const BALL_SIZE: f64 = 56.0;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Rgba {
    pub const fn hex(hex: u32, a: f64) -> Self {
        Self {
            r: ((hex >> 16) & 0xff) as f64 / 255.0,
            g: ((hex >> 8) & 0xff) as f64 / 255.0,
            b: (hex & 0xff) as f64 / 255.0,
            a,
        }
    }

    pub const fn with_alpha(self, a: f64) -> Self {
        Self { a, ..self }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LensMaterial {
    Native,
    Glass,
    Graphite,
    Porcelain,
    Spectrum,
    Ink,
    Bronze,
    Cobalt,
}

impl LensMaterial {
    pub const ALL: [Self; 8] = [
        Self::Native,
        Self::Glass,
        Self::Graphite,
        Self::Porcelain,
        Self::Spectrum,
        Self::Ink,
        Self::Bronze,
        Self::Cobalt,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Glass => "glass",
            Self::Graphite => "graphite",
            Self::Porcelain => "porcelain",
            Self::Spectrum => "spectrum",
            Self::Ink => "ink",
            Self::Bronze => "bronze",
            Self::Cobalt => "cobalt",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Native => "原生玻璃",
            Self::Glass => "清透玻璃",
            Self::Graphite => "石墨仪表",
            Self::Porcelain => "白瓷柔光",
            Self::Spectrum => "光谱轨道",
            Self::Ink => "水墨宋韵",
            Self::Bronze => "青铜书卷",
            Self::Cobalt => "青蓝刻度",
        }
    }

    pub const fn accent_rgba(self) -> Rgba {
        match self {
            Self::Graphite => Rgba::hex(0x74B8FF, 1.0),
            Self::Porcelain => Rgba::hex(0x43876D, 1.0),
            Self::Spectrum => Rgba::hex(0x9B8AE9, 1.0),
            Self::Ink => Rgba::hex(0x343B38, 1.0),
            Self::Bronze => Rgba::hex(0xCFA976, 1.0),
            Self::Cobalt => Rgba::hex(0x75DBF1, 1.0),
            Self::Native | Self::Glass => Rgba::hex(0x007AFF, 1.0),
        }
    }

    pub const fn ink_rgba(self, dark: bool) -> Rgba {
        match self {
            Self::Graphite | Self::Spectrum | Self::Cobalt => Rgba::hex(0xF0F4FF, 1.0),
            Self::Porcelain => Rgba::hex(0x2D4C40, 1.0),
            Self::Glass => Rgba::hex(0x193A58, 1.0),
            Self::Ink => Rgba::hex(0x252B28, 1.0),
            Self::Bronze => Rgba::hex(0xF1EAD3, 1.0),
            Self::Native => {
                if dark {
                    Rgba::hex(0xF5F5F7, 1.0)
                } else {
                    Rgba::hex(0x1D1D1F, 1.0)
                }
            }
        }
    }

    pub const fn surface_rgba(self, dark: bool, selected: bool) -> Rgba {
        match self {
            Self::Native => {
                if dark {
                    Rgba {
                        r: 0.08,
                        g: 0.08,
                        b: 0.08,
                        a: if selected { 0.60 } else { 0.68 },
                    }
                } else {
                    Rgba {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: if selected { 0.065 } else { 0.012 },
                    }
                }
            }
            Self::Glass => {
                if selected {
                    Rgba::hex(0xBBD7F6, 0.80)
                } else {
                    Rgba::hex(0xEAF3FC, if dark { 0.86 } else { 0.50 })
                }
            }
            Self::Graphite => Rgba::hex(if selected { 0x354B65 } else { 0x252E3A }, 0.98),
            Self::Porcelain => Rgba::hex(if selected { 0xD6ECE0 } else { 0xF1F5EE }, 0.98),
            Self::Spectrum => Rgba::hex(if selected { 0x393365 } else { 0x161D33 }, 0.98),
            Self::Ink => Rgba::hex(if selected { 0xE6E9DF } else { 0xFFFFF7 }, 0.98),
            Self::Bronze => Rgba::hex(if selected { 0x43563D } else { 0x26352E }, 0.98),
            Self::Cobalt => Rgba::hex(if selected { 0x135171 } else { 0x0D3454 }, 0.98),
        }
    }

    pub const fn gradient_start_rgba(self) -> Option<Rgba> {
        match self {
            Self::Porcelain => Some(Rgba::hex(0xFFFFF9, 1.0)),
            Self::Graphite => Some(Rgba::hex(0x39414C, 1.0)),
            Self::Bronze => Some(Rgba::hex(0x4B5B44, 1.0)),
            Self::Cobalt => Some(Rgba::hex(0x205F7D, 1.0)),
            Self::Spectrum => Some(Rgba::hex(0x374158, 1.0)),
            Self::Native | Self::Glass | Self::Ink => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LensMotion {
    Native,
    Instant,
    Settle,
    Magnetic,
    Sequence,
}

impl LensMotion {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Instant => "instant",
            Self::Settle => "settle",
            Self::Magnetic => "magnetic",
            Self::Sequence => "sequence",
        }
    }

    pub const fn enter(self) -> f64 {
        match self {
            Self::Native => 0.22,
            Self::Instant => 0.0,
            Self::Settle => 0.26,
            Self::Magnetic => 0.32,
            Self::Sequence => 0.33,
        }
    }

    pub const fn exit(self) -> f64 {
        match self {
            Self::Native => 0.16,
            Self::Instant => 0.0,
            Self::Settle => 0.17,
            Self::Magnetic | Self::Sequence => 0.20,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LensChineseFont {
    Song,
    Fangsong,
    Kai,
    System,
}

impl LensChineseFont {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Song => "song",
            Self::Fangsong => "fangsong",
            Self::Kai => "kai",
            Self::System => "system",
        }
    }

    pub const fn postscript_names(self) -> &'static [&'static str] {
        match self {
            Self::Song => &["STSongti-SC-Regular", "Songti SC"],
            Self::Fangsong => &["STFangsong", "FangSong"],
            Self::Kai => &["STKaiti", "Kaiti SC"],
            Self::System => &["PingFangSC-Regular", "PingFang SC"],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LensTypography {
    pub chinese: LensChineseFont,
    pub bold: bool,
    pub italic: bool,
}

impl LensTypography {
    pub const fn number_font_name(self) -> &'static str {
        match (self.bold, self.italic) {
            (true, true) => "TimesNewRomanPS-BoldItalicMT",
            (true, false) => "TimesNewRomanPS-BoldMT",
            (false, true) => "TimesNewRomanPS-ItalicMT",
            (false, false) => "TimesNewRomanPSMT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LensUITheme {
    Native,
    Glass,
    Graphite,
    Porcelain,
    Spectrum,
    Contrast,
    Ink,
    Bronze,
    Cobalt,
}

impl LensUITheme {
    pub const ALL: [Self; 9] = [
        Self::Native,
        Self::Glass,
        Self::Graphite,
        Self::Porcelain,
        Self::Spectrum,
        Self::Contrast,
        Self::Ink,
        Self::Bronze,
        Self::Cobalt,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "native" => Some(Self::Native),
            "glass" => Some(Self::Glass),
            "graphite" => Some(Self::Graphite),
            "porcelain" => Some(Self::Porcelain),
            "spectrum" => Some(Self::Spectrum),
            "contrast" => Some(Self::Contrast),
            "ink" => Some(Self::Ink),
            "bronze" => Some(Self::Bronze),
            "cobalt" => Some(Self::Cobalt),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Glass => "glass",
            Self::Graphite => "graphite",
            Self::Porcelain => "porcelain",
            Self::Spectrum => "spectrum",
            Self::Contrast => "contrast",
            Self::Ink => "ink",
            Self::Bronze => "bronze",
            Self::Cobalt => "cobalt",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Contrast => "墨芯玻璃",
            Self::Native => LensMaterial::Native.title(),
            Self::Glass => LensMaterial::Glass.title(),
            Self::Graphite => LensMaterial::Graphite.title(),
            Self::Porcelain => LensMaterial::Porcelain.title(),
            Self::Spectrum => LensMaterial::Spectrum.title(),
            Self::Ink => LensMaterial::Ink.title(),
            Self::Bronze => LensMaterial::Bronze.title(),
            Self::Cobalt => LensMaterial::Cobalt.title(),
        }
    }

    pub const fn ball(self) -> LensMaterial {
        match self {
            Self::Contrast => LensMaterial::Graphite,
            Self::Native => LensMaterial::Native,
            Self::Glass => LensMaterial::Glass,
            Self::Graphite => LensMaterial::Graphite,
            Self::Porcelain => LensMaterial::Porcelain,
            Self::Spectrum => LensMaterial::Spectrum,
            Self::Ink => LensMaterial::Ink,
            Self::Bronze => LensMaterial::Bronze,
            Self::Cobalt => LensMaterial::Cobalt,
        }
    }

    pub const fn island(self) -> LensMaterial {
        match self {
            Self::Contrast => LensMaterial::Glass,
            Self::Native => LensMaterial::Native,
            Self::Glass => LensMaterial::Glass,
            Self::Graphite => LensMaterial::Graphite,
            Self::Porcelain => LensMaterial::Porcelain,
            Self::Spectrum => LensMaterial::Spectrum,
            Self::Ink => LensMaterial::Ink,
            Self::Bronze => LensMaterial::Bronze,
            Self::Cobalt => LensMaterial::Cobalt,
        }
    }

    pub const fn motion(self) -> LensMotion {
        match self {
            Self::Native => LensMotion::Native,
            Self::Glass | Self::Porcelain | Self::Bronze => LensMotion::Settle,
            Self::Graphite | Self::Contrast => LensMotion::Magnetic,
            Self::Spectrum | Self::Cobalt => LensMotion::Sequence,
            Self::Ink => LensMotion::Instant,
        }
    }

    pub const fn typography(self) -> LensTypography {
        match self {
            Self::Native => LensTypography {
                chinese: LensChineseFont::System,
                bold: false,
                italic: false,
            },
            Self::Glass | Self::Ink => LensTypography {
                chinese: LensChineseFont::Song,
                bold: false,
                italic: false,
            },
            Self::Graphite => LensTypography {
                chinese: LensChineseFont::Fangsong,
                bold: true,
                italic: false,
            },
            Self::Porcelain => LensTypography {
                chinese: LensChineseFont::Kai,
                bold: false,
                italic: false,
            },
            Self::Spectrum => LensTypography {
                chinese: LensChineseFont::Song,
                bold: true,
                italic: false,
            },
            Self::Contrast => LensTypography {
                chinese: LensChineseFont::Song,
                bold: false,
                italic: true,
            },
            Self::Bronze => LensTypography {
                chinese: LensChineseFont::Fangsong,
                bold: true,
                italic: true,
            },
            Self::Cobalt => LensTypography {
                chinese: LensChineseFont::Kai,
                bold: true,
                italic: false,
            },
        }
    }

    pub const fn card_radius(self) -> f64 {
        match self {
            Self::Native => 20.0,
            Self::Glass | Self::Spectrum | Self::Contrast => 18.0,
            Self::Graphite => 12.0,
            Self::Porcelain => 22.0,
            Self::Ink => 8.0,
            Self::Bronze => 10.0,
            Self::Cobalt => 14.0,
        }
    }

    pub const fn extra_width(self) -> f64 {
        match self {
            Self::Native => 0.0,
            Self::Glass => 12.0,
            Self::Graphite | Self::Spectrum | Self::Cobalt => 24.0,
            Self::Porcelain | Self::Contrast => 20.0,
            Self::Ink => 16.0,
            Self::Bronze => 28.0,
        }
    }

    pub const fn width_for(self, island: LensIsland) -> f64 {
        island.width() + self.extra_width()
    }

    pub const fn settings_width(self) -> f64 {
        420.0 + self.extra_width()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LensUIStyle {
    pub theme: LensUITheme,
}

impl Default for LensUIStyle {
    fn default() -> Self {
        Self {
            theme: LensUITheme::Native,
        }
    }
}

impl LensUIStyle {
    pub const fn new(theme: LensUITheme) -> Self {
        Self { theme }
    }

    pub const fn typography(self) -> LensTypography {
        self.theme.typography()
    }

    pub const fn warning_pulse(self) -> bool {
        !matches!(self.theme, LensUITheme::Ink)
    }

    pub const fn ball(self) -> LensMaterial {
        self.theme.ball()
    }

    pub const fn island(self) -> LensMaterial {
        self.theme.island()
    }

    pub const fn motion(self) -> LensMotion {
        self.theme.motion()
    }

    pub fn message(self) -> Map<String, Value> {
        let t = self.typography();
        let mut m = Map::new();
        m.insert("uiTheme".to_owned(), json!(self.theme.as_str()));
        m.insert("uiBall".to_owned(), json!(self.ball().as_str()));
        m.insert("uiIsland".to_owned(), json!(self.island().as_str()));
        m.insert("uiMotion".to_owned(), json!(self.motion().as_str()));
        m.insert("uiChinese".to_owned(), json!(t.chinese.as_str()));
        m.insert("uiBold".to_owned(), json!(t.bold.to_string()));
        m.insert("uiItalic".to_owned(), json!(t.italic.to_string()));
        m.insert(
            "uiPulse".to_owned(),
            json!(self.warning_pulse().to_string()),
        );
        m
    }

    pub fn apply(&mut self, body: &Map<String, Value>) -> bool {
        let Some(raw) = body.get("uiTheme").and_then(Value::as_str) else {
            return false;
        };
        let Some(theme) = LensUITheme::parse(raw) else {
            return false;
        };
        self.theme = theme;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LensIsland {
    Context,
    Usage,
    Cost,
    Commands,
    Skills,
    Mcp,
    Runtime,
}

impl LensIsland {
    pub const ALL: [Self; 7] = [
        Self::Context,
        Self::Usage,
        Self::Cost,
        Self::Commands,
        Self::Skills,
        Self::Mcp,
        Self::Runtime,
    ];

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "context" => Some(Self::Context),
            "usage" => Some(Self::Usage),
            "cost" => Some(Self::Cost),
            "commands" => Some(Self::Commands),
            "skills" => Some(Self::Skills),
            "mcp" => Some(Self::Mcp),
            "runtime" => Some(Self::Runtime),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Usage => "usage",
            Self::Cost => "cost",
            Self::Commands => "commands",
            Self::Skills => "skills",
            Self::Mcp => "mcp",
            Self::Runtime => "runtime",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Context => "上下文",
            Self::Usage => "用量",
            Self::Cost => "费用",
            Self::Commands => "命令行",
            Self::Skills => "技能",
            Self::Mcp => "MCP",
            Self::Runtime => "会话",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Context => 0,
            Self::Usage => 1,
            Self::Cost => 2,
            Self::Commands => 3,
            Self::Skills => 4,
            Self::Mcp => 5,
            Self::Runtime => 6,
        }
    }

    pub const fn span_deg(self) -> f64 {
        360.0 / 7.0
    }

    pub fn start_deg(self) -> f64 {
        90.0 - (self.index() as f64) * self.span_deg()
    }

    pub const fn width(self) -> f64 {
        match self {
            Self::Context => 360.0,
            Self::Usage => 396.0,
            Self::Cost => 440.0,
            Self::Runtime => 460.0,
            Self::Commands | Self::Skills | Self::Mcp => 420.0,
        }
    }

    pub const fn height(self) -> f64 {
        match self {
            Self::Context => 320.0,
            Self::Usage => 520.0,
            Self::Cost => 420.0,
            Self::Commands | Self::Skills | Self::Mcp | Self::Runtime => 500.0,
        }
    }

    pub fn label_point(self) -> Point {
        let angle = (self.start_deg() - self.span_deg() / 2.0).to_radians();
        Point {
            x: OrbitGeometry::CENTER.x + OrbitGeometry::LABEL_RADIUS * angle.cos(),
            y: OrbitGeometry::CENTER.y + OrbitGeometry::LABEL_RADIUS * angle.sin(),
        }
    }

    pub fn contains_point(self, point: Point, material: LensMaterial) -> bool {
        if material == LensMaterial::Spectrum {
            let c = self.label_point();
            let dx = (point.x - c.x).abs();
            let dy = (point.y - c.y).abs();
            let hw = 34.0;
            let hh = 23.0;
            let r = 13.0;
            if dx > hw || dy > hh {
                return false;
            }
            if dx <= hw - r || dy <= hh - r {
                return true;
            }
            let cx = dx - (hw - r);
            let cy = dy - (hh - r);
            return cx * cx + cy * cy <= r * r;
        }
        let dx = point.x - OrbitGeometry::CENTER.x;
        let dy = point.y - OrbitGeometry::CENTER.y;
        let dist = dx.hypot(dy);
        if !(OrbitGeometry::INNER_RADIUS..=OrbitGeometry::OUTER_RADIUS).contains(&dist) {
            return false;
        }
        let gap = if material == LensMaterial::Porcelain {
            5.0
        } else {
            2.5
        };
        let mut deg = dy.atan2(dx).to_degrees();
        // Normalize angle relative to sector start going clockwise (decreasing angle)
        let start = self.start_deg() - gap;
        let end = self.start_deg() - self.span_deg() + gap;
        while deg > start {
            deg -= 360.0;
        }
        while deg < start - 360.0 {
            deg += 360.0;
        }
        deg <= start && deg >= end
    }

    pub fn at(point: Point, material: LensMaterial) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|island| island.contains_point(point, material))
    }
}

pub fn short_number(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "—".to_owned();
    }
    if value >= 1_000_000.0 {
        format!("{:.1}M", value / 1_000_000.0)
    } else if value >= 1_000.0 {
        format!("{:.1}k", value / 1_000.0)
    } else {
        format!("{value:.0}")
    }
}

pub fn context_percent_value(context: &Map<String, Value>, client: &str) -> Option<f64> {
    let field = if client == "claude" {
        "windowPercent"
    } else {
        "percent"
    };
    context
        .get(field)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)
}

pub fn context_reading(percent: Option<f64>, used_tokens: Option<f64>) -> String {
    if let Some(v) = percent.filter(|v| v.is_finite() && *v >= 0.0) {
        return format!("{v:.1}%");
    }
    if let Some(v) = used_tokens.filter(|v| v.is_finite() && *v >= 0.0) {
        return short_number(v);
    }
    "—".to_owned()
}

pub fn ball_reading_text(
    percent: Option<f64>,
    used_tokens: Option<f64>,
    estimated: bool,
) -> String {
    if let Some(p) = percent.filter(|v| v.is_finite() && *v >= 0.0) {
        let prefix = if estimated { "≈" } else { "" };
        format!("{prefix}{p:.0}%")
    } else {
        context_reading(None, used_tokens)
    }
}

#[derive(Debug, Clone)]
pub struct SurfaceReadings {
    pub percent: Option<f64>,
    pub used_tokens: Option<f64>,
    pub window_estimated: bool,
    pub protected_branch: bool,
    pub usage_thresholds: UsageThresholds,
    pub running_agents: u64,
    pub running_workflows: u64,
    pub last_turn_tokens: Option<u64>,
    pub client_label: String,
    pub help: String,
    pub islands: BTreeMap<LensIsland, String>,
    pub runtime_tooltip: Option<String>,
}

impl Default for SurfaceReadings {
    fn default() -> Self {
        Self::waiting("等待对话", "自动跟随活跃对话")
    }
}

impl SurfaceReadings {
    pub fn waiting(client_label: &str, help: &str) -> Self {
        let mut islands = BTreeMap::new();
        for island in LensIsland::ALL {
            islands.insert(island, "—".to_owned());
        }
        Self {
            percent: None,
            used_tokens: None,
            window_estimated: false,
            protected_branch: false,
            usage_thresholds: UsageThresholds::default_bands(),
            running_agents: 0,
            running_workflows: 0,
            last_turn_tokens: None,
            client_label: client_label.to_owned(),
            help: help.to_owned(),
            islands,
            runtime_tooltip: None,
        }
    }

    pub fn menu_bar_title(&self, metric: &str) -> String {
        let ctx_text = if self.percent.is_some() || self.used_tokens.is_some() {
            ball_reading_text(self.percent, self.used_tokens, self.window_estimated)
        } else {
            String::new()
        };
        let cost_text = self
            .islands
            .get(&LensIsland::Cost)
            .map(String::as_str)
            .filter(|s| !s.is_empty() && *s != "—" && *s != "未定价")
            .unwrap_or("")
            .to_owned();

        let body = match metric {
            "none" => String::new(),
            "cost" => cost_text,
            "both" => match (ctx_text.is_empty(), cost_text.is_empty()) {
                (false, false) => format!("{ctx_text} · {cost_text}"),
                (false, true) => ctx_text,
                (true, false) => cost_text,
                (true, true) => String::new(),
            },
            _ => ctx_text,
        };

        if body.is_empty() {
            if self.protected_branch && metric != "none" {
                " !".to_owned()
            } else {
                String::new()
            }
        } else if self.protected_branch {
            format!(" {body} !")
        } else {
            format!(" {body}")
        }
    }

    pub fn from_snapshot(snap: &HudSnapshot, mode: &str) -> Self {
        let client = snap.session.client.as_str();
        let percent = if client == "claude" {
            snap.context.window_percent
        } else {
            snap.context.percent
        }
        .filter(|v| v.is_finite() && *v >= 0.0);
        let used_tokens = snap.context.used_tokens.map(|v| v as f64);
        let estimated = snap.context.window_estimated == Some(true);
        let reading_tokens = if percent.is_none() { used_tokens } else { None };
        let ctx_reading = format!(
            "{}{}",
            if estimated && percent.is_some() {
                "≈"
            } else {
                ""
            },
            context_reading(percent, reading_tokens)
        );

        let mut islands = BTreeMap::new();
        islands.insert(LensIsland::Context, ctx_reading);

        let totals = &snap.totals.all;
        let total_io = totals.input.saturating_add(totals.output);
        let usage_text = if total_io > 0 || totals.requests.unwrap_or(0) > 0 {
            format!(
                "{}{}",
                if totals.complete { "" } else { "≥" },
                short_number(total_io as f64)
            )
        } else {
            "—".to_owned()
        };
        islands.insert(LensIsland::Usage, usage_text);

        let cost_text = if let Some(amount) = snap.cost.amount.filter(|v| v.is_finite()) {
            let prefix = if snap.cost.complete { "" } else { "≥" };
            let sym = match snap.cost.currency.as_str() {
                "USD" => "$".to_owned(),
                "CNY" => "¥".to_owned(),
                other => format!("{other} "),
            };
            let formatted = if amount > 0.0 && amount < 0.01 {
                format!("{amount:.4}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            } else {
                format!("{amount:.2}")
            };
            format!("{prefix}{sym}{formatted}")
        } else if !snap.cost.unpriced_models.is_empty() {
            "未定价".to_owned()
        } else {
            "—".to_owned()
        };
        islands.insert(LensIsland::Cost, cost_text);

        let act = snap.activity.as_ref();
        for (island, total_opt) in [
            (LensIsland::Commands, act.map(|a| a.commands.total)),
            (LensIsland::Skills, act.map(|a| a.skills.total)),
            (LensIsland::Mcp, act.map(|a| a.mcp.total)),
        ] {
            let complete = act.map(|a| a.complete).unwrap_or(true);
            let txt = match total_opt {
                Some(0) if !complete => "—".to_owned(),
                Some(n) => format!(
                    "{}{}",
                    if complete { "" } else { "≥" },
                    short_number(n as f64)
                ),
                None => "—".to_owned(),
            };
            islands.insert(island, txt);
        }

        let mut runtime_tooltip = None;
        let runtime_text = if let Some(timing) = snap.timing.as_ref()
            && let Some(elapsed_ms) = timing.elapsed_ms
        {
            let secs = elapsed_ms / 1000;
            let hours = secs / 3600;
            let mins = (secs / 60) % 60;
            let rem_secs = secs % 60;
            let prefix = if timing.start_accuracy == StartAccuracy::Observed {
                "≈"
            } else {
                ""
            };
            let status_hint = match timing.status {
                TimingStatus::Running => " · 运行中",
                TimingStatus::Interrupted => " · 已中断",
                _ => "",
            };
            runtime_tooltip = Some(format!(
                "会话时长 {:02}:{:02}:{:02}{status_hint}",
                hours, mins, rem_secs
            ));
            if hours > 0 {
                format!("{prefix}{hours}h {mins:02}m")
            } else {
                format!("{prefix}{}m {rem_secs:02}s", secs / 60)
            }
        } else {
            "—".to_owned()
        };
        islands.insert(LensIsland::Runtime, runtime_text);

        let tool = snap
            .session
            .agent
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(client);
        let client_label = match tool {
            "claude" => "Claude",
            "codex" => "Codex",
            "agy" | "antigravity" => "Antigravity",
            "opencode" => "OpenCode",
            "mimocode" => "MiMo",
            "deepseek" => "DeepSeek",
            "zcode" => "ZCode",
            other => other,
        }
        .to_owned();

        let served = snap
            .session
            .model_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&snap.session.model);
        let model = if served.is_empty() || served == "unknown" {
            snap.session
                .selected_model
                .as_deref()
                .map(|m| format!("所选模型 {m}"))
                .unwrap_or_default()
        } else {
            served.to_owned()
        };
        let context_mode = match snap.context.view {
            lens_types::ContextView::Model => "model",
            lens_types::ContextView::Budget => "budget",
        };
        let eff_mode = if context_mode.is_empty() {
            mode
        } else {
            context_mode
        };
        let mode_label = if tool == "claude" {
            "当前会话上下文窗口"
        } else if tool == "agy" && eff_mode == "budget" {
            "上下文预算"
        } else if eff_mode == "budget" {
            "压缩预算"
        } else {
            "模型窗口"
        };
        let mut summary = Vec::new();
        if !model.is_empty() && model != "unknown" {
            summary.push(model);
        }
        summary.push(mode_label.to_owned());
        if percent.is_none() && used_tokens.is_some() {
            summary.push("已用 token".to_owned());
        }
        if let Some(rem) = snap.context.remaining_window_tokens {
            summary.push(format!("窗口剩余 {rem} token"));
        }
        if let Some(rem) = snap.context.remaining_before_compaction {
            summary.push(format!("距自动压缩 {rem} token"));
        }

        let tel = snap.telemetry.as_ref();
        let protected_branch = tel.and_then(|t| t.protected_branch) == Some(true);
        let usage_thresholds = tel
            .and_then(|t| t.usage_thresholds)
            .unwrap_or_else(UsageThresholds::default_bands);
        let running_agents = tel.and_then(|t| t.running_agents).unwrap_or(0);
        let running_workflows = tel.and_then(|t| t.running_workflows).unwrap_or(0);
        let last_turn_tokens = tel.and_then(|t| t.last_turn_tokens);

        if protected_branch {
            summary.push("受保护分支".to_owned());
        }
        if let Some(turn_tok) = last_turn_tokens {
            summary.push(format!("上一轮 {}", short_number(turn_tok as f64)));
        }
        if running_agents > 0 {
            summary.push(format!("运行中子代理 {running_agents}"));
        }
        if running_workflows > 0 {
            summary.push(format!("运行中工作流 {running_workflows}"));
        }
        if running_agents > 0 || running_workflows > 0 {
            let extra = match (running_agents > 0, running_workflows > 0) {
                (true, true) => format!(" · 代理 {running_agents} / 工作流 {running_workflows}"),
                (true, false) => format!(" · 运行中代理 {running_agents}"),
                (false, true) => format!(" · 运行中工作流 {running_workflows}"),
                (false, false) => String::new(),
            };
            runtime_tooltip = Some(match runtime_tooltip {
                Some(base) => format!("{base}{extra}"),
                None => extra.trim_start_matches(" · ").to_owned(),
            });
        }

        Self {
            percent,
            used_tokens: reading_tokens,
            window_estimated: estimated,
            protected_branch,
            usage_thresholds,
            running_agents,
            running_workflows,
            last_turn_tokens,
            client_label,
            help: summary.join("\n"),
            islands,
            runtime_tooltip,
        }
    }
}
