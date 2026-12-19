use crate::i18n::Language;
use lens_types::{sanitize_display_text, truncate_string};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::LazyLock;
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_TERMINAL_WIDTH: usize = 1000;
pub const MAX_CONFIG_FILE_BYTES: usize = 64 * 1024;
pub const MAX_CONFIG_NESTING_DEPTH: usize = 8;

const UNSAFE_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

static RE_HEX_COLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}$").unwrap_or_else(|_| unreachable!()));
static RE_INVISIBLE_CP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{Cc}\p{Cf}\p{Variation_Selector}\p{Zl}\p{Zp}\p{Cn}]")
        .unwrap_or_else(|_| unreachable!())
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineLayoutType {
    Compact,
    #[default]
    Expanded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PathLevels {
    Levels(u8),
    Full(FullTag),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FullTag {
    Full,
}

impl Default for PathLevels {
    fn default() -> Self {
        Self::Levels(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextValueMode {
    #[default]
    Percent,
    Tokens,
    Remaining,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageValueMode {
    #[default]
    Percent,
    Remaining,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GitBranchOverflowMode {
    #[default]
    Truncate,
    Wrap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelFormatMode {
    #[default]
    Full,
    Compact,
    Short,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelSourceMode {
    Auto,
    #[default]
    Stdin,
    Transcript,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffortFormatMode {
    #[default]
    Full,
    Symbol,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimeFormatMode {
    #[default]
    Relative,
    Absolute,
    Both,
    Elapsed,
    ElapsedAndAbsolute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptCacheFormat {
    #[default]
    Absolute,
    Relative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HourCycleMode {
    #[default]
    Auto,
    H11,
    H12,
    H23,
    H24,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustomLinePosition {
    First,
    #[default]
    Last,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AddedDirsLayout {
    #[default]
    Inline,
    Line,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WeeklyCostPeriod {
    #[default]
    Quota,
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextDetailMode {
    Always,
    Warning,
    #[default]
    Critical,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageDetailMode {
    Always,
    #[default]
    Threshold,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactContextFormat {
    Full,
    #[default]
    Minimal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HudElement {
    Project,
    AddedDirs,
    Context,
    Usage,
    PromptCache,
    CacheHitRate,
    Memory,
    Environment,
    Tools,
    Skills,
    Mcp,
    Agents,
    Todos,
    SessionTime,
    SessionTokens,
    Cost,
    Compactions,
}

impl HudElement {
    pub const ALL_NAMES: [&'static str; 17] = [
        "project",
        "addedDirs",
        "context",
        "usage",
        "promptCache",
        "cacheHitRate",
        "memory",
        "environment",
        "tools",
        "skills",
        "mcp",
        "agents",
        "todos",
        "sessionTime",
        "sessionTokens",
        "cost",
        "compactions",
    ];

    pub const DEFAULT_ORDER: [HudElement; 14] = [
        HudElement::Project,
        HudElement::AddedDirs,
        HudElement::Context,
        HudElement::Usage,
        HudElement::PromptCache,
        HudElement::CacheHitRate,
        HudElement::Memory,
        HudElement::Environment,
        HudElement::Tools,
        HudElement::Skills,
        HudElement::Mcp,
        HudElement::Agents,
        HudElement::Todos,
        HudElement::SessionTime,
    ];

    pub const fn is_activity(self) -> bool {
        matches!(
            self,
            HudElement::Tools
                | HudElement::Skills
                | HudElement::Mcp
                | HudElement::Agents
                | HudElement::Todos
        )
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "project" => Some(Self::Project),
            "addedDirs" => Some(Self::AddedDirs),
            "context" => Some(Self::Context),
            "usage" => Some(Self::Usage),
            "promptCache" => Some(Self::PromptCache),
            "cacheHitRate" => Some(Self::CacheHitRate),
            "memory" => Some(Self::Memory),
            "environment" => Some(Self::Environment),
            "tools" => Some(Self::Tools),
            "skills" => Some(Self::Skills),
            "mcp" => Some(Self::Mcp),
            "agents" => Some(Self::Agents),
            "todos" => Some(Self::Todos),
            "sessionTime" => Some(Self::SessionTime),
            "sessionTokens" => Some(Self::SessionTokens),
            "cost" => Some(Self::Cost),
            "compactions" => Some(Self::Compactions),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FirstLineSegment {
    Model,
    Project,
    Advisor,
    SessionName,
    Version,
    Extra,
    Duration,
    Cost,
    Speed,
    Auth,
    Compactions,
    AgentCount,
    WorkflowCount,
}

impl FirstLineSegment {
    pub const ALL_NAMES: [&'static str; 13] = [
        "model",
        "project",
        "advisor",
        "sessionName",
        "version",
        "extra",
        "duration",
        "cost",
        "speed",
        "auth",
        "compactions",
        "agentCount",
        "workflowCount",
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum HudColorValue {
    Indexed(u8),
    NamedOrHex(String),
}

impl HudColorValue {
    pub fn named(name: &str) -> Self {
        Self::NamedOrHex(name.to_owned())
    }
}

pub const COLOR_NAMES: [&str; 8] = [
    "dim",
    "red",
    "green",
    "yellow",
    "magenta",
    "cyan",
    "brightBlue",
    "brightMagenta",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStatusConfig {
    pub enabled: bool,
    pub show_dirty: bool,
    pub show_ahead_behind: bool,
    pub show_file_stats: bool,
    pub show_worktree: bool,
    pub branch_overflow: GitBranchOverflowMode,
    pub protected_branches: Vec<String>,
    pub push_warning_threshold: u64,
    pub push_critical_threshold: u64,
}

impl Default for GitStatusConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_dirty: true,
            show_ahead_behind: false,
            show_file_stats: false,
            show_worktree: false,
            branch_overflow: GitBranchOverflowMode::Truncate,
            protected_branches: Vec::new(),
            push_warning_threshold: 0,
            push_critical_threshold: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JjStatusConfig {
    pub enabled: bool,
    pub show_dirty: bool,
    pub show_conflicts: bool,
}

impl Default for JjStatusConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            show_dirty: true,
            show_conflicts: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayConfig {
    pub show_model: bool,
    pub show_project: bool,
    pub show_launch_dir: bool,
    pub show_added_dirs: bool,
    pub added_dirs_layout: AddedDirsLayout,
    pub show_context_bar: bool,
    pub context_value: ContextValueMode,
    pub show_config_counts: bool,
    pub show_cost: bool,
    pub show_routed_cost: bool,
    pub show_daily_cost: bool,
    pub show_weekly_cost: bool,
    pub weekly_cost_period: WeeklyCostPeriod,
    pub show_duration: bool,
    pub show_speed: bool,
    pub show_token_breakdown: bool,
    pub show_usage: bool,
    pub usage_value: UsageValueMode,
    pub usage_bar_enabled: bool,
    pub show_reset_label: bool,
    pub usage_compact: bool,
    pub show_model_scoped_usage: bool,
    pub usage_pace: bool,
    pub show_tools: bool,
    pub show_skills: bool,
    pub show_mcp: bool,
    pub tool_name_max_length: usize,
    pub tools_max_visible: usize,
    pub skills_max_visible: usize,
    pub show_agents: bool,
    pub show_todos: bool,
    pub show_session_name: bool,
    pub show_auth: bool,
    pub show_auth_user: bool,
    pub auth_user_full_email: bool,
    pub auth_user_length: usize,
    pub show_claude_code_version: bool,
    pub show_effort_level: bool,
    pub effort_format: EffortFormatMode,
    pub show_agent_effort: bool,
    pub show_memory_usage: bool,
    pub show_prompt_cache: bool,
    pub prompt_cache_format: PromptCacheFormat,
    pub show_cache_hit_rate: bool,
    pub show_session_tokens: bool,
    pub show_last_turn_tokens: bool,
    pub show_lens: bool,
    pub show_terminal: bool,
    pub show_output_style: bool,
    pub show_session_start_date: bool,
    pub show_last_response_at: bool,
    pub show_compactions: bool,
    pub show_agent_count: bool,
    pub show_workflow_count: bool,
    pub merge_groups: Vec<Vec<HudElement>>,
    pub right_align: Vec<HudElement>,
    pub context_warning_threshold: f64,
    pub context_critical_threshold: f64,
    pub usage_threshold: f64,
    pub usage_caution_threshold: f64,
    pub usage_warning_threshold: f64,
    pub usage_critical_threshold: f64,
    pub seven_day_threshold: f64,
    pub environment_threshold: f64,
    pub external_usage_path: String,
    pub external_usage_write_path: String,
    pub external_usage_freshness_ms: u64,
    pub model_format: ModelFormatMode,
    pub model_override: String,
    pub model_source: ModelSourceMode,
    pub show_provider: bool,
    pub provider_name: String,
    pub custom_line: String,
    pub custom_line_position: CustomLinePosition,
    pub time_format: TimeFormatMode,
    pub hour_cycle: HourCycleMode,
    pub show_clock_seconds: bool,
    pub show_advisor: bool,
    pub advisor_override: String,
    pub auto_compact_window: Option<u64>,
    pub context_detail_mode: ContextDetailMode,
    pub usage_detail_mode: UsageDetailMode,
    pub compact_context_format: CompactContextFormat,
    pub show_git_files_in_compact: bool,
    pub default_hide_session_tokens: bool,
    pub show_compactions_only_when_present: bool,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            show_model: true,
            show_project: true,
            show_launch_dir: false,
            show_added_dirs: true,
            added_dirs_layout: AddedDirsLayout::Inline,
            show_context_bar: true,
            context_value: ContextValueMode::Percent,
            show_config_counts: false,
            show_cost: false,
            show_routed_cost: false,
            show_daily_cost: false,
            show_weekly_cost: false,
            weekly_cost_period: WeeklyCostPeriod::Quota,
            show_duration: false,
            show_speed: false,
            show_token_breakdown: true,
            show_usage: true,
            usage_value: UsageValueMode::Percent,
            usage_bar_enabled: true,
            show_reset_label: true,
            usage_compact: false,
            show_model_scoped_usage: true,
            usage_pace: false,
            show_tools: false,
            show_skills: false,
            show_mcp: false,
            tool_name_max_length: 0,
            tools_max_visible: 4,
            skills_max_visible: 4,
            show_agents: false,
            show_todos: false,
            show_session_name: false,
            show_auth: false,
            show_auth_user: false,
            auth_user_full_email: false,
            auth_user_length: 8,
            show_claude_code_version: false,
            show_effort_level: false,
            effort_format: EffortFormatMode::Full,
            show_agent_effort: false,
            show_memory_usage: false,
            show_prompt_cache: false,
            prompt_cache_format: PromptCacheFormat::Absolute,
            show_cache_hit_rate: false,
            show_session_tokens: false,
            show_last_turn_tokens: false,
            show_lens: false,
            show_terminal: false,
            show_output_style: false,
            show_session_start_date: false,
            show_last_response_at: false,
            show_compactions: false,
            show_agent_count: false,
            show_workflow_count: false,
            merge_groups: vec![vec![HudElement::Context, HudElement::Usage]],
            right_align: vec![],
            context_warning_threshold: 70.0,
            context_critical_threshold: 85.0,
            usage_threshold: 0.0,
            usage_caution_threshold: 0.0,
            usage_warning_threshold: 75.0,
            usage_critical_threshold: 90.0,
            seven_day_threshold: 80.0,
            environment_threshold: 0.0,
            external_usage_path: String::new(),
            external_usage_write_path: String::new(),
            external_usage_freshness_ms: 300_000,
            model_format: ModelFormatMode::Full,
            model_override: String::new(),
            model_source: ModelSourceMode::Stdin,
            show_provider: false,
            provider_name: String::new(),
            custom_line: String::new(),
            custom_line_position: CustomLinePosition::Last,
            time_format: TimeFormatMode::Relative,
            hour_cycle: HourCycleMode::Auto,
            show_clock_seconds: false,
            show_advisor: false,
            advisor_override: String::new(),
            auto_compact_window: None,
            context_detail_mode: ContextDetailMode::Critical,
            usage_detail_mode: UsageDetailMode::Threshold,
            compact_context_format: CompactContextFormat::Minimal,
            show_git_files_in_compact: false,
            default_hide_session_tokens: true,
            show_compactions_only_when_present: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudColorOverrides {
    pub context: HudColorValue,
    pub usage: HudColorValue,
    pub warning: HudColorValue,
    pub usage_warning: HudColorValue,
    pub usage_caution: HudColorValue,
    pub critical: HudColorValue,
    pub model: HudColorValue,
    pub project: HudColorValue,
    pub git: HudColorValue,
    pub git_branch: HudColorValue,
    pub label: HudColorValue,
    pub custom: HudColorValue,
    pub bar_filled: String,
    pub bar_empty: String,
}

impl Default for HudColorOverrides {
    fn default() -> Self {
        Self {
            context: HudColorValue::named("green"),
            usage: HudColorValue::named("brightBlue"),
            warning: HudColorValue::named("yellow"),
            usage_warning: HudColorValue::named("brightMagenta"),
            usage_caution: HudColorValue::named("yellow"),
            critical: HudColorValue::named("red"),
            model: HudColorValue::named("cyan"),
            project: HudColorValue::named("yellow"),
            git: HudColorValue::named("magenta"),
            git_branch: HudColorValue::named("cyan"),
            label: HudColorValue::named("dim"),
            custom: HudColorValue::Indexed(208),
            bar_filled: "█".to_owned(),
            bar_empty: "░".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudConfig {
    pub language: Language,
    pub line_layout: LineLayoutType,
    pub show_separators: bool,
    pub path_levels: PathLevels,
    pub max_width: Option<usize>,
    pub force_max_width: bool,
    pub element_order: Vec<HudElement>,
    pub project_line_order: Vec<FirstLineSegment>,
    pub git_status: GitStatusConfig,
    pub jj_status: JjStatusConfig,
    pub display: DisplayConfig,
    pub colors: HudColorOverrides,
}

impl Default for HudConfig {
    fn default() -> Self {
        Self {
            language: Language::En,
            line_layout: LineLayoutType::Expanded,
            show_separators: false,
            path_levels: PathLevels::Levels(1),
            max_width: None,
            force_max_width: false,
            element_order: HudElement::DEFAULT_ORDER.to_vec(),
            project_line_order: vec![],
            git_status: GitStatusConfig::default(),
            jj_status: JjStatusConfig::default(),
            display: DisplayConfig::default(),
            colors: HudColorOverrides::default(),
        }
    }
}

// ─── Dynamic Rule Table (Exact Parity with src/config.ts) ────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct ConfigKeyMeta {
    pub key: String,
    pub default: Value,
    pub accepts: String,
    pub free_text: bool,
}

fn json_list(items: &[Value]) -> String {
    items
        .iter()
        .map(|v| serde_json::to_string(v).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn str_list(items: &[&str]) -> String {
    items
        .iter()
        .map(|s| serde_json::to_string(s).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" | ")
}

fn as_finite_f64(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite())
}

fn as_exact_i64(v: &Value) -> Option<i64> {
    if let Some(i) = v.as_i64() {
        return Some(i);
    }
    if let Some(u) = v.as_u64() {
        return i64::try_from(u).ok();
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f >= i64::MIN as f64
        && f <= i64::MAX as f64
    {
        return Some(f as i64);
    }
    None
}

#[derive(Clone, Copy)]
enum RuleKind {
    Bool,
    OneOfStr(&'static [&'static str]),
    PathLevels,
    MaxWidth,
    Names {
        known: &'static [&'static str],
        non_empty: bool,
    },
    BranchNames,
    MergeGroups,
    Clamp {
        min: f64,
        max: f64,
    },
    FloorAtLeastZero,
    Count,
    Text(usize),
    UsagePath,
    PositiveIntOrNull,
    Color,
    BarChar,
}

impl RuleKind {
    fn accepts(self) -> String {
        match self {
            RuleKind::Bool => "true | false".to_owned(),
            RuleKind::OneOfStr(list) => str_list(list),
            RuleKind::PathLevels => json_list(&[json!(1), json!(2), json!(3), json!("full")]),
            RuleKind::MaxWidth => "a positive number, or null".to_owned(),
            RuleKind::Names { known, .. } => format!("a list of {}", str_list(known)),
            RuleKind::BranchNames => "a list of branch names".to_owned(),
            RuleKind::MergeGroups => format!(
                "a list of groups, each 2 or more of {}, each element in one group",
                str_list(&HudElement::ALL_NAMES)
            ),
            RuleKind::Clamp { min, max } => format!("a number from {min} to {max}"),
            RuleKind::FloorAtLeastZero | RuleKind::Count => "a whole number, 0 or more".to_owned(),
            RuleKind::Text(max_len) => format!("text, up to {max_len} characters"),
            RuleKind::UsagePath => {
                "an absolute path (a leading ~ and ${VAR} are expanded)".to_owned()
            }
            RuleKind::PositiveIntOrNull => "a positive whole number, or null".to_owned(),
            RuleKind::Color => format!(
                "{}, a 256-color number 0-255, or \"#rrggbb\"",
                str_list(&COLOR_NAMES)
            ),
            RuleKind::BarChar => "one visible character".to_owned(),
        }
    }

    const fn free_text(self) -> bool {
        matches!(
            self,
            RuleKind::Text(_) | RuleKind::UsagePath | RuleKind::BranchNames
        )
    }

    /// Normalize a raw value against `fallback`. Returns `None` if `fallback` is sentinel (`None`).
    fn apply(self, value: Option<&Value>, fallback: Option<&Value>) -> Option<Value> {
        let fb = || fallback.cloned();
        let Some(v) = value else {
            return fb();
        };
        match self {
            RuleKind::Bool => {
                if v.is_boolean() {
                    Some(v.clone())
                } else {
                    fb()
                }
            }
            RuleKind::OneOfStr(list) => {
                if let Some(s) = v.as_str()
                    && list.contains(&s)
                {
                    Some(v.clone())
                } else {
                    fb()
                }
            }
            RuleKind::PathLevels => {
                let ok = v.as_str() == Some("full") || matches!(as_exact_i64(v), Some(1..=3));
                if ok { Some(v.clone()) } else { fb() }
            }
            RuleKind::MaxWidth => {
                if let Some(n) = as_finite_f64(v)
                    && n > 0.0
                {
                    let floored = (n.floor() as usize).min(MAX_TERMINAL_WIDTH);
                    Some(json!(floored))
                } else {
                    Some(Value::Null)
                }
            }
            RuleKind::Names { known, non_empty } => {
                let Some(arr) = v.as_array() else {
                    return fb();
                };
                let mut seen = HashSet::new();
                let mut kept = Vec::new();
                for item in arr {
                    if let Some(s) = item.as_str()
                        && known.contains(&s)
                        && seen.insert(s)
                    {
                        kept.push(Value::String(s.to_owned()));
                    }
                }
                if !kept.is_empty() || !non_empty {
                    Some(Value::Array(kept))
                } else {
                    fb()
                }
            }
            RuleKind::BranchNames => {
                let Some(arr) = v.as_array() else {
                    return fb();
                };
                let mut seen = HashSet::new();
                let mut kept = Vec::new();
                for item in arr {
                    if let Some(s) = item.as_str() {
                        let cleaned = truncate_string(sanitize_display_text(s).trim(), 100, "");
                        if !cleaned.is_empty() && seen.insert(cleaned.clone()) {
                            kept.push(Value::String(cleaned));
                            if kept.len() >= 20 {
                                break;
                            }
                        }
                    }
                }
                Some(Value::Array(kept))
            }
            RuleKind::MergeGroups => {
                let Some(arr) = v.as_array() else {
                    return fb();
                };
                if arr.is_empty() {
                    return Some(Value::Array(vec![]));
                }
                let mut used = HashSet::new();
                let mut groups = Vec::new();
                for g in arr {
                    let Some(items) = g.as_array() else {
                        continue;
                    };
                    let mut local = HashSet::new();
                    let mut members = Vec::new();
                    for item in items {
                        if let Some(s) = item.as_str()
                            && HudElement::ALL_NAMES.contains(&s)
                            && !used.contains(s)
                            && local.insert(s)
                        {
                            members.push(Value::String(s.to_owned()));
                        }
                    }
                    if members.len() >= 2 {
                        for m in &members {
                            if let Some(s) = m.as_str() {
                                used.insert(s.to_owned());
                            }
                        }
                        groups.push(Value::Array(members));
                    }
                }
                if !groups.is_empty() {
                    Some(Value::Array(groups))
                } else {
                    fb()
                }
            }
            RuleKind::Clamp { min, max } => {
                if let Some(n) = as_finite_f64(v) {
                    let clamped = n.clamp(min, max);
                    if clamped.fract() == 0.0 && v.is_i64() || v.is_u64() {
                        Some(json!(clamped as i64))
                    } else {
                        Some(json!(clamped))
                    }
                } else {
                    fb()
                }
            }
            RuleKind::FloorAtLeastZero => {
                if let Some(n) = as_finite_f64(v) {
                    Some(json!(n.floor().max(0.0) as u64))
                } else {
                    fb()
                }
            }
            RuleKind::Count => {
                if let Some(i) = as_exact_i64(v)
                    && i >= 0
                {
                    Some(json!(i as u64))
                } else {
                    fb()
                }
            }
            RuleKind::Text(max_len) => {
                if let Some(s) = v.as_str() {
                    Some(Value::String(truncate_string(
                        &sanitize_display_text(s),
                        max_len,
                        "",
                    )))
                } else {
                    fb()
                }
            }
            RuleKind::UsagePath => {
                if let Some(s) = v.as_str() {
                    Some(Value::String(s.trim().to_owned()))
                } else {
                    Some(Value::String(String::new()))
                }
            }
            RuleKind::PositiveIntOrNull => {
                if let Some(i) = as_exact_i64(v)
                    && i > 0
                {
                    Some(json!(i as u64))
                } else {
                    Some(Value::Null)
                }
            }
            RuleKind::Color => {
                let valid_name = v.as_str().is_some_and(|s| COLOR_NAMES.contains(&s));
                let valid_idx = as_exact_i64(v).is_some_and(|i| (0..=255).contains(&i));
                let valid_hex = v.as_str().is_some_and(|s| RE_HEX_COLOR.is_match(s));
                if valid_name || valid_idx || valid_hex {
                    Some(v.clone())
                } else {
                    fb()
                }
            }
            RuleKind::BarChar => {
                if let Some(s) = v.as_str()
                    && !s.is_empty()
                    && s.graphemes(true).count() == 1
                    && !RE_INVISIBLE_CP.is_match(s)
                {
                    Some(v.clone())
                } else {
                    fb()
                }
            }
        }
    }
}

fn rule_for(key_path: &str, fallback: &Value) -> Option<RuleKind> {
    match key_path {
        "language" => Some(RuleKind::OneOfStr(&Language::ALL)),
        "lineLayout" => Some(RuleKind::OneOfStr(&["compact", "expanded"])),
        "pathLevels" => Some(RuleKind::PathLevels),
        "maxWidth" => Some(RuleKind::MaxWidth),
        "elementOrder" => Some(RuleKind::Names {
            known: &HudElement::ALL_NAMES,
            non_empty: true,
        }),
        "projectLineOrder" => Some(RuleKind::Names {
            known: &FirstLineSegment::ALL_NAMES,
            non_empty: false,
        }),
        "gitStatus.branchOverflow" => Some(RuleKind::OneOfStr(&["truncate", "wrap"])),
        "gitStatus.protectedBranches" => Some(RuleKind::BranchNames),
        "gitStatus.pushWarningThreshold" | "gitStatus.pushCriticalThreshold" => {
            Some(RuleKind::FloorAtLeastZero)
        }
        "display.addedDirsLayout" => Some(RuleKind::OneOfStr(&["inline", "line"])),
        "display.contextValue" => Some(RuleKind::OneOfStr(&[
            "percent",
            "tokens",
            "remaining",
            "both",
        ])),
        "display.weeklyCostPeriod" => Some(RuleKind::OneOfStr(&[
            "quota",
            "monday",
            "tuesday",
            "wednesday",
            "thursday",
            "friday",
            "saturday",
            "sunday",
        ])),
        "display.usageValue" => Some(RuleKind::OneOfStr(&["percent", "remaining"])),
        "display.toolNameMaxLength"
        | "display.toolsMaxVisible"
        | "display.skillsMaxVisible"
        | "display.authUserLength" => Some(RuleKind::Count),
        "display.effortFormat" => Some(RuleKind::OneOfStr(&["full", "symbol", "text"])),
        "display.mergeGroups" => Some(RuleKind::MergeGroups),
        "display.rightAlign" => Some(RuleKind::Names {
            known: &HudElement::ALL_NAMES,
            non_empty: false,
        }),
        "display.contextWarningThreshold"
        | "display.contextCriticalThreshold"
        | "display.usageThreshold"
        | "display.usageCautionThreshold"
        | "display.usageWarningThreshold"
        | "display.usageCriticalThreshold"
        | "display.sevenDayThreshold"
        | "display.environmentThreshold" => Some(RuleKind::Clamp {
            min: 0.0,
            max: 100.0,
        }),
        "display.externalUsagePath" | "display.externalUsageWritePath" => Some(RuleKind::UsagePath),
        "display.externalUsageFreshnessMs" => Some(RuleKind::FloorAtLeastZero),
        "display.modelFormat" => Some(RuleKind::OneOfStr(&["full", "compact", "short"])),
        "display.modelOverride" | "display.customLine" | "display.advisorOverride" => {
            Some(RuleKind::Text(80))
        }
        "display.modelSource" => Some(RuleKind::OneOfStr(&["auto", "stdin", "transcript"])),
        "display.providerName" => Some(RuleKind::Text(40)),
        "display.customLinePosition" => Some(RuleKind::OneOfStr(&["first", "last"])),
        "display.timeFormat" => Some(RuleKind::OneOfStr(&[
            "relative",
            "absolute",
            "both",
            "elapsed",
            "elapsedAndAbsolute",
        ])),
        "display.promptCacheFormat" => Some(RuleKind::OneOfStr(&["absolute", "relative"])),
        "display.hourCycle" => Some(RuleKind::OneOfStr(&["auto", "h11", "h12", "h23", "h24"])),
        "display.autoCompactWindow" => Some(RuleKind::PositiveIntOrNull),
        "display.contextDetailMode" => Some(RuleKind::OneOfStr(&[
            "always", "warning", "critical", "never",
        ])),
        "display.usageDetailMode" => Some(RuleKind::OneOfStr(&["always", "threshold", "never"])),
        "display.compactContextFormat" => Some(RuleKind::OneOfStr(&["full", "minimal"])),
        "colors.barFilled" | "colors.barEmpty" => Some(RuleKind::BarChar),
        k if k.starts_with("colors.") => Some(RuleKind::Color),
        _ if fallback.is_boolean() => Some(RuleKind::Bool),
        _ => None,
    }
}

fn default_config_json() -> Map<String, Value> {
    serde_json::to_value(HudConfig::default())
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn collect_keys(defaults: &Map<String, Value>, prefix: &str, out: &mut Vec<ConfigKeyMeta>) {
    for (key, fallback) in defaults {
        let key_path = format!("{prefix}{key}");
        let rule = rule_for(&key_path, fallback);
        if rule.is_none()
            && let Some(obj) = fallback.as_object()
        {
            collect_keys(obj, &format!("{key_path}."), out);
            continue;
        }
        out.push(ConfigKeyMeta {
            key: key_path,
            default: fallback.clone(),
            accepts: rule
                .map(RuleKind::accepts)
                .unwrap_or_else(|| "a value".to_owned()),
            free_text: rule.is_some_and(RuleKind::free_text),
        });
    }
}

/// Every config key with its default and accepted value description, in `DEFAULT_CONFIG` order.
pub fn config_keys() -> Vec<ConfigKeyMeta> {
    let defaults = default_config_json();
    let mut out = Vec::with_capacity(120);
    collect_keys(&defaults, "", &mut out);
    out
}

pub fn config_key(key: &str) -> Option<ConfigKeyMeta> {
    config_keys().into_iter().find(|entry| entry.key == key)
}

pub fn config_key_allowed(key: &str) -> Vec<&'static str> {
    let Some(entry) = config_key(key) else {
        return Vec::new();
    };
    match rule_for(key, &entry.default) {
        Some(RuleKind::OneOfStr(list)) => list.to_vec(),
        _ => Vec::new(),
    }
}

fn same_json_value(a: &Value, b: &Value) -> bool {
    // Handle numeric equality between integer 70 and float 70.0 cleanly, matching JS.
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => na.as_f64() == nb.as_f64(),
        _ => a == b,
    }
}

/// Returns `Some(reason)` when `value` is invalid for `key`, or `None` when valid.
pub fn check_value(key: &str, value: &Value) -> Option<String> {
    let entry = match config_key(key) {
        Some(e) => e,
        None => return Some(format!("{key} is not a config key")),
    };
    let rule = rule_for(key, &entry.default)?;
    let valid = match rule {
        RuleKind::UsagePath => value.is_string(),
        _ => rule
            .apply(Some(value), None)
            .is_some_and(|norm| same_json_value(&norm, value)),
    };
    if valid {
        None
    } else {
        Some(format!("{key} must be {}", entry.accepts))
    }
}

/// Each set key whose value would be ignored or changed. Unknown keys are left alone.
pub fn config_problems(raw: &Map<String, Value>) -> Vec<String> {
    let defaults = default_config_json();
    let mut problems = Vec::new();
    collect_problems(raw, "", &defaults, &mut problems);
    problems
}

fn collect_problems(
    raw: &Map<String, Value>,
    prefix: &str,
    defaults: &Map<String, Value>,
    out: &mut Vec<String>,
) {
    for (key, value) in raw {
        let key_path = format!("{prefix}{key}");
        if config_key(&key_path).is_some() {
            if let Some(p) = check_value(&key_path, value) {
                out.push(p);
            }
            continue;
        }
        let is_section = prefix.is_empty() && defaults.get(key).is_some_and(Value::is_object);
        if !is_section {
            continue;
        }
        if let Some(obj) = value.as_object() {
            collect_problems(obj, &format!("{key_path}."), defaults, out);
        } else {
            out.push(format!("{key_path} must be an object"));
        }
    }
}

/// Migrates legacy `layout` string/object field when `lineLayout` is absent.
pub fn migrate_legacy_layout(raw: &Map<String, Value>) -> Map<String, Value> {
    if !raw.contains_key("layout") || raw.contains_key("lineLayout") {
        return raw.clone();
    }
    let mut rest = raw.clone();
    let Some(layout) = rest.remove("layout") else {
        return rest;
    };
    if let Some(s) = layout.as_str() {
        rest.insert("lineLayout".to_owned(), Value::String("compact".to_owned()));
        rest.insert("showSeparators".to_owned(), Value::Bool(s == "separators"));
        return rest;
    }
    if let Some(obj) = layout.as_object() {
        if let Some(ll) = obj.get("lineLayout").filter(|v| v.is_string()) {
            rest.insert("lineLayout".to_owned(), ll.clone());
        }
        if let Some(sep) = obj.get("showSeparators").filter(|v| v.is_boolean()) {
            rest.insert("showSeparators".to_owned(), sep.clone());
        }
        if let Some(pl) = obj
            .get("pathLevels")
            .filter(|v| v.is_number() || v.as_str() == Some("full"))
        {
            rest.insert("pathLevels".to_owned(), pl.clone());
        }
    }
    rest
}

pub fn has_safe_config_shape(value: &Value, depth: usize) -> bool {
    if depth > MAX_CONFIG_NESTING_DEPTH {
        return false;
    }
    if let Some(arr) = value.as_array() {
        return arr
            .iter()
            .all(|item| has_safe_config_shape(item, depth + 1));
    }
    if let Some(obj) = value.as_object() {
        return obj.iter().all(|(k, v)| {
            !UNSAFE_KEYS.contains(&k.as_str()) && has_safe_config_shape(v, depth + 1)
        });
    }
    true
}

/// Sections merge key by key; arrays and scalars replace the base value.
pub fn merge_overrides(
    base: &Map<String, Value>,
    override_map: &Map<String, Value>,
) -> Map<String, Value> {
    let mut result = base.clone();
    for (k, v) in override_map {
        let next = match (result.get(k), v) {
            (Some(Value::Object(b)), Value::Object(o)) => Value::Object(merge_overrides(b, o)),
            _ => v.clone(),
        };
        result.insert(k.clone(), next);
    }
    result
}

fn normalize_map(
    defaults: &Map<String, Value>,
    input: Option<&Map<String, Value>>,
    prefix: &str,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, fallback) in defaults {
        let key_path = format!("{prefix}{key}");
        let raw_val = input.and_then(|m| m.get(key));
        if let Some(rule) = rule_for(&key_path, fallback) {
            let normalized = rule
                .apply(raw_val, Some(fallback))
                .unwrap_or_else(|| fallback.clone());
            out.insert(key.clone(), normalized);
        } else if let Some(def_obj) = fallback.as_object() {
            let in_obj = raw_val.and_then(Value::as_object);
            out.insert(
                key.clone(),
                Value::Object(normalize_map(def_obj, in_obj, &format!("{key_path}."))),
            );
        } else {
            out.insert(key.clone(), fallback.clone());
        }
    }
    out
}

/// Validate and merge a raw JSON config object onto `HudConfig::default()`.
pub fn merge_config(raw: &Map<String, Value>) -> HudConfig {
    let migrated = migrate_legacy_layout(raw);
    let defaults = default_config_json();
    let normalized = normalize_map(&defaults, Some(&migrated), "");
    serde_json::from_value(Value::Object(normalized)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_has_all_120_keys() {
        let keys = config_keys();
        assert_eq!(keys.len(), 120);
        assert!(!HudConfig::default().display.show_terminal);
        assert_eq!(
            HudConfig::default().display.compact_context_format,
            CompactContextFormat::Minimal
        );
    }

    #[test]
    fn validates_protected_branches() {
        assert!(check_value("gitStatus.protectedBranches", &json!(["main", "master"])).is_none());
        assert!(check_value("gitStatus.protectedBranches", &json!("main")).is_some());
        let raw: Map<String, Value> = serde_json::from_value(json!({
            "gitStatus": { "protectedBranches": [" main ", "main", "", 42, "release"] }
        }))
        .unwrap_or_default();
        let cfg = merge_config(&raw);
        assert_eq!(cfg.git_status.protected_branches, vec!["main", "release"]);
    }

    #[test]
    fn validates_bar_char_and_colors() {
        assert!(check_value("colors.barFilled", &json!("█")).is_none());
        assert!(check_value("colors.barFilled", &json!("⭐️")).is_some()); // VS16 rejected
        assert!(check_value("colors.custom", &json!(208)).is_none());
        assert!(check_value("colors.custom", &json!(256)).is_some());
        assert!(check_value("colors.model", &json!("#a1b2c3")).is_none());
    }

    #[test]
    fn migrates_legacy_layout_and_rejects_unsafe_keys() {
        let raw: Map<String, Value> =
            serde_json::from_value(json!({"layout": "separators"})).unwrap_or_default();
        let cfg = merge_config(&raw);
        assert_eq!(cfg.line_layout, LineLayoutType::Compact);
        assert!(cfg.show_separators);

        let bad = json!({"__proto__": {"x": 1}});
        assert!(!has_safe_config_shape(&bad, 0));
    }
}
