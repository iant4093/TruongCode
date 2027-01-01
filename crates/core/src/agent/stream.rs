//! Provider stream consumption and assistant-part accumulation.
//!
//! [`consume_provider_stream`] turns a sequence of [`StreamChunk`]s into the
//! canonical assistant message parts while publishing live text/reasoning
//! deltas on the [`EventBus`]. It never parses tool-call arguments
//! mid-fragment, and it races every stream poll against the turn's
//! cancellation token so cancellation stops consumption promptly.

use std::{collections::HashSet, time::Duration};
use tokio::time::Instant;

use futures::StreamExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::event::{AgentEvent, EventBus};
use crate::message::{MessagePart, TokenUsage};
use crate::provider::{ProviderError, ProviderStream, StreamChunk};

use super::call::{ParsedCall, PendingCall};

/// Maximum combined UTF-8 argument bytes for outstanding calls in one step.
pub const MAX_TOOL_INPUT_BYTES: usize = 16 * 1024 * 1024;
/// Maximum distinct tool calls in a step, including withdrawn proposals.
pub const MAX_TOOL_CALLS_PER_STEP: usize = 1024;
/// Maximum UTF-8 bytes in an individual provider call id or tool name.
pub const MAX_TOOL_IDENTITY_BYTES: usize = 4096;

/// How a provider stream stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StreamStop {
    /// Provider finished streaming. Its reason determines whether calls are safe.
    Done(super::continuation::Finish),
    /// The turn's cancellation token fired while consuming the stream.
    Cancelled,
    /// The provider yielded an error or the stream ended without `Done`.
    Failed(ProviderError),
}

/// Accumulates one assistant step from streamed chunks.
///
/// Text and reasoning fragments are merged into the current part of the same
/// kind; reasoning signatures are appended verbatim to the current reasoning
/// part; tool-call argument fragments are accumulated per call id. Usage chunks
/// are cumulative snapshots, so the latest one wins.
#[derive(Debug, Default)]
pub(crate) struct StepAccumulator {
    /// Content parts in stream order (text / reasoning; tool calls are inserted
    /// by [`StepAccumulator::finish_with_tasks`] once the full arguments are known).
    pub(crate) parts: Vec<MessagePart>,
    // The first header fixes each tool's position, even when argument deltas
    // arrive interleaved with other calls or the next signed thinking block.
    pending: Vec<(usize, PendingCall)>,
    argument_bytes: usize,
    // Withdrawals are final for the step. A repeated header must never
    // resurrect arguments the model has already abandoned.
    discarded: HashSet<String>,
    separate_reasoning: bool,
    pub(crate) service_tier: Option<crate::ServiceTier>,
    pub(crate) usage: TokenUsage,
    pub(crate) saw_usage: bool,
    pub(crate) provider_charge: Option<f64>,
}

impl StepAccumulator {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(super) fn has_tool_calls(&self) -> bool {
        !self.pending.is_empty()
    }

    /// An explicit recovery is limited to a bare transport EOF after text.
    /// A token or price receipt belongs to that exact attempt. Never discard
    /// it, a signature, a provider replay block, or even a withdrawn call.
    pub(super) fn interrupted_text(&self, error: &ProviderError) -> bool {
        !self.saw_usage
            && self.provider_charge.is_none()
            && !self.separate_reasoning
            && self.pending.is_empty()
            && self.discarded.is_empty()
            && matches!(self.parts.as_slice(), [MessagePart::Text {text}] if !text.trim().is_empty())
            && matches!(error,ProviderError::Stream {message} if matches!(message.as_str(),
                "provider stream ended before a Done chunk"
                | "anthropic SSE stream ended before message_stop"
                | "stream ended before completion (no finish_reason or [DONE])"
                | "Responses stream ended without a terminal response"
                | "Google Interactions stream ended before completion."
            ))
    }

