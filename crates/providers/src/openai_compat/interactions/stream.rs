//! Gemini emits ordered steps. Text can stream immediately. Keep functions
//! private until every step has stopped and the interaction itself succeeds.

use super::replay::{Mark, Visible};
use super::{
    identifier, malformed, Call, ProviderError, Scope, StreamChunk, TokenUsage, Value, MAX_EVENT,
    MAX_STEP_COUNT,
};
use std::collections::VecDeque;
mod step;
use step::Step;

type Queue = VecDeque<Result<StreamChunk, ProviderError>>;

#[derive(Default)]
struct Usage {
    input: u32,
    tool_input: u32,
    output: u32,
    thought: u32,
    cached: u32,
}

impl Usage {
    fn snapshot(&self) -> TokenUsage {
        TokenUsage {
            // Tool-use prompts are a separate input count. Cache reads
            // already form part of the prompt, so never add them again.
            input_tokens: self.input.saturating_add(self.tool_input),
            output_tokens: self.output.saturating_add(self.thought),
            cache_read_tokens: self.cached,
            cache_write_tokens: 0,
        }
    }

    fn merge(&mut self, usage: &Value) {
        for (field, counter) in [
            ("total_input_tokens", &mut self.input),
            ("total_tool_use_tokens", &mut self.tool_input),
            ("total_output_tokens", &mut self.output),
            ("total_thought_tokens", &mut self.thought),
            ("total_cached_tokens", &mut self.cached),
        ] {
            if let Some(next) = usage[field].as_u64().and_then(|v| u32::try_from(v).ok()) {
                *counter = (*counter).max(next);
            }
        }
    }

    fn observe(&mut self, event: &Value, out: &mut Queue) {
        // StepDeltaMetadata.total_usage can be the last bill received
        // before cancellation or EOF. step_usage is local to one step and
        // must not be added to these cumulative snapshots.
        let previous = self.snapshot();
        if event["event_type"] == "step.delta" {
            self.merge(&event["metadata"]["total_usage"]);
        }
        self.merge(&event["usage"]);
        self.merge(&event["interaction"]["usage"]);
        self.merge(&event["error"]["usage"]);
        let current = self.snapshot();
        if current != previous {
            out.push_back(Ok(StreamChunk::Usage(current)));
        }
    }
}

/// A non-success checkpoint may precede the final usage envelope. Keep
/// only its disposition, never the event ID or opaque continuation token.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Incomplete,
    Continuation,
    Cancelled,
    Failed,
}

