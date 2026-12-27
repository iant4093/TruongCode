//! Transform untrusted, aggregate database rows into bounded display data.
//! Unknown IDs may contain imported user text, even if they look printable.
use opencode_core::ProviderKind;
use opencode_storage::stats::{Stats, ToolCounts, Usage, UsageChecks};
use std::collections::{HashMap, HashSet};

use crate::cli::stats::{levels, outcome_text, streak, tool_line, DAY};
use crate::runtime::Runtime;

pub(super) struct Labels {
    models: HashMap<String, ProviderKind>,
    tools: HashSet<String>,
}

#[derive(PartialEq)]
pub(crate) struct Report {
    pub(crate) has_history: bool,
    pub(crate) first_day: i64,
    pub(crate) last_day: i64,
    pub(crate) activity: Vec<(i64, usize)>,
    pub(crate) tokens: u128,
    pub(crate) partial_tokens: bool,
    pub(crate) sessions: String,
    pub(crate) metrics: String,
    pub(crate) summary: Vec<String>,
    pub(crate) models: Vec<String>,
    pub(crate) tools: Vec<String>,
}

fn money(usd: f64) -> String {
    if !usd.is_finite() || usd < 0.0 {
        "unavailable".into()
    } else if usd == 0.0 {
        "unreported".into()
    } else if usd < 0.00001 {
        "<$0.00001".into()
    } else if usd >= 1e15 {
        format!("${usd:e}")
    } else {
        format!("${usd:.5}")
    }
}

fn model_line(display: &str, usage: &Usage) -> String {
    let additional =
        if usage.titles > 0 || usage.compactions > 0 || usage.asides > 0 || usage.goal_checks > 0 {
            format!(
                " · Titles {} · Compactions {} · Side questions {} · Goal checks {}",
                usage.titles, usage.compactions, usage.asides, usage.goal_checks
            )
        } else {
            String::new()
        };
    format!(
        "{display} · {} steps{additional} · {} in · {} out · {} read · {} written · {}",
        usage.steps,
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
        money(usage.cost_usd)
    )
}

impl Labels {
    pub(super) fn current(runtime: &Runtime) -> Self {
        let catalog = &runtime.loaded.catalog;
        Self {
            models: catalog
                .models
                .iter()
                .filter_map(|m| Some((m.id.clone(), catalog.provider(&m.provider)?.kind)))
                .collect(),
            tools: runtime
                .tools
                .iter()
                .map(|tool| tool.name().to_owned())
                .chain(["subagent".into(), "subtask".into()])
                .collect(),
        }
    }

