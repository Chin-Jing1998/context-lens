use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    En,
    #[serde(rename = "zh")]
    Zh,
    #[serde(rename = "zh-Hans")]
    ZhHans,
    #[serde(rename = "zh-Hant")]
    ZhHant,
    #[serde(rename = "zh-TW")]
    ZhTw,
    #[serde(rename = "pt-BR")]
    PtBr,
}

impl Language {
    pub const ALL: [&'static str; 6] = ["en", "zh", "zh-Hans", "zh-Hant", "zh-TW", "pt-BR"];

    pub const fn as_str(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::Zh => "zh",
            Language::ZhHans => "zh-Hans",
            Language::ZhHant => "zh-Hant",
            Language::ZhTw => "zh-TW",
            Language::PtBr => "pt-BR",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "en" => Some(Language::En),
            "zh" => Some(Language::Zh),
            "zh-Hans" => Some(Language::ZhHans),
            "zh-Hant" => Some(Language::ZhHant),
            "zh-TW" => Some(Language::ZhTw),
            "pt-BR" => Some(Language::PtBr),
            _ => None,
        }
    }
}

pub const fn is_cjk_language(lang: Language) -> bool {
    matches!(
        lang,
        Language::Zh | Language::ZhHans | Language::ZhHant | Language::ZhTw
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKey {
    LabelContext,
    LabelUsage,
    LabelWeekly,
    LabelApproxRam,
    LabelPromptCache,
    LabelCacheHitRate,
    LabelRules,
    LabelHooks,
    LabelCost,
    LabelToday,
    LabelWeek,
    LabelTokens,
    LabelLastTurn,
    LabelSessionStarted,
    LabelLastReply,
    LabelAdvisor,
    LabelCompactions,
    LabelAgents,
    LabelWorkflows,
    StatusLimitReached,
    StatusAllTodosComplete,
    StatusExpired,
    FormatResets,
    FormatResetsIn,
    FormatAbsoluteTime,
    FormatUntilTime,
    FormatIn,
    FormatCache,
    FormatOut,
    FormatTok,
    FormatTokPerSec,
    FormatJustNow,
    FormatRelativeTime,
    FormatElapsed,
    InitInitializing,
    InitMacosNote,
}

pub const fn t(lang: Language, key: MessageKey) -> &'static str {
    match lang {
        Language::En => match key {
            MessageKey::LabelContext => "Context",
            MessageKey::LabelUsage => "Usage",
            MessageKey::LabelWeekly => "Weekly",
            MessageKey::LabelApproxRam => "Approx RAM",
            MessageKey::LabelPromptCache => "Cache",
            MessageKey::LabelCacheHitRate => "Cache hit",
            MessageKey::LabelRules => "rules",
            MessageKey::LabelHooks => "hooks",
            MessageKey::LabelCost => "Cost",
            MessageKey::LabelToday => "Today",
            MessageKey::LabelWeek => "Week",
            MessageKey::LabelTokens => "Tokens",
            MessageKey::LabelLastTurn => "Last turn",
            MessageKey::LabelSessionStarted => "Started",
            MessageKey::LabelLastReply => "Last reply",
            MessageKey::LabelAdvisor => "Advisor",
            MessageKey::LabelCompactions => "Compactions",
            MessageKey::LabelAgents => "Agents",
            MessageKey::LabelWorkflows => "Workflows",
            MessageKey::StatusLimitReached => "Limit reached",
            MessageKey::StatusAllTodosComplete => "All todos complete",
            MessageKey::StatusExpired => "expired",
            MessageKey::FormatResets => "resets",
            MessageKey::FormatResetsIn => "resets in",
            MessageKey::FormatAbsoluteTime => "at {time}",
            MessageKey::FormatUntilTime => "until {time}",
            MessageKey::FormatIn => "in",
            MessageKey::FormatCache => "cache",
            MessageKey::FormatOut => "out",
            MessageKey::FormatTok => "tok",
            MessageKey::FormatTokPerSec => "tok/s",
            MessageKey::FormatJustNow => "just now",
            MessageKey::FormatRelativeTime => "{value} ago",
            MessageKey::FormatElapsed => "{value}% elapsed",
            MessageKey::InitInitializing => "[context-lens] Initializing...",
            MessageKey::InitMacosNote => {
                "[context-lens] Note: On macOS, you may need to restart Claude Code for the HUD to appear."
            }
        },
        Language::Zh | Language::ZhHans => match key {
            MessageKey::LabelContext => "上下文",
            MessageKey::LabelUsage => "用量",
            MessageKey::LabelWeekly => "本周",
            MessageKey::LabelApproxRam => "内存",
            MessageKey::LabelPromptCache => "缓存",
            MessageKey::LabelCacheHitRate => "缓存命中",
            MessageKey::LabelRules => "规则",
            MessageKey::LabelHooks => "钩子",
            MessageKey::LabelCost => "费用",
            MessageKey::LabelToday => "今日",
            MessageKey::LabelWeek => "本周",
            MessageKey::LabelTokens => "词元",
            MessageKey::LabelLastTurn => "上一轮",
            MessageKey::LabelSessionStarted => "开始",
            MessageKey::LabelLastReply => "上次回复",
            MessageKey::LabelAdvisor => "顾问",
            MessageKey::LabelCompactions => "压缩次数",
            MessageKey::LabelAgents => "代理",
            MessageKey::LabelWorkflows => "工作流",
            MessageKey::StatusLimitReached => "已达上限",
            MessageKey::StatusAllTodosComplete => "全部完成",
            MessageKey::StatusExpired => "已过期",
            MessageKey::FormatResets => "重置于",
            MessageKey::FormatResetsIn => "重置剩余",
            MessageKey::FormatAbsoluteTime => "{time}",
            MessageKey::FormatUntilTime => "至 {time}",
            MessageKey::FormatIn => "输入",
            MessageKey::FormatCache => "缓存",
            MessageKey::FormatOut => "输出",
            MessageKey::FormatTok => "词元",
            MessageKey::FormatTokPerSec => "tok/s",
            MessageKey::FormatJustNow => "刚刚",
            MessageKey::FormatRelativeTime => "{value} 前",
            MessageKey::FormatElapsed => "已过 {value}%",
            MessageKey::InitInitializing => "[context-lens] 正在初始化...",
            MessageKey::InitMacosNote => {
                "[context-lens] 注意：在 macOS 上，您可能需要重启 Claude Code 才能显示 HUD。"
            }
        },
        Language::ZhHant | Language::ZhTw => match key {
            MessageKey::LabelContext => "上下文",
            MessageKey::LabelUsage => "用量",
            MessageKey::LabelWeekly => "本週",
            MessageKey::LabelApproxRam => "記憶體",
            MessageKey::LabelPromptCache => "快取",
            MessageKey::LabelCacheHitRate => "快取命中",
            MessageKey::LabelRules => "規則",
            MessageKey::LabelHooks => "Hook",
            MessageKey::LabelCost => "費用",
            MessageKey::LabelToday => "今日",
            MessageKey::LabelWeek => "本週",
            MessageKey::LabelTokens => "Token",
            MessageKey::LabelLastTurn => "上一輪",
            MessageKey::LabelSessionStarted => "開始",
            MessageKey::LabelLastReply => "上次回覆",
            MessageKey::LabelAdvisor => "顧問",
            MessageKey::LabelCompactions => "壓縮次數",
            MessageKey::LabelAgents => "代理",
            MessageKey::LabelWorkflows => "工作流",
            MessageKey::StatusLimitReached => "已達上限",
            MessageKey::StatusAllTodosComplete => "全部完成",
            MessageKey::StatusExpired => "已過期",
            MessageKey::FormatResets => "重置於",
            MessageKey::FormatResetsIn => "重置剩餘",
            MessageKey::FormatAbsoluteTime => "{time}",
            MessageKey::FormatUntilTime => "至 {time}",
            MessageKey::FormatIn => "輸入",
            MessageKey::FormatCache => "快取",
            MessageKey::FormatOut => "輸出",
            MessageKey::FormatTok => "tok",
            MessageKey::FormatTokPerSec => "tok/s",
            MessageKey::FormatJustNow => "剛剛",
            MessageKey::FormatRelativeTime => "{value} 前",
            MessageKey::FormatElapsed => "已過 {value}%",
            MessageKey::InitInitializing => "[context-lens] 正在初始化...",
            MessageKey::InitMacosNote => {
                "[context-lens] 注意：在 macOS 上，您可能需要重新啟動 Claude Code 才能顯示 HUD。"
            }
        },
        Language::PtBr => match key {
            MessageKey::LabelContext => "Contexto",
            MessageKey::LabelUsage => "Uso",
            MessageKey::LabelWeekly => "Semanal",
            MessageKey::LabelApproxRam => "RAM aprox.",
            MessageKey::LabelPromptCache => "Cache",
            MessageKey::LabelCacheHitRate => "Acerto de cache",
            MessageKey::LabelRules => "regras",
            MessageKey::LabelHooks => "hooks",
            MessageKey::LabelCost => "Custo",
            MessageKey::LabelToday => "Hoje",
            MessageKey::LabelWeek => "Semana",
            MessageKey::LabelTokens => "Tokens",
            MessageKey::LabelLastTurn => "Último turno",
            MessageKey::LabelSessionStarted => "Início",
            MessageKey::LabelLastReply => "Última resposta",
            MessageKey::LabelAdvisor => "Consultor",
            MessageKey::LabelCompactions => "Compactações",
            MessageKey::LabelAgents => "Agentes",
            MessageKey::LabelWorkflows => "Fluxos",
            MessageKey::StatusLimitReached => "Limite atingido",
            MessageKey::StatusAllTodosComplete => "Todas as tarefas concluídas",
            MessageKey::StatusExpired => "expirado",
            MessageKey::FormatResets => "reinicia",
            MessageKey::FormatResetsIn => "reinicia em",
            MessageKey::FormatAbsoluteTime => "às {time}",
            MessageKey::FormatUntilTime => "até {time}",
            MessageKey::FormatIn => "entrada",
            MessageKey::FormatCache => "cache",
            MessageKey::FormatOut => "saída",
            MessageKey::FormatTok => "tok",
            MessageKey::FormatTokPerSec => "tok/s",
            MessageKey::FormatJustNow => "agora",
            MessageKey::FormatRelativeTime => "há {value}",
            MessageKey::FormatElapsed => "{value}% decorrido",
            MessageKey::InitInitializing => "[context-lens] Inicializando...",
            MessageKey::InitMacosNote => {
                "[context-lens] Observação: no macOS, talvez seja necessário reiniciar o Claude Code para o HUD aparecer."
            }
        },
    }
}

pub fn interpolate(template: &str, key: &str, value: &str) -> String {
    let token = format!("{{{key}}}");
    template.replace(&token, value)
}
