//! Session totals describe every observed provider step. A context reading
//! belongs to one assistant request and is valid only on its original route.
//! Keep this arithmetic in sync with automatic compaction, including providers
//! that report prompt caches as a subset of their input count.

use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::PathBuf,
    sync::Arc,
};

use opencode_core::{
    agent::{context_tokens, AgentRunner, CompactionBudget, ContextEstimate},
    Message, MessagePart, ModelCatalog, ProviderKind, Role, TokenUsage,
};
use uuid::Uuid;

use super::state::{format_tokens, AppState};

pub(super) mod history;
mod rate;
mod targets;
pub(crate) use targets::Targets;
#[cfg(test)]
mod turn_tests;
pub(super) mod turns;

// Ids must come from an actual model route. History imported from another
// machine can contain arbitrary strings in StepMeta, even terminal controls.
#[derive(Clone)]
struct Profile {
    label: Arc<str>,
    kind: ProviderKind,
    window: u32,
}

impl Profile {
    fn new(model: &str, kind: ProviderKind, window: u32) -> Self {
        Self {
            label: model
                .chars()
                .filter(|&ch| super::find::safe_character(ch))
                .take(80)
                .collect::<String>()
                .into(),
            kind,
            window,
        }
    }
}

struct Report {
    // Estimated input categories are live only. Never infer them from a
    // transcript or include them in the counters used for billing.
    estimate: Option<Box<ContextEstimate>>,
    profile: Option<Profile>,
    usage: TokenUsage,
    cost: Option<f64>,
}

fn adapter(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpenAiCompat => "openai_compat",
        ProviderKind::Anthropic => "anthropic",
    }
}

#[derive(PartialEq, Eq)]
struct Route {
    session: Uuid,
    workspace: PathBuf,
    model: String,
    provider: String,
    kind: ProviderKind,
    agent: Option<String>,
    limit: u32,
    budget: Option<CompactionBudget>,
    cache: bool,
}

impl Route {
    fn current(&self, state: &AppState) -> bool {
        state.session_id == Some(self.session)
            && state.worker_parent.is_none()
            && state.workspace_root == self.workspace
            && state.displayed_model() == self.model
            && state.active_agent == self.agent
    }
}

struct Step {
    id: Uuid,
    rate: Option<rate::Sample>,
    model: String,
    kind: ProviderKind,
    usage: TokenUsage,
    context: u64,
    prompt: u64,
    cost: Option<f64>,
}

#[derive(Default)]
enum Latest {
    #[default]
    Empty,
    Reading(Step),
    Missing,
    Changed,
    Compacted,
    Lagged,
}

#[derive(Default)]
pub(super) struct Usage {
    clock: Option<rate::Clock>,
    routes: HashMap<String, Profile>,
    // Zeroes alone cannot establish a free route. Keep only the public
    // identities validated against the current catalog and provider.
    pub(super) free_routes: HashMap<String, String>,
    pub(super) providers: usize,
    current: Option<Route>,
    reports: HashMap<Uuid, Report>,
    pending_estimate: Option<(Uuid, Uuid, Box<ContextEstimate>)>,
    summaries: HashSet<Uuid>,
    latest: Latest,
    // Only tokens counted outside the raw provider input are added here.
    extra_prompt: u64,
    ambiguous: bool,
    invalid_cost: bool,
    missing_receipt: bool,
    missing_tokens: bool,
    unpriced: usize,
    partial: bool,
}

impl fmt::Debug for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Usage")
            .field("count", &self.reports.len())
            .finish_non_exhaustive()
    }
}

impl Usage {
    // A missing step can hide both tokens and cost. A priced step without
    // counts still contributes a valid charge.
    fn incomplete_steps(&self) -> bool {
        self.partial || self.missing_receipt
    }

    fn incomplete_tokens(&self) -> bool {
        self.incomplete_steps() || self.missing_tokens
    }

