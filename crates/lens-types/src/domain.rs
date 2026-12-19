use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ─── Git / VCS ───────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineDiff {
    pub added: u64,
    pub deleted: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackedFileType {
    Modified,
    Added,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedFile {
    pub basename: String,
    pub full_path: String,
    #[serde(rename = "type")]
    pub kind: TrackedFileType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_diff: Option<LineDiff>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileStats {
    pub modified: u64,
    pub added: u64,
    pub deleted: u64,
    pub untracked: u64,
    pub tracked_files: Vec<TrackedFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VcsKind {
    Git,
    Jj,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    pub branch: String,
    pub is_dirty: bool,
    pub ahead: u64,
    pub behind: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_stats: Option<FileStats>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_diff: Option<LineDiff>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vcs: Option<VcsKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict: Option<bool>,
}

// ─── Lens Core Domain ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    Claude,
    Codex,
    Agy,
}

impl Client {
    pub const ALL: [Client; 3] = [Client::Claude, Client::Codex, Client::Agy];

    pub const fn as_str(self) -> &'static str {
        match self {
            Client::Claude => "claude",
            Client::Codex => "codex",
            Client::Agy => "agy",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Client::Claude),
            "codex" => Some(Client::Codex),
            "agy" => Some(Client::Agy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Accuracy {
    Reported,
    Estimated,
    Configured,
    Derived,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    McpTools,
    SystemTools,
    Skills,
    SystemPrompt,
    MemoryFiles,
    McpInstructions,
    Rules,
    Subagents,
    Workflows,
    Plugins,
    Flows,
    Messages,
    Unclassified,
    Buffer,
    Free,
}

impl Category {
    pub const ALL: [Category; 15] = [
        Category::McpTools,
        Category::SystemTools,
        Category::Skills,
        Category::SystemPrompt,
        Category::MemoryFiles,
        Category::McpInstructions,
        Category::Rules,
        Category::Subagents,
        Category::Workflows,
        Category::Plugins,
        Category::Flows,
        Category::Messages,
        Category::Unclassified,
        Category::Buffer,
        Category::Free,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Category::McpTools => "mcpTools",
            Category::SystemTools => "systemTools",
            Category::Skills => "skills",
            Category::SystemPrompt => "systemPrompt",
            Category::MemoryFiles => "memoryFiles",
            Category::McpInstructions => "mcpInstructions",
            Category::Rules => "rules",
            Category::Subagents => "subagents",
            Category::Workflows => "workflows",
            Category::Plugins => "plugins",
            Category::Flows => "flows",
            Category::Messages => "messages",
            Category::Unclassified => "unclassified",
            Category::Buffer => "buffer",
            Category::Free => "free",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Category::McpTools => "MCP 工具",
            Category::SystemTools => "系统工具",
            Category::Skills => "技能",
            Category::SystemPrompt => "系统提示",
            Category::MemoryFiles => "记忆文件",
            Category::McpInstructions => "MCP 说明",
            Category::Rules => "规则",
            Category::Subagents => "子代理",
            Category::Workflows => "工作流",
            Category::Plugins => "插件",
            Category::Flows => "流程",
            Category::Messages => "对话消息",
            Category::Unclassified => "未分类",
            Category::Buffer => "压缩缓冲",
            Category::Free => "可用空间",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Category::McpTools => "MCP tools",
            Category::SystemTools => "System tools",
            Category::Skills => "Skills",
            Category::SystemPrompt => "System prompt",
            Category::MemoryFiles => "Memory files",
            Category::McpInstructions => "MCP server instructions",
            Category::Rules => "Rules",
            Category::Subagents => "Subagents",
            Category::Workflows => "Workflows",
            Category::Plugins => "Plugins",
            Category::Flows => "Flows",
            Category::Messages => "Conversation",
            Category::Unclassified => "Unclassified",
            Category::Buffer => "Autocompact buffer",
            Category::Free => "Free space",
        }
    }

    pub const fn color(self) -> &'static str {
        match self {
            Category::McpTools => "#287be3",
            Category::SystemTools => "#ef6834",
            Category::Skills => "#11ae79",
            Category::SystemPrompt => "#e4a000",
            Category::MemoryFiles => "#83817b",
            Category::McpInstructions => "#987caf",
            Category::Rules => "#83817b",
            Category::Subagents => "#987caf",
            Category::Workflows => "#5973b7",
            Category::Plugins => "#a97b4c",
            Category::Flows => "#677f50",
            Category::Messages => "#00a0ad",
            Category::Unclassified => "#64748b",
            Category::Buffer => "#c1bfb2",
            Category::Free => "#e7e7e7",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Measurement {
    pub tokens: Option<u64>,
    pub source: String,
    pub accuracy: Accuracy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub id: Category,
    pub label: String,
    pub color: String,
    pub percent: Option<f64>,
    pub tokens: Option<u64>,
    pub source: String,
    pub accuracy: Accuracy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    Total,
    BodyAfterPrefix,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    pub tokens: Option<u64>,
    pub source: String,
    pub accuracy: Accuracy,
    pub scope: BudgetScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_tokens: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContextView {
    Budget,
    Model,
}

impl ContextView {
    pub const fn as_str(self) -> &'static str {
        match self {
            ContextView::Budget => "budget",
            ContextView::Model => "model",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageKind {
    User,
    Assistant,
    Thinking,
    ToolCall,
    ToolResult,
    Tools,
    System,
    File,
    Plan,
    Summary,
    Other,
}

impl MessageKind {
    pub const fn label_zh(self) -> &'static str {
        match self {
            MessageKind::User => "用户输入",
            MessageKind::Assistant => "助手回复",
            MessageKind::Thinking => "思考过程",
            MessageKind::ToolCall => "工具调用",
            MessageKind::ToolResult => "工具结果",
            MessageKind::Tools => "工具交互",
            MessageKind::System => "系统消息",
            MessageKind::File => "文件附件",
            MessageKind::Plan => "计划引用",
            MessageKind::Summary => "压缩摘要",
            MessageKind::Other => "其他消息",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageSegment {
    pub id: MessageKind,
    pub tokens: Option<u64>,
    pub source: String,
    pub accuracy: Accuracy,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Context {
    pub used_tokens: Option<u64>,
    pub model_tokens: Option<u64>,
    pub budget: Budget,
    pub denominator: Option<u64>,
    pub percent: Option<f64>,
    pub window_percent: Option<f64>,
    pub view: ContextView,
    pub segments: Vec<Segment>,
    pub warnings: Vec<String>,
    pub updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_estimated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_window_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_before_compaction: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_breakdown: Option<Vec<MessageSegment>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TokenKey {
    Input,
    Output,
    CacheRead,
    CacheWrite,
    CacheWrite5m,
    CacheWrite1h,
    Reasoning,
}

impl TokenKey {
    pub const ALL: [TokenKey; 7] = [
        TokenKey::Input,
        TokenKey::Output,
        TokenKey::CacheRead,
        TokenKey::CacheWrite,
        TokenKey::CacheWrite5m,
        TokenKey::CacheWrite1h,
        TokenKey::Reasoning,
    ];
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub reasoning: u64,
}

impl Tokens {
    pub fn get(&self, key: TokenKey) -> u64 {
        match key {
            TokenKey::Input => self.input,
            TokenKey::Output => self.output,
            TokenKey::CacheRead => self.cache_read,
            TokenKey::CacheWrite => self.cache_write,
            TokenKey::CacheWrite5m => self.cache_write_5m,
            TokenKey::CacheWrite1h => self.cache_write_1h,
            TokenKey::Reasoning => self.reasoning,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestUsage {
    pub id: String,
    pub model: String,
    pub at: String,
    pub complete: bool,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    #[serde(rename = "cacheWrite5m", default)]
    pub cache_write_5m: u64,
    #[serde(rename = "cacheWrite1h", default)]
    pub cache_write_1h: u64,
    #[serde(default)]
    pub reasoning: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_tokens: Option<Vec<TokenKey>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncached_input: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamp_known: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    #[serde(rename = "cacheWrite5m")]
    pub cache_write_5m: u64,
    #[serde(rename = "cacheWrite1h")]
    pub cache_write_1h: u64,
    pub reasoning: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_tokens: Option<Vec<TokenKey>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncached_input: Option<u64>,
    pub requests: Option<u64>,
    pub cache_read_requests: Option<u64>,
    pub hit_rate: Option<f64>,
    pub complete: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
    #[serde(rename = "cacheWrite5m", skip_serializing_if = "Option::is_none")]
    pub cache_write_5m: Option<f64>,
    #[serde(rename = "cacheWrite1h", skip_serializing_if = "Option::is_none")]
    pub cache_write_1h: Option<f64>,
    #[serde(rename = "cacheWrite12h", skip_serializing_if = "Option::is_none")]
    pub cache_write_12h: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LensConfig {
    pub currency: String,
    pub prices: BTreeMap<String, Rate>,
}

impl Default for LensConfig {
    fn default() -> Self {
        Self {
            currency: "USD".to_owned(),
            prices: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingAttribution {
    pub model: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<String>,
    pub tier: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostEstimate {
    pub amount: Option<f64>,
    pub currency: String,
    pub complete: bool,
    pub unpriced_models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing: Option<Vec<PricingAttribution>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CacheStatus {
    Warm,
    Cold,
    Expired,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheState {
    pub state: CacheStatus,
    pub source: String,
    pub accuracy: Accuracy,
    pub expires_at: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionSurface {
    Desktop,
    Cli,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: String,
    pub client: Client,
    pub cwd: String,
    pub model: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<SessionSurface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotSession {
    pub id: String,
    pub client: String,
    pub cwd: String,
    pub model: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<SessionSurface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selected_model: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityKind {
    Commands,
    Skills,
    Mcp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityStatus {
    Succeeded,
    Failed,
    Rejected,
    Running,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityAction {
    Run,
    Invoke,
    Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActivityScope {
    Main,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityCall {
    pub id: String,
    pub kind: ActivityKind,
    pub name: String,
    pub detail: String,
    pub action: ActivityAction,
    pub status: ActivityStatus,
    pub at: Option<String>,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<ActivityScope>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityCounts {
    pub total: u64,
    pub succeeded: u64,
    pub failed: u64,
    #[serde(default)]
    pub rejected: u64,
    pub running: u64,
    pub unknown: u64,
    pub duration_ms: Option<u64>,
    pub duration_complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityGroup {
    pub name: String,
    pub detail: String,
    pub action: ActivityAction,
    pub total: u64,
    pub succeeded: u64,
    pub failed: u64,
    #[serde(default)]
    pub rejected: u64,
    pub running: u64,
    pub unknown: u64,
    pub duration_ms: Option<u64>,
    pub duration_complete: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivitySummary {
    pub total: u64,
    pub succeeded: u64,
    pub failed: u64,
    #[serde(default)]
    pub rejected: u64,
    pub running: u64,
    pub unknown: u64,
    pub duration_ms: Option<u64>,
    pub duration_complete: bool,
    pub main: u64,
    pub agents: u64,
    pub invoked: u64,
    pub reads: u64,
    pub groups: Vec<ActivityGroup>,
    pub recent: Vec<ActivityCall>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionActivity {
    pub complete: bool,
    pub commands: ActivitySummary,
    pub skills: ActivitySummary,
    pub mcp: ActivitySummary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartAccuracy {
    Reported,
    Observed,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ActiveAccuracy {
    Reported,
    Derived,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimingStatus {
    Running,
    Waiting,
    Interrupted,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTiming {
    pub started_at: Option<String>,
    pub start_accuracy: StartAccuracy,
    pub last_activity_at: Option<String>,
    pub elapsed_ms: Option<u64>,
    pub active_ms: Option<u64>,
    pub current_turn_ms: Option<u64>,
    pub current_turn_started_at: Option<String>,
    pub completed_turns: Option<u64>,
    pub status: TimingStatus,
    pub active_accuracy: ActiveAccuracy,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaLimit {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_amount: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageThresholds {
    pub caution: f64,
    pub warning: f64,
    pub critical: f64,
}

impl UsageThresholds {
    pub const fn default_bands() -> Self {
        Self {
            caution: 0.0,
            warning: 70.0,
            critical: 85.0,
        }
    }

    pub fn band(self, percent: f64) -> &'static str {
        if !percent.is_finite() {
            return "normal";
        }
        if percent >= self.critical {
            "critical"
        } else if percent >= self.warning {
            "warning"
        } else if self.caution > 0.0 && self.caution < self.warning && percent >= self.caution {
            "caution"
        } else {
            "normal"
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTelemetry {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisor_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_user: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub added_dirs: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_turn_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_agents: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running_workflows: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protected_branch: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_thresholds: Option<UsageThresholds>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionEvent {
    pub id: String,
    pub at: Option<String>,
    pub trigger: Option<String>,
    pub before_tokens: Option<u64>,
    pub after_tokens: Option<u64>,
    pub released_tokens: Option<u64>,
    pub cumulative_dropped_tokens: Option<u64>,
    pub duration_ms: Option<u64>,
    pub retained_messages: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookStatus {
    Succeeded,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEvent {
    pub id: String,
    pub at: Option<String>,
    pub name: String,
    pub event: String,
    pub tool_use_id: Option<String>,
    pub status: HookStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookStop {
    pub id: String,
    pub at: Option<String>,
    pub hook_count: Option<u64>,
    pub error_count: Option<u64>,
    pub prevented_continuation: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileAction {
    Read,
    Write,
    Edit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileOperation {
    pub id: String,
    pub at: Option<String>,
    pub ended_at: Option<String>,
    pub tool: String,
    pub path: String,
    pub action: FileAction,
    pub status: ActivityStatus,
    pub added_lines: Option<u64>,
    pub removed_lines: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionTask {
    pub id: String,
    pub title: String,
    pub status: TaskStatus,
    pub at: Option<String>,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRun {
    pub id: String,
    pub agent_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub description: Option<String>,
    pub model: Option<String>,
    pub background: bool,
    pub status: ActivityStatus,
    pub at: Option<String>,
    pub ended_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetadataEntry {
    pub value: String,
    pub at: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<MetadataEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<MetadataEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<MetadataEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeDetails {
    pub complete: bool,
    pub compactions: Vec<CompactionEvent>,
    pub hooks: Vec<HookEvent>,
    pub hook_stops: Vec<HookStop>,
    pub files: Vec<FileOperation>,
    pub tasks: Vec<SessionTask>,
    pub agents: Vec<AgentRun>,
    pub metadata: ClaudeMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionSummary {
    pub count: u64,
    pub latest: CompactionEvent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HooksSummary {
    pub total: u64,
    pub failed: u64,
    pub duration_ms: Option<u64>,
    pub duration_complete: bool,
    pub blocked_stops: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilesSummary {
    pub operations: u64,
    pub unique_paths: u64,
    pub reads: u64,
    pub writes: u64,
    pub edits: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TasksSummary {
    pub total: u64,
    pub completed: u64,
    pub in_progress: u64,
    pub pending: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentsSummary {
    pub total: u64,
    pub running: u64,
    pub completed: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInsights {
    pub scope: String,
    pub complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compactions: Option<CompactionSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hooks: Option<HooksSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<FilesSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tasks: Option<TasksSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<AgentsSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ClaudeMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotTotals {
    pub main: Totals,
    pub agents: Totals,
    pub all: Totals,
    pub agent_count: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudSnapshot {
    pub session: SnapshotSession,
    pub context: Context,
    pub totals: SnapshotTotals,
    pub cache: CacheState,
    pub cost: CostEstimate,
    pub native_cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<SessionActivity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timing: Option<SessionTiming>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub insights: Option<SessionInsights>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota: Option<Vec<QuotaLimit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_request_details: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub telemetry: Option<SessionTelemetry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git: Option<GitStatus>,
    pub warnings: Vec<String>,
    pub captured_at: String,
}

// ─── Cost Report & History DTOs ──────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostSession {
    pub tool: String,
    pub tool_name: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    pub requests: Vec<RequestUsage>,
    pub complete: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excluded_request_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CostPeriod {
    Today,
    Week,
    #[serde(rename = "7d")]
    Days7,
    #[serde(rename = "14d")]
    Days14,
    Month,
    Quarter,
    Year,
    Custom,
}

impl CostPeriod {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "today" => Some(Self::Today),
            "week" => Some(Self::Week),
            "7d" => Some(Self::Days7),
            "14d" => Some(Self::Days14),
            "month" => Some(Self::Month),
            "quarter" => Some(Self::Quarter),
            "year" => Some(Self::Year),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostAmount {
    pub amount: Option<f64>,
    pub complete: bool,
    pub requests: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unpriced: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostPair {
    pub period: CostAmount,
    pub cumulative: CostAmount,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostRange {
    pub period: CostPeriod,
    pub start: String,
    pub end: String,
    pub time_zone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolEntry {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCostEntry {
    pub model: String,
    pub period: CostAmount,
    pub cumulative: CostAmount,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCostEntry {
    pub tool: String,
    pub tool_name: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub last_at: String,
    pub period: CostAmount,
    pub cumulative: CostAmount,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostDiagnostics {
    pub unpriced_models: Vec<String>,
    pub undated_requests: u64,
    pub incomplete_sessions: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostReport {
    pub range: CostRange,
    pub currency: String,
    pub tool: String,
    pub tools: Vec<ToolEntry>,
    pub totals: CostPair,
    pub models: Vec<ModelCostEntry>,
    pub sessions: Vec<SessionCostEntry>,
    pub page: u64,
    pub pages: u64,
    pub session_count: u64,
    pub loading: bool,
    pub captured_at: String,
    pub diagnostics: CostDiagnostics,
}

// ─── HTTP API Auxiliary DTOs ─────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DetailSection {
    Requests,
    Activity,
    Compactions,
    Hooks,
    HookStops,
    Files,
    Tasks,
    Agents,
}

impl DetailSection {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "requests" => Some(Self::Requests),
            "activity" => Some(Self::Activity),
            "compactions" => Some(Self::Compactions),
            "hooks" => Some(Self::Hooks),
            "hookStops" => Some(Self::HookStops),
            "files" => Some(Self::Files),
            "tasks" => Some(Self::Tasks),
            "agents" => Some(Self::Agents),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDetailsResponse {
    pub session: String,
    pub section: DetailSection,
    pub scope: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<String>,
    pub supported: bool,
    pub complete: bool,
    pub total: u64,
    pub page: u64,
    pub pages: u64,
    pub page_size: u64,
    pub items: Vec<serde_json::Value>,
    pub unavailable: Vec<String>,
    pub captured_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateState {
    Idle,
    Current,
    Available,
    Unpublished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current: String,
    pub latest: Option<String>,
    pub available: bool,
    pub state: UpdateState,
    pub source: String,
    pub release: Option<String>,
    pub published_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveCandidate {
    pub key: String,
    pub pid: u32,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub orca_session: Option<String>,
    pub selected: Option<String>,
    pub reason: String,
    pub candidates: Vec<ActiveCandidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionListEntry {
    pub id: String,
    pub key: String,
    pub client: Client,
    pub cwd: String,
    pub model: String,
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<SessionSurface>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub app: String,
    pub protocol: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PricingResponse {
    pub currency: String,
    pub prices: BTreeMap<String, Rate>,
    pub catalog: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudConfigKeySchema {
    pub key: String,
    pub kind: String,
    pub default: serde_json::Value,
    pub value: serde_json::Value,
    #[serde(default)]
    pub overridden: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudConfigResponse {
    pub path: String,
    pub config: serde_json::Value,
    pub base: serde_json::Value,
    pub override_values: serde_json::Value,
    pub problems: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_unreadable: Option<String>,
    pub keys: Vec<HudConfigKeySchema>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HudConfigPatchRequest {
    #[serde(default)]
    pub updates: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub undo: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticStatus {
    Ok,
    Warning,
    Error,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticItem {
    pub id: String,
    pub category: String,
    pub label: String,
    pub status: DiagnosticStatus,
    pub value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsResponse {
    pub version: String,
    pub platform: String,
    pub port: u16,
    pub sse_clients: u64,
    pub watcher_active: bool,
    pub status_line_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accessibility_trusted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch_agent_backups: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_session: Option<String>,
    pub active_reason: String,
    pub config_problems: Vec<String>,
    pub findings: Vec<String>,
    pub items: Vec<DiagnosticItem>,
    pub captured_at: String,
}