    pub(super) fn summarize(self, stats: Stats, checks: UsageChecks, from: i64, to: i64) -> Report {
        const LIMIT: usize = 100;
        let mut models = Vec::new();
        let mut tools = Vec::new();
        let mut extra = 0_u128;
        let mut unknown = false;
        let mut other = Usage::default();
        for model in &stats.models {
            let u = &model.usage;
            let kind = self.models.get(&model.model_id);
            // Normalize per provider, even when one chat used several models.
            // Inclusive input counts already contain cached tokens except
            // when an individual step only supplied a cache breakdown.
            extra += match kind {
                Some(ProviderKind::Anthropic) => {
                    u128::from(u.cache_read_tokens) + u128::from(u.cache_write_tokens)
                }
                Some(ProviderKind::OpenAiCompat) => u128::from(model.cache_only_tokens),
                None => {
                    unknown |= u.cache_read_tokens != 0 || u.cache_write_tokens != 0;
                    0
                }
            };
            if kind.is_some() && models.len() < LIMIT {
                models.push(model_line(&model.model_id, u));
            } else {
                other.steps = other.steps.saturating_add(u.steps);
                other.titles = other.titles.saturating_add(u.titles);
                other.compactions = other.compactions.saturating_add(u.compactions);
                other.asides = other.asides.saturating_add(u.asides);
                other.goal_checks = other.goal_checks.saturating_add(u.goal_checks);
                other.input_tokens = other.input_tokens.saturating_add(u.input_tokens);
                other.output_tokens = other.output_tokens.saturating_add(u.output_tokens);
                other.cache_read_tokens =
                    other.cache_read_tokens.saturating_add(u.cache_read_tokens);
                other.cache_write_tokens = other
                    .cache_write_tokens
                    .saturating_add(u.cache_write_tokens);
                other.cost_usd += u.cost_usd;
            }
        }
        if other.steps > 0
            || other.titles > 0
            || other.compactions > 0
            || other.asides > 0
            || other.goal_checks > 0
        {
            models.push(model_line("Other models", &other));
        }

        let mut other_calls = 0_u64;
        let mut other_counts = ToolCounts::default();
        for tool in &stats.tools {
            let counts = stats
                .tool_outcomes
                .by_tool
                .get(&tool.name)
                .copied()
                .unwrap_or_default();
            if self.tools.contains(&tool.name) && tools.len() < LIMIT {
                tools.push(tool_line(&tool.name, tool.calls, counts));
            } else {
                other_calls = other_calls.saturating_add(tool.calls);
                other_counts.include(counts);
            }
        }
        if other_calls > 0 {
            tools.push(tool_line("Other tools", other_calls, other_counts));
        }

        let totals = stats.usage;
        // Combining valid input, disjoint cache and output counters can
        // exceed a single counter's width. Keep the displayed total exact.
        let tokens = u128::from(totals.input_tokens) + extra + u128::from(totals.output_tokens);
        let streak = streak(&stats.activity);
        let sessions = format!("Sessions {} · Workers {}", stats.sessions, stats.subagents);
        let metrics = format!(
            "Active days {} · Reply days {} · Best streak {streak} {}",
            stats.active_days,
            stats.activity.len(),
            if streak == 1 { "day" } else { "days" }
        );
        let mut summary = vec![
            format!(
                "Primary prompts {} · User messages {} · Replies {} · Steps {} · Tool calls {}",
                stats.primary_prompts,
                stats.user_messages,
                stats.assistant_messages,
                totals.steps,
                stats.tool_calls
            ),
            format!(
                "Reported input {} · Output {} · Cache {} read · {} written",
                totals.input_tokens,
                totals.output_tokens,
                totals.cache_read_tokens,
                totals.cache_write_tokens
            ),
        ];
        if stats.assistant_messages == 0 && stats.models.is_empty() {
            summary.push("No model requests recorded.".into());
        } else {
            let incomplete = checks.missing_steps > 0 || checks.unconfirmed_costs > 0;
            let qualifier = if incomplete && totals.cost_usd > 0.0 {
                " · partial"
            } else {
                ""
            };
            summary.push(format!(
                "Recorded estimate {}{qualifier}",
                money(totals.cost_usd)
            ));
            for (label, count) in [
                ("Missing or ambiguous step reports", checks.missing_steps),
                ("Requests with unconfirmed prices", checks.unconfirmed_costs),
                ("Requests without token counts", checks.missing_tokens),
            ] {
                if count > 0 {
                    summary.push(format!("{label} · {count}"));
                }
            }
        }
        summary.push("Includes imports and excludes known fork copies.".into());
        if stats.tool_outcomes.totals.calls() > 0 {
            summary.push(format!(
                "Tool outcomes · {}",
                outcome_text(stats.tool_outcomes.totals)
            ));
        }
        if totals.titles > 0
            || totals.compactions > 0
            || totals.asides > 0
            || totals.goal_checks > 0
        {
            summary.insert(
                1,
                format!(
                    "Additional requests in total · Titles {} · Compactions {} · Side questions {} · Goal checks {}",
                    totals.titles, totals.compactions, totals.asides, totals.goal_checks
                ),
            );
        }
        if unknown {
            summary.push(
                "Cache accounting unavailable for unknown models. Total omits those cache buckets."
                    .into(),
            );
        }
        Report {
            has_history: stats.sessions > 0
                || stats.subagents > 0
                || totals.titles > 0
                || totals.compactions > 0
                || totals.asides > 0
                || totals.goal_checks > 0,
            first_day: if from == 0 {
                stats
                    .activity
                    .first()
                    .map_or(to.saturating_sub(1) / DAY, |d| d.0)
            } else {
                from / DAY
            },
            last_day: to.saturating_sub(1) / DAY,
            activity: levels(&stats.activity),
            tokens,
            partial_tokens: unknown || checks.missing_tokens > 0 || checks.missing_steps > 0,
            sessions,
            metrics,
            summary,
            models,
            tools,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_storage::stats::{ModelUsage, ToolUsage};

    #[test]
    fn estimates_distinguish_no_requests_unpriced_and_tiny_amounts() {
        let report = Labels {
            models: HashMap::new(),
            tools: HashSet::new(),
        }
        .summarize(
            Stats {
                sessions: 1,
                user_messages: 1,
                ..Stats::default()
            },
            UsageChecks::default(),
            0,
            DAY,
        );
        assert!(report.has_history);
        let text = report.summary.join(" ");
        assert!(text.contains("No model requests recorded."));
        assert!(!text.contains("unreported") && !text.contains("estimate"));
        assert_eq!(money(0.0), "unreported");
        assert_eq!(money(1e-12), "<$0.00001");
        assert_eq!(money(0.00001), "$0.00001");
        assert_eq!(money(0.375), "$0.37500");
        assert_eq!(money(1e15), "$1e15");
    }

    #[test]
    fn unanswered_days_and_worker_prompts_are_distinct_in_terminal_totals() {
        let report = Labels {
            models: HashMap::new(),
            tools: HashSet::new(),
        }
        .summarize(
            Stats {
                sessions: 1,
                subagents: 1,
                user_messages: 3,
                primary_prompts: 2,
                assistant_messages: 1,
                active_days: 2,
                activity: vec![(0, 1)],
                ..Stats::default()
            },
            UsageChecks {
                missing_steps: 1,
                ..Default::default()
            },
            0,
            2 * DAY,
        );
        assert!(report
            .metrics
            .contains("Active days 2 · Reply days 1 · Best streak 1 day"));
        assert!(report.summary[0].contains("Primary prompts 2 · User messages 3"));
        let text = report.summary.join(" ");
        assert!(text.contains("Recorded estimate unreported"));
        assert!(text.contains("Missing or ambiguous step reports · 1"));
        assert!(!text.contains("unconfirmed prices"));
    }

    #[test]
    fn goal_checks_only_still_show_up_in_history_without_disclosing_model_ids() {
        let usage = || Usage {
            goal_checks: 2,
            ..Usage::default()
        };
        let report = Labels {
            models: HashMap::new(),
            tools: HashSet::new(),
        }
        .summarize(
            Stats {
                usage: usage(),
                models: vec![ModelUsage {
                    model_id: "private-deployment".into(),
                    cache_only_tokens: 0,
                    usage: usage(),
                }],
                ..Stats::default()
            },
            UsageChecks {
                unconfirmed_costs: 2,
                missing_tokens: 2,
                ..Default::default()
            },
            0,
            DAY,
        );
        assert!(report.has_history);
        assert_eq!(report.tokens, 0);
        assert!(report.summary.join(" ").contains("Goal checks 2"));
        let models = report.models.join(" ");
        assert!(models.contains("Other models · 0 steps"));
        assert!(models.ends_with("· unreported"));
        let text = report.summary.join(" ");
        assert!(text.contains("Recorded estimate unreported"));
        assert!(text.contains("Requests with unconfirmed prices · 2"));
        assert!(text.contains("Requests without token counts · 2"));
        assert!(!text.contains("ambiguous") && !text.contains("$0.00000"));
        assert!(models.contains("Goal checks 2"));
        assert!(!models.contains("private-deployment"));
    }

    #[test]
    fn auxiliary_only_windows_still_show_costs_and_keep_uncatalogued_models_private() {
        let usage = || Usage {
            titles: 1,
            compactions: 2,
            asides: 3,
            input_tokens: 14,
            output_tokens: 2,
            cost_usd: 0.5,
            ..Usage::default()
        };
        let stats = Stats {
            usage: usage(),
            models: vec![ModelUsage {
                model_id: "private-deployment".into(),
                cache_only_tokens: 0,
                usage: usage(),
            }],
            ..Stats::default()
        };
        let report = Labels {
            models: HashMap::new(),
            tools: HashSet::new(),
        }
        .summarize(stats, UsageChecks::default(), 0, DAY);
        assert!(report.has_history);
        assert_eq!(report.tokens, 16);
        assert!(report
            .summary
            .join(" ")
            .contains("Titles 1 · Compactions 2"));
        let models = report.models.join(" ");
        assert!(models.contains("Other models · 0 steps · Titles 1 · Compactions 2"));
        assert!(models.contains("Side questions 3"));
        assert!(report.summary.join(" ").contains("Side questions 3"));
        assert!(!models.contains("private-deployment"));
    }

    #[test]
    fn dashboard_sums_large_disjoint_counters_without_saturating_the_token_total() {
        let labels = Labels {
            models: HashMap::from([("cached".into(), ProviderKind::Anthropic)]),
            tools: Default::default(),
        };
        let usage = || Usage {
            input_tokens: u64::MAX,
            output_tokens: 8,
            cache_read_tokens: u64::MAX,
            cache_write_tokens: 23,
            steps: 1,
            ..Default::default()
        };
        let stats = Stats {
            sessions: 1,
            models: vec![ModelUsage {
                model_id: "cached".into(),
                cache_only_tokens: 0,
                usage: usage(),
            }],
            usage: usage(),
            ..Default::default()
        };
        let report = labels.summarize(stats, UsageChecks::default(), 1, DAY);
        assert_eq!(report.tokens, 2 * u128::from(u64::MAX) + 31);
        assert!(!report.partial_tokens);
    }

    #[test]
    fn scope_uses_disjoint_cache_only_once_and_groups_unknown_labels() {
        let labels = Labels {
            models: HashMap::from([
                ("a".into(), ProviderKind::Anthropic),
                ("o".into(), ProviderKind::OpenAiCompat),
            ]),
            tools: HashSet::from(["read".into()]),
        };
        let stats = Stats {
            usage: Usage {
                input_tokens: 300,
                output_tokens: 30,
                ..Default::default()
            },
            models: ["a", "o", "private-model"]
                .into_iter()
                .map(|id| ModelUsage {
                    model_id: id.into(),
                    cache_only_tokens: 3,
                    usage: Usage {
                        input_tokens: 100,
                        output_tokens: 10,
                        cache_read_tokens: 20,
                        cache_write_tokens: 5,
                        steps: 2,
                        ..Default::default()
                    },
                })
                .collect(),
            tools: ["read", "private-token"]
                .into_iter()
                .map(|name| ToolUsage {
                    name: name.into(),
                    calls: 2,
                })
                .collect(),
            activity: vec![(0, 1), (1, 2), (2, 1), (7, 1), (8, 5)],
            ..Stats::default()
        };
        let report = labels.summarize(stats, UsageChecks::default(), 0, DAY * 10);
        assert_eq!(report.tokens, 330 + 25 + 3);
        assert!(report.partial_tokens);
        assert_eq!(
            report.activity,
            vec![(0, 2), (1, 3), (2, 2), (7, 2), (8, 4)]
        );
        assert!(levels(&[]).is_empty());
        assert!(report.metrics.contains("Best streak 3 days"));
        assert!(report.summary.join(" ").contains("unknown models"));
        assert!(report.models.join(" ").contains("Other models"));
        assert!(!report.models.join(" ").contains("private"));
        assert_eq!(report.tools, ["read · 2", "Other tools · 2"]);
        assert_eq!(money(f64::INFINITY), "unavailable");
        assert_eq!(money(-0.02), "unavailable");
    }
}
