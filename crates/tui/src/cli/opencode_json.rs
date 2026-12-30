//! Parent-only compatibility output. Native NDJSON remains a lossless view
//! of the bus. Here a provider step closes *after* the corresponding tool
//! receipts, even though its token totals arrive before dispatch.
use opencode_core::agent::{
    AgentError, MAX_TOOL_CALLS_PER_STEP, MAX_TOOL_IDENTITY_BYTES, MAX_TOOL_INPUT_BYTES,
};
use opencode_core::{now_millis, AgentEvent, ProviderError, TokenUsage, TurnStopReason};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{self, Write};
use uuid::Uuid;

const TEXT_LIMIT: usize = 256 * 1024;
// The runner bounds each call ID and name separately from the combined
// argument budget. Preserve both limits when pairing receipts.
const INPUT_LIMIT: usize = MAX_TOOL_INPUT_BYTES;

struct Block {
    kind: &'static str,
    text: String,
    start: i64,
}

struct Call {
    id: String,
    tool: String,
    input: Vec<u8>,
    start: i64,
}

pub(super) struct Stream {
    parent: Uuid,
    thinking: bool,
    inclusive_input: bool,
    message: Option<Uuid>,
    block: Option<Block>,
    calls: VecDeque<Call>,
    input_bytes: usize,
    tools: bool,
    totals: Option<(TokenUsage, f64)>,
    // A wait can end with no new call if someone else collected the
    // result. Remember that we already closed this step with real usage.
    closed_for_wait: bool,
}

fn part_id() -> String {
    format!("prt_{}", Uuid::new_v4().simple())
}

fn write_line(out: &mut impl Write, data: &Value) -> io::Result<()> {
    out.write_all(&serde_json::to_vec(data)?)?;
    out.write_all(b"\n")?;
    out.flush()
}

/// Never interpolate a private path, untrusted argument, catalog or
/// config diagnostic into the machine-readable startup failure.
pub(super) enum RunStage {
    Options,
    DenialOutputConflict,
    Output,
    Input,
    Attachments,
    File(usize),
    Workspace,
    Session,
    Model,
    Agent,
    Streaming,
}

impl RunStage {
    pub(super) fn report(&self, out: &mut impl Write, error: &super::CliError) -> io::Result<()> {
        use super::{CliError, ConfigError, RuntimeError};

        let message = match error {
            CliError::Config(ConfigError::MissingApiKey(_))
            | CliError::Runtime(RuntimeError::Config(ConfigError::MissingApiKey(_))) => {
                "No API key is available for the selected provider."
            }
            CliError::Storage(_) | CliError::Runtime(RuntimeError::Storage(_)) => {
                "The local session database is unavailable."
            }
            _ => match self {
                Self::Options => "Check the run options and session title.",
                Self::DenialOutputConflict => super::DENIAL_OUTPUT_CONFLICT,
                Self::Output => "Check the requested output file or JSON schema.",
                Self::Input => "Supply a nonempty prompt or attachment and valid UTF-8 input.",
                Self::Attachments => "Check the attachment paths, formats and size limits.",
                Self::File(position) => {
                    return write_startup_failure(
                        out,
                        &format!("Cannot attach --file #{position}. Choose a regular file. Directories are unsupported in --format opencode. Check the attachment paths, formats and size limits."),
                    );
                }
                Self::Workspace => "The selected workspace or worktree is unavailable.",
                Self::Session => "Could not open the requested session in this workspace.",
                Self::Model => "Check the selected model, provider and local configuration.",
                Self::Agent => "Check the requested primary agent and session settings.",
                Self::Streaming => return Ok(()),
            },
        };
        startup_failure(out, message)
    }
}

pub(super) fn startup_failure(out: &mut impl Write, message: &'static str) -> io::Result<()> {
    write_startup_failure(out, message)
}

fn write_startup_failure(out: &mut impl Write, message: &str) -> io::Result<()> {
    write_line(
        out,
        &json!({
            "type": "error",
            "timestamp": now_millis(),
            "sessionID": "",
            "error": {"type": "unknown", "message": message}
        }),
    )
}

impl Stream {
    pub(super) fn new(parent: Uuid, thinking: bool) -> Self {
        Self {
            parent,
            thinking,
            inclusive_input: false,
            message: None,
            block: None,
            calls: VecDeque::new(),
            input_bytes: 0,
            tools: false,
            totals: None,
            closed_for_wait: false,
        }
    }

    pub(super) fn with_adapter(mut self, adapter: &str) -> Self {
        self.inclusive_input = adapter == "openai_compat";
        self
    }

    fn emit(&self, out: &mut impl Write, kind: &str, now: i64, mut data: Value) -> io::Result<()> {
        data["type"] = json!(kind);
        data["timestamp"] = json!(now);
        data["sessionID"] = json!(self.parent);
        if let Some(part) = data.get_mut("part") {
            part["sessionID"] = json!(self.parent);
            part["messageID"] = json!(self.message);
        }
        write_line(out, &data)
    }