    pub(super) fn catalog(&mut self, catalog: &ModelCatalog) {
        self.providers = catalog.providers.len();
        self.free_routes = catalog
            .models
            .iter()
            .filter(|model| {
                model.input_cost_per_mtok == 0.0
                    && model.output_cost_per_mtok == 0.0
                    && opencode_integrations::config::model_pricing_known(catalog, model)
            })
            .map(|model| (model.id.clone(), model.provider.clone()))
            .collect();
        self.routes = catalog
            .models
            .iter()
            .filter_map(|model| {
                let kind = catalog.provider(&model.provider)?.kind;
                Some((
                    model.id.clone(),
                    Profile::new(&model.id, kind, model.context_window),
                ))
            })
            .collect();
    }

    pub(super) fn reset(&mut self) {
        *self = Self {
            routes: std::mem::take(&mut self.routes),
            free_routes: std::mem::take(&mut self.free_routes),
            providers: self.providers,
            ..Self::default()
        };
    }

    pub(super) fn changed(&mut self) {
        self.clear_estimate();
        self.clear_rate();
        self.current = None;
        if matches!(self.latest, Latest::Reading(_)) {
            self.latest = Latest::Changed;
        }
    }

    pub(super) fn has_compaction(&self, cutoff: Uuid) -> bool {
        self.summaries.contains(&cutoff)
    }

    pub(super) fn compacted(&mut self, cutoff: Uuid) {
        self.clear_estimate();
        if self.summaries.insert(cutoff) {
            self.clear_rate();
            self.latest = Latest::Compacted;
        }
    }

    pub(super) fn missed(&mut self) {
        self.clear_estimate();
        self.partial = true;
        self.clear_rate();
        self.latest = Latest::Lagged;
    }

    pub(super) fn finish_stream(&mut self, id: Uuid) {
        if !self.has_report(id) {
            self.latest = Latest::Missing;
        }
    }

    pub(super) fn clear_estimate(&mut self) {
        self.pending_estimate = None;
    }

    pub(super) fn has_report(&self, id: Uuid) -> bool {
        self.reports.contains_key(&id)
    }

    // The runner publishes an estimate only after saving the assistant
    // message and immediately before the completed step's usage receipt.
    pub(super) fn awaiting_step_receipt(&self) -> bool {
        self.pending_estimate.is_some()
    }
}

fn money(value: f64, precision: usize) -> String {
    observed_cost(value, precision, false)
}

fn observed_cost(value: f64, precision: usize, partial: bool) -> String {
    if !value.is_finite() || value < 0.0 {
        return "cost unavailable".into();
    }
    if value == 0.0 {
        return "unpriced".into();
    }
    let unit = 1.0 / 10_f64.powi(precision as i32);
    if value < unit {
        // A threshold on the observed subtotal cannot bound missing steps.
        let label = if partial { " recorded" } else { "" };
        format!("<${unit:.precision$}{label}")
    } else {
        let marker = if partial { "≥" } else { "" };
        format!("{marker}${value:.precision$}")
    }
}

pub(super) fn percent(used: u64, limit: u64) -> String {
    if limit == 0 {
        return "unknown".into();
    }
    let used = u128::from(used);
    let limit = u128::from(limit);
    let scaled = used * 100;
    if used != 0 && scaled < limit {
        return "<1%".into();
    }
    let rounded = (scaled + limit / 2) / limit;
    if rounded == 100 && used != limit {
        return if used < limit { ">99%" } else { ">100%" }.into();
    }
    format!("{rounded}%")
}

/// Space in the measured request's model window, independent of the
/// auto-compaction trigger or the size of the next prompt.
pub(super) fn window_space(used: u64, limit: u64) -> String {
    if used > limit {
        format!("{} over", used - limit)
    } else {
        format!("{} left", limit - used)
    }
}

impl Step {
    fn cache_rate(&self, route: &Route) -> Option<String> {
        let read = u64::from(self.usage.cache_read_tokens);
        if read + u64::from(self.usage.cache_write_tokens) > self.prompt
            || self.prompt == 0
            || (!route.cache && read == 0 && self.usage.cache_write_tokens == 0)
        {
            return None;
        }
        Some(percent(read, self.prompt))
    }
}

pub(super) struct Meter {
    pub(super) context: String,
    pub(super) tokens: u64,
    pub(super) cache: Option<String>,
    pub(super) warning: bool,
}