    /// Apply one non-terminal stream chunk and publish live delta events.
    ///
    /// `Done` is handled by [`consume_provider_stream`]; if it reaches this
    /// method anyway it is ignored defensively.
    pub(crate) fn apply(
        &mut self,
        chunk: StreamChunk,
        session_id: Uuid,
        message_id: Uuid,
        events: &EventBus,
    ) -> Result<(), ProviderError> {
        // A signature may arrive in fragments, with no thinking text at all.
        // Defer splitting until content arrives so empty blocks and cancelled
        // streams never add a phantom part to the persisted history.
        let after_tool = self
            .pending
            .last()
            .is_some_and(|(at, _)| *at == self.parts.len());
        if matches!(
            &chunk,
            StreamChunk::ReasoningDelta(_) | StreamChunk::ReasoningSignature(_)
        ) && (std::mem::take(&mut self.separate_reasoning) || after_tool)
            && matches!(self.parts.last(), Some(MessagePart::Reasoning { .. }))
        {
            self.parts.push(MessagePart::reasoning("", None));
        }
        match chunk {
            StreamChunk::ReasoningBoundary => self.separate_reasoning = true,
            StreamChunk::ServiceTier(tier) => self.service_tier = Some(tier),
            StreamChunk::TextDelta(delta) => {
                if after_tool {
                    self.parts.push(MessagePart::text(&delta));
                } else {
                    append_text(&mut self.parts, &delta);
                }
                events.publish(AgentEvent::TextDelta {
                    session_id,
                    message_id,
                    delta,
                });
            }
            StreamChunk::ReasoningDelta(delta) => {
                append_reasoning(&mut self.parts, &delta);
                events.publish(AgentEvent::ReasoningDelta {
                    session_id,
                    message_id,
                    delta,
                });
            }
            StreamChunk::ReasoningSignature(signature) => {
                append_reasoning_signature(&mut self.parts, signature);
            }
            StreamChunk::ProviderReplay(replay) => {
                self.parts.push(MessagePart::ProviderReplay(replay));
            }
            StreamChunk::ToolCallStart { call_id, name } => self.start_call(call_id, name)?,
            StreamChunk::ToolCallDiscarded { call_id } => {
                let position = self
                    .pending
                    .iter()
                    .position(|(_, c)| c.call_id == call_id)
                    .ok_or_else(|| ProviderError::Stream {
                        message: "withdrawal did not match a pending tool call".into(),
                    })?;
                let (_, removed) = self.pending.remove(position);
                self.argument_bytes = self
                    .argument_bytes
                    .saturating_sub(removed.raw_arguments.len());
                self.discarded.insert(call_id);
                // A provisional call may have separated two independently
                // signed blocks, even though it no longer occupies a part.
                self.separate_reasoning = true;
            }
            StreamChunk::ToolCallArgsDelta { call_id, delta } => {
                let (_, call) = self
                    .pending
                    .iter_mut()
                    .find(|(_, c)| c.call_id == call_id)
                    .ok_or_else(|| ProviderError::Stream {
                        message: "tool arguments arrived before the tool call started".into(),
                    })?;
                if delta.len() > MAX_TOOL_INPUT_BYTES.saturating_sub(self.argument_bytes) {
                    return Err(ProviderError::Stream {
                        message: "Provider tool arguments exceeded 16 MiB for one step.".into(),
                    });
                }
                self.argument_bytes += delta.len();
                call.raw_arguments.push_str(&delta);
            }
            StreamChunk::ProviderCharge { usd } => {
                // Usage and billing may arrive on different frames. Ignore
                // invalid snapshots without losing the last valid total.
                if usd.is_finite() && usd >= 0.0 {
                    self.provider_charge = Some(usd);
                }
            }
            StreamChunk::Usage(usage) => {
                // Usage chunks are cumulative snapshots of the step, not deltas.
                self.usage = usage;
                self.saw_usage = true;
            }
            StreamChunk::Done { .. } => {}
        }
        Ok(())
    }

    fn start_call(&mut self, call_id: String, name: String) -> Result<(), ProviderError> {
        if call_id.len() > MAX_TOOL_IDENTITY_BYTES || name.len() > MAX_TOOL_IDENTITY_BYTES {
            return Err(ProviderError::Stream {
                message: "Provider tool identity exceeded the limit.".into(),
            });
        }
        if self.discarded.contains(&call_id) {
            return Err(ProviderError::Stream {
                message: "tool call reused a withdrawn id in the same step".into(),
            });
        }
        if call_id.trim().is_empty() {
            return Err(ProviderError::Stream {
                message: "tool call is missing an id".into(),
            });
        }
        if let Some((_, existing)) = self
            .pending
            .iter_mut()
            .find(|(_, call)| call.call_id == call_id)
        {
            // A relay may repeat an initial header before sending any input.
            // Never splice another operation's arguments into the first call.
            if !existing.raw_arguments.is_empty()
                || (!existing.name.is_empty() && existing.name != name)
            {
                return Err(ProviderError::Stream {
                    message: "conflicting tool calls reused an id in the same step".into(),
                });
            }
            if existing.name.is_empty() {
                existing.name = name;
            }
            return Ok(());
        }
        if self.pending.len() + self.discarded.len() >= MAX_TOOL_CALLS_PER_STEP {
            return Err(ProviderError::Stream {
                message: "Provider sent too many tool calls in one step.".into(),
            });
        }
        self.pending.push((
            self.parts.len(),
            PendingCall {
                call_id,
                name,
                raw_arguments: String::new(),
            },
        ));
        Ok(())
    }

    /// Insert the completed calls at their original stream positions.
    ///
    /// Used both for completed steps and for interrupted (cancelled / failed)
    /// partial messages, so every remaining call ends up in the persisted
    /// assistant message and can receive a matching tool result.
    #[cfg(test)]
    fn finish_pending(&mut self) -> Vec<ParsedCall> {
        self.finish_with_tasks(&super::task_list::TaskPolicy::default())
    }