    fn flush(&mut self, out: &mut impl Write, now: i64) -> io::Result<()> {
        let Some(block) = self.block.take() else {
            return Ok(());
        };
        self.emit(
            out,
            block.kind,
            now,
            json!({"part":{
                "id":part_id(), "type":block.kind, "text":block.text,
                "time":{"start":block.start,"end":now.max(block.start)}
            }}),
        )
    }

    fn append(
        &mut self,
        out: &mut impl Write,
        now: i64,
        kind: &'static str,
        mut delta: &str,
    ) -> io::Result<()> {
        while !delta.is_empty() {
            if self.block.as_ref().is_some_and(|b| b.kind != kind) {
                self.flush(out, now)?;
            }
            let block = self.block.get_or_insert_with(|| Block {
                kind,
                text: String::new(),
                start: now,
            });
            let mut end = delta.len().min(TEXT_LIMIT - block.text.len());
            while !delta.is_char_boundary(end) {
                end -= 1;
            }
            block.text.push_str(&delta[..end]);
            delta = &delta[end..];
            if !delta.is_empty() || block.text.len() == TEXT_LIMIT {
                self.flush(out, now)?;
            }
        }
        Ok(())
    }

    fn close_step(&mut self, out: &mut impl Write, reason: &str, now: i64) -> io::Result<()> {
        self.flush(out, now)?;
        let Some((mut usage, cost)) = self.totals.take() else {
            // A cancelled or failed request may never have returned usage.
            return Ok(());
        };
        if !self.calls.is_empty() {
            return self.incomplete(out);
        }
        let reason = if self.tools { "tool-calls" } else { reason };
        self.tools = false;
        self.input_bytes = 0;
        // OpenCode sums the input, cache reads and cache writes. Split a
        // nonzero inclusive prompt on this compatibility copy alone. A
        // cache-only report has no input to split. An impossible breakdown
        // must not inflate the provider's authoritative prompt count.
        if self.inclusive_input && usage.input_tokens > 0 {
            match usage
                .input_tokens
                .checked_sub(usage.cache_read_tokens)
                .and_then(|n| n.checked_sub(usage.cache_write_tokens))
            {
                Some(uncached) => usage.input_tokens = uncached,
                None => {
                    usage.cache_read_tokens = 0;
                    usage.cache_write_tokens = 0;
                }
            }
        }
        // Native usage has no separate reasoning count. Do not add model
        // estimates to billed output or invent a workspace snapshot.
        self.emit(
            out,
            "step_finish",
            now,
            json!({"part":{
                "id":part_id(),"type":"step-finish","reason":reason,"cost":cost,
                "tokens":{"input":usage.input_tokens,"output":usage.output_tokens,"reasoning":0,
                    "cache":{"read":usage.cache_read_tokens,"write":usage.cache_write_tokens}}
            }}),
        )
    }

