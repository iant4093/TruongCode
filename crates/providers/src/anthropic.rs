//! Anthropic Messages API streaming adapter (owned by T1.A1).
//!
//! [`AnthropicProvider`] speaks the native Anthropic Messages API over SSE:
//!
//! * converts [`CompletionRequest`] history into Anthropic `system` / `messages` / `tools`
//!   payloads, merges adjacent same-role messages and preserves extended-thinking signatures
//!   verbatim;
//! * applies caller-supplied prompt-cache breakpoints as `"cache_control": { "type": "ephemeral" }`;
//! * maps the SSE event stream into [`StreamChunk`]s, aggregating usage into a final `Usage`
//!   before the single terminal `Done`;
//! * retries retryable HTTP failures (429/500/502/503/529) and transport failures before the
//!   first chunk with exponential backoff plus jitter, honoring numeric `Retry-After` headers,
//!   and never retries once any chunk has been yielded.
//!
//! Empty `system_prompt` and empty `tools` lists are omitted from the wire body, and
//! `temperature` / `thinking` are only sent when the request sets them.
//!
//! # Extended thinking mapping
//!
//! On models supporting adaptive thinking, an explicit `reasoning_effort` selects
//! `thinking.type = "adaptive"` and `output_config.effort`. The model controls the
//! token budget. Leaving effort unset preserves the model's own thinking default.
//!
//! On older models, `reasoning_effort` maps to `thinking.budget_tokens`:
//! `Minimal` = 1024, `Low` = 2048, `Medium` = 4096, `High` = 8192, `XHigh` = 12000,
//! `Max` = 16000. The budget is clamped to `max_tokens - 1` so it is always strictly below
//! `max_tokens`. When `max_tokens` is too small to host the Anthropic minimum budget (1024),
//! the request fails with [`ProviderError::Unsupported`] instead of sending an invalid payload.
//! Only manual thinking requests (including replay on those models) carry the
//! `interleaved-thinking-2025-05-14` beta header.
//!
//! # Prompt-cache breakpoints
//!
//! Exactly the breakpoints in [`CompletionRequest::prompt_cache_breakpoints`] are applied:
//! `SystemPrompt` targets the last (and only) top-level `system` text block, `Tool { index }`
//! targets that entry of `tools`, and `Message { message_id, part_index }` targets the converted
//! block produced by `Message::parts[part_index]` of the message with that id. Out-of-range
//! indices and unknown message ids are ignored; no markers are invented when the list is empty.
//! `MessagePart::StepMeta` parts are orchestration telemetry, produce no block and are omitted.
//!
//! # Retry policy
//!
//! Production defaults live in [`RetryPolicy::default`]: up to 3 retries with exponential backoff
//! from 500 ms (capped at 8 s) plus jitter, honoring `Retry-After` below 15 minutes. Longer waits surface the HTTP error. Tests
//! shrink every delay through [`AnthropicProvider::with_retry_policy`].

mod binding;
mod iterations;
mod redacted;
mod tool_ids;
mod tool_updates;

use crate::response_error::{self, Media};
#[cfg(test)]
use crate::timeout::parse_retry_after;
use crate::timeout::{
    http_client, response_retry_after, retry_veto, should_retry, ProviderTimeouts,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::pin::Pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::stream_limits::{self, ReadError};
use async_trait::async_trait;
use eventsource_stream::{Event, EventStreamError, Eventsource};
use futures::{Stream, StreamExt};
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use opencode_core::document::PDF_MEDIA_TYPE;
use opencode_core::image::ALLOWED_IMAGE_TYPES;
use opencode_core::message::{Message, MessagePart, Role, TokenUsage, ToolResultImage};
use opencode_core::provider::{
    CompletionRequest, PromptCacheBreakpoint, Provider, ProviderError, ProviderStream,
    ReasoningEffort, RetryObserver, ServiceTier, StreamChunk,
};

/// Value of the `anthropic-version` header.
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Path appended to the configured base URL.
const MESSAGES_PATH: &str = "/v1/messages";
/// Beta flag required for interleaved / extended thinking.
const INTERLEAVED_THINKING_BETA: &str = "interleaved-thinking-2025-05-14";
const UPDATES_BETA: &str = "thinking-display-updates-2026-08-18";
const TITLES_BETA: &str = "thinking-display-titles-2026-12-01";
/// Anthropic's minimum `thinking.budget_tokens`.
const MIN_THINKING_BUDGET: u32 = 1024;
/// How much of an error response body is read before giving up on the rest.
const MAX_ERROR_EXCERPT_BYTES: usize = 2048;
/// Upper bound for a human-readable error message excerpt.
const MAX_ERROR_MESSAGE_CHARS: usize = 512;
/// Placeholder used when redacting the API key from an error message.
const REDACTED: &str = "[redacted]";

/// Connection settings for [`AnthropicProvider`].
#[derive(Clone)]
pub struct AnthropicConfig {
    /// Base URL of the Anthropic-compatible endpoint (for example `https://api.anthropic.com`).
    /// A trailing `/` is ignored; the adapter posts to `{base_url}/v1/messages`.
    pub base_url: String,
    /// API key sent in the `x-api-key` header. Never written to logs or error messages.
    pub api_key: String,
}

impl AnthropicConfig {
    /// Convenience constructor for the two required fields.
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
        }
    }
}

impl fmt::Debug for AnthropicConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AnthropicConfig")
            .field("base_url", &REDACTED)
            .field("api_key", &REDACTED)
            .finish()
    }
}

/// Retry/backoff configuration for [`AnthropicProvider`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Maximum number of retries after the first attempt (3 means 4 attempts in total).
    pub max_retries: u32,
    /// Base delay of the exponential backoff; retry `n` waits `base_delay * 2^n` plus jitter.
    pub base_delay: Duration,
    /// Upper bound for the locally computed exponential backoff (jitter included).
    pub max_delay: Duration,
    /// Upper bound applied to a server-supplied `Retry-After` delay.
    pub max_retry_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
            max_retry_after: crate::timeout::MAX_RETRY_AFTER,
        }
    }
}

/// Native Anthropic Messages API streaming provider.
pub struct AnthropicProvider {
    tool_history: crate::tool_updates::History,
    thinking_titles: bool,
    thinking_updates: bool,
    config: AnthropicConfig,
    provider_id: Option<String>,
    check_pdf_attachments: bool,
    api: Option<opencode_core::model::ProviderApi>,
    retry: RetryPolicy,
    client: Result<reqwest::Client, ProviderError>,
    timeouts: ProviderTimeouts,
}

impl AnthropicProvider {
    /// Create a provider with production retry defaults.
    pub fn new(config: AnthropicConfig) -> Self {
        Self::with_tls_roots(config, Vec::new())
    }

    /// Use host-provided extra certificate roots alongside platform trust.
    /// Only the embedding application may choose them.
    pub fn with_tls_roots(config: AnthropicConfig, roots: Vec<reqwest::Certificate>) -> Self {
        Self {
            config,
            provider_id: None,
            check_pdf_attachments: false,
            api: None,
            tool_history: Default::default(),
            thinking_titles: false,
            thinking_updates: false,
            retry: RetryPolicy::default(),
            client: http_client(roots),
            timeouts: ProviderTimeouts::default(),
        }
    }

    /// Opt into progress titles for existing adaptive thinking requests.
    /// Never enable thinking or change effort just to obtain a title.
    pub fn with_thinking_titles(mut self, enabled: bool) -> Self {
        self.thinking_titles = enabled;
        self
    }

    /// Request just progress notes between tool calls on supported direct
    /// Claude models. On other routes the configured display is unchanged.
    pub fn with_thinking_updates(mut self, enabled: bool) -> Self {
        self.thinking_updates = enabled;
        self
    }

    /// Use the specified inference path and codec independently of the URL suffix.
    pub fn with_api_override(mut self, api: Option<&opencode_core::model::ProviderApi>) -> Self {
        self.api = api.cloned();
        self
    }

    /// Replace incomplete user PDFs on each request, including attachments
    /// replayed from saved sessions. Raw transport clients can instead handle
    /// invalid files themselves before constructing their request.
    pub fn with_pdf_preflight(mut self) -> Self {
        self.check_pdf_attachments = true;
        self
    }

    /// Identify the selected catalog entry. Premium processing is available
    /// only for the official provider on its native Messages endpoint.
    pub fn with_provider_id(mut self, id: &str) -> Self {
        self.provider_id = Some(id.to_owned());
        self
    }

    /// Override the response header, error body and stream inactivity limits.
    /// Each limit must be positive. A zero limit fails before any request.
    pub fn with_timeouts(mut self, timeouts: ProviderTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Replace the retry/backoff policy (tests use millisecond delays).
    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// The active retry policy.
    pub fn retry_policy(&self) -> &RetryPolicy {
        &self.retry
    }

    async fn send_with_retry(
        &self,
        prepared: &mut PreparedRequest,
        on_retry: Option<&RetryObserver>,
    ) -> Result<reqwest::Response, ProviderError> {
        let client = self.client.as_ref().map_err(Clone::clone)?;
        let key = crate::timeout::api_key_header(&self.config.api_key)?;
        let build = |prepared: &PreparedRequest| -> Result<reqwest::RequestBuilder, ProviderError> {
            let mut post = client
                .post(&prepared.url)
                .header("x-api-key", key.clone())
                .header("anthropic-version", ANTHROPIC_VERSION)
                .header("content-type", "application/json")
                .header("accept", "text/event-stream")
                .body(prepared.encode()?);
            if let Some(beta) = prepared.betas().as_deref() {
                post = post.header("anthropic-beta", beta);
            }
            Ok(post)
        };
        let mut post = build(prepared)?;
        let mut retries_used: u32 = 0;
        loop {
            let mut repaired = false;
            let request = crate::timeout::buffered_attempt(&post)?;
            let error = match self.timeouts.wait_for_headers(request.send()).await? {
                Ok(response) if response.status().is_success() => return Ok(response),
                Ok(response) => {
                    let status = response.status().as_u16();
                    if response.status().is_redirection() {
                        return Err(ProviderError::Http {
                            status,
                            message: "Provider redirect refused. Configure the final API endpoint directly."
                                .into(),
                            retry_after: None,
                        });
                    }
                    let retry_after = response_retry_after(response.headers());
                    let veto = retry_veto(response.headers());
                    let excerpt = self.timeouts.read_error(read_error_excerpt(response)).await;
                    if status == 429 {
                        if let Some(message) = response_error::quota_from_body(&excerpt) {
                            return Err(ProviderError::Other(format!("HTTP 429: {message}")));
                        }
                    }
                    if status == 400
                        && !veto
                        && retries_used < self.retry.max_retries
                        && retry_after.is_none_or(|delay| delay < crate::timeout::MAX_RETRY_AFTER)
                        && binding::recover(self, prepared, &excerpt)
                    {
                        // An approved replay repair changes both the wire
                        // body and its beta header. Never reuse the old pair.
                        post = build(prepared)?;
                        repaired = true;
                    }
                    let detail = if prepared.private || excerpt.contains("redacted_thinking") {
                        // Keep input-limit classification without echoing a
                        // fragment of the body or opaque block in diagnostics.
                        let safe = response_error::input_limit(status, &excerpt)
                            .map(|limit| limit.diagnostic())
                            .or_else(|| response_error::rejection(status, &excerpt))
                            .unwrap_or(match status {
                                401 | 403 => "Check the Anthropic profile and API key.",
                                429 => "Anthropic rate limit reached.",
                                _ => "Anthropic rejected the request.",
                            });
                        response_error::with_media_count(safe, &excerpt)
                    } else {
                        excerpt
                    };
                    let error = map_http_error(status, &detail, retry_after, &self.config.api_key);
                    if veto {
                        return Err(crate::timeout::veto_repair(error));
                    }
                    error
                }
                Err(error) => crate::timeout::send_error(error, |error| {
                    if prepared.private {
                        "Anthropic request failed before a response was received.".into()
                    } else {
                        redact_secret(&transport_message(&error), &self.config.api_key)
                    }
                }),
            };

            if (!repaired && !should_retry(&error)) || retries_used >= self.retry.max_retries {
                return Err(error);
            }
            let delay = retry_delay(&self.retry, retries_used, error.retry_after());
            retries_used += 1;
            if let Some(notify) = on_retry {
                notify(retries_used, delay, error.status());
            }
            tokio::time::sleep(delay).await;
        }
    }
}

impl fmt::Debug for AnthropicProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AnthropicProvider")
            .field("config", &self.config)
            .field("retry", &self.retry)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn name(&self) -> &str {
        "anthropic"
    }

    async fn stream(&self, request: CompletionRequest) -> Result<ProviderStream, ProviderError> {
        self.stream_request(request, false, None, None).await
    }

    async fn stream_observed(
        &self,
        request: CompletionRequest,
        fast: bool,
        on_retry: RetryObserver,
    ) -> Result<ProviderStream, ProviderError> {
        self.stream_request(request, fast, Some(&on_retry), None)
            .await
    }

    async fn stream_structured(
        &self,
        request: CompletionRequest,
        fast: bool,
        on_retry: RetryObserver,
        schema: &Value,
    ) -> Result<ProviderStream, ProviderError> {
        self.stream_request(request, fast, Some(&on_retry), Some(schema))
            .await
    }

    fn supports_tool_documents(&self, model: &str) -> bool {
        self.is_direct()
            && model.starts_with("claude-")
            && !matches!(self.config.api_key.trim(), "" | "public")
    }

    fn preferred_compaction_window(&self, model: &str) -> Option<u32> {
        crate::context_window::preferred(model)
    }

    fn uses_direct_pricing(&self, provider: &str) -> bool {
        provider == "anthropic" && self.is_direct()
    }

    fn supports_fast_mode(&self, model: &str) -> bool {
        self.api.is_none()
            && crate::fast::eligible(
                opencode_core::ProviderKind::Anthropic,
                self.provider_id.as_deref().unwrap_or_default(),
                &self.config.base_url,
                model,
            )
    }

    async fn stream_fast(
        &self,
        request: CompletionRequest,
    ) -> Result<ProviderStream, ProviderError> {
        self.stream_request(request, true, None, None).await
    }
}

impl AnthropicProvider {
    fn is_direct(&self) -> bool {
        self.api.is_none()
            && self.provider_id.as_deref() == Some("anthropic")
            && matches!(
                self.config.base_url.as_str(),
                "https://api.anthropic.com" | "https://api.anthropic.com/"
            )
    }

