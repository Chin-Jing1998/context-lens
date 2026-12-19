use lens_types::{
    Accuracy, Budget, BudgetScope, Category, Context, ContextView, Measurement, Segment,
};
use serde_json::Value;
use std::collections::BTreeMap;

pub fn token_number(v: Option<&Value>) -> Option<u64> {
    let val = v?;
    if let Some(u) = val.as_u64() {
        return (u <= 9_007_199_254_740_991).then_some(u);
    }
    if let Some(f) = val.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f.fract() == 0.0
        && f <= 9_007_199_254_740_991.0
    {
        return Some(f as u64);
    }
    None
}

pub fn percentage_number(v: Option<&Value>) -> Option<f64> {
    let f = v?.as_f64()?;
    (f.is_finite() && (0.0..=100.0).contains(&f)).then_some(f)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferPlacement {
    Inside,
    Outside,
}

#[derive(Debug, Clone)]
pub struct BufferMeasurement {
    pub measurement: Measurement,
    pub placement: BufferPlacement,
}

pub struct BuildContextArgs {
    pub used: Option<u64>,
    pub capacity: Option<u64>,
    pub budget: Budget,
    pub categories: BTreeMap<Category, Measurement>,
    pub buffer: Option<BufferMeasurement>,
    pub view: ContextView,
    pub at: Option<String>,
    pub reported_percent: Option<f64>,
    pub window_estimated: bool,
}

pub fn build_context(args: BuildContextArgs) -> Context {
    let view = args.view;
    let model_tokens = args.capacity;
    let mut budget = args.budget;
    if let (Some(bt), Some(mt)) = (budget.tokens, model_tokens)
        && bt > mt
    {
        budget.tokens = Some(mt);
    }
    if budget.disabled == Some(true) {
        budget.tokens = model_tokens;
        budget.scope = BudgetScope::Total;
    }
    let denominator = match view {
        ContextView::Model => model_tokens,
        ContextView::Budget => budget.tokens,
    };
    let mut used_tokens = args.used;
    let window_percent = args
        .reported_percent
        .filter(|p| p.is_finite() && (0.0..=100.0).contains(p))
        .or_else(|| match (used_tokens, model_tokens) {
            (Some(u), Some(m)) if m > 0 => Some((u as f64 / m as f64) * 100.0),
            _ => None,
        });

    let mut warnings = Vec::new();
    let mut categories = args.categories;

    if view == ContextView::Budget && budget.scope == BudgetScope::BodyAfterPrefix {
        categories.clear();
        match budget.prefix_tokens {
            None => {
                used_tokens = None;
                warnings.push("body_after_prefix: compaction prefix is unavailable".to_owned());
            }
            Some(prefix) => {
                used_tokens = used_tokens.map(|u| u.saturating_sub(prefix));
                warnings.push("Body view: category boundaries are unavailable".to_owned());
            }
        }
    }

    let known: u64 = categories
        .values()
        .filter_map(|m| m.tokens)
        .fold(0u64, u64::saturating_add);
    if let Some(u) = used_tokens {
        if known > u {
            warnings.push(format!(
                "Category conflict: {known} > context {u}; values are not rescaled"
            ));
        }
        categories.insert(
            Category::Unclassified,
            Measurement {
                tokens: Some(u.saturating_sub(known)),
                accuracy: if args.window_estimated {
                    Accuracy::Estimated
                } else {
                    Accuracy::Derived
                },
                source: "Reported total minus known categories".to_owned(),
                at: None,
            },
        );
    }

    let mut buffer = args.buffer;
    if buffer.is_none()
        && let (Some(mt), Some(bt)) = (model_tokens, budget.tokens)
        && mt > 0
        && budget.scope == BudgetScope::Total
        && budget.disabled != Some(true)
        && matches!(budget.accuracy, Accuracy::Reported | Accuracy::Configured)
    {
        buffer = Some(BufferMeasurement {
            measurement: Measurement {
                tokens: Some(mt.saturating_sub(bt)),
                accuracy: Accuracy::Derived,
                source: "Model window minus configured compaction budget (outside budget)"
                    .to_owned(),
                at: None,
            },
            placement: BufferPlacement::Outside,
        });
    }
    if budget.disabled == Some(true) {
        buffer = Some(BufferMeasurement {
            measurement: Measurement {
                tokens: Some(0),
                accuracy: Accuracy::Configured,
                source: "Auto-compaction disabled".to_owned(),
                at: None,
            },
            placement: BufferPlacement::Inside,
        });
    }

    let reserved = match &buffer {
        Some(b) if view == ContextView::Model || b.placement == BufferPlacement::Inside => {
            b.measurement.tokens
        }
        Some(_) => Some(0),
        None => None,
    };

    categories.insert(
        Category::Buffer,
        match &buffer {
            Some(b) => {
                let suffix =
                    if view == ContextView::Budget && b.placement == BufferPlacement::Outside {
                        "; excluded from budget view"
                    } else {
                        ""
                    };
                Measurement {
                    tokens: reserved,
                    accuracy: b.measurement.accuracy,
                    source: format!("{}{suffix}", b.measurement.source),
                    at: b.measurement.at.clone(),
                }
            }
            None => Measurement {
                tokens: None,
                accuracy: Accuracy::Unknown,
                source: "Compaction reserve not reported".to_owned(),
                at: None,
            },
        },
    );

    let free_tokens = match (used_tokens, denominator, reserved) {
        (Some(u), Some(d), Some(r)) if d > 0 => Some(d.saturating_sub(u).saturating_sub(r)),
        _ => None,
    };
    categories.insert(
        Category::Free,
        Measurement {
            tokens: free_tokens,
            accuracy: Accuracy::Derived,
            source: "Denominator minus context and reserve; unknown when reserve is unknown"
                .to_owned(),
            at: None,
        },
    );

    if let (Some(u), Some(d)) = (used_tokens, denominator)
        && d > 0
        && u > d
    {
        warnings.push("Context exceeds the selected budget".to_owned());
    }

    let segments: Vec<Segment> = Category::ALL
        .iter()
        .map(|&id| {
            let m = categories.get(&id).cloned().unwrap_or(Measurement {
                tokens: None,
                accuracy: Accuracy::Unknown,
                source: "Not reported by this client".to_owned(),
                at: None,
            });
            let percent = match (m.tokens, denominator) {
                (Some(t), Some(d)) if d > 0 => Some((t as f64 / d as f64) * 100.0),
                _ => None,
            };
            Segment {
                id,
                label: id.label_en().to_owned(),
                color: id.color().to_owned(),
                percent,
                tokens: m.tokens,
                source: m.source,
                accuracy: m.accuracy,
                at: m.at,
            }
        })
        .collect();

    let remaining_window_tokens = match (args.used, model_tokens) {
        (Some(u), Some(m)) => Some(m.saturating_sub(u)),
        _ => None,
    };
    let remaining_before_compaction = match (args.used, budget.tokens) {
        (Some(u), Some(bt))
            if budget.disabled != Some(true)
                && budget.scope == BudgetScope::Total
                && budget.accuracy == Accuracy::Configured =>
        {
            Some(bt.saturating_sub(u))
        }
        _ => None,
    };

    let percent = match view {
        ContextView::Model => window_percent,
        ContextView::Budget => match (used_tokens, denominator) {
            (Some(u), Some(d)) if d > 0 => Some((u as f64 / d as f64) * 100.0),
            _ => None,
        },
    };

    Context {
        used_tokens,
        model_tokens,
        budget,
        denominator,
        percent,
        window_percent,
        view,
        segments,
        warnings,
        updated_at: args.at,
        window_estimated: args.window_estimated.then_some(true),
        remaining_window_tokens,
        remaining_before_compaction,
        message_breakdown: None,
    }
}