    pub(super) fn handle(&mut self, out: &mut impl Write, event: &AgentEvent) -> io::Result<()> {
        use AgentEvent::*;
        let (session, message) = match event {
            BackgroundWait {
                session_id,
                shell_ids,
                worker_ids,
            } if *session_id == self.parent => {
                let now = now_millis();
                if !self.closed_for_wait {
                    if self.totals.is_none() {
                        return self.incomplete(out);
                    }
                    self.close_step(out, "stop", now)?;
                    self.closed_for_wait = true;
                }
                let jobs = shell_ids
                    .iter()
                    .map(|id| json!({"kind":"shell","id":id}))
                    .chain(
                        worker_ids
                            .iter()
                            .map(|id| json!({"kind":"subagent","id":id})),
                    )
                    .collect::<Vec<_>>();
                return self.emit(out, "background_wait", now, json!({"jobs":jobs}));
            }
            TextDelta {
                session_id,
                message_id,
                ..
            }
            | ReasoningDelta {
                session_id,
                message_id,
                ..
            }
            | ToolInputProgress {
                session_id,
                message_id,
                ..
            }
            | ToolCallStarted {
                session_id,
                message_id,
                ..
            }
            | ToolCallCompleted {
                session_id,
                message_id,
                ..
            }
            | ProviderRetry {
                session_id,
                message_id,
                ..
            }
            | StepFinished {
                session_id,
                message_id,
                ..
            } => (*session_id, *message_id),
            Error {
                session_id: Some(id),
                message,
                fatal: false,
            } if *id == self.parent => {
                eprintln!("warning: {}", super::display::prose(message));
                return Ok(());
            }
            // The execution result supplies the single terminal error,
            // including failures after validation or final file publication.
            _ => return Ok(()),
        };
        if session != self.parent {
            return Ok(());
        }
        let now = now_millis();
        if self.message != Some(message) {
            self.close_step(out, "other", now)?;
            self.closed_for_wait = false;
            self.message = Some(message);
            self.emit(
                out,
                "step_start",
                now,
                json!({"part":{"type":"step-start","id":part_id()}}),
            )?;
        }
        match event {
            TextDelta { delta, .. } => self.append(out, now, "text", delta)?,
            ReasoningDelta { delta, .. } if self.thinking => {
                self.append(out, now, "reasoning", delta)?
            }
            ProviderRetry {
                attempt,
                delay_ms,
                status,
                ..
            } => {
                let message = status.map_or_else(
                    || "Retrying provider request".into(),
                    |status| format!("Retrying provider request (HTTP {status})"),
                );
                let next = now.saturating_add(i64::try_from(*delay_ms).unwrap_or(i64::MAX));
                self.emit(
                    out,
                    "retry",
                    now,
                    json!({"messageID":self.message,"attempt":attempt,
                    "nextRetryAt":next,"error":{"type":"provider","message":message}}),
                )?;
            }
            StepFinished {
                usage, cost_usd, ..
            } => {
                self.totals = Some((*usage, *cost_usd));
            }
            ToolCallStarted {
                call_id,
                name,
                arguments,
                ..
            } => {
                self.flush(out, now)?;
                if self.calls.len() >= MAX_TOOL_CALLS_PER_STEP
                    || call_id.len() > MAX_TOOL_IDENTITY_BYTES
                    || name.len() > MAX_TOOL_IDENTITY_BYTES
                {
                    return self.incomplete(out);
                }
                // Retain only recorded arguments, never raw input fragments.
                let input = serde_json::to_vec(arguments)?;
                self.input_bytes = self.input_bytes.saturating_add(input.len());
                if self.input_bytes > INPUT_LIMIT {
                    return self.incomplete(out);
                }
                self.tools = true;
                self.calls.push_back(Call {
                    id: call_id.clone(),
                    tool: name.clone(),
                    input,
                    start: now,
                });
            }
            ToolCallCompleted {
                call_id,
                name,
                output,
                is_error,
                cancelled,
                truncated,
                ..
            } => {
                let Some(index) = self
                    .calls
                    .iter()
                    .position(|c| c.id == *call_id && c.tool == *name)
                else {
                    return self.incomplete(out);
                };
                // The runner completes calls in order. A deque keeps that
                // common path constant-time even at the maximum batch size.
                let Some(call) = self.calls.remove(index) else {
                    return self.incomplete(out);
                };
                let input: Value = serde_json::from_slice(&call.input)?;
                let mut state = json!({"input":input,"metadata":{},"time":{"start":call.start,"end":now.max(call.start)}});
                if *truncated {
                    state["metadata"]["truncated"] = json!(true);
                }
                if *cancelled {
                    state["metadata"]["cancelled"] = json!(true);
                }
                if *is_error || *cancelled {
                    state["status"] = json!("error");
                    state["error"] = json!(output);
                } else {
                    state["status"] = json!("completed");
                    state["output"] = json!(output);
                    state["title"] = json!(name);
                }
                self.emit(out,"tool_use",now,json!({"part":{"partID":part_id(),"id":call_id,"type":"tool","tool":name,"state":state}}))?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn incomplete(&self, out: &mut impl Write) -> io::Result<()> {
        let message = "Incomplete OpenCode event stream. Use native --json for individual events.";
        self.fail(out, "unknown", message)?;
        Err(io::Error::new(io::ErrorKind::InvalidData, message))
    }

    pub(super) fn turn_failed(
        &mut self,
        out: &mut impl Write,
        error: &AgentError,
        structured: bool,
    ) -> io::Result<()> {
        let kind = if let AgentError::Provider(source) = error {
            // A broken stream may still have a visible parent block in
            // our buffer. Preserve it without inventing a step receipt
            // or publishing an unvalidated structured answer.
            if !structured
                && matches!(
                    source,
                    ProviderError::Stream { .. }
                        | ProviderError::Transport { .. }
                        | ProviderError::Decode { .. }
                )
            {
                self.flush(out, now_millis())?;
            }
            "provider"
        } else {
            "unknown"
        };
        self.fail(out, kind, &error.to_string())
    }

    pub(super) fn fail(&self, out: &mut impl Write, kind: &str, message: &str) -> io::Result<()> {
        self.emit(
            out,
            "error",
            now_millis(),
            json!({"error":{"type":kind,"message":message}}),
        )
    }

    pub(super) fn finish(
        &mut self,
        out: &mut impl Write,
        reason: TurnStopReason,
        denied: bool,
    ) -> io::Result<()> {
        match reason {
            TurnStopReason::Cancelled => self.fail(out, "interrupted", "Run cancelled"),
            TurnStopReason::Error => self.fail(out, "unknown", "Run failed"),
            TurnStopReason::Completed | TurnStopReason::MaxSteps => {
                if (!self.closed_for_wait && self.totals.is_none()) || !self.calls.is_empty() {
                    return self.incomplete(out);
                }
                self.close_step(
                    out,
                    if reason == TurnStopReason::Completed {
                        "stop"
                    } else {
                        "length"
                    },
                    now_millis(),
                )?;
                if denied {
                    self.fail(out, "permission", "Permission denied")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests;
