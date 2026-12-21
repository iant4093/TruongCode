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
    output: u32,
    thought: u32,
    cached: u32,
}

impl Usage {
    fn observe(&mut self, usage: &Value, out: &mut Queue) {
        let mut changed = false;
        for (field, counter) in [
            ("total_input_tokens", &mut self.input),
            ("total_output_tokens", &mut self.output),
            ("total_thought_tokens", &mut self.thought),
            ("total_cached_tokens", &mut self.cached),
        ] {
            if let Some(next) = usage[field].as_u64().and_then(|v| u32::try_from(v).ok()) {
                if next > *counter {
                    *counter = next;
                    changed = true;
                }
            }
        }
        if changed {
            out.push_back(Ok(StreamChunk::Usage(TokenUsage {
                input_tokens: self.input,
                output_tokens: self.output.saturating_add(self.thought),
                cache_read_tokens: self.cached,
                cache_write_tokens: 0,
            })));
        }
    }
}

pub(in crate::openai_compat) struct Decoder {
    scope: Scope,
    remaining: usize,
    steps: Vec<Step>,
    id: Option<String>,
    created: bool,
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
        self.usage.observe(&event["usage"], out);
        self.usage.observe(&interaction["usage"], out);
        self.usage.observe(&event["error"]["usage"], out);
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
        self.identity(&interaction["id"])?;
        self.identity(&event["interaction_id"])?;
        match kind {
            "interaction.created" => {
                if self.created || !self.steps.is_empty() || !interaction.is_object() {
                    return Err(malformed());
                }
                self.created = true;
                check_progress(&interaction["status"])?;
            }
            "interaction.status_update" => check_progress(&event["status"])?,
            "step.start" | "step.delta" | "step.stop" => {
                let index = event["index"].as_u64().ok_or_else(malformed)?;
                if kind == "step.start" {
                    if self.steps.len() >= MAX_STEP_COUNT
                        || self.steps.iter().any(|step| step.index == index)
                    {
                        return Err(malformed());
                    }
                    let step = Step::start(index, &event["step"], out)?;
                    // Function arguments may interleave. Concurrent text blocks
                    // would make the stored chat disagree with the replay order.
                    if !step.is_call() && self.steps.iter().any(|s| !s.stopped && !s.is_call()) {
                        return Err(malformed());
                    }
                    self.steps.push(step);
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

    fn complete(&mut self, status: &str, out: &mut Queue) -> Result<(), ProviderError> {
        match status {
            "incomplete"=>{
                out.push_back(Ok(StreamChunk::Done{stop_reason:"length".into()}));
                return Ok(());
            }
            "completed"|"requires_action"=>{}
            "requires_continuation"=>return Err(ProviderError::Stream{
                message:"Google requested an additional interaction. No tools were run. Send a shorter request to continue.".into(),
            }),
            _=>return Err(malformed()),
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

fn check_progress(status: &Value) -> Result<(), ProviderError> {
    if status.is_null()
        || matches!(
            status.as_str(),
            Some("in_progress" | "queued" | "pending" | "completed" | "requires_action")
        )
    {
        Ok(())
    } else {
        Err(malformed())
    }
}