impl AppState {
    pub(super) fn bind_usage(&mut self, runner: &AgentRunner) {
        let config = runner.config();
        if self.worker_parent.is_some()
            || self.session_id != Some(config.session_id)
            || self.workspace_root != config.workspace_root
            || self.displayed_model() != config.model.id
        {
            self.usage.changed();
            return;
        }
        let kind = match config.provider.name() {
            "anthropic" => ProviderKind::Anthropic,
            "openai_compat" => ProviderKind::OpenAiCompat,
            _ => {
                self.usage.changed();
                return;
            }
        };
        let route = Route {
            session: config.session_id,
            workspace: config.workspace_root.clone(),
            model: config.model.id.clone(),
            provider: config.model.provider.clone(),
            kind,
            agent: self.active_agent.clone(),
            limit: config.model.context_window,
            budget: runner.compaction_budget(),
            cache: config.model.supports_caching,
        };
        if self.usage.current.as_ref().is_some_and(|old| old != &route) {
            self.usage.changed();
        }
        if matches!(&self.usage.latest,Latest::Reading(step) if step.model!=route.model || step.kind!=route.kind)
        {
            self.usage.latest = Latest::Changed;
        }
        self.usage.current = Some(route);
    }

    // A report can be restored while a turn is active. Attach counters only
    // to the new live reading, never to a replay or a duplicate step.
    pub(super) fn stage_estimate(&mut self, owner: Uuid, id: Uuid, estimate: ContextEstimate) {
        if self.session_id == Some(owner)
            && !id.is_nil()
            && self.busy
            && !self.cancelling
            && self.worker_parent.is_none()
            && !self.usage.has_report(id)
            && estimate.total() != 0
        {
            self.usage.pending_estimate = Some((owner, id, Box::new(estimate)));
        }
    }

    // A known completion may arrive again while another request is live.
    // A new or unidentified completion still ends any provisional state.
    pub(super) fn duplicate_for_other_step(&self, id: Uuid, active: Uuid) -> bool {
        self.busy
            && !self.cancelling
            && self.session_id.is_some()
            && !id.is_nil()
            && !active.is_nil()
            && id != active
            && self.usage.has_report(id)
            && !self.usage.has_report(active)
    }

    pub(super) fn live_usage_step(&mut self, id: Uuid, model: &str, usage: TokenUsage, cost: f64) {
        if let Some((owner, active, _)) = self.usage.pending_estimate.as_ref() {
            if self.session_id == Some(*owner)
                && self.worker_parent.is_none()
                && self.duplicate_for_other_step(id, *active)
            {
                return;
            }
        }
        let pending = self.usage.pending_estimate.take();
        if self.usage.has_report(id) {
            return;
        }
        self.usage_step(id, model, usage, cost);
        if let Some((owner, message, estimate)) = pending {
            if self.session_id == Some(owner)
                && id == message
                && self.busy
                && !self.cancelling
                && self.worker_parent.is_none()
            {
                if let Some(report) = self.usage.reports.get_mut(&id) {
                    report.estimate = Some(estimate);
                }
            }
        }
    }

