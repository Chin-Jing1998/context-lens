use crate::context::{BuildContextArgs, build_context};
use crate::orca_session::{OrcaFactsKind, OrcaSession};
use crate::timing::{TimingLog, session_timing};
use crate::usage::sum_requests;
use chrono::{DateTime, Utc};
use lens_types::{
    Accuracy, Budget, BudgetScope, CacheState, CacheStatus, Category, ContextView, CostEstimate,
    HudSnapshot, Measurement, SessionTelemetry, SnapshotSession, SnapshotTotals, TimingStatus,
};
use std::collections::BTreeMap;

fn unknown_budget() -> Budget {
    Budget {
        tokens: None,
        scope: BudgetScope::Total,
        accuracy: Accuracy::Unknown,
        source: "当前会话未上报压缩预算".to_owned(),
        disabled: None,
        prefix_tokens: None,
    }
}

fn iso_from_ms(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn orca_snapshot(
    host: &OrcaSession,
    view: ContextView,
    native: Option<HudSnapshot>,
) -> HudSnapshot {
    let now = Utc::now().timestamp_millis();
    let stamp = iso_from_ms(now);
    let mut timing = session_timing(
        &TimingLog {
            started_at: host.created_at,
            reported_start: true,
            last_activity_at: host.updated_at,
            turns: Vec::new(),
            complete: false,
        },
        now,
    );
    timing.status = match host.state.as_str() {
        "open" | "working" => TimingStatus::Running,
        "settled" | "done" | "idle" => TimingStatus::Waiting,
        "blocked" | "interrupted" => TimingStatus::Interrupted,
        _ => TimingStatus::Unknown,
    };

    let mut unknown = sum_requests(&[], false);
    unknown.requests = None;

    let has_native = native.is_some();
    let native_model = native.as_ref().map(|n| n.session.model.clone());

    let base = native.unwrap_or_else(|| HudSnapshot {
        session: SnapshotSession {
            client: "orca".to_owned(),
            agent: Some(host.agent.clone()),
            id: host.id.clone(),
            model: String::new(),
            title: (!host.title.is_empty()).then(|| host.title.clone()),
            cwd: String::new(),
            updated_at: host.updated_at.map(iso_from_ms).unwrap_or_default(),
            parent_id: None,
            surface: None,
            model_name: None,
            selected_model: None,
        },
        context: build_context(BuildContextArgs {
            used: None,
            capacity: None,
            budget: unknown_budget(),
            categories: BTreeMap::new(),
            buffer: None,
            view: ContextView::Model,
            at: None,
            reported_percent: None,
            window_estimated: false,
        }),
        totals: SnapshotTotals {
            main: unknown.clone(),
            agents: unknown.clone(),
            all: unknown,
            agent_count: 0,
        },
        native_cost_usd: None,
        cost: CostEstimate {
            amount: None,
            currency: "USD".to_owned(),
            complete: false,
            unpriced_models: Vec::new(),
            pricing: None,
        },
        cache: CacheState {
            state: CacheStatus::Unknown,
            accuracy: Accuracy::Unknown,
            source: "缓存状态未上报".to_owned(),
            expires_at: None,
        },
        activity: None,
        timing: None,
        insights: None,
        quota: None,
        has_request_details: Some(false),
        telemetry: None,
        git: None,
        warnings: Vec::new(),
        captured_at: stamp,
    });

    let mut result = base.clone();
    if !host.model.is_empty() {
        result.session.selected_model = Some(host.model.clone());
    }
    let keep_title = result
        .session
        .title
        .as_deref()
        .is_some_and(|t| !t.is_empty() && t != "未命名对话");
    if !keep_title && !host.title.is_empty() {
        result.session.title = Some(host.title.clone());
    }

    let base_timing_known = result
        .timing
        .as_ref()
        .is_some_and(|t| t.status != TimingStatus::Unknown);
    if !base_timing_known {
        let mut merged_timing = result.timing.clone().unwrap_or(timing.clone());
        merged_timing.status = timing.status;
        result.timing = Some(merged_timing);
    }

    let mut telem = result.telemetry.clone().unwrap_or_default();
    if telem.effort.is_none() && !host.effort.is_empty() {
        telem.effort = Some(host.effort.clone());
    }
    if telem != SessionTelemetry::default() {
        result.telemetry = Some(telem);
    }

    let Some(ref fact) = host.facts else {
        return result;
    };

    let old = &base.context;
    let native_at = old
        .updated_at
        .as_deref()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(0);
    let newer = native_at == 0 || fact.at >= native_at;
    let served = fact
        .model
        .as_deref()
        .filter(|m| !m.is_empty() && *m != "unknown");

    if !newer
        && (fact.kind == OrcaFactsKind::Unknown
            || old.used_tokens.is_none()
            || served.is_none()
            || served != native_model.as_deref()
            || old.model_tokens.is_some()
            || old.budget.scope == BudgetScope::BodyAfterPrefix)
    {
        return result;
    }

    if newer && fact.kind == OrcaFactsKind::Unknown {
        result.context = build_context(BuildContextArgs {
            used: None,
            capacity: None,
            budget: unknown_budget(),
            categories: BTreeMap::new(),
            buffer: None,
            view,
            at: Some(iso_from_ms(fact.at)),
            reported_percent: None,
            window_estimated: false,
        });
        return result;
    }

    if fact.kind == OrcaFactsKind::Estimate
        && old.window_percent.is_some()
        && old.window_estimated != Some(true)
        && native_at >= fact.at
    {
        return result;
    }

    let compatible = served.is_none()
        || native_model
            .as_deref()
            .is_none_or(|m| m.is_empty() || m == "unknown")
        || served == native_model.as_deref();

    if host.agent == "antigravity"
        && view == ContextView::Budget
        && old.view == ContextView::Budget
        && old.used_tokens.is_some()
        && old.budget.tokens.is_some()
        && newer
        && fact.kind == OrcaFactsKind::Estimate
        && let (Some(win), Some(used_val)) = (fact.window.filter(|&w| w > 0), fact.used)
    {
        let mut ctx = old.clone();
        ctx.model_tokens = Some(win);
        ctx.window_percent = Some((used_val as f64 / win as f64) * 100.0);
        ctx.remaining_window_tokens = Some(win.saturating_sub(used_val));
        result.context = ctx;
        return result;
    }

    let budget = if let Some(threshold) = fact.threshold {
        Budget {
            tokens: Some(threshold),
            scope: BudgetScope::Total,
            accuracy: Accuracy::Reported,
            source: "Orca 回合自动压缩阈值".to_owned(),
            disabled: None,
            prefix_tokens: None,
        }
    } else if compatible && has_native {
        old.budget.clone()
    } else {
        unknown_budget()
    };

    let used = if newer { fact.used } else { old.used_tokens };
    let capacity = fact
        .window
        .or(if compatible { old.model_tokens } else { None });
    let at = if newer {
        iso_from_ms(fact.at)
    } else {
        old.updated_at.clone().unwrap_or_default()
    };

    let mut categories: BTreeMap<Category, Measurement> = BTreeMap::new();
    if newer && !fact.categories.is_empty() {
        for row in &fact.categories {
            let matched = Category::ALL.iter().copied().find(|&cat| {
                !matches!(
                    cat,
                    Category::Buffer | Category::Free | Category::Unclassified
                ) && (cat.label_en().eq_ignore_ascii_case(&row.name)
                    || (cat == Category::Messages && row.name.eq_ignore_ascii_case("messages")))
            });
            if let Some(cat) = matched {
                let prev = categories.get(&cat).and_then(|m| m.tokens).unwrap_or(0);
                categories.insert(
                    cat,
                    Measurement {
                        tokens: Some(prev.saturating_add(row.tokens)),
                        source: "Orca 回合上下文报告".to_owned(),
                        accuracy: Accuracy::Reported,
                        at: Some(at.clone()),
                    },
                );
            }
        }
    } else if compatible && (old.updated_at.as_deref() == Some(at.as_str()) || !newer) {
        for seg in &old.segments {
            if !matches!(
                seg.id,
                Category::Free | Category::Buffer | Category::Unclassified
            ) && seg.tokens.is_some()
            {
                categories.insert(
                    seg.id,
                    Measurement {
                        tokens: seg.tokens,
                        source: seg.source.clone(),
                        accuracy: seg.accuracy,
                        at: seg.at.clone(),
                    },
                );
            }
        }
    }

    let selected_view = if !has_native
        || (host.agent == "antigravity" && capacity.is_some())
        || budget.tokens.is_none()
    {
        ContextView::Model
    } else {
        view
    };

    let mut ctx = build_context(BuildContextArgs {
        used,
        capacity,
        budget,
        categories,
        buffer: None,
        view: selected_view,
        at: Some(at.clone()),
        reported_percent: if newer {
            fact.percent
        } else {
            old.window_percent
        },
        window_estimated: if newer {
            fact.kind == OrcaFactsKind::Estimate
        } else {
            old.window_estimated == Some(true)
        },
    });

    if newer && let Some(pct) = fact.percent {
        ctx.window_percent = Some(pct);
        if selected_view == ContextView::Model {
            ctx.percent = Some(pct);
        }
    }
    if let (Some(threshold), Some(u)) = (fact.threshold, used) {
        ctx.remaining_before_compaction = Some(threshold.saturating_sub(u));
    }
    if compatible
        && old.updated_at.as_deref() == Some(at.as_str())
        && old.message_breakdown.is_some()
    {
        ctx.message_breakdown = old.message_breakdown.clone();
    }
    result.context = ctx;

    if newer && let Some(model_name) = served {
        result.session.model = model_name.to_owned();
        if !compatible {
            result.session.model_name = None;
        }
    }
    result
}
