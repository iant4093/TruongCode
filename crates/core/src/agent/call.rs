//! Tool-call argument accumulation and parsing.
//!
//! Providers stream tool-call arguments as raw string fragments. The runtime
//! never parses mid-fragment: it accumulates each call's fragments and parses
//! the complete argument string once the step finishes (or when the step is
//! interrupted). Malformed JSON is self-healed into an `is_error: true` tool
//! result — the persisted [`crate::MessagePart::ToolCall`] carries
//! `Value::Null` in that case.

use serde_json::Value;

/// A tool call whose arguments are still being streamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingCall {
    pub(crate) call_id: String,
    pub(crate) name: String,
    pub(crate) raw_arguments: String,
}

/// Outcome of parsing one tool call's complete argument string.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CallArguments {
    /// The raw argument string parsed as JSON.
    ///
    /// An absent or whitespace-only argument string is a valid no-argument
    /// call and becomes [`Value::Null`].
    Parsed(Value),
    /// The raw argument string was not valid JSON; `error` is the
    /// `serde_json` error display used for the `Invalid arguments: <error>`
    /// self-healing result.
    Invalid { error: String },
}

/// A tool call ready for persistence and dispatch.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedCall {
    pub(crate) call_id: String,
    pub(crate) name: String,
    pub(crate) arguments: CallArguments,
}

impl ParsedCall {
    /// Parse a pending call's accumulated argument fragments.
    ///
    /// An empty/whitespace argument string is treated as `Value::Null` rather
    /// than invalid JSON because providers legitimately omit argument deltas
    /// for no-argument tools (for example Anthropic's `input_json_delta` is
    /// only emitted when the input object is non-empty).
    pub(crate) fn from_pending(pending: &PendingCall) -> Self {
        let arguments = if pending.raw_arguments.trim().is_empty() {
            CallArguments::Parsed(Value::Null)
        } else {
            match serde_json::from_str::<Value>(&pending.raw_arguments) {
                Ok(value) => CallArguments::Parsed(value),
                Err(error) => CallArguments::Invalid {
                    error: error.to_string(),
                },
            }
        };
        Self {
            call_id: pending.call_id.clone(),
            name: pending.name.clone(),
            arguments,
        }
    }

    /// Full parsed arguments for tool dispatch. Never dispatch the recorded
    /// projection in place of the original request.
    pub(crate) fn argument_value(&self) -> Value {
        match &self.arguments {
            CallArguments::Parsed(value) => value.clone(),
            CallArguments::Invalid { .. } => Value::Null,
        }
    }

    /// Assistant history and tool-start events precede validation. Keep
    /// proposed chat content, names, IDs and paths in the one-use review,
    /// even when a proposal is rejected, malformed or interrupted.
    pub(crate) fn recorded_arguments(&self) -> Value {
        if self.name != "session_control" {
            return self.argument_value();
        }
        if let CallArguments::Parsed(args) = &self.arguments {
            if let Some(
                action @ ("create" | "rename" | "prompt" | "interrupt" | "move" | "worktree_list"
                | "worktree_create" | "worktree_remove"),
            ) = args.get("action").and_then(Value::as_str)
            {
                return serde_json::json!({"action":action});
            }
        }
        serde_json::json!({})
    }

    /// The `serde_json` error when the argument string was malformed.
    pub(crate) fn invalid_arguments_error(&self) -> Option<&str> {
        match &self.arguments {
            CallArguments::Parsed(_) => None,
            CallArguments::Invalid { error } => Some(error.as_str()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pending(raw: &str) -> PendingCall {
        PendingCall {
            call_id: "call-1".to_owned(),
            name: "read".to_owned(),
            raw_arguments: raw.to_owned(),
        }
    }

    #[test]
    fn only_known_handoff_operations_reach_the_recorded_projection() {
        for raw in [
            r#"{"action":"private","text":"private"}"#,
            r#"{"title":"private"}"#,
            r#"{"action":"create","title":"private""#,
        ] {
            let call = ParsedCall::from_pending(&PendingCall {
                name: "session_control".into(),
                ..pending(raw)
            });
            assert_eq!(call.recorded_arguments(), json!({}));
        }
        let regular = ParsedCall::from_pending(&pending(r#"{"path":"ordinary.txt"}"#));
        assert_eq!(regular.recorded_arguments(), json!({"path":"ordinary.txt"}));
    }

    #[test]
    fn complete_json_parses_into_a_value() {
        let call = ParsedCall::from_pending(&pending(r#"{"path":"a.txt"}"#));
        assert_eq!(call.argument_value(), json!({ "path": "a.txt" }));
        assert!(call.invalid_arguments_error().is_none());
    }

    #[test]
    fn empty_or_whitespace_arguments_become_null() {
        for raw in ["", "  ", "\n\t"] {
            let call = ParsedCall::from_pending(&pending(raw));
            assert_eq!(call.argument_value(), Value::Null);
            assert!(call.invalid_arguments_error().is_none());
        }
    }

    #[test]
    fn malformed_json_is_exposed_as_an_invalid_arguments_error() {
        let raw = r#"{"path":"a.txt""#;
        let expected = serde_json::from_str::<Value>(raw)
            .expect_err("fixture must be malformed")
            .to_string();
        let call = ParsedCall::from_pending(&pending(raw));
        assert_eq!(call.argument_value(), Value::Null);
        assert_eq!(call.invalid_arguments_error(), Some(expected.as_str()));
    }
}