    pub(super) fn usage_step(&mut self, id: Uuid, model: &str, usage: TokenUsage, cost: f64) {
        // The same step may arrive on the event bus just after a saved chat
        // was opened. Step numbers restart each turn, so only IDs are safe.
        if self.usage.has_report(id) {
            return;
        }
        let valid_cost =
            (cost.is_finite() && cost >= 0.0 && (self.tokens.cost_usd + cost).is_finite())
                .then_some(cost);
        self.usage.invalid_cost |= valid_cost.is_none();
        self.usage.missing_tokens |= usage == TokenUsage::default();
        // Count once per accepted step so repainting a sidebar never
        // scans the session history. Zero alone cannot establish free use.
        if valid_cost == Some(0.0) {
            self.usage.unpriced = self.usage.unpriced.saturating_add(1);
        }
        self.tokens
            .add_usage(&usage, valid_cost.unwrap_or_default());
        let catalog = self.usage.routes.get(model);
        let profile = match self
            .usage
            .current
            .as_ref()
            .filter(|route| route.model == model && route.current(self))
        {
            Some(route)
                if !catalog.is_some_and(|profile| {
                    profile.kind == route.kind && profile.window == route.limit
                }) =>
            {
                Some(Profile::new(&route.model, route.kind, route.limit))
            }
            _ => catalog.cloned(),
        };
        let kind = profile.as_ref().map(|p| p.kind);
        self.usage.reports.insert(
            id,
            Report {
                estimate: None,
                profile,
                usage,
                cost: valid_cost,
            },
        );
        let Some(kind) = kind else {
            // A removed custom route has no reliable cache convention.
            // The cache-only case is unambiguous for both adapters.
            let cache = u64::from(usage.cache_read_tokens) + u64::from(usage.cache_write_tokens);
            if usage.input_tokens == 0 {
                self.usage.extra_prompt = self.usage.extra_prompt.saturating_add(cache);
            } else if cache > 0 {
                self.usage.ambiguous = true;
            }
            self.usage.latest = Latest::Changed;
            return;
        };
        let context = context_tokens(adapter(kind), usage);
        let prompt = context.saturating_sub(u64::from(usage.output_tokens));
        self.usage.extra_prompt = self
            .usage
            .extra_prompt
            .saturating_add(prompt.saturating_sub(u64::from(usage.input_tokens)));
        self.usage.latest = if prompt == 0 {
            Latest::Missing
        } else {
            Latest::Reading(Step {
                id,
                rate: None,
                model: model.to_owned(),
                kind,
                usage,
                context,
                prompt,
                cost: valid_cost,
            })
        };
    }

    /// Restore only the assistant's telemetry. A user, tool result or
    /// provider replay envelope cannot manufacture a usage report.
    pub(super) fn restore_usage(&mut self, message: &Message) {
        if self.session_id != Some(message.session_id) {
            return;
        }
        if matches!(message.role, Role::User | Role::Assistant) {
            if let Some(cutoff) = message.parts.iter().find_map(|part| match part {
                MessagePart::Compaction {
                    compacted_up_to_message_id,
                    ..
                } => Some(*compacted_up_to_message_id),
                _ => None,
            }) {
                self.usage.compacted(cutoff);
                return;
            }
        }
        if message.role != Role::Assistant || self.usage.has_report(message.id) {
            return;
        }
        for part in &message.parts {
            if let MessagePart::StepMeta {
                model_id,
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
                cost_usd,
            } = part
            {
                self.usage_step(
                    message.id,
                    model_id,
                    TokenUsage {
                        input_tokens: *input_tokens,
                        output_tokens: *output_tokens,
                        cache_read_tokens: *cache_read_tokens,
                        cache_write_tokens: *cache_write_tokens,
                    },
                    *cost_usd,
                );
                return;
            }
        }
        self.usage.missing_receipt = true;
        self.usage.latest = Latest::Missing;
    }

