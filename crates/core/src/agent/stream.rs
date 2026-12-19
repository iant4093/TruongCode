//! Provider stream consumption and assistant-part accumulation.
//!
//! [`consume_provider_stream`] turns a sequence of [`StreamChunk`]s into the
//! canonical assistant message parts while publishing live text/reasoning
//! deltas on the [`EventBus`]. It never parses tool-call arguments
//! mid-fragment, and it races every stream poll against the turn's
//! cancellation token so cancellation stops consumption promptly.

use futures::StreamExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::event::{AgentEvent, EventBus};
use crate::message::{MessagePart, TokenUsage};
use crate::provider::{ProviderError, ProviderStream, StreamChunk};

use super::call::{ParsedCall, PendingCall};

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
    /// Content parts in stream order (text / reasoning; tool calls are appended
    /// by [`StepAccumulator::finish_pending`] once the full arguments are known).
    pub(crate) parts: Vec<MessagePart>,
    pending: Vec<PendingCall>,
    pub(crate) usage: TokenUsage,
    pub(crate) saw_usage: bool,
}

impl StepAccumulator {
    pub(crate) fn new() -> Self {
        Self::default()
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
        match chunk {
            StreamChunk::TextDelta(delta) => {
                append_text(&mut self.parts, &delta);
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
            StreamChunk::ToolCallArgsDelta { call_id, delta } => {
                let call = self
                    .pending
                    .iter_mut()
                    .find(|c| c.call_id == call_id)
                    .ok_or_else(|| ProviderError::Stream {
                        message: "tool arguments arrived before the tool call started".into(),
                    })?;
                call.raw_arguments.push_str(&delta);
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
        if call_id.trim().is_empty() {
            return Err(ProviderError::Stream {
                message: "tool call is missing an id".into(),
            });
        }
        if let Some(existing) = self.pending.iter_mut().find(|call| call.call_id == call_id) {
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
        self.pending.push(PendingCall {
            call_id,
            name,
            raw_arguments: String::new(),
        });
        Ok(())
    }

    /// Parse every pending call's complete argument string and append the
    /// resulting [`MessagePart::ToolCall`] parts (in start order) to `parts`.
    ///
    /// Used both for completed steps and for interrupted (cancelled / failed)
    /// partial messages, so every emitted call ends up in the persisted
    /// assistant message and can receive a matching tool result.
    pub(crate) fn finish_pending(&mut self) -> Vec<ParsedCall> {
        let pending = std::mem::take(&mut self.pending);
        let mut calls = Vec::with_capacity(pending.len());
        for pending_call in pending {
            let call = ParsedCall::from_pending(&pending_call);
            self.parts.push(MessagePart::tool_call(
                call.call_id.clone(),
                call.name.clone(),
                call.argument_value(),
            ));
            calls.push(call);
        }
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

/// Consume a provider stream until `Done`, cancellation, or failure.
///
/// Every poll races the stream against `cancel`: when the token fires, the
/// function returns [`StreamStop::Cancelled`] promptly and drops the stream
/// (which cancels the in-flight provider request). A stream that ends without
/// a `Done` chunk is a truncated response and becomes a
/// [`ProviderError::Stream`] failure.
pub(crate) async fn consume_provider_stream(
    stream: &mut ProviderStream,
    cancel: &CancellationToken,
    accumulator: &mut StepAccumulator,
    session_id: Uuid,
    message_id: Uuid,
    events: &EventBus,
) -> StreamStop {
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return StreamStop::Cancelled,
            item = stream.next() => match item {
                Some(Ok(StreamChunk::Done { stop_reason })) => return StreamStop::Done(super::continuation::Finish::classify(&stop_reason)),
                Some(Ok(chunk)) => {
                    if let Err(error) = accumulator.apply(chunk, session_id, message_id, events) {
                        return StreamStop::Failed(error);
                    }
                }
                Some(Err(error)) => return StreamStop::Failed(error),
                None => {
                    return StreamStop::Failed(ProviderError::Stream {
                        message: "provider stream ended before a Done chunk".to_owned(),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
