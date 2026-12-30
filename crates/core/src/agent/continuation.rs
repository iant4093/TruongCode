//! Output length recovery is separate from input-context compaction. A
//! filtered reply must never be treated as an invitation to ask again.
use super::call::ParsedCall;
use super::{AgentError, TurnOutcome};
use crate::{now_millis, Message, MessagePart, ProviderError, Role};
use uuid::Uuid;

/// Normalize non-successful terminal markers before validating pending
/// tool fragments. An interrupted answer can lack a tool name or ID, so
/// validating it as a completed call would mask a limit or refusal.
pub fn provider_interruption(reason: &str) -> Result<Option<&'static str>, &'static str> {
    match reason.trim().to_ascii_lowercase().as_str() {
        "length"
        | "model_length"
        | "max_tokens"
        | "max_output_tokens"
        | "model_context_window_exceeded"
        | "truncated" => Ok(Some("length")),
        // Gemini's own finish reasons can also arrive via compatible
        // relays. A policy stop never authorizes a tool or a continuation.
        "content_filter"
        | "content-filter"
        | "safety"
        | "sensitive"
        | "content_blocked"
        | "recitation"
        | "blocklist"
        | "prohibited_content"
        | "spii"
        | "model_armor"
        | "image_safety"
        | "image_recitation"
        | "image_prohibited_content"
        | "language"
        | "escalation"
        | "pup_limited_disabled" => Ok(Some("content_filter")),
        "refusal" => Ok(Some("refusal")),
        "error" => Err("Provider ended the response with an error."),
        "network_error" => Err("Provider ended the response with a network error."),
        // Only recognized completion markers may release a staged call.
        // Preserve the wire spelling for Chat and Messages consumers.
        "stop" | "stop_sequence" | "end" | "end_turn" | "pause_turn" | "eos" | "done"
        | "complete" | "completed" | "success" | "tool_use" | "tool_calls" | "tool-calls"
        | "function_call" => Ok(None),
        _ => Err("Provider did not confirm a successful response."),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    Complete,
    Length,
    Refused,
    Failed,
}

impl Finish {
    pub(super) fn classify(reason: &str) -> Self {
        // A syntactically complete call may still be part of a rejected or
        // interrupted answer. Admit only successful terminal markers. Never
        // put the raw, provider-controlled reason in the next model request.
        match provider_interruption(reason) {
            Ok(None) => Self::Complete,
            Ok(Some("length")) => Self::Length,
            Ok(Some(_)) => Self::Refused,
            Err(_) => Self::Failed,
        }
    }

    pub(super) fn skipped_tools(
        self,
        session: Uuid,
        calls: &[ParsedCall],
        report_only: bool,
        stale_goal: bool,
    ) -> Option<Message> {
        let why = match self {
            Self::Complete if stale_goal => "Tool not executed. The approved goal changed.",
            Self::Complete if report_only => {
                "Tool not executed. The last step was reserved for the final response."
            }
            Self::Complete => return None,
            Self::Length => "Tool not executed. The provider reached its output token limit.",
            Self::Refused => "Tool not executed. The provider filtered or refused the response.",
            Self::Failed => {
                "Tool not executed. The provider did not confirm a successful response."
            }
        };
        (!calls.is_empty()).then(|| {
            Message::new(
                session,
                Role::Tool,
                calls
                    .iter()
                    .map(|call| {
                        MessagePart::tool_result(
                            call.call_id.clone(),
                            call.name.clone(),
                            why,
                            true,
                            false,
                        )
                    })
                    .collect(),
                now_millis(),
            )
        })
    }
}

#[derive(Default)]
pub(super) struct Continuation {
    attempts: u8,
    empty_replies: u8,
    prefix: String,
}

impl Continuation {
    /// Bound limited and empty answers. Clear partial prose on normal tool
    /// progress so child summaries only combine segments of the same answer.
    pub(super) fn next(
        &mut self,
        finish: Finish,
        calls: bool,
        parts: &[MessagePart],
        recover_empty: bool,
    ) -> Result<Option<&'static str>, AgentError> {
        if calls {
            self.prefix.clear();
        }
        // Reasoning, signatures, replay metadata and usage are not an
        // answer. A stop labelled "tool_calls" can also arrive without
        // a single tool. Never continue a refusal or a failed stream.
        let empty = recover_empty
            && finish == Finish::Complete
            && !calls
            && !parts
                .iter()
                .any(|part| matches!(part, MessagePart::Text{text} if !text.trim().is_empty()));
        if !empty {
            self.empty_replies = 0;
        }
        match finish {
            Finish::Failed => Err(AgentError::Provider(ProviderError::Stream {
                message: "The provider returned an unsuccessful or unknown finish reason.".into(),
            })),
            Finish::Refused => Err(AgentError::Provider(ProviderError::Other(
                "The provider filtered or refused the response.".into(),
            ))),
            Finish::Complete if empty => {
                if self.empty_replies >= 2 {
                    return Err(AgentError::Provider(ProviderError::Other(
                        "The provider returned no visible answer after two continuations.".into(),
                    )));
                }
                self.empty_replies += 1;
                // A blank step must not reset the separate length limit or
                // discard a visible prefix that is still being completed.
                Ok(Some("No visible answer or tool request was returned. Continue with the next action or a visible answer. Do not repeat completed work."))
            }
            Finish::Complete => {
                self.attempts = 0;
                Ok(None)
            }
            Finish::Length if self.attempts >= 2 => {
                Err(AgentError::Provider(ProviderError::Other(
                    "Response still truncated after two output token limit continuations.".into(),
                )))
            }
            Finish::Length => {
                self.attempts += 1;
                if !calls {
                    for part in parts {
                        if let MessagePart::Text { text } = part {
                            self.prefix.push_str(text);
                        }
                    }
                }
                Ok(Some(if calls {
                    "Output token limit reached. No tool calls from the interrupted reply ran. Continue using smaller, complete tool requests. Avoid repeating earlier completed work."
                } else {
                    "Output token limit reached. Continue from the last visible text without recapping. Break remaining work into smaller pieces."
                }))
            }
        }
    }

    /// Prefix of the same visible answer, including output-limited segments.
    pub(super) fn prefix(&self) -> &str {
        &self.prefix
    }

    pub(super) fn reset(&mut self) {
        self.prefix.clear();
        self.attempts = 0;
        self.empty_replies = 0;
    }

    pub(super) fn combine(&mut self, outcome: &mut TurnOutcome) {
        if let Some(text) = outcome.final_text.as_mut() {
            if !self.prefix.is_empty() {
                self.prefix.push_str(text);
                *text = std::mem::take(&mut self.prefix);
            }
        }
    }
}
