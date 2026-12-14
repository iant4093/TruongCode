//! Streaming provider contract.

use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use futures::Stream;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::message::{Message, TokenUsage};
use crate::tool::ToolDefinition;

/// HTTP statuses (and 529 overload) the provider retry policy may retry.
pub const RETRYABLE_STATUSES: [u16; 5] = [429, 500, 502, 503, 529];

/// Normalized reasoning effort requested for a completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Minimal,
    Low,
    Medium,
    High,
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
    ToolCallStart { call_id: String, name: String },
    ToolCallArgsDelta { call_id: String, delta: String },
    Usage(TokenUsage),
    Done { stop_reason: String },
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
}