    pub(super) fn finish_with_tasks(
        &mut self,
        tasks: &super::task_list::TaskPolicy,
    ) -> Vec<ParsedCall> {
        let mut guard = tasks.guard();
        if self.pending.is_empty() {
            return Vec::new();
        }
        let pending = std::mem::take(&mut self.pending);
        self.argument_bytes = 0;
        let mut calls = Vec::with_capacity(pending.len());
        let mut content = std::mem::take(&mut self.parts).into_iter();
        self.parts.reserve(content.len() + pending.len());
        let mut cursor = 0;
        for (at, pending_call) in pending {
            self.parts.extend(content.by_ref().take(at - cursor));
            cursor = at;
            let mut call = ParsedCall::from_pending(&pending_call);
            guard.check_call(&mut call);
            self.parts.push(MessagePart::tool_call(
                call.call_id.clone(),
                call.name.clone(),
                call.recorded_arguments(),
            ));
            calls.push(call);
        }
        self.parts.extend(content);
        calls
    }
}

fn append_text(parts: &mut Vec<MessagePart>, delta: &str) {
    match parts.last_mut() {
        Some(MessagePart::Text { text }) => text.push_str(delta),
        _ => parts.push(MessagePart::text(delta)),
    }
}

fn append_reasoning(parts: &mut Vec<MessagePart>, delta: &str) {
    match parts.last_mut() {
        Some(MessagePart::Reasoning { text, .. }) => text.push_str(delta),
        _ => parts.push(MessagePart::reasoning(delta, None)),
    }
}

/// Store a reasoning signature verbatim on the current reasoning part.
///
/// Signature chunks are fragments to concatenate (an Anthropic thinking block
/// may deliver its signature at `content_block_start` and then in
/// `signature_delta` fragments), so each chunk is appended to the signature of
/// the trailing reasoning part. If no reasoning part is current (for example a
/// provider sends a signature-only block), a reasoning part with empty text is
/// created so the signature is never dropped.
fn append_reasoning_signature(parts: &mut Vec<MessagePart>, signature: String) {
    match parts.last_mut() {
        Some(MessagePart::Reasoning {
            signature: slot, ..
        }) => match slot {
            Some(existing) => existing.push_str(&signature),
            None => *slot = Some(signature),
        },
        _ => parts.push(MessagePart::reasoning(String::new(), Some(signature))),
    }
}

/// Announce only prolonged argument generation. One timer for the entire
/// assistant message, no tasks or buffers per call. A fast response, even
/// one containing many calls, leaves the public event sequence unchanged.
struct InputProgress<'a> {
    events: &'a EventBus,
    session_id: Uuid,
    message_id: Uuid,
    previous: (u32, u64),
    deadline: Option<Instant>,
    next_update: Option<Instant>,
}

impl InputProgress<'_> {
    fn publish(&mut self, counts: (u32, u64)) {
        if self.previous == counts {
            return;
        }
        self.previous = counts;
        self.events.publish(AgentEvent::ToolInputProgress {
            session_id: self.session_id,
            message_id: self.message_id,
            pending_calls: counts.0,
            argument_bytes: counts.1,
        });
    }

    fn changed(&mut self, active: bool) {
        if !active {
            self.deadline = None;
            self.next_update = None;
            self.publish((0, 0));
        } else if self.deadline.is_none() {
            let now = Instant::now();
            self.deadline = Some(
                self.next_update
                    .unwrap_or(now + Duration::from_millis(600))
                    .max(now),
            );
        }
    }

    fn report(&mut self, step: &StepAccumulator) {
        let calls = u32::try_from(step.pending.len()).unwrap_or(u32::MAX);
        self.publish((calls, step.argument_bytes as u64));
        self.deadline = None;
        self.next_update = Some(Instant::now() + Duration::from_millis(300));
    }
}

impl Drop for InputProgress<'_> {
    fn drop(&mut self) {
        // Includes cancellation, a dropped future and malformed input.
        self.publish((0, 0));
    }
}

