//! Native Claude prefix checks. Keep normal requests cacheable and use
//! drop_block only for a confirmed, pre-stream conversation mismatch.

use super::{
    AnthropicProvider, PreparedRequest, WireBlock, WireThinking, MAX_ERROR_EXCERPT_BYTES,
    TITLES_BETA, UPDATES_BETA,
};
use serde::{Deserialize, Serialize};

const BETA: &str = "thinking-binding-controls-2026-08-01";
const WITH_UPDATES: &str =
    "thinking-binding-controls-2026-08-01,thinking-display-updates-2026-08-18";
const WITH_TITLES: &str = "thinking-binding-controls-2026-08-01,thinking-display-titles-2026-12-01";
const MISMATCH: &str = "The block is bound to a different conversation";

#[derive(Clone, Debug, Serialize)]
pub(super) struct BlockBinding {
    prefix_mismatch_behavior: &'static str,
}

// A mismatch is only safe to repair on a rejection alone. Extra fields
// can describe completed work, an output fragment, or a billed response.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rejection {
    #[serde(rename = "type")]
    kind: String,
    error: Detail,
    #[serde(rename = "request_id")]
    _request_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Detail {
    #[serde(rename = "type")]
    kind: String,
    message: String,
    details: Option<Details>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Details {
    error_code: Option<serde::de::IgnoredAny>,
}

fn supported(model: &str) -> bool {
    matches!(
        model,
        "claude-fable-5-1"
            | "claude-fable-5-2"
            | "claude-mythos-5-1"
            | "claude-mythos-5-2"
            | "claude-opus-5-5"
            | "claude-opus-5-6"
            | "claude-sonnet-5-5"
            | "claude-sonnet-5-6"
            | "claude-haiku-5-5"
    )
}

fn index(raw: &str) -> Option<usize> {
    let n = raw.parse::<usize>().ok()?;
    (n.to_string() == raw).then_some(n)
}

fn replay(block: &WireBlock) -> bool {
    // Both variants are created only after lowering checks the signature
    // or authenticates the opaque history for this credential and model.
    matches!(
        block,
        WireBlock::Thinking { .. } | WireBlock::RedactedThinking { .. }
    )
}

fn targets_replay(request: &PreparedRequest, message: &str) -> bool {
    let detail = if let Some(path) = message.strip_prefix("messages.") {
        let Some((position, detail)) = path.split_once(": ") else {
            return false;
        };
        let Some((row, block)) = position.split_once(".content.") else {
            return false;
        };
        let Some(row) = index(row).and_then(|i| request.body.messages.get(i)) else {
            return false;
        };
        if row.role != "assistant"
            || !index(block)
                .and_then(|i| row.content.get(i))
                .is_some_and(replay)
        {
            return false;
        }
        detail
    } else {
        if !request
            .body
            .messages
            .iter()
            .any(|row| row.role == "assistant" && row.content.iter().any(replay))
        {
            return false;
        }
        message
    };
    // This 400 has no dedicated error code. Anthropic only guarantees
    // the mismatch sentence, not the surrounding guidance.
    !detail.contains("messages.")
        && detail
            .split(". ")
            .any(|sentence| sentence.strip_suffix('.').unwrap_or(sentence) == MISMATCH)
}

pub(super) fn recover(
    provider: &AnthropicProvider,
    request: &mut PreparedRequest,
    excerpt: &str,
) -> bool {
    if !provider.is_direct()
        || matches!(provider.config.api_key.trim(), "" | "public")
        || !supported(&request.body.model)
        || excerpt.len() >= MAX_ERROR_EXCERPT_BYTES
        || excerpt.contains(char::REPLACEMENT_CHARACTER)
    {
        return false;
    }
    let Ok(rejection) = serde_json::from_str::<Rejection>(excerpt) else {
        return false;
    };
    if rejection.kind != "error"
        || rejection.error.kind != "invalid_request_error"
        || rejection
            .error
            .details
            .and_then(|detail| detail.error_code)
            .is_some()
        || !targets_replay(request, &rejection.error.message)
    {
        return false;
    }
    let beta = match request.beta_header {
        None => BETA,
        Some(TITLES_BETA) => WITH_TITLES,
        Some(UPDATES_BETA) => WITH_UPDATES,
        Some(_) => return false,
    };
    // Never enable thinking or replace its configuration. A second mismatch
    // on this request must terminate even if ordinary retry budget remains.
    let Some(WireThinking::Adaptive { block_binding, .. }) = &mut request.body.thinking else {
        return false;
    };
    if block_binding.is_some() {
        return false;
    }
    *block_binding = Some(BlockBinding {
        prefix_mismatch_behavior: "drop_block",
    });
    request.beta_header = Some(beta);
    true
}