impl Boundary {
    fn from_status(status: &str) -> Option<Self> {
        match status {
            "incomplete" => Some(Self::Incomplete),
            "requires_continuation" => Some(Self::Continuation),
            "cancelled" => Some(Self::Cancelled),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

pub(in crate::openai_compat) struct Decoder {
    scope: Scope,
    remaining: usize,
    steps: Vec<Step>,
    id: Option<String>,
    created: bool,
    boundary: Option<Boundary>,
    usage: Usage,
}

impl Decoder {
    pub(in crate::openai_compat) fn new(scope: Scope) -> Self {
        Self {
            scope,
            remaining: MAX_EVENT * 4,
            steps: Vec::new(),
            id: None,
            created: false,
            boundary: None,
            usage: Usage::default(),
        }
    }

    fn identity(&mut self, value: &Value) -> Result<(), ProviderError> {
        if value.is_null() {
            return Ok(());
        }
        let id = value
            .as_str()
            .filter(|id| identifier(id))
            .ok_or_else(malformed)?;
        if self.id.as_deref().is_some_and(|prev| prev != id) {
            return Err(malformed());
        }
        self.id.get_or_insert_with(|| id.to_owned());
        Ok(())
    }

    pub(in crate::openai_compat) fn event(
        &mut self,
        name: &str,
        payload: &str,
        out: &mut Queue,
    ) -> Result<bool, ProviderError> {
        self.remaining = self
            .remaining
            .checked_sub(payload.len())
            .ok_or_else(malformed)?;
        let event: Value = serde_json::from_str(payload).map_err(|_| malformed())?;
        let interaction = &event["interaction"];
        // Keep valid usage on a failing request, but never charge a frame
        // that explicitly belongs to another interaction.
        self.identity(&interaction["id"])?;
        self.identity(&event["interaction_id"])?;
        self.usage.observe(&event, out);
        let kind = event["event_type"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(malformed)?;
        if (!matches!(name, "" | "message") && name != kind)
            || !event["error"].is_null()
            || !interaction["error"].is_null()
            || [&event["errors"], &interaction["errors"]]
                .iter()
                .any(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty))
        {
            return Err(malformed());
        }
        match kind {
            "interaction.created" => {
                if self.created || !self.steps.is_empty() || !interaction.is_object() {
                    return Err(malformed());
                }
                self.created = true;
                // Stateless creation can omit the initial status. A named
                // status update, however, must declare its transition.
                if let Some(status) = interaction.get("status") {
                    self.progress(status)?;
                }
            }
            "interaction.status_update" => self.progress(&event["status"])?,
            "step.start" | "step.delta" if self.boundary.is_some() => return Err(malformed()),
            "step.start" | "step.delta" | "step.stop" => {
                let index = event["index"].as_u64().ok_or_else(malformed)?;
                if kind == "step.start" {
                    if self.steps.len() >= MAX_STEP_COUNT
                        || self.steps.iter().any(|step| step.index == index)
                    {
                        return Err(malformed());
                    }
                    // A start event can contain several initial blocks. Do
                    // not publish any of them before the whole step checks out.
                    let mut initial = Queue::new();
                    let step = Step::start(index, &event["step"], &mut initial)?;
                    // Function arguments may interleave. Concurrent text blocks
                    // would make the stored chat disagree with the replay order.
                    if !step.is_call() && self.steps.iter().any(|s| !s.stopped && !s.is_call()) {
                        return Err(malformed());
                    }
                    self.steps.push(step);
                    out.append(&mut initial);
                } else {
                    let step = self
                        .steps
                        .iter_mut()
                        .rev()
                        .find(|s| s.index == index && !s.stopped)
                        .ok_or_else(malformed)?;
                    if kind == "step.stop" {
                        step.stopped = true;
                    } else {
                        step.delta(&event["delta"], out)?;
                    }
                }
            }
            "interaction.completed" => {
                self.complete(interaction["status"].as_str().ok_or_else(malformed)?, out)?;
                return Ok(true);
            }
            "error" | "interaction.failed" | "interaction.cancelled" => return Err(malformed()),
            // Ignore new metadata types. Unknown step modalities are rejected.
            _ => {}
        }
        Ok(false)
    }

    fn progress(&mut self, status: &Value) -> Result<(), ProviderError> {
        let status = status.as_str().ok_or_else(malformed)?;
        if let Some(next) = Boundary::from_status(status) {
            if self.boundary.is_some_and(|prior| prior != next) {
                return Err(malformed());
            }
            self.boundary = Some(next);
        } else if self.boundary.is_some()
            || !matches!(
                status,
                "in_progress" | "queued" | "pending" | "completed" | "requires_action"
            )
        {
            return Err(malformed());
        }
        Ok(())
    }

    fn complete(&mut self, status: &str, out: &mut Queue) -> Result<(), ProviderError> {
        if self
            .boundary
            .is_some_and(|prior| Some(prior) != Boundary::from_status(status))
        {
            return Err(malformed());
        }
        match status {
            "incomplete" => {
                out.push_back(Ok(StreamChunk::Done {
                    stop_reason: "length".into(),
                }));
                return Ok(());
            }
            "completed" | "requires_action" => {}
            "requires_continuation" => {
                return Err(ProviderError::Stream {
                    message: "Google requested an additional interaction. No tools were run. Send a shorter request to continue.".into(),
                });
            }
            _ => return Err(malformed()),
        }
        let mut visible = Visible::default();
        let marks = self
            .steps
            .drain(..)
            .map(|step| step.finish(&mut visible))
            .collect::<Result<Vec<_>, _>>()?;
        if visible.calls.is_empty()
            && (status == "requires_action" || visible.text.trim().is_empty())
        {
            return Err(malformed());
        }
        let replay = self.scope.capture(marks, &visible);
        let stop_reason = if visible.calls.is_empty() {
            "stop"
        } else {
            "tool_calls"
        };
        for call in visible.calls {
            out.push_back(Ok(StreamChunk::ToolCallStart {
                call_id: call.id.clone(),
                name: call.name,
            }));
            out.push_back(Ok(StreamChunk::ToolCallArgsDelta {
                call_id: call.id,
                delta: call.arguments.to_string(),
            }));
        }
        if let Some(replay) = replay {
            out.push_back(Ok(replay));
        }
        out.push_back(Ok(StreamChunk::Done {
            stop_reason: stop_reason.into(),
        }));
        Ok(())
    }
}
