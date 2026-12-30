//! Streaming provider contract.

use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::message::{Message, ProviderReplay, TokenUsage};
use crate::tool::ToolDefinition;

/// HTTP statuses (and 529 overload) the provider retry policy may retry.
pub const RETRYABLE_STATUSES: [u16; 5] = [429, 500, 502, 503, 529];

/// Normalized reasoning effort requested for a completion.
///
/// Ordered weakest → strongest: `Minimal` < `Low` < `Medium` < `High` < `XHigh` <
/// `Max`. The desktop exposes `Default` (no explicit effort, i.e. `None`)
/// plus the levels declared by the selected model.
///
/// `Persistent` is a separate opt-in variant on eligible Responses models.
/// The stable selection name is `persistent`. Only the provider adapter
/// translates this into the API's disabled reasoning effort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
    /// Extra-high reasoning (OpenAI-compatible wire value `xhigh`).
    #[serde(rename = "xhigh", alias = "x_high")]
    XHigh,
    /// Maximum reasoning (OpenAI-compatible wire value `max`).
    Max,
    /// Follow through within the existing turn, permission and cost limits.
    Persistent,
}

impl ReasoningEffort {
    /// Canonical lowercase selection name for config, IPC and saved chats.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Persistent => "persistent",
        }
    }

    /// Human-readable label used by the desktop variant picker.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Minimal => "Minimal",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::XHigh => "XHigh",
            Self::Max => "Max",
            Self::Persistent => "Persistent",
        }
    }

    /// Parse a selection name (`x_high` is accepted as an alias). Returns `None` for
    /// unknown values — `default` is handled by callers that accept it.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "minimal" => Some(Self::Minimal),
            "low" => Some(Self::Low),
            "medium" => Some(Self::Medium),
            "high" => Some(Self::High),
            "xhigh" | "x_high" => Some(Self::XHigh),
            "max" => Some(Self::Max),
            "persistent" => Some(Self::Persistent),
            _ => None,
        }
    }
}

/// Where a provider should attach an ephemeral prompt-cache marker.
///
/// The orchestrator computes these breakpoints (system prompt, last tool and
/// the two most recent conversation turns when `supports_caching = true`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum PromptCacheBreakpoint {
    SystemPrompt,
    Tool { index: usize },
    Message { message_id: Uuid, part_index: usize },
}

/// Everything a provider needs for one streaming completion call.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompletionRequest {
    pub model_id: String,
    pub system_prompt: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolDefinition>,
    pub max_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prompt_cache_breakpoints: Vec<PromptCacheBreakpoint>,
}

/// Processing tier reported by a native provider. A requested fast turn
/// may run at standard speed when the provider downgrades it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceTier {
    Standard,
    Fast,
}

/// Incremental provider output.
///
/// The final successful item must be `Done`; a stream that ends without
/// `Done` is truncated. Unknown provider events are ignored by adapters, never
/// surfaced as a decode error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum StreamChunk {
    TextDelta(String),
    ReasoningDelta(String),
    ReasoningSignature(String),
    /// Begin a distinct provider reasoning block even if the preceding block
    /// was also reasoning. Its signature covers only the following block.
    ReasoningBoundary,
    /// Effective processing tier for usage estimates.
    ServiceTier(ServiceTier),
    /// Complete, adapter-validated local state. Never published as a delta.
    ProviderReplay(ProviderReplay),
    ToolCallStart {
        call_id: String,
        name: String,
    },
    ToolCallArgsDelta {
        call_id: String,
        delta: String,
    },
    /// Withdraw a provisional call before Done. Discard its arguments without
    /// dispatching a tool or saving an unpaired call in the transcript.
    ToolCallDiscarded {
        call_id: String,
    },
    Usage(TokenUsage),
    /// Cumulative USD billed for this step, including an explicit zero. Only
    /// adapters with a verified billing route may emit this. Estimates and
    /// incremental component charges must never be sent as a total.
    ProviderCharge {
        usd: f64,
    },
    Done {
        stop_reason: String,
    },
}

/// Typed provider failures.
///
/// Retry semantics (enforced by each adapter):
/// * retry `429`, `500`, `502`, `503`, `529` up to **3 times** with
///   exponential backoff + jitter, honoring `Retry-After`;
/// * never retry `400`, `401`, `403`;
/// * never transparently retry after any chunk has already been yielded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("provider authentication failed: {message}")]
    Auth { message: String },
    #[error("provider rate limit: {message}")]
    RateLimited {
        message: String,
        retry_after: Option<Duration>,
    },
    #[error("provider HTTP {status}: {message}")]
    Http {
        status: u16,
        message: String,
        retry_after: Option<Duration>,
    },
    #[error("provider transport error: {message}")]
    Transport { message: String },
    #[error("provider response decode error: {message}")]
    Decode { message: String },
    #[error("provider stream error: {message}")]
    Stream { message: String },
    /// The provider rejected the entire output, including earlier complete tools.
    #[error("The provider could not satisfy the output schema (schema_enforcement_failed). The reply and all tool calls were discarded.")]
    SchemaEnforcementFailed,
    #[error("provider request cancelled")]
    Cancelled,
    #[error("provider does not support this request: {message}")]
    Unsupported { message: String },
    #[error("{0}")]
    Other(String),
}

impl ProviderError {
    /// Whether this HTTP status is in the retryable set.
    pub const fn is_retryable_status(status: u16) -> bool {
        matches!(status, 429 | 500 | 502 | 503 | 529)
    }

    /// Conservative retryability classification used by both adapters.
    pub const fn is_retryable(&self) -> bool {
        match self {
            ProviderError::RateLimited { .. } | ProviderError::Transport { .. } => true,
            ProviderError::Http { status, .. } => Self::is_retryable_status(*status),
            _ => false,
        }
    }

