//! Output length recovery is separate from input-context compaction. A
//! filtered reply must never be treated as an invitation to ask again.
use super::call::ParsedCall;
use super::{AgentError, TurnOutcome};
use crate::{now_millis, Message, MessagePart, ProviderError, Role};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Finish {
    Complete,
    Length,
    Refused,
}

impl Finish {
    pub(super) fn classify(reason: &str) -> Self {
        match reason.trim().to_ascii_lowercase().as_str() {
            "length" | "max_tokens" | "max_output_tokens" => Self::Length,
            "content_filter" | "content-filter" | "refusal" | "safety" => Self::Refused,
            _ => Self::Complete,
        }
    }

    pub(super) fn skipped_tools(self, session: Uuid, calls: &[ParsedCall]) -> Option<Message> {
        let why = match self {
            Self::Complete => return None,
            Self::Length => "Tool not executed. The provider reached its output token limit.",
            Self::Refused => "Tool not executed. The provider filtered or refused the response.",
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
    prefix: String,
}

impl Continuation {
    /// Count consecutive limited answers. Clear partial prose on normal tool
    /// progress so child summaries only combine segments of the same answer.
    pub(super) fn next(
        &mut self,
        finish: Finish,
        calls: bool,
        fragment: Option<String>,
    ) -> Result<Option<&'static str>, AgentError> {
        if calls {
            self.prefix.clear();
        }
        match finish {
            Finish::Refused => Err(AgentError::Provider(ProviderError::Other(
                "The provider filtered or refused the response.".into(),
            ))),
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
                    if let Some(fragment) = fragment {
                        self.prefix.push_str(&fragment);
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

    pub(super) fn reset(&mut self) {
        self.prefix.clear();
        self.attempts = 0;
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
