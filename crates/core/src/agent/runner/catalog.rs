//! Offer additional definitions on demand when even the shortened
//! descriptions would crowd out a reply. This selector has no access to
//! tool implementations. Invocation always requires another real model
//! step, with its own mode filtering, registry and permission checks.

use super::{AgentRunnerConfig, ParsedCall};
use crate::agent::{budget, dispatch::CallOutcome, request::prompt_cache_breakpoints};
use crate::{
    AgentMode, CompletionRequest, ModelSpec, PermissionAction, Role, Tool, ToolContext,
    ToolDefinition, ToolError, ToolOutput,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod tests;

pub(in crate::agent) const NAME: &str = "select_tools";
const ENVELOPE: u64 = 20;
const MAX_PICK: usize = 5;
const PAGE: usize = 12;
const COMMON: &[&str] = &[
    "read",
    "grep",
    "edit",
    "apply_patch",
    "bash",
    "write",
    "glob",
    "list",
    "skill",
    "bash_wait",
    "bash_output",
    "question",
    "request_secret",
    "subagent",
    "todowrite",
];

#[derive(Default)]
pub(super) struct Selection {
    previous: Option<AgentMode>,
    names: Vec<String>,
}

pub(super) struct Catalog {
    costs: BTreeMap<String, u64>,
    allowance: u64,
    hint: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    #[serde(default)]
    names: Vec<String>,
    #[serde(default)]
    query: String,
    #[serde(default)]
    offset: usize,
}

fn cost(tool: &ToolDefinition) -> u64 {
    // Reserve some room for the compatible API envelope per definition.
    budget::tool_tokens(tool).saturating_add(ENVELOPE)
}

fn printable(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

impl Selection {
    fn set_mode(&mut self, mode: AgentMode) {
        if self.previous.replace(mode) != Some(mode) {
            self.names.clear();
        }
    }

    pub(super) fn prepare(
        &mut self,
        config: &AgentRunnerConfig,
        mode: AgentMode,
        active: &mut Vec<Arc<dyn Tool>>,
        request: &mut CompletionRequest,
    ) -> Option<Arc<Catalog>> {
        self.set_mode(mode);
        if config.provider.name() != "openai_compat"
            || !matches!(config.model.context_window, 1..=32_768)
            || config.tools.iter().any(|t| t.name() == NAME)
        {
            return None;
        }
        let catalog = self.project(&config.model, request)?;
        // Only the definitions actually sent in this request may execute.
        // Do not interpret a tool name from search results as an invocation.
        active.retain(|tool| request.tools.iter().any(|d| d.name == tool.name()));
        active.push(catalog.clone());
        Some(catalog)
    }

    fn project(
        &mut self,
        model: &ModelSpec,
        request: &mut CompletionRequest,
    ) -> Option<Arc<Catalog>> {
        if request.tools.len() < 2
            || request
                .tools
                .iter()
                .any(|t| t.name == NAME || !printable(&t.name))
            || request.messages.iter().flat_map(|m| &m.parts).any(|p| {
                matches!(
                    p,
                    crate::MessagePart::ProviderReplay(_)
                        | crate::MessagePart::Reasoning {
                            signature: Some(_),
                            ..
                        }
                )
            })
        {
            return None;
        }
        let window = u64::from(model.context_window);
        let header = budget::ContextEstimate::header(request);
        let prompt = request
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map_or(0, |m| budget::messages(std::slice::from_ref(m)));
        let occupied = header
            .instructions
            .saturating_add(prompt)
            .saturating_add(48);
        let envelopes = (request.tools.len() as u64).saturating_mul(ENVELOPE);
        // Preserve a complete inventory whenever it fits. Use the current
        // task, not transient tool-result lengths, to avoid churn on replay.
        let fits = |definitions| {
            occupied
                .saturating_add(definitions)
                .saturating_add(envelopes)
                <= window.saturating_sub((window / 8).min(1024))
        };
        if fits(header.tool_definitions) {
            self.names.clear();
            return None;
        }
        // The desktop inventory (including browser controls) can exhaust
        // a 14K context before the first answer. Larger contexts normally
        // get full documentation. Try the same vetted stock summaries
        // first, keeping every tool when this alone makes the request fit.
        if window > 12_288 {
            for tool in &mut request.tools {
                crate::agent::request::shorten_stock_help(tool);
            }
            if fits(budget::ContextEstimate::header(request).tool_definitions) {
                self.names.clear();
                return None;
            }
        }
        let mut catalog = Catalog {
            costs: request
                .tools
                .iter()
                .map(|tool| (tool.name.clone(), cost(tool)))
                .collect(),
            allowance: 0,
            hint: String::new(),
        };
        if catalog.costs.len() != request.tools.len() {
            return None;
        }
        let names = catalog
            .costs
            .keys()
            .filter(|name| !COMMON.contains(&name.as_str()))
            .map(String::as_str);
        for name in names {
            if catalog.hint.len() + name.len() + 2 > 260 {
                catalog.hint.push_str(" …");
                break;
            }
            if !catalog.hint.is_empty() {
                catalog.hint.push_str(", ");
            }
            catalog.hint.push_str(name);
        }
        let selector = catalog.definition();
        // Leave space for wrapper tokens, a tool receipt and the next reply.
        let allowance = window
            .saturating_sub(occupied)
            .saturating_sub((window / 3).min(2048))
            .saturating_sub(cost(&selector));
        catalog.allowance = allowance;
        let mut remaining = allowance;
        let mut picked = std::collections::BTreeSet::new();
        let order = self
            .names
            .iter()
            .map(String::as_str)
            .chain(COMMON.iter().copied())
            .chain(request.tools.iter().map(|tool| tool.name.as_str()));
        for name in order {
            let Some(&tokens) = catalog.costs.get(name) else {
                continue;
            };
            if tokens <= remaining && !picked.contains(name) {
                picked.insert(name.to_owned());
                remaining -= tokens;
            }
        }
        request.tools.retain(|d| picked.contains(&d.name));
        request.tools.push(selector);
        request.prompt_cache_breakpoints =
            prompt_cache_breakpoints(model, request.tools.len(), &request.messages);
        Some(Arc::new(catalog))
    }

    // Outcomes are already aligned to the provider call order. Concurrent
    // completions must not race to select the next step's tool inventory.
    pub(super) fn observe(
        &mut self,
        catalog: &Catalog,
        calls: &[ParsedCall],
        outcomes: &[CallOutcome],
    ) {
        for (call, outcome) in calls.iter().zip(outcomes) {
            if call.name != NAME
                || outcome.name != NAME
                || call.call_id != outcome.call_id
                || outcome.is_error
                || outcome.cancelled
            {
                continue;
            }
            if let Ok(search) = catalog.validate(call.argument_value()) {
                if !search.names.is_empty() {
                    self.names = search.names;
                }
            }
        }
    }
}

impl Catalog {
    fn validate(&self, args: Value) -> Result<Search, ToolError> {
        let search: Search = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        let invalid = |s: &str| ToolError::InvalidArguments(format!("Invalid arguments: {s}"));
        if search.names.is_empty() {
            if search.offset > self.costs.len()
                || (!search.query.is_empty() && !printable(&search.query))
            {
                return Err(invalid(
                    "Use a short part of a tool name and a listed offset.",
                ));
            }
            return Ok(search);
        }
        if !search.query.is_empty() || search.offset != 0 || search.names.len() > MAX_PICK {
            return Err(invalid(
                "Select up to five exact names without query or offset.",
            ));
        }
        let mut left = self.allowance;
        for (index, name) in search.names.iter().enumerate() {
            let Some(&cost) = self.costs.get(name) else {
                return Err(invalid("Unknown tool in this mode. List tools again."));
            };
            if search.names[..index].contains(name) {
                return Err(invalid("Use distinct names."));
            }
            let Some(room) = left.checked_sub(cost) else {
                return Err(invalid("Requested tools exceed the context budget. Select fewer or use a larger model window."));
            };
            left = room;
        }
        Ok(search)
    }

    fn reply(&self, args: Value) -> Result<ToolOutput, ToolError> {
        let search = self.validate(args)?;
        if !search.names.is_empty() {
            return Ok(ToolOutput::text(format!("Requested for the next step: {}. Nothing executed. Use only the definitions you receive.",search.names.join(", "))));
        }
        let query = search.query.to_ascii_lowercase();
        let mut text = String::from("Available tool names:");
        let mut count = 0;
        for name in self
            .costs
            .keys()
            .filter(|key| key.to_ascii_lowercase().contains(&query))
            .skip(search.offset)
        {
            if count == PAGE || text.len() + name.len() > 640 {
                text.push_str(&format!("\nMore at offset {}.", search.offset + count));
                break;
            }
            text.push(' ');
            text.push_str(name);
            count += 1;
        }
        if count == 0 {
            text.push_str(" none on this page.");
        }
        Ok(ToolOutput::text(text))
    }
}

#[async_trait::async_trait]
impl Tool for Catalog {
    fn name(&self) -> &str {
        NAME
    }
    fn definition(&self) -> ToolDefinition {
        let mut description="Small context. List available tools with {} or query by name. Pass names to prioritize up to five tools for the next step. This never executes them. Only call tools listed in this step.".to_owned();
        if !self.hint.is_empty() {
            description.push_str(" Other capabilities: ");
            description.push_str(&self.hint);
        }
        ToolDefinition::new(
            NAME,
            description,
            json!({
                "type":"object","additionalProperties":false,
                "properties":{
                    "names":{"type":"array","maxItems":MAX_PICK,"items":{"type":"string"}},
                    "query":{"type":"string","maxLength":128},
                    "offset":{"type":"integer","minimum":0},
                }
            }),
        )
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        None
    }
    fn is_read_only(&self) -> bool {
        true
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        self.reply(args)
    }
}
