//! On-demand usage for the exact workspace on display. The webview selects a
//! period, never a database, a directory to scan, or arbitrary date bounds.
use super::{
    AgentMode, AgentRunner, AppRuntime, EffortTarget, Inner, PermissionAction, Runtime,
    DEFAULT_AGENT_ID,
};
use opencode_core::{now_millis, ProviderKind};
use opencode_storage::repository::SqliteRepository;
use opencode_storage::stats::{
    Stats, StatsScan, ToolCounts, ToolOutcomes, ToolUsage, Usage, UsageChecks,
};
use opencode_tui::{
    cli::stats::{window, DAY},
    runtime::database_path,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use uuid::Uuid;

const CHANGED: &str = "The workspace or usage view changed. Open workspace usage again.";
const UNAVAILABLE: &str = "Could not load workspace usage. Refresh to try again.";
const ROW_LIMIT: usize = 12;
const HISTORY_DAYS: i64 = 366;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Target {
    pub chat: EffortTarget,
    pub mode: AgentMode,
    pub created_at: Option<i64>,
}

impl Target {
    // A second window can move a chat while this window still displays its
    // old owner. Check storage outside the host mutex on both sides of a scan.
    fn saved(&self, repository: &SqliteRepository, base_model: Option<&str>) -> bool {
        let Some(id) = self.chat.session_id else {
            return base_model.is_none() && self.created_at.is_none();
        };
        repository.get_session(id).is_ok_and(|saved| {
            saved.is_some_and(|row| {
                row.parent_id.is_none()
                    && row.workspace_path == self.chat.workspace
                    && Some(row.created_at) == self.created_at
                    && Some(row.model_id.as_str()) == base_model
                    && row.mode == self.mode
            })
        }) && repository
            .get_session_agent(id)
            .is_ok_and(|agent| agent.as_deref().unwrap_or(DEFAULT_AGENT_ID) == self.chat.agent)
    }

    fn matches(&self, state: &Inner, runtime: &Runtime) -> bool {
        !state.retired
            && !state.transitioning
            && !state.display_switching
            && !state.pending_new_session
            && state.user_shell.is_none()
            && !self.chat.workspace.is_empty()
            && self.chat.check(state, runtime).is_ok()
            && self.mode == state.mode
            && match (&state.session, self.created_at) {
                (None, None) => true,
                (Some(row), Some(at)) => {
                    row.created_at == at
                        && row.parent_id.is_none()
                        && row.workspace_path == runtime.workspace_key
                        && row.mode == self.mode
                }
                _ => false,
            }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Period {
    Today,
    SevenDays,
    ThirtyDays,
    NinetyDays,
    Year,
    All,
}

impl Period {
    fn bounds(self, now: i64) -> (i64, i64) {
        let days = match self {
            Self::Today => Some(1),
            Self::SevenDays => Some(7),
            Self::ThirtyDays => Some(30),
            Self::NinetyDays => Some(90),
            Self::Year | Self::All => None,
        };
        window(days, None, matches!(self, Self::All), now)
    }
}

/// A dialog owns one cancellable SQLite connection at a time. Weak display
/// identities detect switching away and back without retaining a runtime.
pub(super) struct View {
    id: Uuid,
    revision: u32,
    target: Target,
    runtime: Weak<Runtime>,
    runner: Option<Weak<AgentRunner>>,
    active: Option<Arc<StatsScan>>,
}

impl View {
    pub(super) fn owns(&self, state: &Inner) -> bool {
        state.runtime.as_ref().is_some_and(|runtime| {
            self.runtime.ptr_eq(&Arc::downgrade(runtime)) && self.target.matches(state, runtime)
        }) && match (&self.runner, &state.runner) {
            (None, None) => true,
            (Some(first), Some(next)) => first.ptr_eq(&Arc::downgrade(next)),
            _ => false,
        }
    }

    fn cancel(&mut self) {
        if let Some(scan) = self.active.take() {
            scan.cancel();
        }
    }
}

impl Drop for View {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl AppRuntime {
    fn stats_available(&self) -> Result<(), &'static str> {
        if !self
            .pending_permissions
            .lock()
            .map_err(|_| CHANGED)?
            .is_empty()
            || !self.questions.pending().is_empty()
            || !self.secrets.pending().is_empty()
        {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(crate) async fn open_workspace_stats(&self, target: Target) -> Result<Uuid, String> {
        let mut state = self.inner.lock().await;
        self.stats_available()?;
        let runtime = state
            .runtime
            .as_ref()
            .filter(|r| target.matches(&state, r))
            .ok_or(CHANGED)?;
        let id = Uuid::new_v4();
        state.stats = Some(Box::new(View {
            id,
            target,
            runtime: Arc::downgrade(runtime),
            runner: state.runner.as_ref().map(Arc::downgrade),
            active: None,
            revision: 0,
        }));
        Ok(id)
    }

    pub(crate) async fn close_workspace_stats(&self, id: Uuid) {
        let mut state = self.inner.lock().await;
        if state.stats.as_ref().is_some_and(|view| view.id == id) {
            state.stats = None;
        }
    }

    pub(crate) async fn read_workspace_stats(
        &self,
        id: Uuid,
        revision: u32,
        period: Period,
    ) -> Result<Report, String> {
        let scan = Arc::new(StatsScan::default());
        let (path, repository, owner, base_model, labels) =
            {
                let mut state = self.inner.lock().await;
                self.stats_available()?;
                if !state.stats.as_ref().is_some_and(|view| {
                    view.id == id && revision > view.revision && view.owns(&state)
                }) {
                    return Err(CHANGED.into());
                }
                let view = state.stats.as_mut().ok_or(CHANGED)?;
                view.cancel();
                view.revision = revision;
                view.active = Some(Arc::clone(&scan));
                let owner = view.target.clone();
                let runtime = state.runtime.as_ref().ok_or(CHANGED)?;
                (
                    database_path(&runtime.loaded.paths),
                    runtime.repository.clone(),
                    owner,
                    state.session.as_ref().map(|row| row.model_id.clone()),
                    Labels::new(runtime),
                )
            };
        let result = tokio::task::spawn_blocking(move || {
            let matches = || owner.saved(&repository, base_model.as_deref());
            if !matches() {
                return None;
            }
            let (from, to) = period.bounds(now_millis());
            let stats = scan
                .read_checked(&path, Some(&owner.chat.workspace), None, from, to)
                .ok()?;
            if !matches() {
                return None;
            }
            labels.summarize(stats, id, revision, period, from, to)
        })
        .await;
        let mut state = self.inner.lock().await;
        if !state
            .stats
            .as_ref()
            .is_some_and(|view| view.id == id && view.revision == revision && view.owns(&state))
        {
            return Err(CHANGED.into());
        }
        state.stats.as_mut().ok_or(CHANGED)?.active = None;
        self.stats_available()?;
        result.ok().flatten().ok_or_else(|| UNAVAILABLE.to_owned())
    }
}

#[derive(Serialize)]
pub(crate) struct Report {
    id: Uuid,
    revision: u32,
    period: Period,
    first_day: i64,
    last_day: i64,
    history_limited: bool,
    activity: Vec<(i64, u64)>,
    active_days: usize,
    longest_streak: usize,
    sessions: u64,
    subagents: u64,
    user_messages: u64,
    assistant_messages: u64,
    tool_calls: u64,
    tool_outcomes: ToolCounts,
    usage: Usage,
    coverage: Coverage,
    tokens: u64,
    unknown_cache: bool,
    models: Vec<Model>,
    tools: Vec<ReportTool>,
}

// Only disclose aggregate counts from the same snapshot. Provider-aware
// cache accounting is already handled separately by the report.
#[derive(Serialize)]
struct Coverage {
    missing_steps: u64,
    unconfirmed_costs: u64,
    missing_tokens: u64,
}

#[derive(Serialize)]
struct ReportTool {
    name: String,
    calls: u64,
    outcomes: ToolCounts,
}

// Never send the storage map over IPC. Private and overflow names must stay
// in the same anonymous bucket for calls and for each outcome.
fn tool_rows(
    known: &HashSet<String>,
    rows: Vec<ToolUsage>,
    mut outcomes: ToolOutcomes,
    calls: u64,
) -> Option<Vec<ReportTool>> {
    let mut tools = Vec::new();
    let mut other = ToolCounts::default();
    let mut totals = ToolCounts::default();
    let mut accounted = 0_u64;
    for row in rows {
        let counts = outcomes.by_tool.remove(&row.name)?;
        let n = counts
            .succeeded
            .checked_add(counts.failed)?
            .checked_add(counts.cancelled)?
            .checked_add(counts.unfinished)?;
        if n == 0 || n != row.calls {
            return None;
        }
        accounted = accounted.checked_add(n)?;
        totals.include(counts);
        if known.contains(&row.name) && tools.len() < ROW_LIMIT && safe_label(&row.name) {
            tools.push(ReportTool {
                name: row.name,
                calls: n,
                outcomes: counts,
            });
        } else {
            other.include(counts);
        }
    }
    if !outcomes.by_tool.is_empty() || totals != outcomes.totals || accounted != calls {
        return None;
    }
    if other.calls() > 0 {
        tools.push(ReportTool {
            name: "Other tools".into(),
            calls: other.calls(),
            outcomes: other,
        });
    }
    Some(tools)
}

#[derive(Serialize)]
struct Model {
    name: String,
    tokens: u64,
    usage: Usage,
}

impl Model {
    fn add(&mut self, tokens: u64, usage: &Usage) {
        self.tokens = self.tokens.saturating_add(tokens);
        let other = &mut self.usage;
        other.steps = other.steps.saturating_add(usage.steps);
        other.titles = other.titles.saturating_add(usage.titles);
        other.compactions = other.compactions.saturating_add(usage.compactions);
        other.asides = other.asides.saturating_add(usage.asides);
        other.goal_checks = other.goal_checks.saturating_add(usage.goal_checks);
        other.input_tokens = other.input_tokens.saturating_add(usage.input_tokens);
        other.output_tokens = other.output_tokens.saturating_add(usage.output_tokens);
        other.cache_read_tokens = other
            .cache_read_tokens
            .saturating_add(usage.cache_read_tokens);
        other.cache_write_tokens = other
            .cache_write_tokens
            .saturating_add(usage.cache_write_tokens);
        other.cost_usd += usage.cost_usd;
    }
}

struct Labels {
    models: HashMap<String, ProviderKind>,
    tools: HashSet<String>,
}

fn safe_label(value: &str) -> bool {
    value.len() <= 96
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !value.to_ascii_lowercase().contains("mcp_")
}

impl Labels {
    fn new(runtime: &Runtime) -> Self {
        let catalog = &runtime.loaded.catalog;
        Self {
            models: catalog
                .models
                .iter()
                .filter_map(|model| {
                    Some((model.id.clone(), catalog.provider(&model.provider)?.kind))
                })
                .collect(),
            tools: runtime
                .tools
                .iter()
                .filter(|tool| tool.permission_action() != Some(PermissionAction::Mcp))
                .map(|tool| tool.name().to_owned())
                .chain(["subtask".into(), "subagent".into()])
                .collect(),
        }
    }

    fn summarize(
        self,
        (stats, coverage): (Stats, UsageChecks),
        id: Uuid,
        revision: u32,
        period: Period,
        from: i64,
        to: i64,
    ) -> Option<Report> {
        let mut models = Vec::new();
        let mut other = Model {
            name: "Other models".into(),
            usage: Usage::default(),
            tokens: 0,
        };
        let mut tokens = 0_u64;
        let mut unknown_cache = false;
        for model in stats.models {
            let usage = model.usage;
            let provider = self.models.get(&model.model_id);
            // Match the terminal report. Inclusive input already counts
            // cache except on steps that supplied only the cache breakdown.
            let extra = match provider {
                Some(ProviderKind::Anthropic) => usage
                    .cache_read_tokens
                    .saturating_add(usage.cache_write_tokens),
                Some(ProviderKind::OpenAiCompat) => model.cache_only_tokens,
                None => {
                    unknown_cache |= usage.cache_read_tokens > 0 || usage.cache_write_tokens > 0;
                    0
                }
            };
            let count = usage
                .input_tokens
                .saturating_add(usage.output_tokens)
                .saturating_add(extra);
            tokens = tokens.saturating_add(count);
            if provider.is_some() && models.len() < ROW_LIMIT && safe_label(&model.model_id) {
                models.push(Model {
                    name: model.model_id,
                    usage,
                    tokens: count,
                });
            } else {
                other.add(count, &usage);
            }
        }
        if other.usage.steps != 0
            || other.usage.titles != 0
            || other.usage.compactions != 0
            || other.usage.asides != 0
            || other.usage.goal_checks != 0
        {
            models.push(other);
        }
        let tool_outcomes = stats.tool_outcomes.totals;
        let tools = tool_rows(
            &self.tools,
            stats.tools,
            stats.tool_outcomes,
            stats.tool_calls,
        )?;

        let mut longest_streak = 0;
        let mut streak = 0;
        let mut previous = None;
        for &(day, _) in &stats.activity {
            streak = if previous == day.checked_sub(1) {
                streak + 1
            } else {
                1
            };
            longest_streak = longest_streak.max(streak);
            previous = Some(day);
        }
        let active_days = stats.activity.len();
        let last_day = to.saturating_sub(1) / DAY;
        let start = if from == 0 {
            stats.activity.first().map_or(last_day, |(day, _)| *day)
        } else {
            from / DAY
        };
        let first_day = start.max(last_day - HISTORY_DAYS + 1);
        Some(Report {
            id,
            revision,
            period,
            first_day,
            last_day,
            history_limited: first_day > start,
            activity: stats
                .activity
                .into_iter()
                .filter(|(day, _)| *day >= first_day)
                .collect(),
            active_days,
            longest_streak,
            tokens,
            unknown_cache,
            models,
            tools,
            sessions: stats.sessions,
            subagents: stats.subagents,
            user_messages: stats.user_messages,
            assistant_messages: stats.assistant_messages,
            tool_calls: stats.tool_calls,
            tool_outcomes,
            usage: stats.usage,
            coverage: Coverage {
                missing_steps: coverage.missing_steps,
                unconfirmed_costs: coverage.unconfirmed_costs,
                missing_tokens: coverage.missing_tokens,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_storage::stats::ModelUsage;

    fn record_tool(stats: &mut Stats, name: &str, succeeded: u64, failed: u64, unfinished: u64) {
        let counts = ToolCounts {
            succeeded,
            failed,
            cancelled: 0,
            unfinished,
        };
        stats.tool_outcomes.by_tool.insert(name.to_owned(), counts);
        stats.tool_outcomes.totals.include(counts);
        stats.tools.push(ToolUsage {
            name: name.to_owned(),
            calls: counts.calls(),
        });
        stats.tool_calls += counts.calls();
    }

    #[test]
    fn workspace_stats_bounds_labels_streaks_and_cache_accounting() {
        let models: HashMap<_, _> = (0..30)
            .map(|n| (format!("model-{n}"), ProviderKind::OpenAiCompat))
            .collect();
        let tools: HashSet<_> = (0..30).map(|n| format!("tool-{n}")).collect();
        let mut source = Stats {
            activity: vec![(0, 1), (1, 2), (3, 1), (4, 1), (5, 1)],
            ..Stats::default()
        };
        for n in 0..30 {
            source.models.push(ModelUsage {
                model_id: format!("model-{n}"),
                cache_only_tokens: 5,
                usage: Usage {
                    steps: 1,
                    input_tokens: 10,
                    output_tokens: 3,
                    cache_read_tokens: 8,
                    ..Usage::default()
                },
            });
            record_tool(&mut source, &format!("tool-{n}"), 1, 1, 0);
        }
        let report = Labels { models, tools }
            .summarize(
                (source, UsageChecks::default()),
                Uuid::new_v4(),
                1,
                Period::All,
                0,
                6 * DAY,
            )
            .unwrap();
        assert_eq!(report.longest_streak, 3);
        assert_eq!(report.models.len(), ROW_LIMIT + 1);
        assert_eq!(report.tools.len(), ROW_LIMIT + 1);
        assert_eq!(report.tokens, 30 * 18);
        assert_eq!(
            report.models.last().unwrap().tokens,
            18 * (30 - ROW_LIMIT as u64)
        );
        assert_eq!(
            report.tools.last().unwrap().calls,
            2 * (30 - ROW_LIMIT as u64)
        );
        assert_eq!(report.tool_outcomes.succeeded, 30);
        let other = report.tools.last().unwrap();
        assert_eq!(other.name, "Other tools");
        assert_eq!(other.outcomes.succeeded, 30 - ROW_LIMIT as u64);
        assert_eq!(other.outcomes.failed, 30 - ROW_LIMIT as u64);
        for name in [
            "../config",
            "C:/directory",
            "mcp_private",
            "folder\\file",
            "hello\nworld",
        ] {
            assert!(!safe_label(name));
        }
    }

    #[test]
    fn workspace_stats_outcomes_hide_private_names_and_only_emit_reviewed_totals() {
        let mut source = Stats::default();
        record_tool(&mut source, "read", 5, 1, 3);
        record_tool(&mut source, "unregistered", 2, 4, 1);
        record_tool(&mut source, "MCP_private_name", 3, 1, 0);
        record_tool(&mut source, "[other]", 0, 0, 2);
        record_tool(&mut source, "folder/private", 1, 1, 0);
        let labels = Labels {
            models: HashMap::new(),
            tools: ["read", "MCP_private_name", "folder/private"]
                .map(String::from)
                .into(),
        };
        let report = labels
            .summarize(
                (source, UsageChecks::default()),
                Uuid::new_v4(),
                2,
                Period::All,
                0,
                DAY,
            )
            .unwrap();
        let wire = serde_json::to_value(report).unwrap();
        assert_eq!(wire["tool_calls"], 24);
        assert_eq!(
            wire["tool_outcomes"],
            serde_json::json!({
                "succeeded": 11, "failed": 7, "unfinished": 6,
            })
        );
        assert_eq!(
            wire["tools"],
            serde_json::json!([
                { "name":"read", "calls":9, "outcomes":{"succeeded":5,"failed":1,"unfinished":3} },
                { "name":"Other tools", "calls":15, "outcomes":{"succeeded":6,"failed":6,"unfinished":3} },
            ])
        );
        let text = wire.to_string();
        for hidden in [
            "unregistered",
            "MCP_private_name",
            "folder/private",
            "[other]",
            "by_tool",
        ] {
            assert!(!text.contains(hidden));
        }
    }

    #[test]
    fn workspace_stats_cancelled_private_tools_stay_in_other_and_are_checked_separately() {
        let build = |n| {
            let mut source = Stats::default();
            record_tool(&mut source, "mcp_secret", 1, 0, 0);
            source
                .tool_outcomes
                .by_tool
                .get_mut("mcp_secret")
                .unwrap()
                .cancelled = n;
            source.tool_outcomes.totals.cancelled = 2;
            source.tools[0].calls = 3;
            tool_rows(&HashSet::new(), source.tools, source.tool_outcomes, 3)
        };
        let rows = build(2).unwrap();
        let wire = serde_json::to_value(rows).unwrap();
        assert_eq!(
            wire,
            serde_json::json!([{
                "name":"Other tools", "calls":3,
                "outcomes":{"succeeded":1,"failed":0,"cancelled":2,"unfinished":0},
            }])
        );
        assert!(build(1).is_none());
        assert!(build(u64::MAX).is_none());
    }

    #[test]
    fn workspace_stats_outcomes_require_exact_unique_rows_totals_and_checked_arithmetic() {
        let rows = || {
            let mut stats = Stats::default();
            record_tool(&mut stats, "read", 1, 2, 3);
            record_tool(&mut stats, "edit", 1, 2, 3);
            stats
        };
        let reject = |stats: Stats| {
            assert!(tool_rows(
                &HashSet::new(),
                stats.tools,
                stats.tool_outcomes,
                stats.tool_calls
            )
            .is_none());
        };
        let mut wrong = rows();
        wrong.tool_calls -= 1;
        reject(wrong);
        let mut mismatch = rows();
        mismatch.tool_outcomes.totals.failed -= 1;
        mismatch.tool_outcomes.totals.succeeded += 1;
        reject(mismatch);
        let mut duplicate = rows();
        duplicate.tools[1].name = "read".to_owned();
        reject(duplicate);
        let mut missing = rows();
        missing.tool_outcomes.by_tool.remove("edit");
        reject(missing);
        let mut extra = rows();
        extra
            .tool_outcomes
            .by_tool
            .insert("private".to_owned(), ToolCounts::default());
        reject(extra);
        let mut swapped = rows();
        swapped.tools[0].calls += 1;
        swapped.tools[1].calls -= 1;
        reject(swapped);
        let mut overflow = rows();
        overflow
            .tool_outcomes
            .by_tool
            .get_mut("read")
            .unwrap()
            .failed = u64::MAX;
        reject(overflow);
        assert!(
            tool_rows(&HashSet::new(), Vec::new(), ToolOutcomes::default(), 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn workspace_stats_view_drop_interrupts_queued_scans_without_touching_other_readers() {
        let scan = Arc::new(StatsScan::default());
        let view = View {
            id: Uuid::new_v4(),
            revision: 1,
            active: Some(scan.clone()),
            runtime: Weak::new(),
            runner: None,
            target: Target {
                chat: EffortTarget {
                    workspace: "/test".into(),
                    session_id: None,
                    model: "test".into(),
                    agent: "build".into(),
                },
                created_at: None,
                mode: AgentMode::Build,
            },
        };
        drop(view);
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("missing.db");
        assert!(scan.read_workspace(&path, "/test", 0, DAY).is_err());
        assert!(StatsScan::default()
            .read_workspace(&path, "/test", 0, DAY)
            .is_ok());
        assert!(!path.exists());
    }
}