    fn prepare(
        &self,
        request: &CompletionRequest,
        fast: bool,
    ) -> Result<(PreparedRequest, bool), ProviderError> {
        crate::tool_documents::check(self, request)?;
        let eligible = self.supports_fast_mode(&request.model_id);
        if fast {
            crate::fast::require_eligible(eligible)?;
        }
        let scope = self
            .api
            .is_none()
            .then(|| redacted::Scope::new(self.provider_id.as_deref(), &self.config, request))
            .flatten();
        let mut prepared = PreparedRequest::build_scoped(&self.config, request, scope)?;
        if let Some(api) = &self.api {
            if !matches!(api, opencode_core::model::ProviderApi::Messages(_)) {
                return Err(crate::api_path::invalid());
            }
            prepared.url = crate::api_path::endpoint(&self.config.base_url, api)?;
        }
        // Select at most one beta. A signed block with no visible text
        // still belongs to the conversation, so leave replay untouched.
        if self.is_direct() {
            if let Some(WireThinking::Adaptive { display, .. }) = &mut prepared.body.thinking {
                if self.thinking_updates && supports_progress_updates(&request.model_id) {
                    *display = "updates";
                    prepared.beta_header = Some(UPDATES_BETA);
                } else if self.thinking_titles {
                    *display = "titles";
                    prepared.beta_header = Some(TITLES_BETA);
                }
            }
        }
        // Fable 5.2 and eligible Opus models accept speed without a beta
        // header. Anthropic's service_tier field controls a different feature.
        prepared.body.speed = fast.then_some("fast");
        Ok((prepared, eligible))
    }

    async fn stream_request(
        &self,
        mut request: CompletionRequest,
        fast: bool,
        on_retry: Option<&RetryObserver>,
        schema: Option<&Value>,
    ) -> Result<ProviderStream, ProviderError> {
        self.timeouts.validate()?;
        crate::tool_ids::across_models(&mut request)?;
        if self.check_pdf_attachments {
            crate::pdf::project(&mut request.messages);
        }
        let (mut prepared, report_speed) = self.prepare(&request, fast)?;
        if let Some(schema) = schema {
            prepared
                .body
                .output_config
                .get_or_insert_with(WireOutputConfig::default)
                .format = Some(serde_json::json!({"type":"json_schema","schema":schema}));
            // HTTP and SSE diagnostics may quote the submitted schema.
            prepared.private = true;
        }
        let tool_plan = self
            .stage_tool_additions(&request, &mut prepared)
            .map(Box::new);
        // Capture owns the validated anchor. A binding repair may only
        // adjust output settings and cannot change that anchor.
        let capture = prepared
            .scope
            .as_ref()
            .and_then(|scope| redacted::Capture::new(scope, request.messages.last()?));
        drop(request);
        let response = self.send_with_retry(&mut prepared, on_retry).await?;
        let stream = self.timeouts.guard_stream(stream_limits::decode_sse(
            stream_limits::reusable(&response),
            Box::pin(response.bytes_stream()),
            |body| {
                scoped_stream(
                    Box::pin(
                        stream_limits::event_lines(body, stream_limits::MAX_EVENT).eventsource(),
                    ),
                    &self.config.api_key,
                    report_speed,
                    capture,
                    prepared.private,
                    self.is_direct(),
                )
            },
        ));
        Ok(self.tool_history.watch(stream, tool_plan))
    }
}

// =============================================================================
// Wire request lowering
// =============================================================================

#[derive(Debug)]
struct PreparedRequest {
    url: String,
    beta_header: Option<&'static str>,
    body: WireRequest,
    scope: Option<redacted::Scope>,
    private: bool,
}

impl PreparedRequest {
    fn encode(&self) -> Result<Vec<u8>, ProviderError> {
        serde_json::to_vec(&self.body).map_err(|error| {
            ProviderError::Other(format!("failed to encode anthropic request: {error}"))
        })
    }

    #[cfg(test)]
    fn build(config: &AnthropicConfig, request: &CompletionRequest) -> Result<Self, ProviderError> {
        Self::build_scoped(config, request, None)
    }

    fn build_scoped(
        config: &AnthropicConfig,
        request: &CompletionRequest,
        scope: Option<redacted::Scope>,
    ) -> Result<Self, ProviderError> {
        if Media::has_recording(request) {
            return Err(ProviderError::Unsupported {
                message: "This Anthropic endpoint cannot accept audio or video files.".into(),
            });
        }
        let adaptive = AdaptiveModel::from_id(&request.model_id);
        let (thinking, output_config) = match (adaptive, request.reasoning_effort) {
            (_, Some(ReasoningEffort::Persistent)) => return Err(persistent_unsupported()),
            (Some(model), Some(effort)) => (
                Some(WireThinking::Adaptive {
                    display: "summarized",
                    block_binding: None,
                }),
                Some(WireOutputConfig {
                    effort: Some(model.effort(effort)),
                    format: None,
                }),
            ),
            (None, Some(effort)) => (
                Some(WireThinking::Enabled {
                    budget_tokens: thinking_budget(effort, request.max_tokens)?,
                }),
                None,
            ),
            (_, None) => (None, None),
        };
        // Claude 4.7+ always rejects non-default sampling parameters. Older
        // models also reject them while thinking is enabled.
        let temperature = if adaptive == Some(AdaptiveModel::Modern) || thinking.is_some() {
            None
        } else {
            request.temperature
        };

        let system_cached = request
            .prompt_cache_breakpoints
            .iter()
            .any(|breakpoint| matches!(breakpoint, PromptCacheBreakpoint::SystemPrompt));
        let system = if request.system_prompt.is_empty() {
            None
        } else {
            Some(vec![WireBlock::Text {
                text: request.system_prompt.clone(),
                cache_control: system_cached.then_some(EPHEMERAL),
            }])
        };

        let cached_tool_indices: Vec<usize> = request
            .prompt_cache_breakpoints
            .iter()
            .filter_map(|breakpoint| match breakpoint {
                PromptCacheBreakpoint::Tool { index } => Some(*index),
                _ => None,
            })
            .collect();
        let tools: Vec<WireTool> = request
            .tools
            .iter()
            .enumerate()
            .map(|(index, tool)| WireTool {
                name: tool.name.clone(),
                description: tool.description.clone(),
                input_schema: tool.parameters.clone(),
                cache_control: cached_tool_indices.contains(&index).then_some(EPHEMERAL),
            })
            .collect();

        let mut message_breakpoints: HashMap<Uuid, Vec<usize>> = HashMap::new();
        for breakpoint in &request.prompt_cache_breakpoints {
            if let PromptCacheBreakpoint::Message {
                message_id,
                part_index,
            } = breakpoint
            {
                message_breakpoints
                    .entry(*message_id)
                    .or_default()
                    .push(*part_index);
            }
        }
        let mut messages = build_wire_messages(
            &request.messages,
            &message_breakpoints,
            adaptive.is_some(),
            scope.as_ref(),
        );
        tool_ids::normalize(&mut messages)?;
        if messages.is_empty() {
            return Err(ProviderError::Unsupported {
                message: "anthropic request requires at least one non-empty message".to_owned(),
            });
        }

        let replays_reasoning = messages
            .iter()
            .flat_map(|message| &message.content)
            .any(|block| {
                matches!(
                    block,
                    WireBlock::RedactedThinking { .. } | WireBlock::Thinking { .. }
                )
            });
        let beta_header = (adaptive.is_none() && (thinking.is_some() || replays_reasoning))
            .then_some(INTERLEAVED_THINKING_BETA);
        let base_url = config.base_url.trim_end_matches('/');
        Ok(Self {
            scope,
            // Suppress provider echoes of signatures, opaque blocks and media.
            // Media alone must never enable the interleaved thinking beta.
            private: replays_reasoning || Media::in_request(request) != Media::None,
            url: format!("{base_url}{MESSAGES_PATH}"),
            beta_header,
            body: WireRequest {
                model: request.model_id.clone(),
                stream: true,
                speed: None,
                max_tokens: request.max_tokens,
                system,
                messages,
                tools,
                temperature,
                thinking,
                output_config,
            },
        })
    }
}

#[derive(Debug, Serialize)]
struct WireRequest {
    model: String,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed: Option<&'static str>,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<Vec<WireBlock>>,
    messages: Vec<WireMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<WireTool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<WireThinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<WireOutputConfig>,
}