    pub(super) fn ready_adapter(&self) -> Option<&'static str> {
        self.route().map(|route| adapter(route.kind))
    }

    fn route(&self) -> Option<&Route> {
        self.usage
            .current
            .as_ref()
            .filter(|route| route.current(self))
    }

    fn reading(&self) -> Option<(&Route, &Step)> {
        let route = self.route()?;
        let Latest::Reading(step) = &self.usage.latest else {
            return None;
        };
        (step.model == route.model && step.kind == route.kind).then_some((route, step))
    }

    pub(super) fn meter(&self) -> Option<Meter> {
        let (route, step) = self.reading()?;
        let context = if route.limit > 0 {
            percent(step.context, u64::from(route.limit))
        } else {
            format_tokens(step.context)
        };
        let warning = route
            .budget
            .is_some_and(|budget| step.context >= u64::from(budget.trigger_tokens))
            || (route.limit > 0 && step.context >= u64::from(route.limit));
        Some(Meter {
            context,
            tokens: step.context,
            cache: step.cache_rate(route),
            warning,
        })
    }

    pub(super) fn total_tokens(&self) -> u64 {
        self.tokens.tokens().saturating_add(self.usage.extra_prompt)
    }

    pub(super) fn token_label(&self) -> String {
        let partial = self.usage.incomplete_tokens()
            || (self.usage.current.is_some() && self.usage.ambiguous);
        let tokens = self.total_tokens();
        if partial && tokens == 0 {
            return "tok —".into();
        }
        let marker = if partial { "≥" } else { "" };
        format!("tok {marker}{}", format_tokens(tokens))
    }

    pub(super) fn price_unavailable(&self) -> bool {
        self.usage.invalid_cost || (self.usage.incomplete_steps() && self.tokens.steps == 0)
    }

    pub(super) fn total_cost(&self, precision: usize) -> String {
        let incomplete = self.usage.incomplete_steps();
        if self.price_unavailable() {
            return "cost unavailable".into();
        }
        if self.tokens.steps == 0 && self.tokens.cost_usd == 0.0 {
            // No steps yet is distinct from a step without a reported price.
            return format!("${:.precision$}", 0.0);
        }
        observed_cost(self.tokens.cost_usd, precision, incomplete)
    }

    pub(super) fn status_cost(&self) -> String {
        if self.usage.unpriced > 0 && !self.usage.invalid_cost && self.tokens.cost_usd > 0.0 {
            // Only the observed subtotal has this magnitude. A tiny
            // subtotal says nothing about the missing receipt amounts.
            format!("partial {}", money(self.tokens.cost_usd, 4))
        } else {
            self.total_cost(4)
        }
    }

    pub(super) fn sidebar_usage_scope(&self) -> (&'static str, &'static str) {
        let incomplete = self.usage.incomplete_tokens() || self.usage.ambiguous;
        match (self.mini_replay.is_some(), incomplete) {
            (false, false) => ("Session usage", "Total"),
            (false, true) => ("Session usage · incomplete", "Recorded"),
            (true, false) => ("Session usage · displayed only", "Displayed"),
            (true, true) => ("Session usage · partial display", "Displayed"),
        }
    }

    pub(super) fn sidebar_cost(&self) -> Option<String> {
        if self.usage.invalid_cost {
            return Some("cost unavailable".into());
        }
        let cost = self.tokens.cost_usd;
        if cost == 0.0 {
            return None;
        }
        let mut label = money(cost, 4);
        if self.usage.incomplete_steps() || self.usage.unpriced != 0 {
            label.push_str(" partial");
        }
        // In particular never clip away the fractional digits or the
        // qualifier on an unusually large imported subtotal.
        if label.len() > 19 {
            label = "See /usage".into();
        }
        Some(label)
    }

    pub(super) fn usage_details(&self) -> String {
        let mut lines = Vec::new();
        if let Some((route, step)) = self.reading() {
            let cache = step
                .cache_rate(route)
                .map(|p| format!(" · {p} cached"))
                .unwrap_or_default();
            let model = if route.limit == 0 {
                "model limit unknown".to_owned()
            } else {
                let limit = u64::from(route.limit);
                format!(
                    "{} of {limit} model tokens · {}",
                    percent(step.context, limit),
                    window_space(step.context, limit)
                )
            };
            lines.push(format!("Last context · {} tokens · {model}", step.context));
            lines.push(format!(
                "Last step · {} prompt · {} out · {}",
                step.prompt,
                step.usage.output_tokens,
                step.cost
                    .map(|c| money(c, 5))
                    .unwrap_or_else(|| "cost unavailable".into())
            ));
            lines.push(format!(
                "Prompt cache · {} read · {} written{cache}",
                step.usage.cache_read_tokens, step.usage.cache_write_tokens
            ));
            if let Some(rate) = self.output_rate() {
                lines.push(format!("Output rate · {rate} · last streamed step"));
            }
        } else {
            let why = if self.worker_parent.is_some() {
                "worker transcript · view-only"
            } else if self.route().is_none() {
                "no active model"
            } else {
                match self.usage.latest {
                    Latest::Compacted => "waiting for usage after compaction",
                    Latest::Empty => "no measured step yet",
                    Latest::Missing => "provider did not report prompt usage",
                    Latest::Lagged => "usage events missed",
                    Latest::Changed | Latest::Reading(_) => "waiting for usage on this model",
                }
            };
            lines.push(format!("Last context · {why}"));
            if let Some(route) = self.route().filter(|route| route.limit > 0) {
                lines.push(format!("Model limit · {} tokens", route.limit));
            }
        }
        if let Some(route) = self.route() {
            lines.push(match route.budget {
                Some(budget) => format!(
                    "Auto-compact · {} token trigger · {} token budget",
                    budget.trigger_tokens, budget.window
                ),
                None if route.limit == 0 => "Auto-compact · model limit unknown".to_owned(),
                None => "Auto-compact off · /compact manually".to_owned(),
            });
        }
        let totals = &self.tokens;
        let incomplete = self.usage.incomplete_tokens();
        let label = match (self.mini_replay.is_some(), incomplete) {
            (true, true) => "Displayed usage · incomplete",
            (true, false) => "Displayed usage",
            (false, true) => "Recorded usage · incomplete",
            (false, false) => "Session usage",
        };
        let no_counts = incomplete && self.total_tokens() == 0;
        let counts = if no_counts {
            "tokens unavailable".to_owned()
        } else if self.usage.ambiguous {
            format!(
                "{} reported input · {} out",
                totals.input_tokens, totals.output_tokens
            )
        } else {
            format!(
                "{} prompt · {} out",
                totals.input_tokens.saturating_add(self.usage.extra_prompt),
                totals.output_tokens
            )
        };
        let steps = if totals.steps == 1 { "step" } else { "steps" };
        lines.push(format!(
            "{label} · {} {steps} · {counts} · {}",
            totals.steps,
            self.total_cost(5)
        ));
        if self.usage.missing_receipt {
            lines.push("Some replies have no usage report.".into());
        }
        if self.usage.missing_tokens {
            lines.push("Some steps have no token counts.".into());
        }
        self.describe_targets(&mut lines);
        let unpriced = self.usage.unpriced;
        if unpriced != 0 {
            let steps = if unpriced == 1 { "step" } else { "steps" };
            let partial = if totals.cost_usd > 0.0 && !self.usage.invalid_cost {
                " · partial cost"
            } else {
                ""
            };
            lines.push(format!(
                "{unpriced} {steps} without a reported price{partial}"
            ));
        }
        if !no_counts {
            lines.push(format!(
                "Recorded cache · {} read · {} written",
                totals.cache_read_tokens, totals.cache_write_tokens
            ));
        }
        if self.usage.ambiguous {
            lines.push("Older model cache accounting unavailable".into());
        }
        lines.join("\n")
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn picker_free_price_is_evidence_from_the_loaded_provider_not_the_model_name() {
        let mut catalog = opencode_integrations::config::load_model_catalog(None).unwrap();
        let mut state = AppState::new("project");
        let free = catalog.model("openrouter/free").unwrap().clone();
        state.usage.catalog(&catalog);
        state.usage.reset();
        assert_eq!(state.usage.free_routes.get(&free.id), Some(&free.provider));
        state = state.with_catalog(vec![free.clone()]);
        assert!(state.usage.free_routes.is_empty());
        state.usage.catalog(&catalog);
        catalog
            .providers
            .iter_mut()
            .find(|p| p.id == free.provider)
            .unwrap()
            .base_url = "https://example.invalid".into();
        state.usage.catalog(&catalog);
        assert!(!state.usage.free_routes.contains_key(&free.id));
    }

    pub(in crate::tui) fn bound() -> AppState {
        let mut state = AppState::new("project").with_model("metered");
        let session = Uuid::new_v4();
        state.session_id = Some(session);
        state.usage.current = Some(Route {
            session,
            workspace: state.workspace_root.clone(),
            model: "metered".into(),
            provider: "test".into(),
            kind: ProviderKind::Anthropic,
            agent: None,
            limit: 200000,
            budget: Some(CompactionBudget {
                window: 50000,
                trigger_tokens: 40000,
            }),
            cache: true,
        });
        state
    }

    #[test]
    fn usage_scope_keeps_incompatible_cache_buckets_and_unknown_routes_unavailable() {
        let mut state = bound();
        let route = state.usage.current.as_mut().unwrap();
        route.kind = ProviderKind::OpenAiCompat;
        route.cache = false;
        for (read, write, rate) in [
            (0, 0, None),
            (1001, 0, None),
            (1, 0, Some("<1%")),
            (0, 8, Some("0%")),
        ] {
            state.usage_step(
                Uuid::new_v4(),
                "metered",
                TokenUsage {
                    input_tokens: 1000,
                    output_tokens: 100,
                    cache_read_tokens: read,
                    cache_write_tokens: write,
                },
                0.1,
            );
            let meter = state.meter().unwrap();
            assert_eq!(meter.tokens, 1100);
            assert_eq!(meter.cache.as_deref(), rate);
        }
        state.usage_step(
            Uuid::new_v4(),
            "retired",
            TokenUsage {
                input_tokens: 1000,
                cache_read_tokens: 800,
                ..Default::default()
            },
            0.0,
        );
        assert!(state.meter().is_none());
        assert_eq!(
            state.sidebar_usage_scope(),
            ("Session usage · incomplete", "Recorded")
        );
        assert_eq!(state.sidebar_cost().as_deref(), Some("$0.4000 partial"));
        assert_eq!(state.total_tokens(), 5400);
        assert_eq!(state.token_label(), "tok ≥5.4k");
    }

    #[test]
    fn budget_warning_uses_the_effective_trigger_while_context_uses_the_real_window() {
        let mut state = bound();
        for (tokens, warning) in [(39999, false), (40000, true)] {
            state.usage_step(
                Uuid::new_v4(),
                "metered",
                TokenUsage {
                    input_tokens: tokens,
                    ..Default::default()
                },
                0.01,
            );
            let meter = state.meter().unwrap();
            assert_eq!(meter.context, "20%");
            assert_eq!(meter.warning, warning);
            assert_eq!(meter.cache.as_deref(), Some("0%"));
        }
        let details = state.usage_details();
        assert!(details.contains("40000 token trigger · 50000 token budget"));
        assert!(details.contains("40000 tokens · 20% of 200000 model tokens · 160000 left"));
        assert_eq!(state.total_tokens(), 79999);
        state.workspace_root = "another".into();
        assert!(state.meter().is_none());
        assert!(!state.usage_details().contains("40000 token trigger"));
    }

    #[test]
    fn absent_telemetry_and_unknown_models_never_reuse_a_measurement_or_echo_imported_ids() {
        let mut state = bound();
        state.usage_step(
            Uuid::new_v4(),
            "metered",
            TokenUsage {
                input_tokens: 100,
                ..Default::default()
            },
            0.01,
        );
        let id = state.session_id.unwrap();
        state.restore_usage(&Message::text(id, Role::Assistant, "hidden reply", 0));
        assert!(state.meter().is_none());
        assert!(!state.usage_details().contains("hidden reply"));
        state.usage_step(
            Uuid::new_v4(),
            "https://invalid.test/token",
            TokenUsage {
                input_tokens: 50,
                cache_read_tokens: 25,
                ..Default::default()
            },
            -1.0,
        );
        let details = state.usage_details();
        assert!(!details.contains("invalid.test"));
        assert!(details.contains("150 reported input") && details.contains("cost unavailable"));
        assert_eq!(state.total_tokens(), 150);
    }

    #[test]
    fn missing_limits_and_extreme_cache_buckets_never_produce_false_precision_or_overflow() {
        let mut state = bound();
        let route = state.usage.current.as_mut().unwrap();
        route.limit = 0;
        route.budget = None;
        state.usage_step(
            Uuid::new_v4(),
            "metered",
            TokenUsage {
                input_tokens: u32::MAX,
                output_tokens: u32::MAX,
                cache_read_tokens: u32::MAX,
                cache_write_tokens: u32::MAX,
            },
            0.0,
        );
        assert_eq!(state.total_tokens(), u64::from(u32::MAX) * 4);
        assert!(!state.meter().unwrap().context.contains('%'));
        assert!(state.usage_details().contains("model limit unknown"));
        assert!(!state.usage_details().contains(" left"));
        assert_eq!(percent(1, 10000), "<1%");
        assert_eq!(percent(9999, 10000), ">99%");
        assert_eq!(percent(10001, 10000), ">100%");
        assert_eq!(percent(u64::MAX - 1, u64::MAX), ">99%");
        assert_eq!(percent(u64::MAX, u64::MAX), "100%");
        assert_eq!(percent(120, 100), "120%");
    }
}
