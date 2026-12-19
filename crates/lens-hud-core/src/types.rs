use crate::config::HudConfig;
use chrono_tz::Tz;
use lens_types::GitStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitRepoIdentity {
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceData {
    #[serde(default)]
    pub current_dir: Option<String>,
    #[serde(default)]
    pub project_dir: Option<String>,
    #[serde(default)]
    pub added_dirs: Option<Vec<serde_json::Value>>,
    #[serde(default)]
    pub git_worktree: Option<String>,
    #[serde(default)]
    pub repo: Option<GitRepoIdentity>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelData {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputStyleData {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CurrentUsageData {
    #[serde(default)]
    pub input_tokens: Option<f64>,
    #[serde(default)]
    pub output_tokens: Option<f64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<f64>,
    #[serde(default)]
    pub cache_read_input_tokens: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextWindowData {
    #[serde(default)]
    pub context_window_size: Option<f64>,
    #[serde(default)]
    pub total_input_tokens: Option<f64>,
    #[serde(default)]
    pub total_output_tokens: Option<f64>,
    #[serde(default)]
    pub current_usage: Option<CurrentUsageData>,
    #[serde(default)]
    pub used_percentage: Option<f64>,
    #[serde(default)]
    pub remaining_percentage: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CostData {
    #[serde(default)]
    pub total_cost_usd: Option<f64>,
    #[serde(default)]
    pub total_duration_ms: Option<f64>,
    #[serde(default)]
    pub total_api_duration_ms: Option<f64>,
    #[serde(default)]
    pub total_lines_added: Option<f64>,
    #[serde(default)]
    pub total_lines_removed: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RateLimitWindow {
    #[serde(default)]
    pub used_percentage: Option<f64>,
    #[serde(default)]
    pub resets_at: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RateLimitsData {
    #[serde(default)]
    pub five_hour: Option<RateLimitWindow>,
    #[serde(default)]
    pub seven_day: Option<RateLimitWindow>,
    #[serde(default)]
    pub spend_limit: Option<RateLimitWindow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PromptCacheData {
    #[serde(default)]
    pub warm: Option<bool>,
    #[serde(default)]
    pub caching_observed: Option<bool>,
    #[serde(default)]
    pub ttl: Option<String>,
    #[serde(default)]
    pub expires_at: Option<f64>,
    #[serde(default)]
    pub hit_ratio: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortData {
    #[serde(default)]
    pub level: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeData {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StdinData {
    #[serde(default)]
    pub session_id: Option<serde_json::Value>,
    #[serde(default)]
    pub session_name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub transcript_path: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub workspace: Option<WorkspaceData>,
    #[serde(default)]
    pub model: Option<ModelData>,
    #[serde(default)]
    pub output_style: Option<OutputStyleData>,
    #[serde(default)]
    pub context_window: Option<ContextWindowData>,
    #[serde(default)]
    pub cost: Option<CostData>,
    #[serde(default)]
    pub rate_limits: Option<RateLimitsData>,
    #[serde(default)]
    pub prompt_cache: Option<PromptCacheData>,
    #[serde(default)]
    pub effort: Option<EffortData>,
    #[serde(default)]
    pub worktree: Option<WorktreeData>,
}

impl StdinData {
    pub fn session_id_str(&self) -> Option<String> {
        match self.session_id.as_ref()? {
            serde_json::Value::String(s) if !s.is_empty() => Some(s.clone()),
            serde_json::Value::Number(n) => Some(n.to_string()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Running,
    Completed,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub target: Option<String>,
    pub status: ToolStatus,
    pub start_time_ms: i64,
    #[serde(default)]
    pub end_time_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    Running,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub status: AgentStatus,
    pub start_time_ms: i64,
    #[serde(default)]
    pub end_time_ms: Option<i64>,
    #[serde(default)]
    pub background: bool,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenTaskKind {
    Agent,
    Workflow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenTask {
    pub kind: OpenTaskKind,
    pub start_time_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HudTodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub content: String,
    pub status: HudTodoStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedUsageWindow {
    pub label: String,
    pub percent: Option<u64>,
    pub reset_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageData {
    pub five_hour: Option<u64>,
    pub seven_day: Option<u64>,
    pub five_hour_reset_at_ms: Option<i64>,
    pub seven_day_reset_at_ms: Option<i64>,
    pub balance_label: Option<String>,
    pub scoped_windows: Vec<ScopedUsageWindow>,
}

impl UsageData {
    pub fn is_limit_reached(&self) -> bool {
        self.five_hour == Some(100) || self.seven_day == Some(100)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryInfo {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub free_bytes: u64,
    pub used_percent: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionTokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cache_read_tokens: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptData {
    pub tools: Vec<ToolEntry>,
    pub skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub mcp_errors: Vec<String>,
    pub agents: Vec<AgentEntry>,
    #[serde(default)]
    pub open_tasks: Vec<OpenTask>,
    pub todos: Vec<TodoItem>,
    pub session_start_ms: Option<i64>,
    pub last_assistant_response_at_ms: Option<i64>,
    pub session_tokens: Option<SessionTokenUsage>,
    #[serde(default)]
    pub last_turn_tokens: Option<SessionTokenUsage>,
    pub compaction_count: u64,
    pub context_tokens: Option<u64>,
    pub advisor_model: Option<String>,
    pub ultracode_active: Option<bool>,
    pub last_assistant_model: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthInfo {
    pub method: Option<String>,
    pub user: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CostTotals {
    pub today_usd: f64,
    pub week_usd: Option<f64>,
}

/// Safe environment facts passed explicitly into the pure renderer (no `std::env` access needed).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvSnapshot {
    pub use_bedrock: bool,
    pub use_vertex: bool,
    pub anthropic_base_url: Option<String>,
    pub anthropic_api_base_url: Option<String>,
}

/// Timezone and locale formatting context passed explicitly into pure rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockConfig {
    pub tz: Tz,
    /// True when the system locale defaults to 24-hour clock (e.g., zh-CN/C/de-DE), false for en-US.
    pub locale_24h: bool,
    /// True when locale uses Chinese month/day ordering (e.g., `10月2日`), false for English (`Oct 2`).
    pub locale_zh: bool,
}

impl Default for ClockConfig {
    fn default() -> Self {
        Self {
            tz: chrono_tz::UTC,
            locale_24h: false,
            locale_zh: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenderContext {
    pub context_budget: Option<u64>,
    pub stdin: StdinData,
    pub transcript: TranscriptData,
    pub claude_md_count: usize,
    pub rules_count: usize,
    pub mcp_count: usize,
    pub hooks_count: usize,
    pub cost_totals: Option<CostTotals>,
    pub output_speed: Option<f64>,
    pub git_status: Option<GitStatus>,
    pub usage_data: Option<UsageData>,
    pub memory_usage: Option<MemoryInfo>,
    pub config: HudConfig,
    pub extra_label: Option<String>,
    pub auth_info: Option<AuthInfo>,
    pub env: EnvSnapshot,
    pub clock: ClockConfig,
}