/// Consume a provider stream until `Done`, cancellation, or failure.
///
/// Every poll races the stream against `cancel`: when the token fires, the
/// function returns [`StreamStop::Cancelled`] promptly and drops the stream
/// (which cancels the in-flight provider request). A stream that ends without
/// a `Done` chunk is a truncated response and becomes a
/// [`ProviderError::Stream`] failure. A revoked prompt returns a local error
/// before publishing the next delta. It must never look like a transport
/// interruption eligible for a retry or a partial history write.
pub(crate) async fn consume_provider_stream(
    stream: &mut ProviderStream,
    cancel: &CancellationToken,
    accumulator: &mut StepAccumulator,
    session_id: Uuid,
    message_id: Uuid,
    events: &EventBus,
    check: impl Fn() -> Result<(), super::AgentError>,
) -> Result<StreamStop, super::AgentError> {
    let mut progress = InputProgress {
        events,
        session_id,
        message_id,
        previous: (0, 0),
        deadline: None,
        next_update: None,
    };
    let timer = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(timer);
    let stop = loop {
        let item = tokio::select! {
            biased;
            _ = cancel.cancelled() => break StreamStop::Cancelled,
            _ = &mut timer, if progress.deadline.is_some() => {
                check()?;
                progress.report(accumulator);
                continue;
            }
            item = stream.next() => item,
        };
        // A peer can replace the prompt while this poll is pending, even
        // after an earlier chunk was displayed. Check after waking and
        // before the accumulator can expose text or start tool progress.
        check()?;
        match item {
            Some(Ok(StreamChunk::Done { stop_reason })) => {
                // A compatible provider may forward the raw terminal marker.
                if stop_reason
                    .trim()
                    .eq_ignore_ascii_case("schema_enforcement_failed")
                {
                    break StreamStop::Failed(ProviderError::SchemaEnforcementFailed);
                }
                break StreamStop::Done(super::continuation::Finish::classify(&stop_reason));
            }
            Some(Ok(chunk)) => {
                let changed = matches!(
                    chunk,
                    StreamChunk::ToolCallStart { .. }
                        | StreamChunk::ToolCallArgsDelta { .. }
                        | StreamChunk::ToolCallDiscarded { .. }
                );
                let speaking = matches!(&chunk,StreamChunk::TextDelta(s)|StreamChunk::ReasoningDelta(s) if !s.is_empty());
                if let Err(error) = accumulator.apply(chunk, session_id, message_id, events) {
                    break StreamStop::Failed(error);
                }
                if changed || speaking {
                    let previous = progress.deadline;
                    progress.changed(!speaking && accumulator.has_tool_calls());
                    if previous.is_none() {
                        if let Some(deadline) = progress.deadline {
                            timer.as_mut().reset(deadline);
                        }
                    }
                }
            }
            Some(Err(error)) => break StreamStop::Failed(error),
            None => {
                break StreamStop::Failed(ProviderError::Stream {
                    message: "provider stream ended before a Done chunk".to_owned(),
                });
            }
        }
    };
    Ok(stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_unmetered_text_can_qualify_for_requested_eof_recovery() {
        let empty = StepAccumulator::new();
        let plain = || {
            let mut step = StepAccumulator::new();
            apply(&mut step, StreamChunk::TextDelta("Partial".to_owned()));
            step
        };
        let unexpected = "anthropic SSE stream ended before message_stop";
        let eof = ProviderError::Stream {
            message: unexpected.to_owned(),
        };
        assert!(!empty.interrupted_text(&eof));
        let mut no_text = StepAccumulator::new();
        apply(&mut no_text, StreamChunk::TextDelta(" \n ".to_owned()));
        assert!(!no_text.interrupted_text(&eof));
        for msg in [
            "provider stream ended before a Done chunk",
            unexpected,
            "stream ended before completion (no finish_reason or [DONE])",
            "Responses stream ended without a terminal response",
            "Google Interactions stream ended before completion.",
        ] {
            assert!(plain().interrupted_text(&ProviderError::Stream {
                message: msg.into()
            }));
        }
        for error in [
            ProviderError::Stream {
                message: format!("Provider declined. {unexpected}"),
            },
            ProviderError::Decode {
                message: unexpected.into(),
            },
            ProviderError::Transport {
                message: unexpected.into(),
            },
            ProviderError::SchemaEnforcementFailed,
        ] {
            assert!(!plain().interrupted_text(&error));
        }
        for fragment in [
            StreamChunk::ReasoningBoundary,
            StreamChunk::ReasoningDelta("earlier".into()),
            StreamChunk::ReasoningSignature("signed".into()),
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::ProviderCharge { usd: 0.0 },
        ] {
            let mut step = plain();
            apply(&mut step, fragment);
            assert!(!step.interrupted_text(&eof));
        }
        let mut step = plain();
        apply(
            &mut step,
            StreamChunk::ToolCallStart {
                call_id: "r".into(),
                name: "read".into(),
            },
        );
        assert!(!step.interrupted_text(&eof));
        apply(
            &mut step,
            StreamChunk::ToolCallDiscarded {
                call_id: "r".into(),
            },
        );
        assert!(!step.interrupted_text(&eof));
    }

    fn apply(accumulator: &mut StepAccumulator, chunk: StreamChunk) {
        let events = EventBus::new(16);
        accumulator
            .apply(chunk, Uuid::nil(), Uuid::nil(), &events)
            .expect("valid chunk");
    }

    fn reject(accumulator: &mut StepAccumulator, chunk: StreamChunk) {
        assert!(matches!(
            accumulator.apply(chunk, Uuid::nil(), Uuid::nil(), &EventBus::new(16)),
            Err(ProviderError::Stream { .. })
        ));
    }

    #[test]
    fn tool_input_bounds_apply_before_accumulation_and_withdrawals_release_their_share() {
        let mut step = StepAccumulator::new();
        let start = |id: &str| StreamChunk::ToolCallStart {
            call_id: id.to_owned(),
            name: "read".into(),
        };
        let args = |id: &str, delta: String| StreamChunk::ToolCallArgsDelta {
            call_id: id.to_owned(),
            delta,
        };
        let withdraw = |id: &str| StreamChunk::ToolCallDiscarded {
            call_id: id.to_owned(),
        };
        reject(&mut step, start(&"i".repeat(MAX_TOOL_IDENTITY_BYTES + 1)));
        reject(
            &mut step,
            StreamChunk::ToolCallStart {
                call_id: "a".into(),
                name: "n".repeat(MAX_TOOL_IDENTITY_BYTES + 1),
            },
        );
        assert!(step.pending.is_empty());
        apply(&mut step, start("a"));
        apply(&mut step, start("b"));
        apply(&mut step, args("a", "x".repeat(MAX_TOOL_INPUT_BYTES - 3)));
        apply(&mut step, args("b", "猫".into()));
        assert_eq!(step.argument_bytes, MAX_TOOL_INPUT_BYTES);
        reject(&mut step, args("b", "z".into()));
        assert_eq!(step.pending[1].1.raw_arguments, "猫");
        apply(&mut step, withdraw("a"));
        assert_eq!(step.argument_bytes, 3);
        apply(&mut step, args("b", "!".into()));
        assert_eq!(step.argument_bytes, 4);
        apply(&mut step, withdraw("b"));
        assert_eq!(step.argument_bytes, 0);
        for n in 2..MAX_TOOL_CALLS_PER_STEP {
            let id = n.to_string();
            apply(&mut step, start(&id));
            if n + 1 < MAX_TOOL_CALLS_PER_STEP {
                apply(&mut step, withdraw(&id));
            }
        }
        // An exact relay repeat is not another proposal.
        apply(&mut step, start(&(MAX_TOOL_CALLS_PER_STEP - 1).to_string()));
        reject(&mut step, start("excess"));
        assert_eq!(step.pending.len(), 1);
    }

    #[tokio::test]
    async fn revoked_stream_never_applies_late_content_or_misreports_a_transport_error() {
        use std::cell::Cell;
        for late in [
            Some(Ok(StreamChunk::TextDelta("withheld".into()))),
            Some(Ok(StreamChunk::ReasoningDelta("withheld".into()))),
            Some(Ok(StreamChunk::ToolCallStart {
                call_id: "late".into(),
                name: "write".into(),
            })),
            Some(Ok(StreamChunk::Done {
                stop_reason: "stop".into(),
            })),
            Some(Err(ProviderError::Stream {
                message: "transport fault".into(),
            })),
            None,
        ] {
            let events = EventBus::new(8);
            let mut rx = events.subscribe();
            let mut step = StepAccumulator::new();
            let checks = Cell::new(0);
            let items = std::iter::once(Ok(StreamChunk::TextDelta("earlier".into()))).chain(late);
            let mut stream: ProviderStream = Box::pin(futures::stream::iter(items));
            let stop = consume_provider_stream(
                &mut stream,
                &CancellationToken::new(),
                &mut step,
                Uuid::new_v4(),
                Uuid::new_v4(),
                &events,
                || {
                    let prior = checks.replace(checks.get() + 1);
                    if prior == 0 {
                        Ok(())
                    } else {
                        Err(super::super::AgentError::Storage("revoked".into()))
                    }
                },
            )
            .await;
            assert!(
                matches!(stop,Err(super::super::AgentError::Storage(reason)) if reason=="revoked")
            );
            assert_eq!(checks.get(), 2);
            assert_eq!(step.parts, [MessagePart::text("earlier")]);
            assert!(step.pending.is_empty());
            assert!(
                matches!(rx.try_recv().unwrap(),AgentEvent::TextDelta{delta,..} if delta=="earlier")
            );
            assert!(rx.is_empty());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn revoked_pending_input_does_not_start_a_late_progress_indicator() {
        let events = EventBus::new(8);
        let rx = events.subscribe();
        let mut step = StepAccumulator::new();
        let first = Ok(StreamChunk::ToolCallStart {
            call_id: "once".into(),
            name: "read".into(),
        });
        let mut stream: ProviderStream =
            Box::pin(futures::stream::iter([first]).chain(futures::stream::pending()));
        let seen = std::cell::Cell::new(false);
        let stop = tokio::time::timeout(
            Duration::from_secs(2),
            consume_provider_stream(
                &mut stream,
                &CancellationToken::new(),
                &mut step,
                Uuid::new_v4(),
                Uuid::new_v4(),
                &events,
                || {
                    if seen.replace(true) {
                        Err(super::super::AgentError::Storage("rewound".into()))
                    } else {
                        Ok(())
                    }
                },
            ),
        )
        .await
        .unwrap();
        assert!(matches!(stop,Err(super::super::AgentError::Storage(reason)) if reason=="rewound"));
        assert_eq!(step.pending.len(), 1);
        assert!(rx.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn tool_input_progress_counts_only_live_utf8_bytes_and_coalesces_then_clears() {
        use tokio::time::advance;
        let session_id = Uuid::new_v4();
        let message_id = Uuid::new_v4();
        let events = EventBus::new(16);
        let mut rx = events.subscribe();
        let (send, receive) = futures::channel::mpsc::unbounded();
        let mut stream: ProviderStream = Box::pin(receive);
        let consumer = tokio::spawn(async move {
            let mut step = StepAccumulator::new();
            let stop = consume_provider_stream(
                &mut stream,
                &CancellationToken::new(),
                &mut step,
                session_id,
                message_id,
                &events,
                || Ok(()),
            )
            .await
            .unwrap();
            (stop, step)
        });
        let start = |id: &str| StreamChunk::ToolCallStart {
            call_id: id.to_owned(),
            name: "private-name".into(),
        };
        let delta = |id: &str, piece: &str| StreamChunk::ToolCallArgsDelta {
            call_id: id.to_owned(),
            delta: piece.to_owned(),
        };
        let withdraw = |id: &str| StreamChunk::ToolCallDiscarded {
            call_id: id.to_owned(),
        };
        let tick = |pending_calls, argument_bytes| AgentEvent::ToolInputProgress {
            session_id,
            message_id,
            pending_calls,
            argument_bytes,
        };
        let emit = |chunk| send.unbounded_send(Ok(chunk)).unwrap();
        emit(start("first"));
        emit(delta("first", "secret"));
        emit(start("other"));
        emit(delta("other", "猫"));
        tokio::task::yield_now().await;
        advance(Duration::from_millis(599)).await;
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
        let first = rx.recv().await.unwrap();
        assert_eq!(first, tick(2, 9));
        let public = serde_json::to_string(&first).unwrap();
        for private in ["secret", "猫", "private-name", "first", "other"] {
            assert!(!public.contains(private));
        }
        for _ in 0..128 {
            emit(delta("other", "🎯"));
        }
        emit(withdraw("first"));
        tokio::task::yield_now().await;
        advance(Duration::from_millis(290)).await;
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
        assert_eq!(rx.recv().await.unwrap(), tick(1, 515));
        advance(Duration::from_secs(5)).await;
        assert!(rx.try_recv().is_err());
        emit(withdraw("other"));
        assert_eq!(rx.recv().await.unwrap(), tick(0, 0));
        emit(start("short"));
        emit(delta("short", "{}"));
        emit(StreamChunk::Done {
            stop_reason: "tool_use".into(),
        });
        let (stop, step) = consumer.await.unwrap();
        assert!(matches!(stop, StreamStop::Done(_)));
        assert_eq!(step.pending.len(), 1);
        assert_eq!(step.pending[0].1.call_id, "short");
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn input_progress_never_claims_execution_and_clears_on_every_exit() {
        for outcome in ["done", "cancel", "abort", "broken", "eof", "response"] {
            let events = EventBus::new(8);
            let mut rx = events.subscribe();
            let (send, receive) = futures::channel::mpsc::unbounded();
            let mut stream: ProviderStream = Box::pin(receive);
            let token = CancellationToken::new();
            let stop = token.clone();
            let owner = tokio::spawn(async move {
                consume_provider_stream(
                    &mut stream,
                    &stop,
                    &mut StepAccumulator::new(),
                    Uuid::new_v4(),
                    Uuid::new_v4(),
                    &events,
                    || Ok(()),
                )
                .await
                .unwrap()
            });
            let emit = |chunk| send.unbounded_send(Ok(chunk)).unwrap();
            emit(StreamChunk::ToolCallStart {
                call_id: "private-id".into(),
                name: "write".into(),
            });
            let event = rx.recv().await.unwrap();
            let AgentEvent::ToolInputProgress {
                session_id,
                message_id,
                pending_calls: 1,
                argument_bytes: 0,
            } = event
            else {
                panic!("wrong first event")
            };
            match outcome {
                "cancel" => token.cancel(),
                "abort" => owner.abort(),
                "eof" => send.close_channel(),
                "broken" => emit(StreamChunk::ToolCallArgsDelta {
                    call_id: "unknown".into(),
                    delta: "secret".into(),
                }),
                "response" => {
                    emit(StreamChunk::TextDelta("answer".into()));
                    assert!(matches!(
                        rx.recv().await.unwrap(),
                        AgentEvent::TextDelta { .. }
                    ));
                    emit(StreamChunk::Done {
                        stop_reason: "end_turn".into(),
                    });
                }
                _ => emit(StreamChunk::Done {
                    stop_reason: "tool_use".into(),
                }),
            }
            let result = owner.await;
            match outcome {
                "cancel" => assert_eq!(result.unwrap(), StreamStop::Cancelled),
                "abort" => assert!(result.unwrap_err().is_cancelled()),
                "broken" | "eof" => assert!(matches!(result, Ok(StreamStop::Failed(_)))),
                _ => assert!(matches!(result, Ok(StreamStop::Done(_)))),
            }
            assert_eq!(
                rx.recv().await.unwrap(),
                AgentEvent::ToolInputProgress {
                    session_id,
                    message_id,
                    pending_calls: 0,
                    argument_bytes: 0
                }
            );
            assert!(rx.try_recv().is_err());
        }
    }

    #[test]
    fn withdrawal_never_splices_adjacent_signatures() {
        let mut step = StepAccumulator::new();
        apply(&mut step, StreamChunk::ReasoningSignature("first".into()));
        apply(
            &mut step,
            StreamChunk::ToolCallStart {
                call_id: "held".into(),
                name: "read".into(),
            },
        );
        apply(
            &mut step,
            StreamChunk::ToolCallDiscarded {
                call_id: "held".into(),
            },
        );
        apply(&mut step, StreamChunk::ReasoningSignature("second".into()));
        assert!(!step.has_tool_calls());
        assert_eq!(
            step.parts,
            [
                MessagePart::reasoning("", Some("first".into())),
                MessagePart::reasoning("", Some("second".into())),
            ]
        );
    }

    #[test]
    fn withdrawing_an_interleaved_call_preserves_positions_and_rejects_id_reuse() {
        let mut step = StepAccumulator::new();
        let start = |id: &str| StreamChunk::ToolCallStart {
            call_id: id.into(),
            name: "read".into(),
        };
        let withdraw = || StreamChunk::ToolCallDiscarded {
            call_id: "partial".into(),
        };
        let late = || StreamChunk::ToolCallArgsDelta {
            call_id: "partial".into(),
            delta: "{".into(),
        };
        reject(&mut step, withdraw());
        apply(&mut step, start("first"));
        apply(&mut step, start("partial"));
        apply(&mut step, late());
        apply(&mut step, StreamChunk::TextDelta("between".into()));
        apply(&mut step, start("last"));
        apply(&mut step, withdraw());
        reject(&mut step, withdraw());
        reject(&mut step, start("partial"));
        reject(&mut step, late());
        for id in ["last", "first"] {
            apply(
                &mut step,
                StreamChunk::ToolCallArgsDelta {
                    call_id: id.into(),
                    delta: "{}".into(),
                },
            );
        }
        let calls = step.finish_pending();
        assert_eq!(
            calls.iter().map(|c| c.call_id.as_str()).collect::<Vec<_>>(),
            ["first", "last"]
        );
        assert_eq!(
            step.parts,
            [
                MessagePart::tool_call("first", "read", serde_json::json!({})),
                MessagePart::text("between"),
                MessagePart::tool_call("last", "read", serde_json::json!({})),
            ]
        );
    }

    #[test]
    fn text_and_reasoning_deltas_merge_into_single_parts() {
        let mut accumulator = StepAccumulator::new();
        apply(&mut accumulator, StreamChunk::ReasoningDelta("thin".into()));
        apply(&mut accumulator, StreamChunk::ReasoningDelta("king".into()));
        apply(
            &mut accumulator,
            StreamChunk::ReasoningSignature("sig-".into()),
        );
        apply(
            &mut accumulator,
            StreamChunk::ReasoningSignature("end".into()),
        );
        apply(&mut accumulator, StreamChunk::TextDelta("Hel".into()));
        apply(&mut accumulator, StreamChunk::TextDelta("lo".into()));
        assert_eq!(
            accumulator.parts,
            vec![
                MessagePart::reasoning("thinking", Some("sig-end".to_owned())),
                MessagePart::text("Hello"),
            ]
        );
    }

    #[test]
    fn provider_replay_is_silent_and_never_merges_with_visible_reasoning() {
        let events = EventBus::new(16);
        let mut rx = events.subscribe();
        let mut accumulator = StepAccumulator::new();
        let replay = crate::ProviderReplay {
            provider: "adapter".into(),
            data: serde_json::json!({"encrypted":"opaque"}),
        };
        apply(
            &mut accumulator,
            StreamChunk::ReasoningDelta("summary".into()),
        );
        accumulator
            .apply(
                StreamChunk::ProviderReplay(replay.clone()),
                Uuid::nil(),
                Uuid::nil(),
                &events,
            )
            .unwrap();
        assert!(matches!(
            rx.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        assert_eq!(
            accumulator.parts,
            vec![
                MessagePart::reasoning("summary", None),
                MessagePart::ProviderReplay(replay)
            ]
        );
    }

    #[test]
    fn signature_without_a_reasoning_delta_creates_a_reasoning_part() {
        let mut accumulator = StepAccumulator::new();
        apply(
            &mut accumulator,
            StreamChunk::ReasoningSignature("sig".into()),
        );
        assert_eq!(
            accumulator.parts,
            vec![MessagePart::reasoning("", Some("sig".to_owned()))]
        );
    }

    #[test]
    fn handoff_history_excludes_proposals_while_dispatch_keeps_the_exact_input() {
        let mut step = StepAccumulator::new();
        apply(
            &mut step,
            StreamChunk::ToolCallStart {
                call_id: "call".into(),
                name: "session_control".into(),
            },
        );
        for fragment in [
            r#"{"action":"prompt","text":"priv"#,
            r#"ate","session_id":"recipient"}"#,
        ] {
            apply(
                &mut step,
                StreamChunk::ToolCallArgsDelta {
                    call_id: "call".into(),
                    delta: fragment.into(),
                },
            );
        }
        let calls = step.finish_pending();
        assert_eq!(calls.len(), 1);
        assert_eq!(
            calls[0].argument_value(),
            serde_json::json!({"action":"prompt","text":"private","session_id":"recipient"})
        );
        assert_eq!(
            step.parts,
            vec![MessagePart::tool_call(
                "call",
                "session_control",
                serde_json::json!({"action":"prompt"})
            )]
        );
    }

    #[test]
    fn tool_call_fragments_accumulate_and_only_parse_at_finish() {
        let mut accumulator = StepAccumulator::new();
        apply(
            &mut accumulator,
            StreamChunk::ToolCallStart {
                call_id: "call-1".into(),
                name: "read".into(),
            },
        );
        apply(
            &mut accumulator,
            StreamChunk::ToolCallArgsDelta {
                call_id: "call-1".into(),
                delta: "{\"path\":".into(),
            },
        );
        reject(
            &mut accumulator,
            StreamChunk::ToolCallArgsDelta {
                call_id: "unknown".into(),
                delta: "ignored".into(),
            },
        );
        apply(
            &mut accumulator,
            StreamChunk::ToolCallArgsDelta {
                call_id: "call-1".into(),
                delta: "\"a.txt\"}".into(),
            },
        );
        assert!(
            accumulator.parts.is_empty(),
            "no part until the step finishes"
        );
        let calls = accumulator.finish_pending();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].call_id, "call-1");
        assert_eq!(
            calls[0].argument_value(),
            serde_json::json!({"path": "a.txt"})
        );
        assert_eq!(
            accumulator.parts,
            vec![MessagePart::tool_call(
                "call-1",
                "read",
                serde_json::json!({"path": "a.txt"})
            )]
        );
    }

    #[test]
    fn deferred_calls_keep_their_position_across_text_and_signed_blocks() {
        let mut step = StepAccumulator::new();
        for chunk in [
            StreamChunk::TextDelta("before".into()),
            StreamChunk::ToolCallStart {
                call_id: "a".into(),
                name: "read".into(),
            },
            StreamChunk::TextDelta("after".into()),
            StreamChunk::ReasoningSignature("one".into()),
            StreamChunk::ToolCallStart {
                call_id: "b".into(),
                name: "list".into(),
            },
            StreamChunk::ReasoningDelta("second".into()),
            StreamChunk::ReasoningSignature("two".into()),
            StreamChunk::ToolCallArgsDelta {
                call_id: "b".into(),
                delta: "{}".into(),
            },
            StreamChunk::ToolCallArgsDelta {
                call_id: "a".into(),
                delta: r#"{"path":"f"}"#.into(),
            },
        ] {
            apply(&mut step, chunk);
        }
        let calls = step.finish_pending();
        assert_eq!(calls.len(), 2);
        assert_eq!(
            step.parts,
            vec![
                MessagePart::text("before"),
                MessagePart::tool_call("a", "read", serde_json::json!({"path":"f"})),
                MessagePart::text("after"),
                MessagePart::reasoning("", Some("one".into())),
                MessagePart::tool_call("b", "list", serde_json::json!({})),
                MessagePart::reasoning("second", Some("two".into())),
            ]
        );
    }

    #[test]
    fn duplicate_tool_call_start_keeps_the_first_call() {
        let mut accumulator = StepAccumulator::new();
        apply(
            &mut accumulator,
            StreamChunk::ToolCallStart {
                call_id: "call-1".into(),
                name: "read".into(),
            },
        );
        reject(
            &mut accumulator,
            StreamChunk::ToolCallStart {
                call_id: "call-1".into(),
                name: "write".into(),
            },
        );
        apply(
            &mut accumulator,
            StreamChunk::ToolCallArgsDelta {
                call_id: "call-1".into(),
                delta: "{}".into(),
            },
        );
        let calls = accumulator.finish_pending();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "read");
    }

    #[test]
    fn usage_chunks_are_cumulative_snapshots() {
        let mut accumulator = StepAccumulator::new();
        assert!(!accumulator.saw_usage);
        apply(
            &mut accumulator,
            StreamChunk::Usage(TokenUsage {
                input_tokens: 10,
                output_tokens: 1,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            }),
        );
        apply(
            &mut accumulator,
            StreamChunk::Usage(TokenUsage {
                input_tokens: 10,
                output_tokens: 5,
                cache_read_tokens: 2,
                cache_write_tokens: 1,
            }),
        );
        assert!(accumulator.saw_usage);
        assert_eq!(accumulator.usage.input_tokens, 10);
        assert_eq!(accumulator.usage.output_tokens, 5);
        assert_eq!(accumulator.usage.cache_read_tokens, 2);
        assert_eq!(accumulator.usage.cache_write_tokens, 1);
    }
}