    /// Server-requested delay from an HTTP response, when present.
    pub const fn retry_after(&self) -> Option<Duration> {
        match self {
            ProviderError::RateLimited { retry_after, .. }
            | ProviderError::Http { retry_after, .. } => *retry_after,
            _ => None,
        }
    }

    /// HTTP status when the error came from an HTTP response.
    pub const fn status(&self) -> Option<u16> {
        match self {
            ProviderError::RateLimited { .. } => Some(429),
            ProviderError::Http { status, .. } => Some(*status),
            _ => None,
        }
    }
}

/// Boxed streaming result yielded by [`Provider::stream`].
pub type ProviderStream =
    Pin<Box<dyn Stream<Item = Result<StreamChunk, ProviderError>> + Send + 'static>>;

/// A scheduled pre-stream retry. The arguments are the 1-based retry number,
/// actual backoff and HTTP status if available. No response bodies, headers,
/// endpoints or credentials are included.
pub type RetryObserver = Arc<dyn Fn(u32, Duration, Option<u16>) + Send + Sync>;

/// One model provider adapter.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Stable provider name (matches `providers[].id` / kind).
    fn name(&self) -> &str;

    /// Start a streaming completion. Errors returned by this call happen
    /// before any chunk was yielded and may have been retried internally by
    /// the adapter. Once the stream yields an item, adapters must not retry
    /// silently; mid-stream failures surface as `Err` stream items.
    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError>;

    /// Open the foreground stream with optional progress reporting by the
    /// adapter. The default keeps the existing ordinary and premium routes.
    async fn stream_observed(
        &self,
        request: CompletionRequest,
        fast: bool,
        _on_retry: RetryObserver,
    ) -> Result<ProviderStream, ProviderError> {
        if fast {
            self.stream_fast(request).await
        } else {
            self.stream(request).await
        }
    }

    /// Constrain the final text of this one foreground request using a
    /// caller-reviewed JSON Schema. The schema is never a tool or a chat
    /// message. A provider that cannot express it must fail before sending
    /// anything. Callers also validate the final answer locally.
    async fn stream_structured(
        &self,
        _request: CompletionRequest,
        _fast: bool,
        _on_retry: RetryObserver,
        _schema: &serde_json::Value,
    ) -> Result<ProviderStream, ProviderError> {
        Err(ProviderError::Unsupported {
            message: "Structured answers are unavailable on this provider.".to_owned(),
        })
    }

    /// Optional recommended input window for automatic summaries on this
    /// route, including model aliases known only to the adapter. This is
    /// independent of prices and must not change hard request limits.
    fn preferred_compaction_window(&self, _model: &str) -> Option<u32> {
        None
    }

    /// Whether this route uses the named provider's public, direct pricing.
    /// A compatible protocol or model name alone cannot establish billing.
    /// Unknown routes use their configured catalog estimates.
    fn uses_direct_pricing(&self, _provider: &str) -> bool {
        false
    }

    /// This exact route can deliver PDF tool results directly. The runner
    /// also requires explicit native PDF input and tool support in the catalog.
    /// User file support alone does not opt a route in.
    fn supports_tool_documents(&self, _model: &str) -> bool {
        false
    }

    /// Recording input supported in live tool results on this exact route.
    /// User-prompt recordings and PDFs do not imply tool recording support.
    fn tool_recording_input(&self, _model: &str) -> Option<crate::RecordingInput> {
        None
    }

    /// Optional stateless compaction on this exact provider and model.
    /// A compatible protocol alone must never opt a route into this API.
    fn native_compactor(&self, _model: &str) -> Option<&dyn crate::agent::NativeCompactor> {
        None
    }

    /// True only for a verified endpoint, provider and model combination.
    fn supports_fast_mode(&self, _model: &str) -> bool {
        false
    }

    /// Opt in to premium processing for this request. Unsupported routes fail
    /// before sending a request. Ordinary completions always use [`Self::stream`].
    async fn stream_fast(
        &self,
        _request: CompletionRequest,
    ) -> Result<ProviderStream, ProviderError> {
        Err(ProviderError::Unsupported {
            message: "Fast mode is unavailable on this model and provider.".to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::ReasoningEffort;

    #[test]
    fn reasoning_effort_snake_case_wire_values_include_xhigh_and_max() {
        let pairs = [
            (ReasoningEffort::Minimal, "\"minimal\""),
            (ReasoningEffort::Low, "\"low\""),
            (ReasoningEffort::Medium, "\"medium\""),
            (ReasoningEffort::High, "\"high\""),
            (ReasoningEffort::XHigh, "\"xhigh\""),
            (ReasoningEffort::Max, "\"max\""),
            (ReasoningEffort::Persistent, "\"persistent\""),
        ];
        for (effort, expected) in pairs {
            assert_eq!(
                serde_json::to_string(&effort).expect("serialize effort"),
                expected
            );
            assert_eq!(
                serde_json::from_str::<ReasoningEffort>(expected).expect("deserialize effort"),
                effort
            );
            assert_eq!(effort.as_str(), expected.trim_matches('"'));
            assert_eq!(ReasoningEffort::parse(effort.as_str()), Some(effort));
        }
        // `x_high` is accepted as a lenient alias; labels match the picker.
        assert_eq!(
            serde_json::from_str::<ReasoningEffort>("\"x_high\"").expect("alias"),
            ReasoningEffort::XHigh
        );
        assert_eq!(ReasoningEffort::XHigh.label(), "XHigh");
        assert_eq!(ReasoningEffort::Max.label(), "Max");
        assert_eq!(ReasoningEffort::parse("default"), None);
        assert_eq!(ReasoningEffort::parse("extreme"), None);
    }
}