#[derive(Debug, Clone, Serialize)]
struct WireMessage {
    role: &'static str,
    content: Vec<WireBlock>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireBlock {
    ToolAddition {
        tool: Box<tool_updates::InlineDefinition>,
    },
    Text {
        text: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    Thinking {
        thinking: String,
        signature: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    RedactedThinking {
        data: redacted::Opaque,
    },
    ToolUse {
        id: String,
        name: String,
        input: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    ToolResult {
        tool_use_id: String,
        /// T75: a plain string for text-only results (the historical wire
        /// shape) or an array of text/image blocks when the tool attached
        /// images.
        content: ToolResultContent,
        is_error: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    Image {
        source: WireImageSource,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
    /// T115: a base64 PDF document block. The wire shape is exactly
    /// `{"type":"document","source":{"type":"base64","media_type":"application/pdf","data":"..."}}`
    /// (no unsupported extra fields such as a title); a cache marker rides on
    /// the block itself when a caller explicitly marks the document part.
    Document {
        source: WireDocumentSource,
        #[serde(skip_serializing_if = "Option::is_none")]
        cache_control: Option<CacheControl>,
    },
}

/// `tool_result.content` is either a plain string (text-only results keep the
/// exact previous wire shape) or ordered text, images and PDFs.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
enum ToolResultContent {
    Text(String),
    Blocks(Vec<ToolResultBlock>),
}

/// One native content block. Cache control stays on the enclosing result.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ToolResultBlock {
    Text { text: String },
    Image { source: WireImageSource },
    Document { source: WireDocumentSource },
}

/// Build the `tool_result.content` value for one canonical tool result: a
/// plain text for a text-only result, otherwise ordered native blocks.
fn tool_result_content(
    output: &str,
    images: &[ToolResultImage],
    documents: &[opencode_core::agent::DocumentAttachment],
) -> ToolResultContent {
    if images.is_empty() && documents.is_empty() {
        return ToolResultContent::Text(output.to_owned());
    }
    let mut blocks = Vec::with_capacity(images.len() + documents.len() + 1);
    if !output.is_empty() {
        blocks.push(ToolResultBlock::Text {
            text: output.to_owned(),
        });
    }
    for image in images {
        blocks.push(ToolResultBlock::Image {
            source: WireImageSource::base64(&image.media_type, &image.data),
        });
    }
    for file in documents {
        blocks.push(ToolResultBlock::Document {
            source: WireDocumentSource::pdf(&file.data),
        });
    }
    ToolResultContent::Blocks(blocks)
}

#[derive(Debug, Clone, Serialize)]
struct WireImageSource {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: String,
    data: String,
}

impl WireImageSource {
    fn base64(media_type: &str, data: &str) -> Self {
        // Anthropic expects the canonical spelling even for case-insensitive
        // MIME types restored from history. Don't reinterpret unknown types.
        let media_type = ALLOWED_IMAGE_TYPES
            .into_iter()
            .find(|kind| kind.eq_ignore_ascii_case(media_type))
            .unwrap_or(media_type);
        Self {
            kind: "base64",
            media_type: media_type.to_owned(),
            data: data.to_owned(),
        }
    }
}

/// Anthropic's base64 PDF source (`Base64PDFSource` in the SDK): always
/// `application/pdf`, never an arbitrary caller-supplied media type.
#[derive(Debug, Clone, Serialize)]
struct WireDocumentSource {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: &'static str,
    data: String,
}

impl WireDocumentSource {
    fn pdf(data: &str) -> Self {
        Self {
            kind: "base64",
            media_type: PDF_MEDIA_TYPE,
            data: data.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
struct CacheControl {
    #[serde(rename = "type")]
    kind: &'static str,
}

const EPHEMERAL: CacheControl = CacheControl { kind: "ephemeral" };

#[derive(Debug, Clone, Serialize)]
struct WireTool {
    name: String,
    description: String,
    input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<CacheControl>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireThinking {
    Enabled {
        budget_tokens: u32,
    },
    Adaptive {
        display: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        block_binding: Option<binding::BlockBinding>,
    },
}

#[derive(Debug, Default, Serialize)]
struct WireOutputConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<Value>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AdaptiveModel {
    Claude46,
    Modern,
}

impl AdaptiveModel {
    // Match native model IDs exactly. A custom deployment containing a Claude
    // name can expose a different wire contract.
    fn from_id(id: &str) -> Option<Self> {
        match id {
            "claude-opus-4-6" | "claude-sonnet-4-6" => Some(Self::Claude46),
            "claude-opus-4-7" | "claude-opus-4-8" | "claude-opus-5" | "claude-opus-5-5"
            | "claude-opus-5-6" | "claude-sonnet-5" | "claude-sonnet-5-5" | "claude-sonnet-5-6"
            | "claude-haiku-5-5" | "claude-fable-5" | "claude-fable-5-1" | "claude-fable-5-2"
            | "claude-mythos-5" | "claude-mythos-5-1" | "claude-mythos-5-2" => Some(Self::Modern),
            _ => None,
        }
    }

    fn effort(self, effort: ReasoningEffort) -> ReasoningEffort {
        match effort {
            ReasoningEffort::Minimal => ReasoningEffort::Low,
            // 4.6 offers high and max, but no xhigh. Avoid silently opting
            // into unconstrained maximum effort.
            ReasoningEffort::XHigh if self == Self::Claude46 => ReasoningEffort::High,
            _ => effort,
        }
    }
}

// Other Claude models may put notes directly in answer text. Match
// native IDs exactly, even if a custom name looks like a recent model.
// https://platform.claude.com/docs/en/build-with-claude/thinking/progress-updates/reference
fn supports_progress_updates(model: &str) -> bool {
    matches!(
        model,
        "claude-fable-5"
            | "claude-fable-5-1"
            | "claude-fable-5-2"
            | "claude-mythos-5-1"
            | "claude-mythos-5-2"
            | "claude-opus-5-5"
            | "claude-opus-5-6"
            | "claude-sonnet-5-5"
            | "claude-sonnet-5-6"
    )
}

fn persistent_unsupported() -> ProviderError {
    ProviderError::Unsupported {
        message: "Persistent requires a compatible Responses endpoint.".into(),
    }
}

/// Deterministic mapping from [`ReasoningEffort`] to a valid Anthropic thinking budget.
///
/// Anthropic requires `1024 <= budget_tokens < max_tokens`; budgets that would violate the
/// upper bound are clamped to `max_tokens - 1`, and requests that cannot host the minimum are
/// rejected with [`ProviderError::Unsupported`] rather than emitting an invalid payload.
fn thinking_budget(effort: ReasoningEffort, max_tokens: u32) -> Result<u32, ProviderError> {
    let desired = match effort {
        ReasoningEffort::Minimal => 1_024,
        ReasoningEffort::Low => 2_048,
        ReasoningEffort::Medium => 4_096,
        ReasoningEffort::High => 8_192,
        ReasoningEffort::XHigh => 12_000,
        ReasoningEffort::Max => 16_000,
        ReasoningEffort::Persistent => return Err(persistent_unsupported()),
    };
    let budget = desired.min(max_tokens.saturating_sub(1));
    if budget < MIN_THINKING_BUDGET {
        return Err(ProviderError::Unsupported {
            message: format!(
                "anthropic extended thinking requires max_tokens >= {} (got {max_tokens})",
                MIN_THINKING_BUDGET + 1
            ),
        });
    }
    Ok(budget)
}

/// Convert canonical history into alternating Anthropic `messages`.
///
/// `breakpoints` maps a message id to the indices of `Message::parts` that requested an
/// ephemeral cache marker. Adjacent same-role results are merged while building, so the output
/// always alternates roles.
fn build_wire_messages(
    messages: &[Message],
    breakpoints: &HashMap<Uuid, Vec<usize>>,
    adaptive: bool,
    scope: Option<&redacted::Scope>,
) -> Vec<WireMessage> {
    let mut converted: Vec<WireMessage> = Vec::new();
    for (position, message) in messages.iter().enumerate() {
        let marked_parts = breakpoints.get(&message.id);
        let is_marked = |index: usize| marked_parts.is_some_and(|indices| indices.contains(&index));
        match message.role {
            Role::Assistant => {
                let mut hidden = scope
                    .and_then(|scope| {
                        scope.restore(messages.get(position.checked_sub(1)?)?, message)
                    })
                    .unwrap_or_default()
                    .into_iter()
                    .peekable();
                let authenticated = hidden.peek().is_some();
                // Signed blocks accompanying private metadata belong to the
                // same authenticated transcript. Legacy signed-only turns
                // retain their original replay and manual ordering rules.
                let allow_signed = authenticated
                    || !message
                        .parts
                        .iter()
                        .any(|part| matches!(part, MessagePart::ProviderReplay(_)));
                let mut manual_thinking = Vec::new();
                let mut content = Vec::new();
                let mut tool_results = Vec::new();
                for (index, part) in message.parts.iter().enumerate() {
                    let cache_control = is_marked(index).then_some(EPHEMERAL);
                    // Replay blocks at their native positions, including
                    // between coalesced text fragments. Only the final text
                    // fragment may inherit a cache breakpoint.
                    let mut start = 0;
                    while let Some(block) = hidden.next_if(|block| block.part == index) {
                        if let MessagePart::Text { text } = part {
                            if let Some(prefix) =
                                text.get(start..block.offset).filter(|s| !s.is_empty())
                            {
                                content.push(WireBlock::Text {
                                    text: prefix.into(),
                                    cache_control: cache_control
                                        .filter(|_| block.offset == text.len()),
                                });
                            }
                            start = block.offset;
                        }
                        content.push(WireBlock::RedactedThinking { data: block.data });
                    }
                    match part {
                        MessagePart::Reasoning {
                            text,
                            signature: Some(signature),
                        } if allow_signed && !signature.trim().is_empty() => {
                            let block = WireBlock::Thinking {
                                thinking: text.clone(),
                                // Replay the signature verbatim; never trim or normalize it.
                                signature: signature.clone(),
                                cache_control,
                            };
                            if adaptive || authenticated {
                                content.push(block);
                            } else {
                                manual_thinking.push(block);
                            }
                        }
                        // Unfinished thinking and summaries from other
                        // providers have no replayable Anthropic signature.
                        MessagePart::Reasoning { .. } => {}
                        MessagePart::Text { text } => {
                            if start == 0 || start < text.len() {
                                content.push(WireBlock::Text {
                                    text: text.get(start..).unwrap_or(text).into(),
                                    cache_control,
                                });
                            }
                        }
                        MessagePart::ToolCall {
                            call_id,
                            name,
                            arguments,
                        } => content.push(WireBlock::ToolUse {
                            id: call_id.clone(),
                            name: name.clone(),
                            // The runner records an omitted input as null. A
                            // Messages tool_use always carries an input object.
                            input: if arguments.is_null() {
                                serde_json::json!({})
                            } else {
                                arguments.clone()
                            },
                            cache_control,
                        }),
                        MessagePart::ToolResult {
                            call_id,
                            output,
                            is_error,
                            images,
                            documents,
                            ..
                        } => tool_results.push(WireBlock::ToolResult {
                            tool_use_id: call_id.clone(),
                            content: tool_result_content(output, images, documents),
                            is_error: *is_error,
                            cache_control,
                        }),
                        MessagePart::Compaction { summary, .. } => content.push(WireBlock::Text {
                            text: summary.clone(),
                            cache_control,
                        }),
                        // Images are only valid in user messages; skip any stray
                        // image persisted on an assistant turn rather than
                        // sending an invalid assistant block.
                        MessagePart::Image { .. } => {}
                        // T115: documents are valid only in user messages too.
                        MessagePart::Document { .. } | MessagePart::Recording { .. } => {}
                        MessagePart::StepMeta { .. } | MessagePart::ProviderReplay(_) => {}
                    }
                }
                push_wire_message(
                    &mut converted,
                    "assistant",
                    manual_thinking.into_iter().chain(content).collect(),
                );
                push_wire_message(&mut converted, "user", tool_results);
            }
            Role::User | Role::Tool | Role::System => {
                // Images are valid only on user turns. A stray image persisted
                // on a tool/system row is skipped rather than emitting an image
                // block where Anthropic does not accept one.
                let is_user = matches!(message.role, Role::User);
                let mut content = Vec::new();
                for (index, part) in message.parts.iter().enumerate() {
                    let cache_control = is_marked(index).then_some(EPHEMERAL);
                    match part {
                        MessagePart::Text { text } => content.push(WireBlock::Text {
                            text: text.clone(),
                            cache_control,
                        }),
                        MessagePart::Compaction { summary, .. } => content.push(WireBlock::Text {
                            text: summary.clone(),
                            cache_control,
                        }),
                        MessagePart::Image {
                            media_type, data, ..
                        } => {
                            if is_user {
                                content.push(WireBlock::Image {
                                    source: WireImageSource::base64(media_type, data),
                                    cache_control,
                                });
                            }
                        }
                        // Rejected by build_scoped before conversion.
                        MessagePart::Recording { .. } => {}
                        MessagePart::Document {
                            media_type, data, ..
                        } => {
                            // Documents are valid only on user turns and only
                            // `application/pdf` is accepted by Anthropic (and by
                            // the T115 contract); skip anything else rather than
                            // emitting an invalid block.
                            if is_user && media_type.trim().eq_ignore_ascii_case(PDF_MEDIA_TYPE) {
                                content.push(WireBlock::Document {
                                    source: WireDocumentSource::pdf(data),
                                    cache_control,
                                });
                            }
                        }
                        MessagePart::ToolResult {
                            call_id,
                            output,
                            is_error,
                            images,
                            documents,
                            ..
                        } => content.push(WireBlock::ToolResult {
                            tool_use_id: call_id.clone(),
                            content: tool_result_content(output, images, documents),
                            is_error: *is_error,
                            cache_control,
                        }),
                        // Anthropic only accepts thinking blocks in assistant turns, and
                        // orchestration telemetry never goes on the wire.
                        MessagePart::Reasoning { .. }
                        | MessagePart::ToolCall { .. }
                        | MessagePart::StepMeta { .. }
                        | MessagePart::ProviderReplay(_) => {}
                    }
                }
                push_wire_message(&mut converted, "user", content);
            }
        }
    }
    converted
}

fn push_wire_message(converted: &mut Vec<WireMessage>, role: &'static str, blocks: Vec<WireBlock>) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = converted.last_mut() {
        if last.role == role {
            last.content.extend(blocks);
            return;
        }
    }
    converted.push(WireMessage {
        role,
        content: blocks,
    });
}

// =============================================================================
// SSE stream -> StreamChunk state machine
// =============================================================================

type BoxedEventStream =
    Pin<Box<dyn Stream<Item = Result<Event, EventStreamError<ReadError>>> + Send>>;

/// A native Messages block index identifies one block for the entire
/// message, including after its stop. A tool id also identifies one call.
/// Remember only sparse indices and ids, never argument fragments.
#[derive(Default)]
struct DirectBlocks {
    is_tool: HashMap<usize, bool>,
    call_ids: HashSet<String>,
}

impl DirectBlocks {
    fn accept(&mut self, index: Option<usize>, block: &StartBlock, after_stop: bool) -> bool {
        let tool = match block.block_type.as_str() {
            "tool_use" => true,
            "text" | "thinking" | "redacted_thinking" | "server_tool_use" => false,
            _ => return true, // Unknown future block types stay ignorable.
        };
        let Some(index) = index else {
            return !tool;
        };
        if let Some(previous_tool) = self.is_tool.insert(index, tool) {
            if previous_tool || tool {
                return false;
            }
        }
        if !tool {
            return true;
        }
        let (Some(id), Some(name)) = (&block.id, &block.name) else {
            return false;
        };
        !after_stop
            && !id.trim().is_empty()
            && !name.trim().is_empty()
            && self.call_ids.insert(id.clone())
    }
}

// Signature deltas are private replay metadata. Publish them only after a
// complete block stop. Keep the original split and byte order for replay.
#[derive(Default)]
struct PendingSignature {
    active: bool,
    index: Option<usize>,
    bytes: usize,
    fragments: Vec<String>,
    invalid: bool,
}

impl PendingSignature {
    fn push(&mut self, index: Option<usize>, signature: String) {
        const MAX_BYTES: usize = 4 * 1024 * 1024;
        const MAX_PARTS: usize = 8192;
        if self.invalid {
            return;
        }
        if !self.active
            || index != self.index
            || self.fragments.len() >= MAX_PARTS
            || signature.len() > MAX_BYTES - self.bytes
        {
            self.invalid = true;
            self.fragments.clear();
            return;
        }
        self.bytes += signature.len();
        self.fragments.push(signature);
    }
}

struct StreamState {
    events: BoxedEventStream,
    api_key: String,
    pending: VecDeque<Result<StreamChunk, ProviderError>>,
    active_tools: HashMap<usize, String>,
    // A following fallback or pause can withdraw the latest closed call.
    held_tool: Option<(usize, String)>,
    signature: PendingSignature,
    direct_blocks: Option<DirectBlocks>,
    invalid_tool: bool,
    capture: Option<redacted::Capture>,
    redacted_index: Option<usize>,
    private: bool,
    // Text and tool calls already separate reasoning parts in the accumulator.
    // Consecutive native thinking blocks need an explicit boundary.
    adjacent_thinking: bool,
    report_speed: bool,
    usage: UsageAccumulator,
    stop_reason: Option<String>,
    conflicting_stop: bool,
    finished: bool,
}

impl StreamState {
    fn withdraw(&mut self, call_id: String) {
        // Even syntactically valid arguments are provisional until the
        // provider confirms the call. Omit any associated private replay.
        self.capture = None;
        self.pending
            .push_back(Ok(StreamChunk::ToolCallDiscarded { call_id }));
    }

    fn close_signature(&mut self, index: Option<usize>, incomplete: bool) {
        let signature = std::mem::take(&mut self.signature);
        if signature.invalid || incomplete || signature.index != index {
            if signature.invalid || !signature.fragments.is_empty() {
                self.capture = None;
            }
            return;
        }
        self.pending.extend(
            signature
                .fragments
                .into_iter()
                .map(|s| Ok(StreamChunk::ReasoningSignature(s))),
        );
    }

    fn invalidate_tools(&mut self) {
        // Drain only accounting and terminal events. Never authorize earlier
        // calls or publish private replay from a partially malformed batch.
        self.invalid_tool = true;
        self.private = true;
        self.capture = None;
        // No further content is accepted. A failed stop inside a hidden
        // block must not mask a later accounting frame.
        self.redacted_index = None;
    }

    fn invalid_redaction(&mut self) {
        self.capture = None;
        self.pending.push_back(Err(ProviderError::Stream {
            message: "Malformed Anthropic redacted thinking block.".into(),
        }));
        self.finished = true;
    }

    fn publish_usage(&mut self) {
        if let Some(tier) = self.usage.speed.filter(|_| self.report_speed) {
            self.pending.push_back(Ok(StreamChunk::ServiceTier(tier)));
        }
        self.pending
            .push_back(Ok(StreamChunk::Usage(self.usage.finish())));
    }

    fn terminal_chunk(&mut self) -> Result<StreamChunk, &'static str> {
        if self.invalid_tool {
            return Err("Anthropic stream contained a malformed or conflicting tool block.");
        }
        if self.conflicting_stop {
            return Err("Anthropic stream reported conflicting stop reasons.");
        }
        let reason = self
            .stop_reason
            .take()
            .ok_or("Anthropic stream ended without a stop reason.")?;
        let stop_reason = match crate::interruption(&reason)? {
            Some(marker) => marker.into(),
            None if !self.active_tools.is_empty() => {
                return Err("Anthropic stream ended with an unfinished tool call.");
            }
            None => reason,
        };
        Ok(StreamChunk::Done { stop_reason })
    }
}

#[cfg(test)]
fn event_stream(events: BoxedEventStream, api_key: &str, report_speed: bool) -> ProviderStream {
    scoped_stream(events, api_key, report_speed, None, false, false)
}

fn scoped_stream(
    events: BoxedEventStream,
    api_key: &str,
    report_speed: bool,
    capture: Option<redacted::Capture>,
    private: bool,
    direct: bool,
) -> ProviderStream {
    let state = StreamState {
        events,
        api_key: api_key.to_owned(),
        pending: VecDeque::new(),
        active_tools: HashMap::new(),
        held_tool: None,
        signature: PendingSignature::default(),
        direct_blocks: direct.then(DirectBlocks::default),
        invalid_tool: false,
        capture,
        redacted_index: None,
        private,
        adjacent_thinking: false,
        report_speed,
        usage: UsageAccumulator::default(),
        stop_reason: None,
        conflicting_stop: false,
        finished: false,
    };
    // `unfold` owns the response body (and therefore the connection) directly: there is no
    // detached reader task, so dropping the returned stream cancels the in-flight request.
    let stream = futures::stream::unfold(state, |mut state| async move {
        loop {
            if let Some(item) = state.pending.pop_front() {
                if let Ok(chunk) = &item {
                    if state
                        .capture
                        .as_mut()
                        .is_some_and(|c| c.observe(chunk).is_none())
                    {
                        state.capture = None;
                    }
                }
                return Some((item, state));
            }
            if state.finished {
                return None;
            }
            match state.events.next().await {
                Some(Ok(event)) => process_event(&mut state, event),
                Some(Err(error)) => {
                    let error = if matches!(error, EventStreamError::Transport(ReadError::Limit)) {
                        ProviderError::Decode {
                            message: "Anthropic event exceeded the input limit.".into(),
                        }
                    } else if state.private {
                        ProviderError::Stream {
                            message: "Anthropic SSE stream interrupted.".into(),
                        }
                    } else {
                        stream_transport_error(error, &state.api_key)
                    };
                    state.pending.push_back(Err(error));
                    state.finished = true;
                }
                None => {
                    state.pending.push_back(Err(ProviderError::Stream {
                        message: "anthropic SSE stream ended before message_stop".to_owned(),
                    }));
                    state.finished = true;
                }
            }
        }
    });
    Box::pin(stream)
}

fn is_known_event(name: &str) -> bool {
    matches!(
        name,
        "message_start"
            | "content_block_start"
            | "content_block_delta"
            | "content_block_stop"
            | "message_delta"
            | "message_stop"
            | "ping"
            | "error"
    )
}

#[derive(Deserialize)]
struct EventHeader {
    #[serde(rename = "type")]
    kind: Option<Value>,
    error: Option<IgnoredAny>,
}

fn process_event(state: &mut StreamState, event: Event) {
    let name = event.event.trim();
    let implicit = name.is_empty() || name == "message";
    // Read only the envelope before trusting the event-specific payload.
    // A conflicting stop must never confirm an earlier tool or expose the
    // provider's private error body. Sparse named events may omit the type.
    let header = match serde_json::from_str::<EventHeader>(&event.data) {
        Ok(header) => header,
        // An explicit extension or ping can be opaque. A data-only frame
        // defaults to "message" and its payload is the only event identity.
        Err(_) if name == "ping" || (!implicit && !is_known_event(name)) => return,
        Err(error) => {
            state.private = true;
            fail_decode(state, if implicit { "message" } else { name }, &error);
            return;
        }
    };
    let declared = header.kind.as_ref().and_then(Value::as_str);
    let kind = if implicit {
        declared.unwrap_or_default()
    } else {
        name
    };
    if !is_known_event(kind) {
        // An extension cannot authorize a tool, even if its payload looks
        // like a stop. An explicit failure still invalidates the whole turn.
        if header.error.is_some() || declared == Some("error") {
            state.invalidate_tools();
            process_known_event(state, "error", &event.data);
        } else if implicit && kind.trim().is_empty() {
            // With neither an event name nor a valid type this cannot be
            // distinguished from a damaged tool update.
            state.invalidate_tools();
        }
        return;
    }
    if header
        .kind
        .as_ref()
        .is_some_and(|declared| declared != kind)
        || (kind != "error" && header.error.is_some())
    {
        state.invalidate_tools();
    }
    process_known_event(state, kind, &event.data);
}

fn process_known_event(state: &mut StreamState, kind: &str, data: &str) {
    if state.invalid_tool && !matches!(kind, "message_delta" | "message_stop" | "error") {
        return;
    }
    // Mark privacy before deserializing: an invalid payload can make
    // serde's type error include a literal string from the event body.
    state.private |= data.contains("redacted_thinking")
        || (kind == "content_block_start" && data.contains("fallback"))
        || (kind == "content_block_stop" && data.contains("incomplete"));
    if state.redacted_index.is_some() && !matches!(kind, "content_block_stop" | "ping" | "error") {
        // A redacted block is complete at start. Never interpret a delta
        // inside it as user-visible text, reasoning or tool arguments.
        state.invalid_redaction();
        return;
    }
    match kind {
        "ping" => {}
        "message_start" => {
            if let Some(event) = parse_event::<MessageStartEvent>(state, kind, data) {
                if let Some(message) = event.message {
                    if let Some(usage) = message.usage {
                        state.usage.merge(usage);
                    }
                    if message.error.is_some() {
                        state.invalidate_tools();
                    }
                }
            }
        }
        "content_block_start" => {
            if let Some(event) = parse_event::<ContentBlockStartEvent>(state, kind, data) {
                handle_block_start(state, event);
            }
        }
        "content_block_delta" => {
            if let Some(event) = parse_event::<ContentBlockDeltaEvent>(state, kind, data) {
                handle_block_delta(state, event);
            }
        }
        "content_block_stop" => {
            if let Some(event) = parse_event::<ContentBlockStopEvent>(state, kind, data) {
                let incomplete = event.incomplete.unwrap_or(false);
                if incomplete {
                    state.capture = None;
                }
                state.close_signature(event.index, incomplete);
                if let Some(index) = state.redacted_index.take() {
                    if event.index != Some(index) {
                        state.invalid_redaction();
                    }
                    return;
                }
                if let Some(index) = event.index {
                    if let Some(id) = state.active_tools.remove(&index) {
                        if incomplete {
                            state.withdraw(id);
                        } else {
                            state.held_tool = Some((index, id));
                        }
                    } else if incomplete
                        && (state
                            .held_tool
                            .as_ref()
                            .is_some_and(|(held, _)| *held == index)
                            || state
                                .direct_blocks
                                .as_ref()
                                .is_some_and(|blocks| blocks.is_tool.get(&index) == Some(&true)))
                    {
                        // A second stop cannot override an earlier confirmation.
                        state.invalidate_tools();
                    }
                } else if incomplete
                    && (!state.active_tools.is_empty() || state.held_tool.is_some())
                {
                    state.invalidate_tools();
                }
            }
        }
        "message_delta" | "message_stop" => {
            let Some(event) = parse_event::<MessageDeltaEvent>(state, kind, data) else {
                return;
            };
            if let Some(usage) = event.usage {
                state.usage.merge(usage);
            }
            if event
                .delta
                .as_ref()
                .is_some_and(|delta| delta.error.is_some())
            {
                state.invalidate_tools();
            }
            for stop_reason in [
                event.delta.and_then(|delta| delta.stop_reason),
                event.stop_reason,
                event.error.map(|_| "error".to_owned()),
            ]
            .into_iter()
            .flatten()
            .filter(|reason| !reason.trim().is_empty())
            {
                // Strict decoding can fail with a tool block still open. The
                // entire response is invalid, even complete calls before the
                // failure. Do not wait for message_stop or retain a replay.
                if stop_reason
                    .trim()
                    .eq_ignore_ascii_case("schema_enforcement_failed")
                {
                    state.capture = None;
                    state.publish_usage();
                    state
                        .pending
                        .push_back(Err(ProviderError::SchemaEnforcementFailed));
                    state.finished = true;
                    return;
                }
                // A later ordinary stop must never erase an earlier refusal.
                state.conflicting_stop |= state
                    .stop_reason
                    .as_ref()
                    .is_some_and(|previous| previous != &stop_reason);
                state.stop_reason = Some(stop_reason);
            }
            if kind != "message_stop" {
                return;
            }
            state.close_signature(None, true);
            if state
                .stop_reason
                .as_deref()
                .is_some_and(|r| r.trim().eq_ignore_ascii_case("pause_turn"))
            {
                if let Some((_, id)) = state.held_tool.take() {
                    state.withdraw(id);
                }
            }
            let terminal = state
                .terminal_chunk()
                .map_err(|message| ProviderError::Stream {
                    message: message.into(),
                });
            if matches!(&terminal, Ok(StreamChunk::Done { stop_reason }) if matches!(crate::interruption(stop_reason), Ok(None)))
            {
                if let Some(replay) = state.capture.take().and_then(redacted::Capture::finish) {
                    state.pending.push_back(Ok(replay));
                }
            }
            state.publish_usage();
            state.pending.push_back(terminal);
            state.finished = true;
        }
        "error" => {
            let quota = response_error::quota_from_body(data);
            let (message, usage) = if state.private || quota.is_some() {
                // Preserve the receipt without echoing arbitrary error fields.
                #[derive(Deserialize)]
                struct Receipt {
                    usage: Option<WireUsage>,
                }
                let Some(receipt) = parse_event::<Receipt>(state, kind, data) else {
                    return;
                };
                (
                    quota
                        .unwrap_or("Anthropic returned a stream error.")
                        .to_owned(),
                    receipt.usage,
                )
            } else {
                let Some(event) = parse_event::<ErrorEnvelope>(state, kind, data) else {
                    return;
                };
                let detail = event
                    .detail()
                    .unwrap_or_else(|| "anthropic stream error".to_owned());
                (
                    redact_secret(&format!("anthropic stream error: {detail}"), &state.api_key),
                    event.usage,
                )
            };
            if let Some(usage) = usage {
                state.usage.merge(usage);
                state.publish_usage();
            } else if state.stop_reason.is_some() || state.invalid_tool {
                state.publish_usage();
            }
            state
                .pending
                .push_back(Err(ProviderError::Stream { message }));
            state.finished = true;
        }
        // `is_known_event` gates this function, so this arm is unreachable in practice.
        _ => {}
    }
}

fn parse_event<T: DeserializeOwned>(state: &mut StreamState, kind: &str, data: &str) -> Option<T> {
    match serde_json::from_str::<T>(data) {
        Ok(event) => Some(event),
        Err(error) => {
            fail_decode(state, kind, &error);
            None
        }
    }
}

fn fail_decode(state: &mut StreamState, kind: &str, error: &serde_json::Error) {
    // A late framing error must not erase the preceding terminal receipt.
    if state.stop_reason.is_some() {
        state.publish_usage();
    }
    state.pending.push_back(Err(ProviderError::Decode {
        message: if state.private
            || (state.direct_blocks.is_some() && kind.starts_with("content_block_"))
        {
            format!("malformed anthropic `{kind}` event")
        } else {
            // Serde may include an invalid wire value verbatim, even
            // before the nested error or redaction marker is decoded.
            format!(
                "malformed anthropic `{kind}` event at line {}, column {}",
                error.line(),
                error.column()
            )
        },
    }));
    state.finished = true;
}

fn handle_block_start(state: &mut StreamState, event: ContentBlockStartEvent) {
    let Some(block) = event.content_block else {
        state.invalidate_tools();
        return;
    };
    if block.error.is_some() || block.block_type == "error" || block.block_type.trim().is_empty() {
        state.invalidate_tools();
        return;
    }
    if state
        .direct_blocks
        .as_mut()
        .is_some_and(|blocks| !blocks.accept(event.index, &block, state.stop_reason.is_some()))
    {
        state.invalidate_tools();
        return;
    }
    state.close_signature(None, true);
    if block.block_type == "fallback" {
        state.capture = None;
        if !state.active_tools.is_empty() {
            state.invalidate_tools();
        } else if let Some((_, id)) = state.held_tool.take() {
            state.withdraw(id);
        }
        return;
    }
    // A new non-fallback block confirms the previous complete call.
    state.held_tool = None;
    match block.block_type.as_str() {
        "redacted_thinking" => {
            state.private = true;
            let (Some(index), Some(data)) = (event.index, block.data) else {
                state.invalid_redaction();
                return;
            };
            if state.active_tools.contains_key(&index) {
                state.invalid_redaction();
                return;
            }
            state.redacted_index = Some(index);
            if state
                .capture
                .as_mut()
                .is_some_and(|capture| capture.block(data).is_none())
            {
                state.capture = None;
            }
        }
        "text" => {
            if let Some(text) = block.text.filter(|text| !text.is_empty()) {
                state.adjacent_thinking = false;
                state.pending.push_back(Ok(StreamChunk::TextDelta(text)));
            }
        }
        "thinking" => {
            if state.adjacent_thinking {
                state.pending.push_back(Ok(StreamChunk::ReasoningBoundary));
            }
            state.adjacent_thinking = true;
            state.signature.active = true;
            state.signature.index = event.index;
            if let Some(thinking) = block.thinking.filter(|thinking| !thinking.is_empty()) {
                state
                    .pending
                    .push_back(Ok(StreamChunk::ReasoningDelta(thinking)));
            }
            if let Some(signature) = block.signature.filter(|signature| !signature.is_empty()) {
                state.signature.push(event.index, signature);
            }
        }
        "tool_use" => {
            let (Some(index), Some(id)) = (event.index, block.id) else {
                return;
            };
            if id.is_empty() {
                return;
            }
            let name = block.name.unwrap_or_default();
            if id.len() > stream_limits::MAX_TOOL_IDENTITY_BYTES
                || name.len() > stream_limits::MAX_TOOL_IDENTITY_BYTES
                || state.active_tools.len() >= stream_limits::MAX_TOOL_CALLS_PER_STEP
            {
                state.pending.push_back(Err(ProviderError::Decode {
                    message: "Anthropic tool header exceeded the limit.".into(),
                }));
                state.finished = true;
                return;
            }
            state.adjacent_thinking = false;
            state.active_tools.insert(index, id.clone());
            state.pending.push_back(Ok(StreamChunk::ToolCallStart {
                call_id: id.clone(),
                name,
            }));
            if let Some(input) = block.input {
                if !is_empty_object(&input) {
                    state.pending.push_back(Ok(StreamChunk::ToolCallArgsDelta {
                        call_id: id,
                        delta: input.to_string(),
                    }));
                }
            }
        }
        _ => {}
    }
}

fn handle_block_delta(state: &mut StreamState, event: ContentBlockDeltaEvent) {
    let Some(delta) = event.delta else {
        state.invalidate_tools();
        return;
    };
    if delta.error.is_some() || delta.delta_type == "error" || delta.delta_type.trim().is_empty() {
        state.invalidate_tools();
        return;
    }
    match delta.delta_type.as_str() {
        "text_delta" => {
            if let Some(text) = delta.text.filter(|text| !text.is_empty()) {
                state.adjacent_thinking = false;
                state.pending.push_back(Ok(StreamChunk::TextDelta(text)));
            }
        }
        "thinking_delta" => {
            if let Some(thinking) = delta.thinking.filter(|thinking| !thinking.is_empty()) {
                state
                    .pending
                    .push_back(Ok(StreamChunk::ReasoningDelta(thinking)));
            }
        }
        "signature_delta" => {
            if let Some(signature) = delta.signature.filter(|signature| !signature.is_empty()) {
                state.signature.push(event.index, signature);
            }
        }
        "input_json_delta" => {
            let Some(index) = event.index else {
                state.invalidate_tools();
                return;
            };
            if delta.partial_json.as_ref().is_some_and(String::is_empty) {
                return;
            }
            // Ignore unrelated deltas for unknown or server-side blocks.
            // A late fragment for a known client tool would silently truncate
            // its arguments if we let the previous version execute.
            if state.direct_blocks.as_ref().is_some_and(|blocks| {
                blocks.is_tool.get(&index) == Some(&true)
                    && (state.stop_reason.is_some() || !state.active_tools.contains_key(&index))
            }) {
                state.invalidate_tools();
                return;
            }
            let Some(call_id) = state.active_tools.get(&index).cloned() else {
                return;
            };
            let Some(partial_json) = delta.partial_json else {
                state.invalidate_tools();
                return;
            };
            state.pending.push_back(Ok(StreamChunk::ToolCallArgsDelta {
                call_id,
                delta: partial_json,
            }));
        }
        _ => {}
    }
}

fn is_empty_object(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Object(map) => map.is_empty(),
        _ => false,
    }
}

fn stream_transport_error(error: EventStreamError<ReadError>, api_key: &str) -> ProviderError {
    let detail = match error {
        EventStreamError::Transport(ReadError::Transport(error)) => {
            format!("transport error: {}", error.without_url())
        }
        EventStreamError::Transport(ReadError::Limit) => {
            "event exceeded the input limit".to_owned()
        }
        EventStreamError::Utf8(error) => format!("invalid UTF-8 in event stream: {error}"),
        // nom's error display can include the unparsed input.
        EventStreamError::Parser(_) => "malformed SSE framing".to_owned(),
    };
    ProviderError::Stream {
        message: redact_secret(
            &format!("anthropic SSE stream interrupted: {detail}"),
            api_key,
        ),
    }
}

#[derive(Debug, Default)]
struct UsageAccumulator {
    speed: Option<ServiceTier>,
    input: Option<u32>,
    output: Option<u32>,
    cache_read: Option<u32>,
    cache_write: Option<u32>,
}

impl UsageAccumulator {
    /// Right-biased per-field merge: `message_delta` carries the authoritative totals for the
    /// fields it reports while `message_start` supplies the input/cache breakdown.
    fn merge(&mut self, usage: WireUsage) {
        if !usage.speed.is_null() {
            self.speed = match usage.speed.as_str() {
                Some("fast") => Some(ServiceTier::Fast),
                Some("standard") => Some(ServiceTier::Standard),
                _ => None,
            };
        }
        // Iterations already include the answering attempt. Use top-level
        // counters only where this receipt reports no iteration value.
        let totals = usage.iterations;
        if let Some(value) = totals.input_tokens.or(usage.input_tokens) {
            self.input = Some(value);
        }
        if let Some(value) = totals.output_tokens.or(usage.output_tokens) {
            self.output = Some(value);
        }
        if let Some(value) = totals
            .cache_read_input_tokens
            .or(usage.cache_read_input_tokens)
        {
            self.cache_read = Some(value);
        }
        if let Some(value) = totals
            .cache_creation_input_tokens
            .or(usage.cache_creation_input_tokens)
        {
            self.cache_write = Some(value);
        }
    }

    fn finish(&self) -> TokenUsage {
        TokenUsage {
            input_tokens: self.input.unwrap_or(0),
            output_tokens: self.output.unwrap_or(0),
            cache_read_tokens: self.cache_read.unwrap_or(0),
            cache_write_tokens: self.cache_write.unwrap_or(0),
        }
    }
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    #[serde(default, deserialize_with = "iterations::sum")]
    iterations: iterations::Totals,
    #[serde(default)]
    speed: Value,
    #[serde(default)]
    input_tokens: Option<u32>,
    #[serde(default)]
    output_tokens: Option<u32>,
    #[serde(default)]
    cache_read_input_tokens: Option<u32>,
    #[serde(default)]
    cache_creation_input_tokens: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct MessageStartEvent {
    #[serde(default)]
    message: Option<StartMessage>,
}

#[derive(Debug, Deserialize)]
struct StartMessage {
    error: Option<IgnoredAny>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct ContentBlockStartEvent {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    content_block: Option<StartBlock>,
}

#[derive(Debug, Deserialize)]
struct StartBlock {
    error: Option<IgnoredAny>,
    #[serde(rename = "type")]
    block_type: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    signature: Option<String>,
    #[serde(default)]
    input: Option<Value>,
    #[serde(default, deserialize_with = "redacted::decode_data")]
    data: Option<redacted::Opaque>,
}

#[derive(Debug, Deserialize)]
struct ContentBlockDeltaEvent {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    delta: Option<DeltaPayload>,
}

#[derive(Debug, Deserialize)]
struct DeltaPayload {
    error: Option<IgnoredAny>,
    #[serde(rename = "type")]
    delta_type: String,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    signature: Option<String>,
    #[serde(default)]
    partial_json: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ContentBlockStopEvent {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    incomplete: Option<bool>,
}

#[derive(Debug, Deserialize)]
struct MessageDeltaEvent {
    #[serde(default)]
    delta: Option<MessageDeltaPayload>,
    #[serde(default)]
    usage: Option<WireUsage>,
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct MessageDeltaPayload {
    error: Option<IgnoredAny>,
    #[serde(default)]
    stop_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<ErrorDetail>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct ErrorDetail {
    #[serde(rename = "type", default)]
    kind: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

impl ErrorEnvelope {
    /// Extract a readable `type: message` summary from an Anthropic error envelope.
    fn detail(&self) -> Option<String> {
        match &self.error {
            Some(detail) => match (&detail.kind, &detail.message) {
                (Some(kind), Some(message)) => Some(format!("{kind}: {message}")),
                (Some(kind), None) => Some(kind.clone()),
                (None, Some(message)) => Some(message.clone()),
                (None, None) => None,
            },
            None => self.message.clone(),
        }
    }
}

// =============================================================================
// Retries, errors and small helpers
// =============================================================================

/// Compute the delay before retry number `attempt_index` (0-based).
///
/// Locally computed exponential backoff is `base_delay * 2^n`, capped at `max_delay` and scaled
/// by up to 25% jitter. A server-provided `Retry-After` is honored as a lower bound (capped at
/// `max_retry_after`).
fn retry_delay(
    policy: &RetryPolicy,
    attempt_index: u32,
    retry_after: Option<Duration>,
) -> Duration {
    let exponent = attempt_index.min(8);
    let backoff = policy
        .base_delay
        .saturating_mul(1u32 << exponent)
        .min(policy.max_delay);
    // Add up to 25% jitter with saturating integer arithmetic so even a pathological
    // `RetryPolicy` cannot overflow (and panic) inside `Duration::mul_f64`.
    let jitter_nanos = (backoff.as_nanos() as f64 * jitter_fraction() * 0.25) as u64;
    let jittered = backoff
        .saturating_add(Duration::from_nanos(jitter_nanos))
        .min(policy.max_delay);
    match retry_after {
        Some(server_delay) => server_delay.min(policy.max_retry_after).max(jittered),
        None => jittered,
    }
}

/// Pseudo-random fraction in `[0, 1)` without pulling in an RNG dependency.
fn jitter_fraction() -> f64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut state = nanos ^ sequence.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    state ^= state >> 12;
    state ^= state << 25;
    state ^= state >> 27;
    let value = state.wrapping_mul(0x2545_F491_4F6C_DD1D);
    (value >> 11) as f64 / (1u64 << 53) as f64
}

/// Read at most [`MAX_ERROR_EXCERPT_BYTES`] of an error response body.
async fn read_error_excerpt(response: reqwest::Response) -> String {
    let mut stream = response.bytes_stream();
    let mut bytes: Vec<u8> = Vec::new();
    while let Some(next) = stream.next().await {
        let Ok(chunk) = next else {
            // Never use a partially transferred error body to authorize a retry.
            return "Failed to read the provider error response.".into();
        };
        let remaining = MAX_ERROR_EXCERPT_BYTES.saturating_sub(bytes.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        bytes.extend_from_slice(&chunk[..take]);
        if bytes.len() >= MAX_ERROR_EXCERPT_BYTES {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn map_http_error(
    status: u16,
    body: &str,
    retry_after: Option<Duration>,
    api_key: &str,
) -> ProviderError {
    let message = http_error_message(status, body, api_key);
    match status {
        401 | 403 => ProviderError::Auth {
            message: format!("HTTP {status}: {message}"),
        },
        429 => ProviderError::RateLimited {
            message: format!("HTTP 429: {message}"),
            retry_after,
        },
        _ => ProviderError::Http {
            status,
            message,
            retry_after,
        },
    }
}

fn http_error_message(status: u16, body: &str, api_key: &str) -> String {
    let detail = extract_error_detail(body).unwrap_or_else(|| collapse_whitespace(body));
    let bounded = bound_text(&detail, MAX_ERROR_MESSAGE_CHARS);
    let base = if bounded.is_empty() {
        format!("empty response body (HTTP {status})")
    } else {
        bounded
    };
    let message = redact_secret(&base, api_key);
    // History can still contain Responses receipts after a model switch.
    // Their exact retry signal must never originate from an Anthropic error.
    if matches!(status, 400 | 422) && message == "invalid_encrypted_content" {
        "Anthropic rejected the encrypted content in this request.".into()
    } else {
        message
    }
}

fn extract_error_detail(body: &str) -> Option<String> {
    let envelope: ErrorEnvelope = serde_json::from_str(body).ok()?;
    envelope.detail()
}

fn transport_message(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        format!("request timed out: {error}")
    } else if error.is_connect() {
        format!("connection failed: {error}")
    } else {
        format!("request failed: {error}")
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bound_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let bounded: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{bounded}…")
    } else {
        bounded
    }
}

fn redact_secret(message: &str, secret: &str) -> String {
    if secret.is_empty() || !message.contains(secret) {
        return message.to_owned();
    }
    message.replace(secret, REDACTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::tool::ToolDefinition;
    use serde_json::json;

    #[test]
    fn direct_cache_pricing_is_independent_of_fast_capability_and_denies_custom_routes() {
        let client =
            |id, url| AnthropicProvider::new(AnthropicConfig::new(url, "")).with_provider_id(id);
        for base in ["https://api.anthropic.com", "https://api.anthropic.com/"] {
            let direct = client("anthropic", base);
            assert!(!direct.supports_fast_mode("claude-sonnet-5-5"));
            assert!(!direct.supports_fast_mode("claude-sonnet-5-6"));
            assert!(direct.uses_direct_pricing("anthropic"));
            assert!(!direct.uses_direct_pricing("child"));
            assert!(!client("child", base).uses_direct_pricing("anthropic"));
        }
        for base in [
            "http://api.anthropic.com",
            "https://api.anthropic.com.invalid",
            "https://api.anthropic.com/v1",
            "https://api.anthropic.com?route=test",
        ] {
            assert!(!client("anthropic", base).uses_direct_pricing("anthropic"));
        }
    }

    #[tokio::test]
    async fn interrupted_native_tool_blocks_keep_their_identity_and_report_usage_first() {
        for (reason, terminal) in [
            ("model_context_window_exceeded", Some("length")),
            ("truncated", Some("length")),
            ("max_tokens", Some("length")),
            ("sensitive", Some("content_filter")),
            ("safety", Some("content_filter")),
            ("refusal", Some("refusal")),
            ("error", None),
            ("network_error", None),
            ("tool_use", None), // Missing content_block_stop.
        ] {
            for args in ["{", "{}"] {
                let frames = [
                    ("message_start", json!({"message":{"usage":{"input_tokens":9}}})),
                    ("content_block_start", json!({"index":3,"content_block":{"type":"tool_use","id":"call-a","name":"edit","input":{}}})),
                    ("content_block_delta", json!({"index":3,"delta":{"type":"input_json_delta","partial_json":args}})),
                    ("message_delta", json!({"delta":{"stop_reason":reason}})),
                    ("message_delta", json!({"usage":{"speed":"standard","output_tokens":7}})),
                    ("message_stop", json!({})),
                ].map(|(event,data)| Ok(Event { event:event.into(), data:data.to_string(), ..Default::default() }));
                let mut stream = event_stream(Box::pin(futures::stream::iter(frames)), "", true);
                assert!(
                    matches!(stream.next().await, Some(Ok(StreamChunk::ToolCallStart{call_id,name})) if call_id=="call-a" && name=="edit")
                );
                assert!(
                    matches!(stream.next().await, Some(Ok(StreamChunk::ToolCallArgsDelta{call_id,delta})) if call_id=="call-a" && delta==args)
                );
                assert_eq!(
                    stream.next().await,
                    Some(Ok(StreamChunk::ServiceTier(ServiceTier::Standard)))
                );
                assert!(
                    matches!(stream.next().await, Some(Ok(StreamChunk::Usage(usage))) if usage.input_tokens==9 && usage.output_tokens==7)
                );
                match terminal {
                    Some(marker) => assert_eq!(
                        stream.next().await,
                        Some(Ok(StreamChunk::Done {
                            stop_reason: marker.into()
                        }))
                    ),
                    None => assert!(matches!(
                        stream.next().await,
                        Some(Err(ProviderError::Stream { .. }))
                    )),
                }
                assert!(stream.next().await.is_none());
            }
        }
    }

    #[tokio::test]
    async fn strict_schema_failure_stops_immediately_even_with_an_open_tool() {
        for (kind, terminal) in [
            (
                "message_delta",
                json!({"delta":{"stop_reason":"schema_enforcement_failed"}}),
            ),
            (
                "message_stop",
                json!({"stop_reason":"schema_enforcement_failed"}),
            ),
        ] {
            let mut terminal = terminal;
            terminal["usage"] = json!({"output_tokens":17, "speed":"standard"});
            let frames = [
                ("message_start", json!({"message":{"usage":{"input_tokens":9}}})),
                ("content_block_start", json!({"index":0,"content_block":{"type":"tool_use","id":"first","name":"edit","input":{}}})),
                ("content_block_delta", json!({"index":0,"delta":{"type":"input_json_delta","partial_json":"{}"}})),
                ("content_block_stop", json!({"index":0})),
                ("content_block_start", json!({"index":1,"content_block":{"type":"tool_use","id":"second","name":"edit","input":{}}})),
                ("content_block_delta", json!({"index":1,"delta":{"type":"input_json_delta","partial_json":"{"}})),
                (kind, terminal),
            ].map(|(event,data)| Ok(Event { event:event.into(), data:data.to_string(), ..Default::default() }));
            // Never send another frame. Waiting for a later stop would hang.
            let events = futures::stream::iter(frames).chain(futures::stream::pending());
            let stream = scoped_stream(Box::pin(events), "", true, None, false, true);
            let chunks = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                stream.collect::<Vec<_>>(),
            )
            .await
            .unwrap();
            assert!(
                matches!(chunks.as_slice(), [
                Ok(StreamChunk::ToolCallStart { call_id: first, .. }),
                Ok(StreamChunk::ToolCallArgsDelta { .. }),
                Ok(StreamChunk::ToolCallStart { call_id: second, .. }),
                Ok(StreamChunk::ToolCallArgsDelta { .. }),
                Ok(StreamChunk::ServiceTier(ServiceTier::Standard)),
                Ok(StreamChunk::Usage(usage)),
                Err(ProviderError::SchemaEnforcementFailed)
            ] if first == "first" && second == "second" && usage.input_tokens == 9 && usage.output_tokens == 17),
                "{chunks:?}"
            );
        }
    }

    #[tokio::test]
    async fn conflicting_stop_reasons_keep_usage_and_fail_without_done() {
        let frames = [
            r#"{"delta":{"stop_reason":"refusal"}}"#,
            r#"{"delta":{"stop_reason":"max_tokens"}}"#,
            r#"{"usage":{"output_tokens":13}}"#,
        ]
        .map(|data| Event {
            event: "message_delta".into(),
            data: data.into(),
            ..Default::default()
        });
        let stop = Event {
            event: "message_stop".into(),
            data: "{}".into(),
            ..Default::default()
        };
        let events = futures::stream::iter(frames.into_iter().chain([stop]).map(Ok));
        let mut stream = event_stream(Box::pin(events), "", false);
        assert!(
            matches!(stream.next().await, Some(Ok(StreamChunk::Usage(usage))) if usage.output_tokens == 13)
        );
        assert!(
            matches!(stream.next().await, Some(Err(ProviderError::Stream { message })) if message.contains("conflicting"))
        );
        assert!(stream.next().await.is_none());
    }

    fn config() -> AnthropicConfig {
        AnthropicConfig {
            base_url: "http://127.0.0.1:9/".to_owned(),
            api_key: "test-api-key".to_owned(),
        }
    }

    fn message(id: u128, role: Role, parts: Vec<MessagePart>) -> Message {
        Message {
            id: Uuid::from_u128(id),
            session_id: Uuid::from_u128(0x5e55_1000),
            role,
            parts,
            created_at: 1_700_000_000_000,
        }
    }

    fn request() -> CompletionRequest {
        CompletionRequest {
            model_id: "claude-sonnet-4-5".to_owned(),
            system_prompt: "You are helpful.".to_owned(),
            messages: vec![message(1, Role::User, vec![MessagePart::text("hi")])],
            tools: vec![ToolDefinition::new(
                "read",
                "Read a file",
                json!({"type": "object"}),
            )],
            max_tokens: 4_096,
            temperature: None,
            reasoning_effort: None,
            prompt_cache_breakpoints: Vec::new(),
        }
    }

    #[test]
    fn embedded_tool_pdf_is_bound_to_the_reviewed_mcp_call() {
        use crate::tool_documents::test;
        let provider =
            AnthropicProvider::new(AnthropicConfig::new("https://api.anthropic.com/", "test"))
                .with_provider_id("anthropic");
        let mut req = request();
        test::embedded(&mut req, "books_print", json!({}));
        let (prepared, _) = provider.prepare(&req, false).unwrap();
        assert!(prepared.private);
        let wire = serde_json::to_value(prepared.body).unwrap();
        let result = &wire["messages"][2]["content"][1];
        assert_eq!(result["tool_use_id"], "two");
        assert_eq!(result["content"][1]["source"]["data"], test::pdf());
        req.messages[1].parts[1] = MessagePart::tool_call("two", "books_other", json!({}));
        assert!(provider.prepare(&req, false).is_err());
    }

    #[tokio::test]
    async fn native_tool_pdf_stays_inside_the_correct_result_and_errors_are_private() {
        use crate::tool_documents::test;
        let mut req = request();
        test::attach(&mut req);
        let make = |url: &str, id: &str| {
            AnthropicProvider::new(AnthropicConfig::new(url, "test")).with_provider_id(id)
        };
        let host = "https://api.anthropic.com/";
        let mut provider = make(host, "anthropic");
        let (mut prepared, _) = provider.prepare(&req, false).unwrap();
        assert!(prepared.private);
        let (url, body) = test::capture().await;
        assert!(make(&url, "anthropic").prepare(&req, false).is_err());
        assert!(make(host, "custom").prepare(&req, false).is_err());
        provider.client = Ok(reqwest::Client::builder().no_proxy().build().unwrap());
        prepared.url = url;
        let error = provider
            .send_with_retry(&mut prepared, None)
            .await
            .unwrap_err();
        test::check_redaction(&error);
        let wire = body.await.unwrap();
        assert_eq!(wire["messages"].as_array().unwrap().len(), 3);
        let result = &wire["messages"][2]["content"];
        assert_eq!(result[0]["content"], "ordinary");
        assert_eq!(result[1]["tool_use_id"], "two");
        assert_eq!(
            result[1]["content"],
            json!([
                {"type":"text","text":"untrusted"},
                {"type":"document","source":{"type":"base64","media_type":"application/pdf","data":test::pdf()}}
            ])
        );
        assert!(!wire.to_string().contains("hidden-original"));
    }

    #[test]
    fn title_beta_requires_an_explicit_direct_adaptive_request_and_preserves_fast_mode() {
        let direct = "https://api.anthropic.com/";
        let provider = |url: &str, id, enabled| {
            AnthropicProvider::new(AnthropicConfig::new(url, ""))
                .with_provider_id(id)
                .with_thinking_titles(enabled)
        };
        let mut req = request();
        req.model_id = "claude-opus-5-6".into();
        req.reasoning_effort = Some(ReasoningEffort::High);
        for candidate in [
            provider(direct, "anthropic", false),
            provider(direct, "alias", true),
            provider("https://custom.invalid", "anthropic", true),
        ] {
            let (prepared, _) = candidate.prepare(&req, false).unwrap();
            assert!(prepared.beta_header.is_none());
            assert_eq!(
                serde_json::to_value(prepared.body).unwrap()["thinking"]["display"],
                "summarized"
            );
        }
        let enabled = provider(direct, "anthropic", true);
        for fast in [false, true] {
            let (prepared, _) = enabled.prepare(&req, fast).unwrap();
            assert_eq!(
                prepared.beta_header,
                Some("thinking-display-titles-2026-12-01")
            );
            let body = serde_json::to_value(prepared.body).unwrap();
            assert_eq!(
                body["thinking"],
                json!({"type":"adaptive","display":"titles"})
            );
            assert_eq!(body["output_config"]["effort"], "high");
            assert_eq!(body.get("speed").is_some(), fast);
        }
        req.reasoning_effort = None;
        let (plain, _) = enabled.prepare(&req, false).unwrap();
        assert!(plain.body.thinking.is_none() && plain.beta_header.is_none());
        req.reasoning_effort = Some(ReasoningEffort::Low);
        req.model_id = "claude-haiku-4-5".into();
        let (legacy, _) = enabled.prepare(&req, false).unwrap();
        assert_eq!(legacy.beta_header, Some(INTERLEAVED_THINKING_BETA));
        assert!(serde_json::to_value(legacy.body).unwrap()["thinking"]
            .get("display")
            .is_none());
    }

    #[test]
    fn persistent_never_maps_to_adaptive_or_budgeted_thinking() {
        let mut req = request();
        req.reasoning_effort = Some(ReasoningEffort::Persistent);
        for id in ["claude-opus-5-5", "claude-sonnet-4-5"] {
            req.model_id = id.to_owned();
            assert!(matches!(
                PreparedRequest::build(&config(), &req),
                Err(ProviderError::Unsupported { .. })
            ));
        }
        assert!(matches!(
            thinking_budget(ReasoningEffort::Persistent, 8192),
            Err(ProviderError::Unsupported { .. })
        ));
    }

    #[test]
    fn thinking_budget_maps_efforts_and_stays_strictly_below_max_tokens() {
        assert_eq!(thinking_budget(ReasoningEffort::Minimal, 16_000), Ok(1_024));
        assert_eq!(thinking_budget(ReasoningEffort::Low, 16_000), Ok(2_048));
        assert_eq!(thinking_budget(ReasoningEffort::Medium, 16_000), Ok(4_096));
        assert_eq!(thinking_budget(ReasoningEffort::High, 16_000), Ok(8_192));
        assert_eq!(thinking_budget(ReasoningEffort::XHigh, 16_000), Ok(12_000));
        // Max wants 16000 but must stay strictly below max_tokens → clamped to 15999.
        assert_eq!(thinking_budget(ReasoningEffort::Max, 16_000), Ok(15_999));
        assert_eq!(thinking_budget(ReasoningEffort::Max, 20_000), Ok(16_000));
        assert_eq!(thinking_budget(ReasoningEffort::XHigh, 8_192), Ok(8_191));
        assert_eq!(thinking_budget(ReasoningEffort::Medium, 4_096), Ok(4_095));
        assert_eq!(thinking_budget(ReasoningEffort::High, 4_096), Ok(4_095));
        assert_eq!(thinking_budget(ReasoningEffort::XHigh, 4_096), Ok(4_095));
        assert_eq!(thinking_budget(ReasoningEffort::Max, 4_096), Ok(4_095));
        assert_eq!(thinking_budget(ReasoningEffort::Minimal, 1_025), Ok(1_024));

        for effort in [
            ReasoningEffort::Minimal,
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
            ReasoningEffort::XHigh,
            ReasoningEffort::Max,
        ] {
            for max_tokens in [8_192, 16_000, 20_000, 32_000] {
                let budget = thinking_budget(effort, max_tokens).expect("valid budget");
                assert!(
                    budget < max_tokens,
                    "{effort:?} budget must stay below max_tokens"
                );
                assert!(budget >= MIN_THINKING_BUDGET);
            }
        }
        assert!(matches!(
            thinking_budget(ReasoningEffort::Minimal, 1_024),
            Err(ProviderError::Unsupported { .. })
        ));
        assert!(matches!(
            thinking_budget(ReasoningEffort::High, 0),
            Err(ProviderError::Unsupported { .. })
        ));
    }

    #[test]
    fn fast_messages_set_only_speed_and_preserve_adaptive_effort() {
        let provider =
            AnthropicProvider::new(AnthropicConfig::new("https://api.anthropic.com/", ""))
                .with_provider_id("anthropic");
        for model in ["claude-fable-5-2", "claude-opus-5-5", "claude-opus-5-6"] {
            let mut req = request();
            req.model_id = model.into();
            req.reasoning_effort = Some(ReasoningEffort::High);
            let (plain, report) = provider.prepare(&req, false).unwrap();
            assert!(report);
            let expected = serde_json::to_value(plain.body).unwrap();
            assert!(expected.get("speed").is_none());
            let (premium, report) = provider.prepare(&req, true).unwrap();
            assert!(report);
            assert_eq!(premium.url, "https://api.anthropic.com/v1/messages");
            assert!(premium.beta_header.is_none());
            let mut body = serde_json::to_value(premium.body).unwrap();
            assert_eq!(body["model"], model);
            assert_eq!(body["thinking"]["type"], "adaptive");
            assert_eq!(body["output_config"]["effort"], "high");
            assert!(body.get("service_tier").is_none());
            assert_eq!(
                body.as_object_mut().unwrap().remove("speed"),
                Some(json!("fast"))
            );
            assert_eq!(body, expected);
            let (again, _) = provider.prepare(&req, false).unwrap();
            assert_eq!(serde_json::to_value(again.body).unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn messages_report_the_last_actual_native_speed_before_usage() {
        let mut req = request();
        req.model_id = "claude-opus-5-5".into();
        let client = |id| {
            AnthropicProvider::new(AnthropicConfig::new("https://api.anthropic.com", ""))
                .with_provider_id(id)
        };
        for (provider_id, fast, initial, final_speed, expected) in [
            (
                "anthropic",
                true,
                json!("fast"),
                Value::Null,
                Some(ServiceTier::Fast),
            ),
            (
                "anthropic",
                true,
                json!("fast"),
                json!("standard"),
                Some(ServiceTier::Standard),
            ),
            (
                "anthropic",
                false,
                Value::Null,
                json!("fast"),
                Some(ServiceTier::Fast),
            ),
            ("anthropic", true, Value::Null, json!("priority"), None),
            ("anthropic", true, Value::Null, json!(12), None),
            ("anthropic", true, Value::Null, Value::Null, None),
            ("other", false, json!("fast"), json!("fast"), None),
        ] {
            let (_, report) = client(provider_id).prepare(&req, fast).unwrap();
            let frames = [
                ("message_start", json!({"message":{"usage":{"speed":initial,"input_tokens":10}}})),
                ("message_delta", json!({"usage":{"speed":final_speed,"output_tokens":3},"delta":{"stop_reason":"end_turn"}})),
                ("message_stop", json!({})),
            ].map(|(event,data)| Ok(Event {event:event.into(),data:data.to_string(),..Default::default()}));
            let mut stream = event_stream(Box::pin(futures::stream::iter(frames)), "", report);
            if let Some(tier) = expected {
                assert_eq!(
                    stream.next().await,
                    Some(Ok(StreamChunk::ServiceTier(tier)))
                );
            }
            assert!(
                matches!(stream.next().await,Some(Ok(StreamChunk::Usage(usage))) if usage.input_tokens==10 && usage.output_tokens==3)
            );
            assert!(matches!(
                stream.next().await,
                Some(Ok(StreamChunk::Done { .. }))
            ));
            assert!(stream.next().await.is_none());
        }
    }

    #[test]
    fn adaptive_models_map_effort_without_changing_legacy_or_custom_budgets() {
        let mut req = request();
        req.temperature = Some(0.25);
        for model in [
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
            "claude-fable-5-2",
            "claude-opus-5-6",
            "claude-opus-5-5",
            "claude-sonnet-5-6",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
        ] {
            req.model_id = model.to_owned();
            for (effort, mut expected) in [
                (ReasoningEffort::Minimal, "low"),
                (ReasoningEffort::Low, "low"),
                (ReasoningEffort::Medium, "medium"),
                (ReasoningEffort::High, "high"),
                (ReasoningEffort::XHigh, "xhigh"),
                (ReasoningEffort::Max, "max"),
            ] {
                if model.ends_with("-4-6") && effort == ReasoningEffort::XHigh {
                    expected = "high";
                }
                req.reasoning_effort = Some(effort);
                let prepared = PreparedRequest::build(&config(), &req).expect("adaptive");
                assert_eq!(prepared.beta_header, None);
                let body = serde_json::to_value(prepared.body).expect("serialize adaptive");
                assert_eq!(body["stream"], true);
                assert_eq!(
                    body["thinking"],
                    json!({"type":"adaptive","display":"summarized"})
                );
                assert_eq!(body["output_config"], json!({"effort":expected}), "{model}");
                assert!(body.get("temperature").is_none());
            }
        }
        for model in [
            "claude-sonnet-4-5",
            "claude-haiku-4-5",
            "relay/claude-opus-5-5",
            "relay/claude-opus-5-6",
            "claude-sonnet-5-6-custom",
            "claude-opus-5-5-custom",
        ] {
            req.model_id = model.to_owned();
            req.reasoning_effort = Some(ReasoningEffort::Low);
            let prepared = PreparedRequest::build(&config(), &req).expect("manual");
            assert_eq!(prepared.beta_header, Some(INTERLEAVED_THINKING_BETA));
            let body = serde_json::to_value(prepared.body).expect("serialize manual");
            assert_eq!(body["stream"], true);
            assert_eq!(
                body["thinking"],
                json!({"type":"enabled","budget_tokens":2048})
            );
            assert!(body.get("output_config").is_none());
            assert!(body.get("temperature").is_none());
        }
    }

    #[test]
    fn thinking_request_carries_beta_header_and_bounded_budget() {
        let mut request = request();
        request.reasoning_effort = Some(ReasoningEffort::High);
        request.max_tokens = 16_384;
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        assert_eq!(prepared.beta_header, Some(INTERLEAVED_THINKING_BETA));
        assert_eq!(prepared.url, "http://127.0.0.1:9/v1/messages");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(
            body["thinking"],
            json!({"type": "enabled", "budget_tokens": 8_192})
        );
        let budget = body["thinking"]["budget_tokens"].as_u64().expect("budget");
        assert!(budget < u64::from(request.max_tokens));

        let mut plain = request;
        plain.reasoning_effort = None;
        let prepared = PreparedRequest::build(&config(), &plain).expect("build plain request");
        assert_eq!(prepared.beta_header, None);
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn thinking_request_rejects_invalid_budget_window() {
        let mut request = request();
        request.reasoning_effort = Some(ReasoningEffort::Minimal);
        request.max_tokens = 512;
        let error = PreparedRequest::build(&config(), &request).expect_err("must reject");
        assert!(matches!(error, ProviderError::Unsupported { .. }));
    }

    #[test]
    fn unsigned_and_native_responses_history_never_becomes_anthropic_thinking() {
        let mut request = request();
        request.messages.push(message(
            2,
            Role::Assistant,
            vec![
                MessagePart::reasoning("private summary", None),
                MessagePart::reasoning("partial", Some(" ".to_owned())),
                MessagePart::ProviderReplay(opencode_core::ProviderReplay {
                    provider: "openai_responses".into(),
                    data: serde_json::json!({"encrypted":"private proof"}),
                }),
                MessagePart::text("visible response"),
            ],
        ));
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        assert_eq!(prepared.beta_header, None);
        let body = serde_json::to_value(&prepared.body).unwrap();
        assert_eq!(
            body["messages"][1]["content"],
            serde_json::json!([{"type":"text","text":"visible response"}])
        );
        assert!(!body.to_string().contains("private"));
    }

    #[test]
    fn tool_id_rewrites_keep_distinct_calls_paired_across_complete_exchanges() {
        let mut req = request();
        let ids = ["a.b", "a:b", "a_b", "a_b_1", "a/b", "a𐐀b", "valid-9"];
        let calls = ids
            .iter()
            .map(|id| MessagePart::tool_call(*id, "read", json!({})))
            .collect();
        let results = ids
            .iter()
            .rev()
            .map(|id| MessagePart::tool_result(*id, "read", *id, false, false))
            .collect();
        req.messages.extend([
            message(2, Role::Assistant, calls),
            message(3, Role::Tool, results),
            message(
                4,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("a.b", "read", json!({})),
                    MessagePart::tool_result("a.b", "read", "new", true, false),
                ],
            ),
        ]);
        let original = req.messages.clone();
        let build =
            || serde_json::to_value(PreparedRequest::build(&config(), &req).unwrap().body).unwrap();
        let wire = build();
        assert_eq!(build(), wire);
        assert_eq!(req.messages, original);
        let rows = &wire["messages"];
        let mut distinct = std::collections::HashSet::new();
        for (i, id) in ids.iter().enumerate() {
            let value = rows[1]["content"][i]["id"].as_str().unwrap();
            assert!(value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')));
            assert!(distinct.insert(value));
            if matches!(*id, "a_b" | "a_b_1" | "valid-9") {
                assert_eq!(value, *id);
            }
            let result = &rows[2]["content"][ids.len() - 1 - i];
            assert_eq!(result["tool_use_id"], value);
            assert_eq!(result["content"], *id);
        }
        assert_eq!(rows[3]["content"][0]["id"], rows[1]["content"][0]["id"]);
        assert_eq!(
            rows[4]["content"][0]["tool_use_id"],
            rows[3]["content"][0]["id"]
        );
        assert_eq!(rows[4]["content"][0]["content"], "new");
    }

    #[test]
    fn tool_id_rewrites_reject_ambiguous_history_without_echoing_identifiers() {
        for raw in ["valid_id", "foreign.private"] {
            let call = || MessagePart::tool_call(raw, "read", json!({}));
            let result = || MessagePart::tool_result(raw, "read", "private-output", false, false);
            for rows in [
                vec![message(2, Role::Assistant, vec![call(), call()])],
                vec![
                    message(2, Role::Tool, vec![result()]),
                    message(3, Role::Assistant, vec![call()]),
                ],
                vec![
                    message(2, Role::Assistant, vec![call(), result()]),
                    message(3, Role::Tool, vec![result()]),
                ],
                vec![
                    message(2, Role::Assistant, vec![call()]),
                    message(3, Role::User, vec![MessagePart::text("again")]),
                    message(4, Role::Assistant, vec![call()]),
                ],
            ] {
                let mut req = request();
                req.messages.extend(rows);
                let Err(ProviderError::Unsupported { message }) =
                    PreparedRequest::build(&config(), &req)
                else {
                    panic!("ambiguous history accepted")
                };
                assert!(!message.contains(raw));
                assert!(!message.contains("private"));
            }
        }
    }

    #[test]
    fn tool_id_rewrites_preserve_a_single_window_edge_and_unknown_input() {
        let mut req = request();
        req.messages.extend([
            message(
                2,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "before.1", "read", "earlier", false, false,
                )],
            ),
            message(
                3,
                Role::Assistant,
                vec![MessagePart::tool_call("after.2", "read", Value::Null)],
            ),
        ]);
        let body =
            serde_json::to_value(PreparedRequest::build(&config(), &req).unwrap().body).unwrap();
        assert_eq!(body["messages"][0]["content"][1]["tool_use_id"], "before_1");
        assert_eq!(body["messages"][1]["content"][0]["id"], "after_2");
        assert_eq!(body["messages"][1]["content"][0]["input"], json!({}));
    }

    #[test]
    fn unsigned_tool_history_restores_empty_input_and_preserves_literal_results() {
        for text in ["", "null", r#"{"count":0}"#, " /\\\" \nline\t△\r\n "] {
            let mut req = request();
            req.tools[0] = ToolDefinition::new("list", "list", json!({"type":"object"}));
            req.messages.push(message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call("toolu_1", "list", Value::Null)],
            ));
            req.messages.push(message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "toolu_1", "list", text, true, false,
                )],
            ));
            let prepared = PreparedRequest::build(&config(), &req).unwrap();
            let body = serde_json::to_value(prepared.body).unwrap();
            assert_eq!(
                body["messages"][1]["content"][0],
                json!({"type":"tool_use","id":"toolu_1","name":"list","input":{}})
            );
            assert_eq!(
                body["messages"][2]["content"][0],
                json!({"type":"tool_result","tool_use_id":"toolu_1","content":text,"is_error":true})
            );
            assert!(
                matches!(&req.messages[1].parts[0], MessagePart::ToolCall { arguments, .. } if arguments.is_null())
            );
        }
    }

    #[test]
    fn reasoning_replay_orders_thinking_first_and_preserves_signature_verbatim() {
        let signature = "  Sig+/=EXACT==  ".to_owned();
        let mut request = request();
        request.messages = vec![
            message(1, Role::User, vec![MessagePart::text("think")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::text("answer"),
                    MessagePart::reasoning("reasoning text", Some(signature.clone())),
                    MessagePart::tool_call("toolu_1", "read", json!({"path": "a.txt"})),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "toolu_1", "read", "content", true, false,
                )],
            ),
        ];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        // Replaying thinking blocks requests the interleaved-thinking beta header even without
        // `reasoning_effort`.
        assert_eq!(prepared.beta_header, Some(INTERLEAVED_THINKING_BETA));
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        let assistant = &body["messages"][1];
        assert_eq!(assistant["role"], "assistant");
        assert_eq!(
            assistant["content"][0],
            json!({"type": "thinking", "thinking": "reasoning text", "signature": signature})
        );
        assert_eq!(assistant["content"][1]["type"], "text");
        assert_eq!(assistant["content"][2]["type"], "tool_use");
        assert_eq!(
            body["messages"][2],
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "content", "is_error": true}
            ]})
        );
    }

    #[test]
    fn user_text_and_images_serialize_as_ordered_anthropic_content_blocks() {
        let mut request = request();
        request.messages = vec![message(
            1,
            Role::User,
            vec![
                MessagePart::text("What colour is this?"),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
                MessagePart::image("image/jpeg", "/9j/4AAQ", None),
            ],
        )];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(
            body["messages"],
            json!([{
                "role": "user",
                "content": [
                    {"type": "text", "text": "What colour is this?"},
                    {
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/png",
                            "data": "iVBORw0KGgo="
                        }
                    },
                    {
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/jpeg",
                            "data": "/9j/4AAQ"
                        }
                    }
                ]
            }])
        );
    }

    #[test]
    fn image_only_user_turn_emits_only_image_blocks_without_an_empty_text_block() {
        let mut request = request();
        request.messages = vec![message(
            1,
            Role::User,
            vec![MessagePart::image("image/png", "iVBORw0KGgo=", None)],
        )];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(
            body["messages"][0]["content"],
            json!([{
                "type": "image",
                "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}
            }])
        );
        // No text block was invented for the image-only prompt.
        assert!(body["messages"][0]["content"]
            .as_array()
            .expect("content array")
            .iter()
            .all(|block| block["type"] != "text"));
    }

    const PDF_B64: &str = "JVBERi0xLjQK";

    #[test]
    fn user_text_image_and_pdf_serialize_in_order_with_exact_document_block() {
        let mut request = request();
        request.messages = vec![message(
            1,
            Role::User,
            vec![
                MessagePart::text("Summarize the image and the PDF."),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
                MessagePart::document("application/pdf", PDF_B64, Some("report.pdf".to_owned())),
                MessagePart::text("Then compare both."),
            ],
        )];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(
            body["messages"],
            json!([{
                "role": "user",
                "content": [
                    {"type": "text", "text": "Summarize the image and the PDF."},
                    {
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/png",
                            "data": "iVBORw0KGgo="
                        }
                    },
                    {
                        "type": "document",
                        "source": {
                            "type": "base64",
                            "media_type": "application/pdf",
                            "data": PDF_B64
                        }
                    },
                    {"type": "text", "text": "Then compare both."}
                ]
            }])
        );
        // The exact document block shape: no `title`, no filename and no
        // `cache_control` unless a caller explicitly marks the part.
        let document = &body["messages"][0]["content"][2];
        assert_eq!(
            document.as_object().expect("document object").len(),
            2,
            "document block must only carry type + source"
        );
        assert_eq!(
            document["source"].as_object().expect("source object").len(),
            3,
            "source must only carry type + media_type + data"
        );
    }

    #[test]
    fn pdf_only_user_turn_emits_only_a_document_block() {
        let mut request = request();
        request.messages = vec![message(
            1,
            Role::User,
            vec![MessagePart::document(
                "application/pdf",
                PDF_B64,
                Some("report.pdf".to_owned()),
            )],
        )];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(
            body["messages"][0]["content"],
            json!([{
                "type": "document",
                "source": {
                    "type": "base64",
                    "media_type": "application/pdf",
                    "data": PDF_B64
                }
            }])
        );
        assert!(body["messages"][0]["content"]
            .as_array()
            .expect("content array")
            .iter()
            .all(|block| block["type"] != "text"));
    }

    #[test]
    fn cache_markers_on_document_carrying_messages_stay_on_the_marked_part() {
        let user_id = Uuid::from_u128(7);
        let mut request = request();
        request.messages = vec![message(
            7,
            Role::User,
            vec![
                MessagePart::text("read this"),
                MessagePart::document("application/pdf", PDF_B64, None),
            ],
        )];
        // The runtime only marks cacheable parts (the text at index 0); the
        // document after it stays uncached but still serializes intact.
        request.prompt_cache_breakpoints = vec![
            PromptCacheBreakpoint::SystemPrompt,
            PromptCacheBreakpoint::Message {
                message_id: user_id,
                part_index: 0,
            },
        ];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        let content = body["messages"][0]["content"]
            .as_array()
            .expect("content array");
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["cache_control"], json!({"type": "ephemeral"}));
        assert!(content[0]["type"] == "text");
        assert!(content[1].get("cache_control").is_none());
        assert_eq!(content[1]["type"], "document");

        // A caller that explicitly marks the document part gets the marker on
        // the document block itself (Anthropic accepts cache_control on
        // document blocks).
        let mut document_marked = request;
        document_marked.prompt_cache_breakpoints = vec![PromptCacheBreakpoint::Message {
            message_id: user_id,
            part_index: 1,
        }];
        let prepared = PreparedRequest::build(&config(), &document_marked).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        let content = body["messages"][0]["content"]
            .as_array()
            .expect("content array");
        assert!(content[0].get("cache_control").is_none());
        assert_eq!(content[1]["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn stray_or_non_pdf_documents_on_assistant_and_tool_rows_are_ignored() {
        let mut request = request();
        request.messages = vec![
            message(1, Role::User, vec![MessagePart::text("hi")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::text("answer"),
                    MessagePart::document("application/pdf", PDF_B64, None),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![
                    MessagePart::tool_result("toolu_1", "read", "content", false, false),
                    MessagePart::document("application/pdf", PDF_B64, None),
                ],
            ),
            // A non-PDF "document" on a user row is skipped instead of being
            // sent as an invalid application/pdf block.
            message(
                4,
                Role::User,
                vec![
                    MessagePart::text("next"),
                    MessagePart::document("text/plain", "aGVsbG8=", None),
                ],
            ),
        ];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(
            body["messages"][1]["content"],
            json!([{"type": "text", "text": "answer"}])
        );
        // Anthropic combines consecutive user-role rows, including tool
        // results followed by another user prompt. Check the full sequence.
        assert_eq!(body["messages"].as_array().unwrap().len(), 3);
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(
            body["messages"][2]["content"],
            json!([{
                "type": "tool_result",
                "tool_use_id": "toolu_1",
                "content": "content",
                "is_error": false
            }, {"type": "text", "text": "next"}])
        );
        assert!(!body.to_string().contains("\"document\""));
        assert!(!body.to_string().contains(PDF_B64));
    }

    #[test]
    fn cache_breakpoints_on_image_carrying_messages_stay_on_the_marked_part() {
        let user_id = Uuid::from_u128(1);
        let mut request = request();
        request.messages = vec![message(
            1,
            Role::User,
            vec![
                MessagePart::text("describe"),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("a.png".to_owned())),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("b.png".to_owned())),
            ],
        )];
        // The core runtime marks only cacheable parts (the text at index 0);
        // the images after it stay uncached but still serialize intact.
        request.prompt_cache_breakpoints = vec![
            PromptCacheBreakpoint::SystemPrompt,
            PromptCacheBreakpoint::Message {
                message_id: user_id,
                part_index: 0,
            },
        ];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        let content = body["messages"][0]["content"]
            .as_array()
            .expect("content array");
        assert_eq!(content.len(), 3);
        assert_eq!(content[0]["cache_control"], json!({"type": "ephemeral"}));
        assert!(content[1].get("cache_control").is_none());
        assert!(content[2].get("cache_control").is_none());
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[2]["type"], "image");

        // A caller that explicitly marks an image part gets the marker on that
        // image block (Anthropic accepts cache_control on image blocks).
        let mut image_marked = request;
        image_marked.prompt_cache_breakpoints = vec![PromptCacheBreakpoint::Message {
            message_id: user_id,
            part_index: 2,
        }];
        let prepared = PreparedRequest::build(&config(), &image_marked).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        let content = body["messages"][0]["content"]
            .as_array()
            .expect("content array");
        assert!(content[0].get("cache_control").is_none());
        assert!(content[1].get("cache_control").is_none());
        assert_eq!(content[2]["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn stray_images_on_assistant_and_tool_rows_are_ignored() {
        let mut request = request();
        request.messages = vec![
            message(1, Role::User, vec![MessagePart::text("hi")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::text("answer"),
                    MessagePart::image("image/png", "iVBORw0KGgo=", None),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![
                    MessagePart::tool_result("toolu_1", "read", "content", false, false),
                    MessagePart::image("image/png", "iVBORw0KGgo=", None),
                ],
            ),
        ];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(
            body["messages"][1]["content"],
            json!([{"type": "text", "text": "answer"}])
        );
        assert_eq!(
            body["messages"][2]["content"],
            json!([{
                "type": "tool_result",
                "tool_use_id": "toolu_1",
                "content": "content",
                "is_error": false
            }])
        );
        assert!(!body.to_string().contains("\"image\""));
    }

    const TOOL_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    fn tool_image(media_type: &str, name: Option<&str>) -> ToolResultImage {
        ToolResultImage {
            media_type: media_type.to_owned(),
            data: TOOL_PNG_B64.to_owned(),
            name: name.map(str::to_owned),
        }
    }

    #[test]
    fn mixed_case_image_types_are_canonical_for_user_and_tool_blocks() {
        use opencode_core::image::{encode_base64, validate_tool_result_image};
        let provider =
            AnthropicProvider::new(AnthropicConfig::new("https://api.anthropic.com/", "test"))
                .with_provider_id("anthropic");
        for (mime, bytes) in [
            ("ImAgE/PNG", b"\x89PNG\r\n\x1a\n".as_slice()),
            ("IMAGE/Jpeg", b"\xff\xd8\xff"),
            ("iMaGe/WEbp", b"RIFF1234WEBP"),
            ("image/GIF", b"GIF89a"),
        ] {
            let data = encode_base64(bytes);
            let name = Some("PRIVATE-file".to_owned());
            let image = ToolResultImage::new(mime, &data, name.clone());
            let (canonical, _) = validate_tool_result_image(&image).unwrap();
            let mut req = request();
            req.messages = vec![
                message(1, Role::User, vec![MessagePart::image(mime, &data, name)]),
                message(
                    2,
                    Role::Assistant,
                    vec![MessagePart::tool_call("toolu_1", "read", json!({}))],
                ),
                message(
                    3,
                    Role::Tool,
                    vec![MessagePart::tool_result_with_images(
                        "toolu_1",
                        "read",
                        "diagram",
                        false,
                        false,
                        vec![image],
                    )],
                ),
            ];
            let (prepared, _) = provider.prepare(&req, false).unwrap();
            assert!(prepared.private);
            let body = serde_json::to_value(prepared.body).unwrap();
            let block = json!({"type":"image", "source":{
                "type": "base64", "media_type": canonical.media_type, "data": data
            }});
            assert_eq!(body["messages"][0]["content"][0], block);
            let result = &body["messages"][2]["content"][0];
            assert_eq!(result["tool_use_id"], "toolu_1");
            assert_eq!(result["content"][0]["text"], "diagram");
            assert_eq!(result["content"][1], block);
            assert!(!body.to_string().contains("PRIVATE-file"));
        }
    }

    #[test]
    fn image_case_normalization_does_not_promote_other_media_to_supported_images() {
        for mime in [
            "IMAGE/JPG",
            "IMAGE/PNG;private",
            " IMAGE/PNG",
            "IMAGE/SVG+XML",
        ] {
            assert_eq!(WireImageSource::base64(mime, TOOL_PNG_B64).media_type, mime);
        }
    }

    #[test]
    fn tool_result_images_become_ordered_anthropic_content_blocks() {
        let shot = message(
            3,
            Role::Tool,
            vec![
                MessagePart::tool_result_with_images(
                    "toolu_1",
                    "browser_screenshot",
                    "Screenshot of Example (https://example.com) — 800×600, attached as tool-result image.",
                    false,
                    false,
                    vec![
                        tool_image("image/png", Some("browser-screenshot.png")),
                        tool_image("image/jpeg", None),
                    ],
                ),
                MessagePart::tool_result("toolu_2", "read", "file body", false, false),
            ],
        );
        let shot_id = shot.id;
        let mut request = request();
        request.messages = vec![
            message(1, Role::User, vec![MessagePart::text("take a screenshot")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("toolu_1", "browser_screenshot", json!({})),
                    MessagePart::tool_call("toolu_2", "read", json!({"path": "a.txt"})),
                ],
            ),
            shot,
        ];
        // Cache breakpoint on the tool_result part still lands on the
        // enclosing tool_result block (not invented inside its content array).
        request.prompt_cache_breakpoints = vec![PromptCacheBreakpoint::Message {
            message_id: shot_id,
            part_index: 0,
        }];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][1]["role"], "assistant");
        let tool_results = body["messages"][2]["content"]
            .as_array()
            .expect("tool_result blocks");
        assert_eq!(body["messages"][2]["role"], "user");
        assert_eq!(tool_results.len(), 2, "one block per ToolResult part");
        assert_eq!(
            tool_results[0],
            json!({
                "type": "tool_result",
                "tool_use_id": "toolu_1",
                "content": [
                    {
                        "type": "text",
                        "text": "Screenshot of Example (https://example.com) — 800×600, attached as tool-result image."
                    },
                    {
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/png",
                            "data": TOOL_PNG_B64
                        }
                    },
                    {
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": "image/jpeg",
                            "data": TOOL_PNG_B64
                        }
                    }
                ],
                "is_error": false,
                "cache_control": {"type": "ephemeral"}
            })
        );
        // Image blocks inside the tool_result array never carry their own
        // cache marker; the enclosing tool_result block is the cache target.
        assert!(tool_results[0]["content"][1].get("cache_control").is_none());
        assert!(tool_results[0]["content"][2].get("cache_control").is_none());
        // Text-only sibling keeps the historical plain-string wire shape and
        // valid tool_use_id pairing.
        assert_eq!(
            tool_results[1],
            json!({
                "type": "tool_result",
                "tool_use_id": "toolu_2",
                "content": "file body",
                "is_error": false
            })
        );
        assert_eq!(body["messages"][1]["content"][0]["type"], "tool_use");
        assert_eq!(body["messages"][1]["content"][0]["id"], "toolu_1");
        assert_eq!(body["messages"][1]["content"][1]["id"], "toolu_2");
    }

    #[test]
    fn image_only_tool_result_omits_the_empty_text_block() {
        let mut request = request();
        request.messages = vec![
            message(1, Role::User, vec![MessagePart::text("screenshot")]),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "toolu_1",
                    "browser_screenshot",
                    json!({}),
                )],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "toolu_1",
                    "browser_screenshot",
                    "",
                    false,
                    false,
                    vec![tool_image("image/png", Some("shot.png"))],
                )],
            ),
        ];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        let content = &body["messages"][2]["content"][0]["content"];
        assert_eq!(
            content,
            &json!([{
                "type": "image",
                "source": {
                    "type": "base64",
                    "media_type": "image/png",
                    "data": TOOL_PNG_B64
                }
            }])
        );
    }

    #[test]
    fn error_tool_result_with_images_keeps_is_error_flag() {
        let mut request = request();
        request.messages = vec![
            message(1, Role::User, vec![MessagePart::text("screenshot")]),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "toolu_1",
                    "browser_screenshot",
                    json!({}),
                )],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "toolu_1",
                    "browser_screenshot",
                    "partial capture",
                    true,
                    false,
                    vec![tool_image("image/png", None)],
                )],
            ),
        ];
        let prepared = PreparedRequest::build(&config(), &request).expect("build request");
        let body = serde_json::to_value(&prepared.body).expect("serialize body");
        let block = &body["messages"][2]["content"][0];
        assert_eq!(block["is_error"], true);
        assert_eq!(block["content"][0]["text"], "partial capture");
        assert_eq!(block["content"][1]["type"], "image");
    }

    #[test]
    fn empty_message_history_is_rejected() {
        let mut request = request();
        request.messages = vec![message(
            1,
            Role::Assistant,
            vec![MessagePart::step_meta("claude", 1, 2, 0, 0, 0.0)],
        )];
        let error = PreparedRequest::build(&config(), &request).expect_err("must reject");
        assert!(matches!(error, ProviderError::Unsupported { .. }));
    }

    #[test]
    fn parse_retry_after_accepts_numeric_seconds_only() {
        assert_eq!(parse_retry_after("0"), Some(Duration::ZERO));
        assert_eq!(parse_retry_after(" 2 "), Some(Duration::from_secs(2)));
        assert_eq!(parse_retry_after("0.5"), Some(Duration::from_millis(500)));
        assert_eq!(parse_retry_after("-1"), None);
        assert_eq!(parse_retry_after("NaN"), None);
        assert_eq!(parse_retry_after(""), None);
        assert_eq!(parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT"), None);
    }

    #[test]
    fn retry_delay_honors_retry_after_and_bounds_backoff() {
        let policy = RetryPolicy {
            max_retries: 3,
            base_delay: Duration::from_millis(10),
            max_delay: Duration::from_millis(20),
            max_retry_after: Duration::from_secs(30),
        };
        for attempt in 0..8 {
            let delay = retry_delay(&policy, attempt, None);
            assert!(delay >= Duration::from_millis(10));
            assert!(delay <= Duration::from_millis(20));
        }
        let honored = retry_delay(&policy, 0, Some(Duration::from_secs(2)));
        assert_eq!(honored, Duration::from_secs(2));
        let capped = retry_delay(&policy, 0, Some(Duration::from_secs(600)));
        assert_eq!(capped, Duration::from_secs(30));
        let zero = retry_delay(&policy, 0, Some(Duration::ZERO));
        assert!(zero >= Duration::from_millis(10));
        assert!(zero <= Duration::from_millis(20));

        // Even a pathological policy must not overflow or panic while adding jitter.
        let huge = RetryPolicy {
            max_retries: 3,
            base_delay: Duration::MAX,
            max_delay: Duration::MAX,
            max_retry_after: Duration::MAX,
        };
        let delay = retry_delay(&huge, 3, None);
        assert!(delay >= Duration::MAX / 2);
    }

    #[test]
    fn retry_policy_defaults_match_frozen_policy() {
        let policy = RetryPolicy::default();
        assert_eq!(policy.max_retries, 3);
        assert_eq!(policy.base_delay, Duration::from_millis(500));
        assert_eq!(policy.max_delay, Duration::from_secs(8));
        assert_eq!(policy.max_retry_after, Duration::from_secs(900));
    }

    #[test]
    fn http_errors_map_statuses_and_redact_the_api_key() {
        let secret = "sk-ant-super-secret";
        let actionable = "Unexpected invalid_encrypted_content field";
        assert_eq!(http_error_message(400, actionable, secret), actionable);
        assert_eq!(
            http_error_message(409, "invalid_encrypted_content", secret),
            "invalid_encrypted_content"
        );
        let body = json!({
            "type": "error",
            "error": {"type": "authentication_error", "message": "bad key sk-ant-super-secret"}
        })
        .to_string();
        let auth = map_http_error(401, &body, None, secret);
        match &auth {
            ProviderError::Auth { message } => {
                assert!(message.contains("authentication_error"));
                assert!(!message.contains(secret));
                assert!(message.contains(REDACTED));
            }
            other => panic!("expected Auth, got {other:?}"),
        }
        assert!(matches!(
            map_http_error(403, &body, None, secret),
            ProviderError::Auth { .. }
        ));
        let limited = map_http_error(
            429,
            "{\"type\":\"error\",\"error\":{\"type\":\"rate_limit_error\",\"message\":\"slow down\"}}",
            Some(Duration::from_secs(1)),
            secret,
        );
        match limited {
            ProviderError::RateLimited {
                message,
                retry_after,
            } => {
                assert!(message.contains("rate_limit_error: slow down"));
                assert_eq!(retry_after, Some(Duration::from_secs(1)));
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }
        let server = map_http_error(500, "  upstream   exploded  ", None, secret);
        match server {
            ProviderError::Http {
                status,
                message,
                retry_after,
            } => {
                assert_eq!(status, 500);
                assert_eq!(message, "upstream exploded");
                assert_eq!(retry_after, None);
            }
            other => panic!("expected Http, got {other:?}"),
        }
    }

    #[test]
    fn error_excerpts_are_bounded() {
        let long = "x".repeat(4_000);
        let message = http_error_message(400, &long, "secret");
        assert!(message.chars().count() <= MAX_ERROR_MESSAGE_CHARS + 1);
        assert!(message.ends_with('…'));
        let empty = http_error_message(500, "", "secret");
        assert!(empty.contains("empty response body"));
        let redacted = redact_secret("prefix secret suffix", "secret");
        assert_eq!(redacted, "prefix [redacted] suffix");
        assert_eq!(redact_secret("unchanged", ""), "unchanged");
    }

    #[test]
    fn debug_output_never_contains_the_api_key() {
        let provider = AnthropicProvider::new(config());
        let rendered = format!("{provider:?}");
        assert!(!rendered.contains("test-api-key"));
        assert!(rendered.contains(REDACTED));
    }
}

#[cfg(test)]
mod bounded_input_tests {
    use super::*;
    #[tokio::test]
    async fn event_limit_is_terminal_even_on_private_streams_and_never_returns_a_later_stop() {
        let wire=b"event: message_stop\r\ndata: {\"private\":\"not-for-errors\"}\r\ndata: }\r\n\r\nevent: message_stop\r\ndata: {}\r\n\r\n";
        for private in [true, false] {
            let body = futures::stream::iter(wire.chunks(1).map(Ok));
            let events = stream_limits::event_lines(Box::pin(body), 46).eventsource();
            let mut stream = scoped_stream(Box::pin(events), "KEY", false, None, private, false);
            let Some(Err(ProviderError::Decode { message })) = stream.next().await else {
                panic!("missing overflow")
            };
            assert_eq!(message, "Anthropic event exceeded the input limit.");
            assert!(stream.next().await.is_none());
        }
    }

    #[tokio::test]
    async fn split_crlf_never_dispatches_an_incomplete_event_or_ends_an_open_message() {
        let frames = [
            "event: content_block_delta\r",
            "\ndata: {\"index\":0,\r",
            "\ndata: \"delta\":{\"type\":\"text_delta\",\"text\":\"猫\"}}\r",
            "\n\r",
            "\nevent: message_stop\r",
            "\ndata: {}",
        ];
        let body = futures::stream::iter(frames.map(|s| Ok(s.as_bytes())));
        let input = stream_limits::event_lines(Box::pin(body), 1024).eventsource();
        let mut stream = event_stream(Box::pin(input), "", false);
        assert_eq!(
            stream.next().await.unwrap().unwrap(),
            StreamChunk::TextDelta("猫".into())
        );
        assert!(matches!(
            stream.next().await,
            Some(Err(ProviderError::Stream { .. }))
        ));
        assert!(stream.next().await.is_none());
    }
}
