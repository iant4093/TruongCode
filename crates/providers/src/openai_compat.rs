//! OpenAI-compatible Chat Completions and stateless Responses streaming.
//!
//! Streams `POST {base_url}/chat/completions` SSE responses into
//! [`opencode_core::provider::StreamChunk`]s. The adapter accumulates
//! fragmented `delta.tool_calls` by `index`, captures scalar and structured reasoning,
//! asks compatible endpoints for usage (`stream_options.include_usage`), and applies the
//! frozen provider retry policy before any chunk is yielded.

use crate::replay_key;

mod affinity;
mod charge;
mod chat_calls;
mod chat_history;
mod chat_ids;
mod content;
mod deepseek;
mod framing;
mod google;
mod interactions;
mod mistral;
mod native_compaction;
pub use native_compaction::supports_native_compaction;
mod openrouter;
mod recording;
mod responses_patch;
mod responses_request;
mod responses_socket;
mod responses_stream;
mod routes;
#[cfg(test)]
mod termination;
mod tool_updates;
mod usage;
use responses_stream::replay::Scope;

use crate::response_error::{self, Media};
use crate::timeout::{
    http_client, response_retry_after, retry_veto, should_retry, ProviderTimeouts,
};
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::stream_limits::{self, Body, Lines, ReadError};
use async_trait::async_trait;
use futures::StreamExt;
use opencode_core::document::{sanitize_document_name, PDF_MEDIA_TYPE};
use opencode_core::message::{Message, MessagePart, Role, ToolResultImage};
use opencode_core::provider::{
    CompletionRequest, Provider, ProviderError, ProviderStream, ReasoningEffort, RetryObserver,
    StreamChunk,
};
use serde::Serialize;
use serde_json::Value;

/// Maximum number of bytes read from a failed HTTP response body.
const ERROR_BODY_LIMIT: usize = 2048;
/// Maximum number of characters kept from an error body / provider message.
const ERROR_EXCERPT_CHARS: usize = 512;

enum Protocol {
    Chat,
    DeepSeek(deepseek::Scope),
    Google(google::Scope),
    Interactions(interactions::Scope),
    Mistral(mistral::Scope),
    OpenRouter(openrouter::Scope),
    Responses { scope: Scope, report_tier: bool },
}

/// Request projection is separate from stream handling. Some Mistral
/// models use the same tool/media protocol without verified effort flags.
#[derive(Clone, Copy)]
enum ChatWire<'a> {
    OpenAi,
    Responses,
    DeepSeek(&'a deepseek::Scope),
    Google(&'a google::Scope),
    Mistral(Option<&'a mistral::Scope>),
    OpenRouter(&'a openrouter::Scope),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrivateHistory {
    DeepSeek,
    Google,
    Media,
    Mistral,
    OpenRouter,
    Patch,
    Responses,
    Routing,
    Structured,
    ToolUpdate,
}

enum ChatCapture {
    DeepSeek(deepseek::Capture),
    Mistral(mistral::Capture),
    OpenRouter(openrouter::Capture),
}

impl ChatCapture {
    fn observe(&mut self, chunk: &StreamChunk) -> Option<()> {
        match self {
            Self::DeepSeek(capture) => capture.observe(chunk),
            Self::Mistral(capture) => capture.observe(chunk),
            Self::OpenRouter(capture) => capture.observe(chunk),
        }
    }

    fn finish(self) -> Option<StreamChunk> {
        match self {
            Self::DeepSeek(capture) => capture.finish(),
            Self::Mistral(capture) => capture.finish(),
            Self::OpenRouter(capture) => capture.finish(),
        }
    }
}

impl Protocol {
    // A response schema describes the final answer, never the arguments
    // of the tools. Attach before a socket upgrade or the HTTP retry loop.
    fn constrain(&self, body: &mut Value, schema: &Value) -> Result<(), ProviderError> {
        let format = serde_json::json!({"name":"answer","strict":true,"schema":schema});
        match self {
            Self::Responses { .. } => {
                body["text"]["format"] = format;
                body["text"]["format"]["type"] = Value::String("json_schema".into());
            }
            Self::Interactions(_) => {
                body["response_format"] = serde_json::json!({"type":"text","mime_type":"application/json","schema":schema});
            }
            Self::DeepSeek(_) => {
                return Err(ProviderError::Unsupported {
                    message: "This provider route does not support a strict answer schema.".into(),
                })
            }
            _ => {
                body["response_format"] =
                    serde_json::json!({"type":"json_schema","json_schema":format})
            }
        }
        Ok(())
    }

    fn encode(&self, request: &CompletionRequest, endpoint: &str) -> Result<Value, ProviderError> {
        let wire = match self {
            Self::Chat => None,
            Self::DeepSeek(scope) => Some(ChatWire::DeepSeek(scope)),
            Self::Google(scope) => Some(ChatWire::Google(scope)),
            Self::Interactions(scope) => return scope.encode(request),
            Self::Mistral(scope) => Some(ChatWire::Mistral(Some(scope))),
            Self::OpenRouter(scope) => Some(ChatWire::OpenRouter(scope)),
            Self::Responses { scope, .. } => return responses_request::encode(request, scope),
        };
        encode_for_endpoint(request, endpoint, wire)
    }

    fn private_history(&self, body: &Value) -> Option<PrivateHistory> {
        match self {
            Self::Responses { scope, .. } => {
                let encrypted = body["input"].as_array()?.iter().any(|item| {
                    matches!(item["type"].as_str(), Some("reasoning" | "compaction"))
                        && item["encrypted_content"].is_string()
                });
                if encrypted {
                    Some(PrivateHistory::Responses)
                } else {
                    scope
                        .patch_session
                        .is_some()
                        .then_some(PrivateHistory::Patch)
                }
            }
            Self::DeepSeek(_) => body["messages"]
                .as_array()?
                .iter()
                .any(|msg| {
                    msg["reasoning_content"]
                        .as_str()
                        .is_some_and(|text| !text.is_empty())
                })
                .then_some(PrivateHistory::DeepSeek),
            Self::Interactions(_) => Some(PrivateHistory::Media),
            Self::Google(_) => body["messages"]
                .as_array()?
                .iter()
                .filter_map(|msg| msg["tool_calls"].as_array())
                .flatten()
                .any(|call| call["extra_content"]["google"]["thought_signature"].is_string())
                .then_some(PrivateHistory::Google),
            Self::Mistral(_) => body["messages"]
                .as_array()?
                .iter()
                .filter_map(|msg| msg["content"].as_array())
                .flatten()
                .any(|part| part["type"] == "thinking")
                .then_some(PrivateHistory::Mistral),
            // An error can echo a routing identifier even on the first turn.
            Self::OpenRouter(_) if body["prompt_cache_key"].is_string() => {
                Some(PrivateHistory::OpenRouter)
            }
            Self::OpenRouter(_) => body["messages"]
                .as_array()?
                .iter()
                .any(|msg| {
                    msg["reasoning_details"].is_array()
                        || msg["reasoning"].is_string()
                        || msg["annotations"].is_array()
                })
                .then_some(PrivateHistory::OpenRouter),
            Self::Chat => None,
        }
    }
}

/// Connection settings for [`OpenAiCompatProvider`].
///
/// `base_url` is the API prefix (for OpenAI: `https://api.openai.com/v1`); the
/// adapter appends `/chat/completions`. An explicit endpoint ending in
/// `/responses` selects the Responses API. A trailing `/` is ignored.
/// At the bundled OpenCode prefix, Muse Ember Free uses Responses.
#[derive(Clone, PartialEq, Eq)]
pub struct OpenAiCompatConfig {
    pub base_url: String,
    pub api_key: String,
}

impl std::fmt::Debug for OpenAiCompatConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiCompatConfig")
            .field("base_url", &"[redacted]")
            .field("api_key", &"[redacted]")
            .finish()
    }
}

/// Retry knobs for [`OpenAiCompatProvider`].
///
/// Production defaults follow the frozen policy: up to 3 retries with
/// exponential backoff plus jitter. `max_delay` only bounds the exponential
/// backoff. Server delays of 15 minutes or more surface the HTTP error immediately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Number of retries after the initial attempt (3 means 4 attempts total).
    pub max_retries: u32,
    /// Delay used for the first retry before exponential growth and jitter.
    pub base_delay: Duration,
    /// Upper bound for computed exponential backoff delays.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            base_delay: Duration::from_millis(500),
            max_delay: Duration::from_secs(8),
        }
    }
}

/// Streaming client for OpenAI-compatible Chat Completions APIs.
pub struct OpenAiCompatProvider {
    tool_history: crate::tool_updates::History,
    socket: Option<responses_socket::Pool>,
    concise_responses: bool,
    client: Result<reqwest::Client, ProviderError>,
    timeouts: ProviderTimeouts,
    config: OpenAiCompatConfig,
    provider_id: String,
    check_pdf_attachments: bool,
    api: Option<opencode_core::model::ProviderApi>,
    model_aliases: BTreeMap<String, String>,
    cache_workspace: Option<blake3::Hash>,
    cache_lookup: Option<affinity::Lookup>,
    retry: RetryPolicy,
}

impl OpenAiCompatProvider {
    /// Build a provider with the production retry policy.
    pub fn new(config: OpenAiCompatConfig) -> Self {
        Self::with_tls_roots(config, Vec::new())
    }

    /// Use host-provided extra certificate roots alongside platform trust.
    /// Only the embedding application may choose them.
    pub fn with_tls_roots(config: OpenAiCompatConfig, roots: Vec<reqwest::Certificate>) -> Self {
        Self::with_responses_transport(config, roots, false)
    }

    /// Enable connection reuse only for the native OpenAI Responses route.
    /// Custom gateways and other compatible providers always retain HTTP.
    pub fn with_responses_transport(
        config: OpenAiCompatConfig,
        roots: Vec<reqwest::Certificate>,
        websocket: bool,
    ) -> Self {
        let socket =
            if websocket && config.base_url.trim_end_matches('/') == responses_socket::ENDPOINT {
                crate::timeout::upgrade_client(roots.clone())
                    .ok()
                    .map(responses_socket::Pool::new)
            } else {
                None
            };
        Self {
            socket,
            concise_responses: false,
            tool_history: Default::default(),
            client: http_client(roots),
            timeouts: ProviderTimeouts::default(),
            config,
            provider_id: "openai_compat".to_owned(),
            check_pdf_attachments: false,
            api: None,
            model_aliases: BTreeMap::new(),
            cache_workspace: None,
            cache_lookup: None,
            retry: RetryPolicy::default(),
        }
    }

    /// Prefer shorter generated answers on supported direct OpenAI Responses
    /// models. This is independent of reasoning effort and the transport.
    pub fn with_concise_responses(mut self, enabled: bool) -> Self {
        self.concise_responses = enabled;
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

    /// Isolate provider-specific replay data when several catalog entries
    /// route the same model through one compatible endpoint.
    pub fn with_provider_id(mut self, id: &str) -> Self {
        self.provider_id = id.to_owned();
        self
    }

    /// Use explicit gateway aliases for this provider only. An unmapped
    /// model containing a slash is a literal ID, not an implicit alias.
    pub fn with_model_aliases(mut self, aliases: &BTreeMap<String, String>) -> Self {
        self.model_aliases.clone_from(aliases);
        self
    }

    /// Partition supported OpenAI and OpenRouter routing hints by workspace.
    /// Other endpoints ignore this scope. Without an absolute root the
    /// adapter sends no routing key, even for a recognized session.
    pub fn with_cache_workspace(mut self, root: &std::path::Path) -> Self {
        self.cache_workspace = affinity::workspace(&self.config.base_url, root);
        self
    }

    /// Override the response header, error body and stream inactivity limits.
    /// Each limit must be positive. A zero limit fails before any request.
    pub fn with_timeouts(mut self, timeouts: ProviderTimeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// Override retry behavior (used by tests to keep delays in milliseconds).
    pub fn with_retry_policy(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    fn uses_responses(&self) -> bool {
        self.config
            .base_url
            .trim_end_matches('/')
            .ends_with("/responses")
    }

    fn routing_privacy(&self, body: &Value) -> Option<PrivateHistory> {
        (self.provider_id == "openai" && body["prompt_cache_key"].is_string())
            .then_some(PrivateHistory::Routing)
    }

    fn endpoint(&self) -> String {
        let base = self.config.base_url.trim_end_matches('/');
        if self.uses_responses() || base.ends_with("/chat/completions") {
            return base.to_owned();
        }
        format!("{base}/chat/completions")
    }

    // Mistral can echo prompt fragments in errors on the first turn and
    // even on models that use ordinary Chat instead of signed thinking.
    fn mistral_privacy(&self) -> Option<PrivateHistory> {
        (self.provider_id == "mistral"
            && routes::direct_chat(&self.provider_id, &self.config.base_url).is_some())
        .then_some(PrivateHistory::Mistral)
    }

    fn protocol(&self, endpoint: &str, model: &str) -> Protocol {
        if endpoint.ends_with("/responses") {
            return Protocol::Responses {
                scope: routes::responses_scope(
                    &self.provider_id,
                    endpoint,
                    model,
                    &self.config.api_key,
                ),
                report_tier: self.supports_fast_mode(model),
            };
        }
        if let Some(scope) =
            deepseek::Scope::new(&self.provider_id, endpoint, model, &self.config.api_key)
        {
            return Protocol::DeepSeek(scope);
        }
        if let Some(scope) =
            openrouter::Scope::new(&self.provider_id, endpoint, model, &self.config.api_key)
        {
            return Protocol::OpenRouter(scope);
        }
        if let Some(scope) =
            mistral::Scope::new(&self.provider_id, endpoint, model, &self.config.api_key)
        {
            return Protocol::Mistral(scope);
        }
        google::Scope::new(&self.provider_id, endpoint, model, &self.config.api_key)
            .map_or(Protocol::Chat, Protocol::Google)
    }

    fn build_post(
        &self,
        client: &reqwest::Client,
        url: &str,
        body: &Value,
    ) -> Result<reqwest::RequestBuilder, ProviderError> {
        let post = client
            .post(url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .json(body);
        if self.api.is_none() && url == interactions::ENDPOINT && self.provider_id == "google" {
            let value = crate::timeout::api_key_header(&self.config.api_key)?;
            return Ok(post.header("x-goog-api-key", value));
        }
        if routes::keyless_local(url, &self.config.api_key) {
            return Ok(post);
        }
        Ok(post.bearer_auth(&self.config.api_key))
    }

    #[cfg(test)]
    async fn send_attempt(
        &self,
        client: &reqwest::Client,
        url: &str,
        body: &Value,
    ) -> Result<reqwest::Response, ProviderError> {
        self.send_buffered(&self.build_post(client, url, body)?)
            .await
    }

    async fn send_buffered(
        &self,
        post: &reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, ProviderError> {
        crate::timeout::buffered_attempt(post)?
            .send()
            .await
            .map_err(|error| {
                crate::timeout::send_error(error, |error| {
                    redact_secret(
                        &format!("provider request failed: {error}"),
                        &self.config.api_key,
                    )
                })
            })
    }

    async fn classify_http_error(
        &self,
        endpoint: &str,
        response: reqwest::Response,
        private: Option<PrivateHistory>,
        media: Media,
        may_parse_pdf: bool,
    ) -> (ProviderError, bool) {
        let status = response.status().as_u16();
        if response.status().is_redirection() {
            return (
                ProviderError::Http {
                    status,
                    message:
                        "Provider redirect refused. Configure the final API endpoint directly."
                            .into(),
                    retry_after: None,
                },
                true,
            );
        }
        let retry_after = response_retry_after(response.headers());
        let veto = retry_veto(response.headers());
        if may_parse_pdf && response.status().is_server_error() {
            // OCR can finish before inference fails, even when no response
            // body arrives. Keep the original status but never resubmit it.
            return (
                ProviderError::Http {
                    status,
                    message: response_error::PARSING_NOTICE.into(),
                    retry_after,
                },
                true,
            );
        }
        let replay_allowed = private == Some(PrivateHistory::Responses)
            && responses_request::replay_headers_allow_retry(response.headers());
        let mut complete = false;
        let body = self
            .timeouts
            .read_error(Self::read_error_prefix(response, &mut complete))
            .await;
        let parsed = media == Media::Document && response_error::parsed_document(&body);
        if status == 429
            && !parsed
            && self.provider_id == "google"
            && matches!(endpoint, google::ENDPOINT | interactions::ENDPOINT)
        {
            let (error, stop) = google::quota::classify(&body, complete, retry_after);
            return (error, veto || stop);
        }
        if status == 429 && !parsed {
            if let Some(message) = response_error::quota_from_body(&body) {
                return (ProviderError::Other(format!("HTTP 429: {message}")), true);
            }
        }
        let repair_allowed = !veto && !parsed && retry_after.is_none_or(|d| d.is_zero());
        let excerpt = if parsed {
            if let Some(limit) = response_error::input_limit(status, &body) {
                // A plain 413 is enough to trigger the runner's recovery.
                return (
                    ProviderError::Other(format!(
                        "HTTP {status}: {}. {}",
                        limit.diagnostic(),
                        response_error::PARSING_NOTICE
                    )),
                    true,
                );
            }
            response_error::PARSING_NOTICE.to_owned()
        } else if let Some(private) = private {
            let safe = responses_request::private_error(private, status, &body, repair_allowed);
            response_error::with_media_count(safe, &body)
        } else {
            redact_secret(&bounded_excerpt(&body), &self.config.api_key)
        };
        let message = if matches!(status, 400 | 422)
            && excerpt == responses_request::REPLAY_REJECTION
            && !(replay_allowed && complete)
        {
            // The runner can still see a receipt that the adapter withheld.
            // Never pass an untrusted plaintext body through as a retry signal.
            "Provider rejected the request. No retry permitted.".to_owned()
        } else if excerpt.is_empty() {
            "empty response body".to_string()
        } else {
            friendly_error_message(status, &excerpt)
        };
        let error = if matches!(status, 401 | 403) {
            ProviderError::Auth { message }
        } else if status == 429 {
            if is_free_usage_limit(status, &excerpt) {
                // The OpenCode public gateway sends a long Retry-After (about an
                // hour) for its free-usage quota. Retrying would make the turn
                // appear hung, so surface the actionable refusal immediately.
                ProviderError::Other(message)
            } else {
                ProviderError::RateLimited {
                    message,
                    retry_after,
                }
            }
        } else {
            ProviderError::Http {
                status,
                message,
                retry_after,
            }
        };
        (error, veto || parsed)
    }

    async fn read_error_body(response: reqwest::Response) -> String {
        Self::read_error_prefix(response, &mut false).await
    }

    async fn read_error_prefix(response: reqwest::Response, complete: &mut bool) -> String {
        let mut stream = response.bytes_stream();
        let mut buffer: Vec<u8> = Vec::new();
        while buffer.len() < ERROR_BODY_LIMIT {
            match stream.next().await {
                Some(Ok(chunk)) => {
                    let remaining = ERROR_BODY_LIMIT - buffer.len();
                    let take = remaining.min(chunk.len());
                    buffer.extend_from_slice(&chunk[..take]);
                    if buffer.len() >= ERROR_BODY_LIMIT {
                        break;
                    }
                }
                None => {
                    // A valid JSON prefix at the cap or before a transport
                    // failure isn't evidence of a complete rejection.
                    *complete = std::str::from_utf8(&buffer).is_ok();
                    break;
                }
                Some(Err(_)) => break,
            }
        }
        String::from_utf8_lossy(&buffer).into_owned()
    }

    fn backoff_delay(&self, attempt: u32) -> Duration {
        let multiplier = 1u32.checked_shl(attempt).unwrap_or(u32::MAX);
        let capped = self
            .retry
            .base_delay
            .saturating_mul(multiplier)
            .min(self.retry.max_delay);
        if capped.is_zero() {
            return Duration::ZERO;
        }
        let jittered = capped.as_nanos() as f64 * jitter_fraction();
        let nanos = jittered.min(u64::MAX as f64) as u64;
        Duration::from_nanos(nanos)
    }

    fn response_stream(
        &self,
        response: reqwest::Response,
        protocol: Protocol,
        private_errors: bool,
        tools_requested: bool,
    ) -> ProviderStream {
        stream_limits::decode_sse(
            stream_limits::reusable(&response),
            Box::pin(response.bytes_stream()),
            |body| {
                let mut state = ResponseState::streamed(body, self.config.api_key.clone());
                state.configure(self, protocol);
                state.tools_requested = tools_requested;
                state.private_errors |= private_errors;
                Box::pin(futures::stream::unfold(state, |mut state| async move {
                    let item = state.next_item().await?;
                    Some((item, state))
                }))
            },
        )
    }
}

#[async_trait]
impl Provider for OpenAiCompatProvider {
    fn name(&self) -> &str {
        "openai_compat"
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
        if self.api.is_some()
            || self.model_aliases.contains_key(model)
            || matches!(self.config.api_key.trim(), "" | "public")
            || !usage::direct(&self.provider_id, &self.config.base_url)
        {
            return false;
        }
        match self.provider_id.as_str() {
            "openai" => self.uses_responses() && model.starts_with("gpt-"),
            "google" => google::Scope::new(
                &self.provider_id,
                google::ENDPOINT,
                model,
                &self.config.api_key,
            )
            .is_some(),
            _ => false,
        }
    }

    fn tool_recording_input(&self, model: &str) -> Option<opencode_core::RecordingInput> {
        // Multimodal function_result is distinct from the user's audio
        // prompt. Only a direct, supported Gemini Interactions route opts in.
        if self.api.is_some()
            || self.provider_id != "google"
            || self.model_aliases.contains_key(model)
            || matches!(self.config.api_key.trim(), "" | "public")
            || !usage::direct(&self.provider_id, &self.config.base_url)
        {
            return None;
        }
        google::Scope::new(
            &self.provider_id,
            google::ENDPOINT,
            model,
            &self.config.api_key,
        )?;
        opencode_core::recording::direct_recording_input(
            &self.provider_id,
            &self.config.base_url,
            model,
        )
    }

    fn preferred_compaction_window(&self, model: &str) -> Option<u32> {
        self.model_aliases
            .get(model)
            .and_then(|id| crate::context_window::preferred(id))
            .or_else(|| crate::context_window::preferred(model))
    }

    fn uses_direct_pricing(&self, provider: &str) -> bool {
        self.api.is_none()
            && self.provider_id == provider
            && usage::direct(provider, &self.config.base_url)
    }

    fn native_compactor(&self, model: &str) -> Option<&dyn opencode_core::agent::NativeCompactor> {
        self.compaction_available(model).then_some(self)
    }

    fn supports_fast_mode(&self, model: &str) -> bool {
        self.api.is_none()
            && !self.model_aliases.contains_key(model)
            && crate::fast::eligible(
                opencode_core::ProviderKind::OpenAiCompat,
                &self.provider_id,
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

impl OpenAiCompatProvider {
    fn prepare(
        &self,
        request: &CompletionRequest,
        fast: bool,
    ) -> Result<(String, Protocol, Value), ProviderError> {
        if let Some(api) = &self.api {
            use opencode_core::model::ProviderApi;
            // Custom gateways only speak the declared format. Never infer a
            // privileged route, paid service tier or alternate transport.
            self.checkpoint_endpoint(request)?;
            crate::tool_documents::check(self, request)?;
            if fast {
                crate::fast::require_eligible(false)?;
            }
            if Media::has_recording(request) {
                return Err(recording::unsupported());
            }
            let url = crate::api_path::endpoint(&self.config.base_url, api)?;
            let protocol = match api {
                ProviderApi::Messages(_) => return Err(crate::api_path::invalid()),
                ProviderApi::ChatCompletions(_) => Protocol::Chat,
                ProviderApi::Responses(_) => {
                    let mut scope = routes::responses_scope(
                        &self.provider_id,
                        &url,
                        &request.model_id,
                        &self.config.api_key,
                    );
                    scope.bind(request);
                    Protocol::Responses {
                        scope,
                        report_tier: false,
                    }
                }
            };
            let body = protocol.encode(request, &url)?;
            return Ok((url, protocol, body));
        }
        let url = if let Some(endpoint) = self.checkpoint_endpoint(request)? {
            endpoint.to_owned()
        } else if routes::opencode_responses(
            &self.provider_id,
            &self.config.base_url,
            &request.model_id,
        ) {
            format!("{}/responses", self.config.base_url.trim_end_matches('/'))
        } else {
            self.endpoint()
        };
        let (url, protocol, mut body) = self.prepare_at(request, fast, url)?;
        // Only generation is eligible. Native compaction calls prepare_at
        // directly and accepts a much smaller set of fields.
        if let Some(key) = self.direct_cache_key(request, &url) {
            body["prompt_cache_key"] = Value::String(key);
        }
        if self.concise_responses
            && self.provider_id == "openai"
            && url == responses_socket::ENDPOINT
            && self.config.base_url.trim_end_matches('/') == responses_socket::ENDPOINT
            && !self.model_aliases.contains_key(&request.model_id)
            && matches!(
                request.model_id.as_str(),
                "gpt-6.3-astra"
                    | "gpt-6.2-sol"
                    | "gpt-6.1-terra"
                    | "gpt-6-luna"
                    | "gpt-6-sol"
                    | "gpt-5.6"
                    | "gpt-5.4-mini"
            )
            && body.pointer("/text/verbosity").is_none()
        {
            body["text"]["verbosity"] = Value::String("low".into());
        }
        Ok((url, protocol, body))
    }

    fn prepare_at(
        &self,
        request: &CompletionRequest,
        fast: bool,
        url: String,
    ) -> Result<(String, Protocol, Value), ProviderError> {
        crate::tool_documents::check(self, request)?;
        let recordings = Media::has_recording(request);
        if recordings {
            recording::check(self, request)?;
        }
        let native = self.config.base_url.trim_end_matches('/') == interactions::ENDPOINT;
        if native
            || (url == google::ENDPOINT
                && (recordings || Media::in_request(request) == Media::Document))
        {
            if let Some(scope) =
                interactions::Scope::new(&self.provider_id, &self.config.api_key, request)
            {
                if fast {
                    crate::fast::require_eligible(false)?;
                }
                let protocol = Protocol::Interactions(scope);
                let body = protocol.encode(request, interactions::ENDPOINT)?;
                return Ok((interactions::ENDPOINT.to_owned(), protocol, body));
            }
            if native || recordings {
                return Err(ProviderError::Unsupported {
                    message: "Google Interactions requires the direct Google provider, a supported Gemini model and an API key.".into(),
                });
            }
        }
        let mut protocol = self.protocol(&url, &request.model_id);
        if recordings && !matches!(protocol, Protocol::Responses { .. }) {
            return Err(recording::unsupported());
        }
        match &mut protocol {
            Protocol::DeepSeek(scope) => scope.bind(request),
            Protocol::Google(scope) => scope.bind(request),
            Protocol::Mistral(scope) => scope.bind(request),
            Protocol::OpenRouter(scope) => scope.bind(request),
            Protocol::Responses { scope, .. } => {
                scope.bind(request);
                scope.patch_session = responses_patch::session(
                    &self.provider_id,
                    &url,
                    &self.config.api_key,
                    request,
                );
            }
            _ => {}
        }
        if fast {
            crate::fast::require_eligible(matches!(
                protocol,
                Protocol::Responses {
                    report_tier: true,
                    ..
                }
            ))?;
        }
        let mut body = if matches!(protocol, Protocol::Chat)
            && mistral::history_only(&self.provider_id, &url, &request.model_id)
        {
            encode_for_endpoint(request, &url, Some(ChatWire::Mistral(None)))?
        } else if matches!(protocol, Protocol::Chat)
            && self.provider_id == "openai"
            && url == "https://api.openai.com/v1/chat/completions"
            && routes::direct_chat(&self.provider_id, &self.config.base_url).is_some()
        {
            encode_for_endpoint(request, &url, Some(ChatWire::OpenAi))?
        } else {
            protocol.encode(request, &url)?
        };
        if let Protocol::OpenRouter(scope) = &protocol {
            if let Some(key) = scope.cache_key(self, &request.model_id) {
                body["prompt_cache_key"] = Value::String(key);
            }
        }
        if fast {
            body["service_tier"] = Value::String("fast".to_owned());
        }
        Ok((url, protocol, body))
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
        // Retain the selected local route for eligibility, replay and
        // caching. Change only the serialized wire field, exactly once.
        let remote = self.model_aliases.get(&request.model_id);
        if let Some(wire) = remote {
            if fast {
                crate::fast::require_eligible(false)?;
            }
            if self.provider_id.is_empty()
                || wire.is_empty()
                || request.model_id.split_once('/')
                    != Some((self.provider_id.as_str(), wire.as_str()))
                || (self.api.is_none()
                    && (usage::direct(&self.provider_id, &self.config.base_url)
                        || self.config.base_url.trim_end_matches('/') == interactions::ENDPOINT))
            {
                return Err(ProviderError::Unsupported {
                    message: "Invalid model alias for this gateway.".to_owned(),
                });
            }
        }
        let (url, protocol, mut body) = self.prepare(&request, fast)?;
        if let Some(schema) = schema {
            protocol.constrain(&mut body, schema)?;
        }
        if let Some(wire) = remote {
            body["model"] = Value::String(wire.clone());
        }
        let client = self.client.as_ref().map_err(Clone::clone)?;
        // Reject malformed credentials before a failed upgrade could
        // disable the socket pool or fall back to another transport.
        crate::timeout::api_key_header(&self.config.api_key)?;
        let tool_plan = if self.api.is_none() {
            self.stage_tool_additions(&url, &request, &mut body)
                .map(Box::new)
        } else {
            None
        };
        let inline = tool_plan
            .as_ref()
            .is_some_and(|plan| !plan.additions.is_empty());
        let socket = self
            .socket
            .as_ref()
            .filter(|_| self.api.is_none())
            .and_then(|pool| {
                responses_socket::eligible(&self.provider_id, &url, &request, &body)
                    .map(|key| (pool, key))
            });
        let media = Media::in_request(&request);
        let has_tools = !request.tools.is_empty();
        // All protocol identity, privacy and media decisions are owned now.
        // Don't retain another transcript through socket or HTTP waits.
        drop(request);
        if let Some((pool, key)) = socket {
            if let Some(connection) = pool
                .acquire(key, &url, &self.config.api_key, self.timeouts)
                .await?
            {
                // This consumes the exclusive lease. No fallback or
                // automatic retransmission once writing can begin.
                let stream = connection.start(self, protocol, body).await?;
                return Ok(self.tool_history.watch(stream, tool_plan));
            }
        }
        let may_parse_pdf = media.may_parse_pdf(&self.provider_id, &url);
        let private = protocol
            .private_history(&body)
            .or((media != Media::None).then_some(PrivateHistory::Media))
            .or(schema.is_some().then_some(PrivateHistory::Structured))
            .or(inline.then_some(PrivateHistory::ToolUpdate))
            .or_else(|| self.mistral_privacy())
            .or_else(|| self.routing_privacy(&body));
        let post = self.build_post(client, &url, &body)?;
        drop(body);
        let mut attempt: u32 = 0;
        loop {
            let error = match self
                .timeouts
                .wait_for_headers(self.send_buffered(&post))
                .await
            {
                Ok(Ok(response)) if response.status().is_success() => {
                    let stream =
                        self.response_stream(response, protocol, private.is_some(), has_tools);
                    return Ok(self
                        .tool_history
                        .watch(self.timeouts.guard_stream(stream), tool_plan));
                }
                Ok(Ok(response)) => {
                    let (error, veto) = self
                        .classify_http_error(&url, response, private, media, may_parse_pdf)
                        .await;
                    if veto {
                        return Err(crate::timeout::veto_repair(error));
                    }
                    error
                }
                // Local construction and authentication errors have no
                // remote body to mask and cannot represent a billed PDF.
                Ok(Err(error @ (ProviderError::Auth { .. } | ProviderError::Other(_)))) => {
                    return Err(error);
                }
                Err(_) | Ok(Err(_)) if may_parse_pdf => {
                    return Err(ProviderError::Transport {
                        message: response_error::PARSING_NOTICE.into(),
                    });
                }
                Err(timeout) => return Err(timeout),
                Ok(Err(_)) if private.is_some() => ProviderError::Transport {
                    message: "Provider request failed before a response was received.".into(),
                },
                Ok(Err(error)) => error,
            };
            if !should_retry(&error) || attempt >= self.retry.max_retries {
                return Err(error);
            }
            let delay = error
                .retry_after()
                .unwrap_or_else(|| self.backoff_delay(attempt));
            attempt += 1;
            if let Some(notify) = on_retry {
                notify(attempt, delay, error.status());
            }
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
        }
    }
}

// =============================================================================
// Request encoding
// =============================================================================

/// Only opt the native OpenAI endpoint into its completion budget. Custom
/// servers can expose the same model IDs but still require max_tokens.
fn encode_for_endpoint(
    request: &CompletionRequest,
    endpoint: &str,
    protocol: Option<ChatWire<'_>>,
) -> Result<Value, ProviderError> {
    if Media::has_recording(request) {
        return Err(recording::unsupported());
    }
    if request.reasoning_effort == Some(ReasoningEffort::Persistent) {
        return Err(ProviderError::Unsupported {
            message: "Persistent requires a compatible Responses endpoint.".into(),
        });
    }
    let mut prepared = build_request_body(request, protocol);
    chat_history::normalize(
        &mut prepared.messages,
        endpoint,
        &request.model_id,
        protocol,
    );
    match protocol {
        Some(ChatWire::OpenAi) => chat_ids::normalize(&mut prepared.messages)?,
        Some(ChatWire::Mistral(_)) => mistral::project(&mut prepared.messages)?,
        _ => {}
    }
    let mut body = serde_json::to_value(prepared).map_err(|error| {
        ProviderError::Other(format!("failed to encode completion request: {error}"))
    })?;
    if let Some(ChatWire::Mistral(Some(scope))) = protocol {
        scope.options(request.reasoning_effort, &mut body)?;
    }
    if let Some(ChatWire::DeepSeek(_)) = protocol {
        if request.reasoning_effort.is_some() {
            body["thinking"] = serde_json::json!({"type":"enabled"});
        }
        if request.tools.is_empty() {
            if let Some(object) = body.as_object_mut() {
                object.remove("tools");
            }
        }
    }
    if let Some(ChatWire::OpenRouter(_)) = protocol {
        if let Some(effort) = body
            .as_object_mut()
            .and_then(|body| body.remove("reasoning_effort"))
        {
            body["reasoning"] = serde_json::json!({"effort":effort});
        }
    }
    let native =
        reqwest::Url::parse(endpoint).is_ok_and(|url| url.host_str() == Some("api.openai.com"));
    if native {
        if let Some(object) = body.as_object_mut() {
            if let Some(value) = object.remove("max_tokens") {
                object.insert("max_completion_tokens".into(), value);
            }
        }
    }
    Ok(body)
}

#[derive(Serialize)]
struct ChatRequestBody<'a> {
    model: &'a str,
    messages: Vec<WireMessage>,
    tools: Vec<WireTool>,
    max_tokens: u32,
    stream: bool,
    stream_options: StreamOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_effort: Option<ReasoningEffort>,
}

#[derive(Serialize)]
struct StreamOptions {
    include_usage: bool,
}

#[derive(Serialize)]
struct WireMessage {
    role: &'static str,
    content: Option<WireContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
    #[serde(flatten)]
    router: Option<openrouter::History>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<WireToolCall>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<String>,
}

/// String for ordinary text-only messages (preserves the existing wire
/// shape); arrays for user attachments and native assistant thinking.
#[derive(Serialize)]
#[serde(untagged)]
enum WireContent {
    Text(String),
    Parts(Vec<WireContentPart>),
    Mistral(Vec<Value>),
}

#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WireContentPart {
    Text {
        text: String,
    },
    ImageUrl {
        image_url: WireImageUrl,
    },
    // Only the native Responses encoder may emit this variant. The Chat
    // encoder and all other endpoints reject it before conversion.
    #[serde(skip_serializing)]
    InputAudio {
        audio_url: String,
    },
    /// T115: Chat Completions inline PDF file part, mirroring OpenCode's
    /// `openai-chat.ts` lowering:
    /// `{"type":"file","file":{"filename":"report.pdf","file_data":"data:application/pdf;base64,..."}}`.
    File {
        file: WireFile,
    },
}

#[derive(Debug, Serialize)]
struct WireImageUrl {
    url: String,
}

#[derive(Debug, Serialize)]
struct WireFile {
    filename: String,
    file_data: String,
}

#[derive(Serialize)]
struct WireToolCall {
    id: String,
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireFunctionCall,
    #[serde(skip_serializing_if = "Option::is_none")]
    extra_content: Option<Value>,
}

#[derive(Serialize)]
struct WireFunctionCall {
    name: String,
    arguments: String,
}

#[derive(Serialize)]
struct WireTool {
    #[serde(rename = "type")]
    kind: &'static str,
    function: WireToolFunction,
}

#[derive(Serialize)]
struct WireToolFunction {
    name: String,
    description: String,
    parameters: Value,
}

fn build_request_body<'a>(
    request: &'a CompletionRequest,
    protocol: Option<ChatWire<'_>>,
) -> ChatRequestBody<'a> {
    let tools = request
        .tools
        .iter()
        .map(|tool| WireTool {
            kind: "function",
            function: WireToolFunction {
                name: tool.name.clone(),
                description: tool.description.clone(),
                parameters: tool.parameters.clone(),
            },
        })
        .collect();
    ChatRequestBody {
        model: request.model_id.as_str(),
        messages: convert_messages(request, protocol),
        tools,
        max_tokens: request.max_tokens,
        stream: true,
        stream_options: StreamOptions {
            include_usage: true,
        },
        temperature: request.temperature,
        reasoning_effort: request.reasoning_effort.map(|effort| match protocol {
            Some(ChatWire::Google(scope)) => scope.effort(effort),
            _ => effort,
        }),
    }
}

/// Prefix of the synthetic user message that carries tool-result images on
/// OpenAI-compatible providers (T75).
///
/// The `tool` role content is text-only on the Chat Completions API and many
/// compatible gateways (OpenRouter, vLLM, Ollama, …) reject or drop image parts
/// inside a tool message. So we keep the tool message text (output + one
/// `[image attached…]` note per image) and inject a **user** message with the
/// image data URLs immediately after the run of tool-result messages. That
/// keeps `assistant(tool_calls)` → `tool…` pairing intact for every provider
/// that accepts user image content parts (OpenAI vision, OpenRouter, …).
const TOOL_IMAGE_USER_TEXT: &str = "The tool call(s) above returned the attached image(s).";

fn tool_result_wire_note(image: &ToolResultImage) -> String {
    match image
        .name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    {
        Some(name) => format!("[image attached: {name}]"),
        None => "[image attached]".to_owned(),
    }
}

/// Append the text-only marker for every image a tool result carries to its
/// tool-role content, and queue the matching `image_url` parts for the
/// synthetic user message that follows the tool-result run.
fn append_tool_result_images(
    output: &str,
    images: &[ToolResultImage],
    pending_images: &mut Vec<WireContentPart>,
) -> String {
    if images.is_empty() {
        return output.to_owned();
    }
    let mut content = output.to_owned();
    for image in images {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str(&tool_result_wire_note(image));
        pending_images.push(WireContentPart::ImageUrl {
            image_url: WireImageUrl {
                url: format!("data:{};base64,{}", image.media_type, image.data),
            },
        });
    }
    content
}

/// Emit the deferred user message with every queued tool-result image.
fn flush_tool_result_images(
    wire: &mut Vec<WireMessage>,
    pending_images: &mut Vec<WireContentPart>,
) {
    if pending_images.is_empty() {
        return;
    }
    let images = std::mem::take(pending_images);
    let mut parts = Vec::with_capacity(images.len() + 1);
    parts.push(WireContentPart::Text {
        text: TOOL_IMAGE_USER_TEXT.to_owned(),
    });
    parts.extend(images);
    wire.push(WireMessage {
        role: "user",
        content: Some(WireContent::Parts(parts)),
        reasoning_content: None,
        router: None,
        tool_calls: Vec::new(),
        tool_call_id: None,
    });
}

fn convert_messages(
    request: &CompletionRequest,
    protocol: Option<ChatWire<'_>>,
) -> Vec<WireMessage> {
    let mut wire = Vec::new();
    // `system_prompt` is always the leading system message.
    wire.push(WireMessage {
        role: "system",
        content: Some(WireContent::Text(request.system_prompt.clone())),
        reasoning_content: None,
        router: None,
        tool_calls: Vec::new(),
        tool_call_id: None,
    });
    append_messages(&mut wire, &request.messages, protocol);
    wire
}

fn append_messages(
    wire: &mut Vec<WireMessage>,
    messages: &[Message],
    protocol: Option<ChatWire<'_>>,
) {
    // T75: tool-result images are deferred until the contiguous run of
    // tool-result messages ends, so every `tool` message stays adjacent to the
    // assistant `tool_calls` message and no user message is interleaved
    // between tool results.
    let mut pending_images: Vec<WireContentPart> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let has_tool_results = message
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::ToolResult { .. }));
        if !has_tool_results {
            flush_tool_result_images(wire, &mut pending_images);
        }
        if matches!(protocol, Some(ChatWire::OpenAi)) && chat_history::inert_assistant(message) {
            continue;
        }
        convert_message(
            message,
            wire,
            &mut pending_images,
            protocol,
            messages[..index].last(),
        );
    }
    flush_tool_result_images(wire, &mut pending_images);
}

fn convert_message(
    message: &Message,
    out: &mut Vec<WireMessage>,
    pending_images: &mut Vec<WireContentPart>,
    protocol: Option<ChatWire<'_>>,
    previous: Option<&Message>,
) {
    let role = match message.role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        // A tool message carries no content of its own; stray text in one is
        // still shown to the model as user content rather than dropped.
        Role::Tool => "user",
    };
    let is_assistant = matches!(message.role, Role::Assistant);
    // Image/document parts are only meaningful on user turns; ignore stray
    // attachments on assistant, tool and system rows.
    let is_user = matches!(message.role, Role::User);
    let mut aggregate = PendingWireMessage::new(role, is_assistant);
    let signatures = match protocol {
        Some(ChatWire::Google(scope)) if message.parts.iter().any(content::is_origin) => {
            // The origin record has no signature material. Keep the native
            // Google verifier's single-record invariant for typed streams.
            let mut original = message.clone();
            original.parts.retain(|part| !content::is_origin(part));
            scope.restore(previous, &original)
        }
        Some(ChatWire::Google(scope)) => scope.restore(previous, message),
        _ => None,
    };
    let scoped = matches!(
        protocol,
        Some(ChatWire::Mistral(_) | ChatWire::OpenRouter(_) | ChatWire::DeepSeek(_))
    );
    let native_replay = message
        .parts
        .iter()
        .any(|p| matches!(p, MessagePart::ProviderReplay(_)));

    for part in &message.parts {
        match part {
            MessagePart::Text { text } => aggregate.push_text(text),
            // Signed thinking and native Responses summaries belong to
            // their original route. Only Chat's plain reasoning is portable.
            MessagePart::Reasoning {
                text,
                signature: None,
            } if !native_replay && !scoped => {
                aggregate.reasoning.push(text.clone());
            }
            MessagePart::Reasoning { .. } => {}
            MessagePart::ToolCall {
                call_id,
                name,
                arguments,
            } => aggregate.tool_calls.push(WireToolCall {
                id: call_id.clone(),
                kind: "function",
                function: WireFunctionCall {
                    name: name.clone(),
                    // The canonical no-argument sentinel is null. Both Chat
                    // and Responses expect a JSON-encoded argument object.
                    arguments: if arguments.is_null() {
                        "{}".to_owned()
                    } else {
                        arguments.to_string()
                    },
                },
                extra_content: signatures
                    .as_ref()
                    .and_then(|map| map.get(call_id))
                    .map(|signature| serde_json::json!({"google":{"thought_signature":signature}})),
            }),
            MessagePart::Compaction { summary, .. } => aggregate.push_text(summary),
            MessagePart::Image {
                media_type, data, ..
            } => {
                if is_user {
                    aggregate.push_media(WireContentPart::ImageUrl {
                        image_url: WireImageUrl {
                            url: format!("data:{media_type};base64,{data}"),
                        },
                    });
                }
            }
            MessagePart::Recording {
                media_type, data, ..
            } => {
                if is_user {
                    aggregate.push_media(WireContentPart::InputAudio {
                        audio_url: format!("data:{media_type};base64,{data}"),
                    });
                }
            }
            MessagePart::Document {
                media_type,
                data,
                name,
            } => {
                if is_user && media_type.trim().eq_ignore_ascii_case(PDF_MEDIA_TYPE) {
                    aggregate.push_media(WireContentPart::File {
                        file: WireFile {
                            filename: sanitize_document_name(name.as_deref()),
                            file_data: format!("data:{PDF_MEDIA_TYPE};base64,{data}"),
                        },
                    });
                }
            }
            MessagePart::StepMeta { .. } | MessagePart::ProviderReplay(_) => {}
            MessagePart::ToolResult {
                call_id,
                output,
                images,
                documents,
                ..
            } => {
                if let Some(wire) = aggregate.take() {
                    out.push(wire);
                }
                let content = if matches!(protocol, Some(ChatWire::Responses))
                    && !documents.is_empty()
                {
                    // A native function result keeps all associated media in
                    // the same cell. Never create an intervening user prompt.
                    let mut parts = Vec::with_capacity(1 + images.len() + documents.len());
                    if !output.is_empty() {
                        parts.push(WireContentPart::Text {
                            text: output.clone(),
                        });
                    }
                    for image in images {
                        parts.push(WireContentPart::ImageUrl {
                            image_url: WireImageUrl {
                                url: format!("data:{};base64,{}", image.media_type, image.data),
                            },
                        });
                    }
                    for file in documents {
                        parts.push(WireContentPart::File {
                            file: WireFile {
                                filename: "resource.pdf".to_owned(),
                                file_data: format!("data:{PDF_MEDIA_TYPE};base64,{}", file.data),
                            },
                        });
                    }
                    WireContent::Parts(parts)
                } else if matches!(protocol, Some(ChatWire::Mistral(_))) {
                    mistral::tool_content(output, images)
                } else {
                    WireContent::Text(append_tool_result_images(output, images, pending_images))
                };
                out.push(WireMessage {
                    role: "tool",
                    content: Some(content),
                    reasoning_content: None,
                    router: None,
                    tool_calls: Vec::new(),
                    tool_call_id: Some(call_id.clone()),
                });
            }
        }
    }
    if let (Some(ChatWire::Mistral(Some(scope))), Some(previous)) = (protocol, previous) {
        if let Some(content) = scope.restore(previous, message) {
            out.push(WireMessage {
                role,
                content: Some(content),
                reasoning_content: None,
                router: None,
                tool_calls: aggregate.tool_calls,
                tool_call_id: None,
            });
            return;
        }
    }
    let router = match (protocol, previous) {
        (Some(ChatWire::OpenRouter(scope)), Some(previous)) => scope.restore(previous, message),
        _ => None,
    };
    let trace = match protocol {
        Some(ChatWire::DeepSeek(scope)) => scope.restore(previous, message),
        _ => None,
    };
    if trace.as_ref().is_some_and(|text| !text.is_empty()) && aggregate.text.len() > 1 {
        // Reasoning can arrive between text fragments of one native reply.
        aggregate.text = vec![aggregate.text.concat()];
    }
    if let Some(mut wire) = aggregate.take() {
        wire.router = router;
        wire.reasoning_content = trace.or(wire.reasoning_content);
        out.push(wire);
    } else if router.is_some() || trace.as_ref().is_some_and(|text| !text.is_empty()) {
        out.push(WireMessage {
            role,
            content: Some(WireContent::Text(String::new())),
            reasoning_content: trace,
            router,
            tool_calls: vec![],
            tool_call_id: None,
        });
    }
}

/// Accumulates the contiguous non-`ToolResult` parts of one message while
/// preserving the canonical order of user content parts (`text`, `image_url`,
/// `file`). Text-only messages still collapse to a plain string at `take`.
struct PendingWireMessage {
    role: &'static str,
    is_assistant: bool,
    /// Every text part in order; the plain-string body joins them with
    /// newlines exactly as before.
    text: Vec<String>,
    /// Text pieces since the last media part; flushed as one text content part
    /// at a media boundary and again at `take`.
    text_run: Vec<String>,
    /// Ordered content parts (text runs, image URLs and PDF file parts).
    ordered: Vec<WireContentPart>,
    reasoning: Vec<String>,
    tool_calls: Vec<WireToolCall>,
}

impl PendingWireMessage {
    fn new(role: &'static str, is_assistant: bool) -> Self {
        Self {
            role,
            is_assistant,
            text: Vec::new(),
            text_run: Vec::new(),
            ordered: Vec::new(),
            reasoning: Vec::new(),
            tool_calls: Vec::new(),
        }
    }

    fn push_text(&mut self, text: &str) {
        self.text.push(text.to_owned());
        self.text_run.push(text.to_owned());
    }

    /// Flush the current text run as one content part (empty runs are dropped,
    /// matching the old "no empty text part for an image-only prompt" rule).
    fn flush_text_run(&mut self) {
        let joined = self.text_run.join("\n");
        self.text_run.clear();
        if !joined.is_empty() {
            self.ordered.push(WireContentPart::Text { text: joined });
        }
    }

    /// Append an image/file content part, flushing preceding text first so the
    /// canonical part order is preserved.
    fn push_media(&mut self, part: WireContentPart) {
        self.flush_text_run();
        self.ordered.push(part);
    }

    fn has_media(&self) -> bool {
        self.ordered
            .iter()
            .any(|part| !matches!(part, WireContentPart::Text { .. }))
    }

    fn clear(&mut self) {
        self.text.clear();
        self.text_run.clear();
        self.ordered.clear();
        self.reasoning.clear();
        self.tool_calls.clear();
    }

    fn take(&mut self) -> Option<WireMessage> {
        self.flush_text_run();
        let has_text = self.text.iter().any(|part| !part.is_empty());
        let has_media = self.has_media();
        let has_reasoning = self.is_assistant && self.reasoning.iter().any(|part| !part.is_empty());
        let has_tool_calls = !self.tool_calls.is_empty();
        if !has_text && !has_reasoning && !has_tool_calls && !has_media {
            self.clear();
            return None;
        }
        let reasoning_content = if has_reasoning {
            Some(self.reasoning.join("\n"))
        } else {
            None
        };
        // A tool-call-only assistant message uses `content: null`; an assistant
        // with no text but with reasoning keeps an empty string content.
        let wire_content = if has_media {
            Some(WireContent::Parts(std::mem::take(&mut self.ordered)))
        } else if self.is_assistant && !has_text && has_tool_calls {
            None
        } else {
            Some(WireContent::Text(self.text.join("\n")))
        };
        self.text.clear();
        self.text_run.clear();
        self.ordered.clear();
        self.reasoning.clear();
        Some(WireMessage {
            role: self.role,
            content: wire_content,
            reasoning_content,
            router: None,
            tool_calls: std::mem::take(&mut self.tool_calls),
            tool_call_id: None,
        })
    }
}

// =============================================================================
// SSE stream decoding
// =============================================================================

/// Relays may repeat a native reason on a usage trailer. Their normalized
/// reason can differ (e.g. STOP for tool_calls), but the original marker
/// must stay consistent. Never retain an unknown provider-controlled label.
#[derive(Default)]
struct NativeFinish(Option<Box<str>>);

impl NativeFinish {
    fn observe(&mut self, value: &Value) -> Result<(), &'static str> {
        if value.is_null() {
            return Ok(());
        }
        let reason = value
            .as_str()
            .ok_or("Provider sent a malformed native finish reason.")?
            .trim();
        if reason.len() > 64 || crate::interruption(reason).is_err() {
            return Err("Provider did not confirm its native finish reason.");
        }
        match &self.0 {
            Some(previous) if !previous.eq_ignore_ascii_case(reason) => {
                Err("Provider changed its native finish reason.")
            }
            Some(_) => Ok(()),
            None => {
                self.0 = Some(reason.into());
                Ok(())
            }
        }
    }

    fn reported(&self) -> bool {
        self.0.is_some()
    }

    // A contradictory limit must never trigger automatic continuation.
    fn conflicts(&self, normalized: &str) -> bool {
        self.0
            .as_deref()
            .is_some_and(|native| crate::interruption(native) != crate::interruption(normalized))
    }
}

/// Per-response streaming state. Everything runs inside the returned stream, so
/// dropping it drops the response body and cancels the HTTP request.
struct ResponseState<B = Vec<u8>> {
    body: Body<B>,
    lines: Lines<B>,
    buffer: Vec<u8>,
    event_name: String,
    data: String,
    has_event_data: bool,
    boundary: framing::Boundary,
    #[cfg(test)]
    probe_bytes: usize,
    first_line: bool,
    responses: Option<responses_stream::Decoder>,
    interactions: Option<interactions::Decoder>,
    google: Option<google::Capture>,
    capture: Option<ChatCapture>,
    native_chat: Option<PrivateHistory>,
    thinking_open: bool,
    private_errors: bool,
    tools: BTreeMap<chat_calls::Slot, PendingToolCall>,
    last_tool_index: Option<chat_calls::Slot>,
    // A chat relay may withhold tool identities until after all arguments.
    // Count these fragments before buffering them or emitting the start.
    argument_bytes: usize,
    next_free_index: u64,
    usage: usage::Accumulator,
    chat_billing: Option<charge::Chat>,
    direct_chat: Option<routes::ChatArguments>,
    // The agent uses the same tool registry for definitions and dispatch.
    // Do not infer that a pending operation succeeded from a bare [DONE].
    tools_requested: bool,
    chat_failure: Option<&'static str>,
    paused: bool,
    finish_reason: Option<String>,
    native_finish: NativeFinish,
    conflicting_finish: bool,
    late_content: bool,
    refused: bool,
    reasoning_source: content::Reasoning,
    queue: VecDeque<Result<StreamChunk, ProviderError>>,
    terminal: bool,
    done_emitted: bool,
    api_key: String,
}

impl ResponseState {
    fn new(body: Body<Vec<u8>>, api_key: String) -> Self {
        Self::streamed(body, api_key)
    }
}

// Keep the transport's packet alive across event boundaries without copying
// the whole packet into a Vec. The line reader only needs its byte slice.
impl<B: AsRef<[u8]>> ResponseState<B> {
    fn streamed(body: Body<B>, api_key: String) -> Self {
        Self {
            body,
            lines: Lines::new(),
            buffer: Vec::new(),
            event_name: String::new(),
            data: String::new(),
            has_event_data: false,
            boundary: framing::Boundary::default(),
            #[cfg(test)]
            probe_bytes: 0,
            first_line: true,
            responses: None,
            interactions: None,
            google: None,
            capture: None,
            native_chat: None,
            thinking_open: false,
            private_errors: false,
            tools: BTreeMap::new(),
            last_tool_index: None,
            argument_bytes: 0,
            next_free_index: 0,
            usage: usage::Accumulator::default(),
            chat_billing: None,
            direct_chat: None,
            tools_requested: false,
            chat_failure: None,
            paused: false,
            finish_reason: None,
            native_finish: NativeFinish::default(),
            conflicting_finish: false,
            late_content: false,
            refused: false,
            reasoning_source: content::Reasoning::default(),
            queue: VecDeque::new(),
            terminal: false,
            done_emitted: false,
            api_key,
        }
    }

    fn configure(&mut self, client: &OpenAiCompatProvider, protocol: Protocol) {
        let provider = &client.provider_id;
        let base = &client.config.base_url;
        self.chat_billing = charge::Chat::for_route(provider, base, &protocol);
        self.set_protocol(protocol);
        self.usage = usage::Accumulator::for_route(client);
        if let Some(decoder) = &mut self.responses {
            self.chat_billing = None;
            decoder.billing_source = charge::Source::for_route(provider, base);
        } else {
            self.private_errors |= matches!(self.chat_billing, Some(charge::Chat::Vercel { .. }));
            self.direct_chat = routes::direct_chat(&client.provider_id, &client.config.base_url);
            self.private_errors |= client.mistral_privacy().is_some();
        }
    }

    fn set_protocol(&mut self, protocol: Protocol) {
        self.private_errors = !matches!(protocol, Protocol::Chat);
        match protocol {
            Protocol::Responses { scope, report_tier } => {
                self.responses = Some(responses_stream::Decoder::new(scope, report_tier))
            }
            Protocol::Interactions(scope) => {
                self.interactions = Some(interactions::Decoder::new(scope));
            }
            Protocol::Google(scope) => {
                self.native_chat = Some(PrivateHistory::Google);
                self.google = google::Capture::new(scope);
            }
            Protocol::Mistral(scope) => {
                self.native_chat = Some(PrivateHistory::Mistral);
                self.capture = mistral::Capture::new(scope).map(ChatCapture::Mistral);
            }
            Protocol::DeepSeek(scope) => {
                self.native_chat = Some(PrivateHistory::DeepSeek);
                self.capture = deepseek::Capture::new(scope).map(ChatCapture::DeepSeek);
            }
            Protocol::OpenRouter(scope) => {
                self.native_chat = Some(PrivateHistory::OpenRouter);
                self.capture = openrouter::Capture::new(scope).map(ChatCapture::OpenRouter);
            }
            Protocol::Chat => {}
        }
    }

    async fn next_item(&mut self) -> Option<Result<StreamChunk, ProviderError>> {
        loop {
            if let Some(item) = self.queue.pop_front() {
                return Some(item);
            }
            if self.terminal {
                return None;
            }
            // Pull one line at a time. A coalesced HTTP response should
            // neither build a queue of every event nor rescan a partial line.
            let limit = if self.interactions.is_some() {
                interactions::MAX_EVENT
            } else {
                stream_limits::MAX_EVENT
            };
            match self
                .lines
                .read(&mut self.body, &mut self.buffer, limit)
                .await
            {
                Ok(true) => {
                    let mut line = std::mem::take(&mut self.buffer);
                    if let Err(error) = self.process_line(&line) {
                        self.fail(error);
                    }
                    line.clear();
                    self.buffer = line;
                }
                Ok(false) => self.finalize_on_eof(),
                Err(ReadError::Limit) => {
                    self.fail(self.invalid_frame("event exceeded the input limit"));
                }
                Err(ReadError::Transport(_)) if self.private_errors => {
                    self.fail_stream("Stream failed while reading the response body.".into());
                }
                Err(ReadError::Transport(error)) => {
                    let message = redact_secret(
                        &format!(
                            "stream failed while reading the response body: {}",
                            error.without_url()
                        ),
                        &self.api_key,
                    );
                    self.fail_stream(message);
                }
            }
        }
    }

    // A malformed frame cannot supply a trusted route or error message.
    // Report the selected wire protocol, never an endpoint or payload.
    fn invalid_frame(&self, detail: &'static str) -> ProviderError {
        let protocol = if self.responses.is_some() {
            "Responses"
        } else if self.interactions.is_some() {
            "Google Interactions"
        } else {
            "Chat Completions"
        };
        ProviderError::Decode {
            message: format!("{protocol}: {detail}."),
        }
    }

    fn process_line(&mut self, raw: &[u8]) -> Result<(), ProviderError> {
        let decoded = std::str::from_utf8(raw)
            .map_err(|_| self.invalid_frame("invalid UTF-8 in SSE stream"))?;
        let line = if self.first_line {
            self.first_line = false;
            decoded.strip_prefix('\u{feff}').unwrap_or(decoded)
        } else {
            decoded
        };
        if line.is_empty() {
            self.dispatch_event();
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "data" => {
                // Some simple compatible servers emit back-to-back `data:`
                // lines without a blank separator. If the buffered payload is
                // already a complete event, dispatch it before starting the
                // next one; otherwise keep accumulating multi-line data.
                if self.has_event_data && self.data_buffer_is_complete() {
                    self.dispatch_event();
                    if self.terminal {
                        return Ok(());
                    }
                }
                self.check_patch_event_size(
                    self.data
                        .len()
                        .saturating_add(value.len())
                        .saturating_add(1),
                )?;
                self.data.push_str(value);
                self.data.push('\n');
                self.has_event_data = true;
            }
            "event" => {
                self.event_name.clear();
                self.event_name.push_str(value);
            }
            // `id`, `retry` and unknown fields are irrelevant for chat streams.
            _ => {}
        }
        Ok(())
    }

    fn data_buffer_is_complete(&mut self) -> bool {
        if !self.boundary.candidate(&self.data) {
            return false;
        }
        #[cfg(test)]
        {
            self.probe_bytes += self.data.len();
        }
        let trimmed = self.data.trim();
        trimmed == "[DONE]" || serde_json::from_str::<Value>(trimmed).is_ok()
    }

    fn dispatch_event(&mut self) {
        if !self.has_event_data {
            self.event_name.clear();
            return;
        }
        let data = std::mem::take(&mut self.data);
        let event_name = std::mem::take(&mut self.event_name);
        self.has_event_data = false;
        self.boundary = framing::Boundary::default();
        let payload = data.trim_end_matches('\n');
        self.handle_event(&event_name, payload);
    }

    fn check_patch_event_size(&self, bytes: usize) -> Result<(), ProviderError> {
        if self.interactions.is_some() && bytes > interactions::MAX_EVENT {
            return Err(ProviderError::Decode {
                message: "Google Interactions event exceeded the input limit.".into(),
            });
        }
        if bytes > responses_patch::MAX_EVENT
            && self
                .responses
                .as_ref()
                .is_some_and(responses_stream::Decoder::patches_enabled)
        {
            return Err(ProviderError::Decode {
                message: "Responses event exceeded the patch input limit.".into(),
            });
        }
        if bytes > stream_limits::MAX_EVENT {
            return Err(self.invalid_frame("event exceeded the input limit"));
        }
        Ok(())
    }

    fn observe_chat_usage(
        &mut self,
        value: &Value,
        choice: Option<&serde_json::Map<String, Value>>,
    ) {
        self.usage.observe(value);
        // These are cumulative request totals. Publish each snapshot as it
        // arrives so cancellation before the terminal event retains the bill.
        if let Some(chunk) = self
            .chat_billing
            .as_mut()
            .and_then(|source| source.observe(&value["usage"], choice))
        {
            self.queue.push_back(Ok(chunk));
        }
    }

    fn private_chat_error(&self, value: &Value) -> bool {
        // A mixed error event may contain private tool arguments or nested
        // choice errors. Never use that envelope as the diagnostic excerpt.
        self.private_errors
            || (self.chat_billing.is_some() && value.get("usage").is_some())
            || value.get("choices").is_some_and(|choices| {
                !choices.is_null() && !choices.as_array().is_some_and(Vec::is_empty)
            })
    }

    fn handle_error_event(&mut self, trimmed: &str) {
        let parsed = serde_json::from_str::<Value>(trimmed);
        if let Ok(value) = &parsed {
            if let Some(decoder) = &self.responses {
                self.queue
                    .extend(decoder.error_usage(value).into_iter().map(Ok));
            } else {
                self.observe_chat_usage(value, None);
                self.private_errors = self.private_chat_error(value);
            }
            if let Some(message) = response_error::quota_message(value) {
                self.fail_stream(message.into());
                return;
            }
        } else if self.chat_billing.is_some() {
            // Malformed billing envelopes can still contain private details.
            self.private_errors = true;
        }
        if self.private_errors {
            // Do not echo provider bodies, which may contain tool arguments.
            let provider = if self.responses.is_some() {
                "Responses"
            } else {
                match self.native_chat {
                    Some(PrivateHistory::DeepSeek) => "DeepSeek Chat",
                    Some(PrivateHistory::Google) => "Google Chat",
                    Some(PrivateHistory::Mistral) => "Mistral Chat",
                    Some(PrivateHistory::OpenRouter) => "OpenRouter Chat",
                    _ => "Chat",
                }
            };
            self.fail_stream(format!("{provider} provider returned an error event"));
            return;
        }
        let detail = match parsed {
            Ok(value) => {
                let error = value
                    .get("error")
                    .filter(|e| !e.is_null())
                    .unwrap_or(&value);
                chat_error_detail(error, &self.api_key)
            }
            // Some gateways use plain text for a named error. A broken
            // object may contain private fields, so never quote its bytes.
            Err(_) if trimmed.starts_with(['{', '[', '"']) => String::new(),
            Err(_) => stream_excerpt(trimmed, &self.api_key),
        };
        let message = if detail.is_empty() {
            "provider sent an error event with no details".to_string()
        } else {
            format!("provider sent an error event: {detail}")
        };
        self.fail_stream(message);
    }

    fn handle_event(&mut self, event_name: &str, payload: &str) {
        let event_name = if self.responses.is_some() {
            event_name.trim()
        } else {
            event_name
        };
        let trimmed = payload.trim();
        if let Some(decoder) = self.interactions.as_mut() {
            match decoder.event(event_name, trimmed, &mut self.queue) {
                Ok(complete) => self.terminal = complete,
                Err(error) => self.fail(error),
            }
            return;
        }
        if event_name == "error" {
            self.handle_error_event(trimmed);
            return;
        }
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "[DONE]" {
            self.finalize_completion();
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            self.fail(self.invalid_frame("malformed JSON in SSE data"));
            return;
        };
        self.decoded_event(event_name, &value);
    }

    fn decoded_event(&mut self, event_name: &str, value: &Value) {
        if let Some(decoder) = &mut self.responses {
            // A named SSE event must agree with the JSON envelope before
            // releasing any tool. WebSocket and data-only events have no name.
            if event_name.starts_with("response.") && value["type"] != event_name {
                self.queue
                    .extend(decoder.error_usage(value).into_iter().map(Ok));
                self.fail_stream("Conflicting Responses stream event types.".into());
                return;
            }
            match decoder.event(value) {
                Ok(chunks) => {
                    self.terminal = matches!(chunks.last(), Some(StreamChunk::Done { .. }));
                    self.queue.extend(chunks.into_iter().map(Ok));
                }
                Err(message) => {
                    self.queue
                        .extend(decoder.error_usage(value).into_iter().map(Ok));
                    self.fail_stream(redact_secret(&bounded_excerpt(&message), &self.api_key))
                }
            }
        } else {
            self.handle_json(value);
        }
    }

    fn handle_json(&mut self, value: &Value) {
        let Some(object) = value.as_object() else {
            // Preserve null keep-alives and custom text-only extensions.
            // Corrupt data between tool fragments must invalidate the whole
            // step, even if concatenating the surviving parts gives valid JSON.
            if !value.is_null() && (self.direct_chat.is_some() || self.tools_requested) {
                self.reject_chat("Chat Completions: invalid stream frame.");
            }
            return;
        };
        let choices = object.get("choices").filter(|v| !v.is_null());
        // A request asks for one answer. Tool indexes are local to that
        // choice, so combining deltas from alternatives could assemble an
        // executable call that no single choice ever made. Check every
        // frame, including those before the first call and after its finish.
        let choice = match choices.and_then(Value::as_array).map(Vec::as_slice) {
            Some([choice])
                if (choice["index"].is_null() || choice["index"] == 0)
                    && choice["error"].is_null()
                    && (choice["delta"].is_null() || choice["delta"].is_object())
                    && choice["delta"]["error"].is_null() =>
            {
                choice.as_object()
            }
            _ => None,
        };
        let error = object.get("error").filter(|error| !error.is_null());
        self.observe_chat_usage(value, choice.filter(|_| error.is_none()));
        if let Some(error) = error {
            if let Some(message) = response_error::quota_message(value) {
                self.fail_stream(message.into());
                return;
            }
            if self.private_chat_error(value) {
                self.fail_stream("Chat provider returned an error event".into());
                return;
            }
            let detail = chat_error_detail(error, &self.api_key);
            self.fail_stream(format!("provider reported an error: {detail}"));
            return;
        }
        if self.chat_failure.is_some() {
            // Keep draining usage and charge snapshots without accepting
            // further tool arguments, visible content or private replay.
            return;
        }
        if let Some(ChatCapture::OpenRouter(capture)) = &mut self.capture {
            capture.annotations(value, self.finish_reason.is_some());
        }
        // Usage-only chunks can omit choices or carry an empty array.
        if choices.is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)) {
            return;
        }
        let Some(choice) = choice else {
            self.reject_chat("Chat Completions: expected a single valid choice.");
            return;
        };
        // A late identity conflict can invalidate an entire frame after
        // its text or an earlier parallel call was queued. Preserve earlier
        // frames and accounting, including the charge observed above.
        let start = self.queue.len();
        self.handle_choice(choice);
        let unfinished = !self.refused
            && self.finish_reason.as_deref().is_some_and(|reason| {
                matches!(crate::interruption(reason), Ok(None)) && self.unbound_tool().is_some()
            });
        if self.terminal || self.chat_failure.is_some() || unfinished {
            let pending = self.queue.split_off(start);
            self.queue.extend(pending.into_iter().filter(|item| {
                matches!(
                    item,
                    Err(_) | Ok(StreamChunk::Usage(_) | StreamChunk::ProviderCharge { .. })
                )
            }));
        }
    }

    fn unbound_tool(&self) -> Option<u64> {
        self.tools.iter().find_map(|(slot, call)| {
            (call.started_call_id.is_none() && call.has_payload()).then_some(slot.wire)
        })
    }

    fn handle_choice(&mut self, choice: &serde_json::Map<String, Value>) {
        let native_closed = self.native_finish.reported();
        if let Some(value) = choice.get("native_finish_reason") {
            if let Err(message) = self.native_finish.observe(value) {
                self.reject_chat(message);
                return;
            }
        }
        // A proxy may normalize a paused native answer to "tool_calls".
        // Keep text-only pauses compatible but never authorize a pending call.
        self.paused |= ["finish_reason", "native_finish_reason"]
            .into_iter()
            .any(|key| choice.get(key).is_some_and(is_pause));
        // Account for trailing usage even after a failure, but do not add
        // content or accept a new tool after a terminal marker.
        if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
            if let Some(calls) = delta.get("tool_calls") {
                // A compatible relay can use an unrelated extension of the
                // same name when it has not started any operation.
                let strict =
                    self.direct_chat.is_some() || calls.is_array() || !self.tools.is_empty();
                if strict
                    && self
                        .argument_format()
                        .is_some_and(|kind| malformed_tool_batch(calls, kind))
                {
                    self.reject_tool_delta();
                    return;
                }
            }
            if let Some(reason) = self.finish_reason.as_deref() {
                self.late_content |=
                    matches!(crate::interruption(reason), Ok(None)) && content::has_payload(delta);
            } else if native_closed {
                self.late_content |= content::has_payload(delta);
            } else {
                self.handle_delta(delta);
            }
        }
        if let Some(reason) = choice
            .get("finish_reason")
            .filter(|reason| !reason.is_null())
        {
            let Some(finish_reason) = reason.as_str() else {
                self.reject_chat("Chat Completions: malformed finish reason.");
                return;
            };
            if !finish_reason.trim().is_empty() {
                // Keep consuming usage-only frames, but never execute calls
                // when the server contradicts its earlier finish reason.
                self.conflicting_finish |= self
                    .finish_reason
                    .as_deref()
                    .is_some_and(|previous| previous != finish_reason);
                self.finish_reason = Some(finish_reason.to_string());
            }
        }
        if self
            .finish_reason
            .as_deref()
            .is_some_and(|reason| self.native_finish.conflicts(reason))
        {
            self.reject_chat("Chat provider reported inconsistent finish reasons.");
        }
    }

    fn queue_content(&mut self, chunk: StreamChunk) {
        if self
            .capture
            .as_mut()
            .is_some_and(|capture| capture.observe(&chunk).is_none())
        {
            self.capture = None;
        }
        self.queue.push_back(Ok(chunk));
    }

    fn emit_text(&mut self, value: &str, reasoning: bool) {
        if value.is_empty() {
            return;
        }
        if self
            .google
            .as_mut()
            .is_some_and(|capture| capture.text(value, reasoning).is_none())
        {
            self.google = None;
        }
        if reasoning {
            self.queue_content(StreamChunk::ReasoningDelta(value.into()));
        } else {
            self.thinking_open = false;
            self.queue_content(StreamChunk::TextDelta(value.into()));
        }
    }

    fn handle_delta(&mut self, delta: &serde_json::Map<String, Value>) {
        // Keep the ordinary string path allocation-free until queueing.
        let content = delta.get("content");
        let fragments = content
            .and_then(Value::as_array)
            .map(|parts| content::fragments(parts))
            .unwrap_or_default();
        let alias = content::reasoning_alias(
            delta,
            &fragments,
            &mut self.reasoning_source,
            self.native_chat == Some(PrivateHistory::DeepSeek),
        );
        if matches!(self.capture, Some(ChatCapture::DeepSeek(_)))
            && !deepseek::Capture::accepts(delta, alias.as_deref())
        {
            self.capture = None;
        }
        if let (Some(ChatCapture::OpenRouter(capture)), Some(details)) = (
            &mut self.capture,
            delta
                .get("reasoning_details")
                .filter(|value| !value.is_null()),
        ) {
            if capture
                .details(details, alias.as_deref().unwrap_or_default())
                .is_none()
            {
                self.capture = None;
            }
        }
        if let Some(text) = alias {
            if self.native_chat == Some(PrivateHistory::Mistral) {
                // A flat alias lacks the native metadata needed for replay.
                self.capture = None;
            }
            if matches!(
                self.native_chat,
                Some(
                    PrivateHistory::OpenRouter | PrivateHistory::Mistral | PrivateHistory::DeepSeek
                )
            ) && !self.thinking_open
            {
                self.queue_content(content::origin());
                self.thinking_open = true;
            }
            self.emit_text(&text, true);
        }
        if let Some(text) = content.and_then(Value::as_str) {
            self.emit_text(text, false);
        }
        let mut typed_refusal = false;
        for fragment in fragments {
            match fragment {
                content::Fragment::Text(text) => self.emit_text(text, false),
                content::Fragment::Thinking { part, units } => {
                    self.private_errors = true;
                    // Mistral's typed content cannot authorize another
                    // protocol's scalar or structured replay.
                    if matches!(
                        self.capture,
                        Some(ChatCapture::OpenRouter(_) | ChatCapture::DeepSeek(_))
                    ) {
                        self.capture = None;
                    }
                    let boundary = matches!(&self.capture, Some(ChatCapture::Mistral(capture))
                        if capture.starts_new_block(part));
                    if (!self.thinking_open || boundary)
                        && (units.iter().any(|unit| !unit.is_empty()) || self.capture.is_some())
                    {
                        self.queue_content(content::origin());
                        self.thinking_open = true;
                    }
                    if let Some(ChatCapture::Mistral(capture)) = &mut self.capture {
                        if capture.thinking(part, &units).is_none() {
                            self.capture = None;
                        }
                    }
                    for text in units {
                        self.emit_text(text, true);
                    }
                }
                content::Fragment::Refusal(text) => {
                    self.refused = true;
                    typed_refusal |= !text.is_empty();
                    self.emit_text(text, false);
                }
            }
        }
        if !typed_refusal {
            if let Some(refusal) = delta
                .get("refusal")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                self.refused = true;
                self.emit_text(refusal, false);
            }
        }
        if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
            let batch_len = tool_calls.len();
            let start = self.queue.len();
            for (position, item) in tool_calls.iter().enumerate() {
                self.handle_tool_call_delta(item, position, batch_len);
                if self.terminal || self.chat_failure.is_some() {
                    return;
                }
            }
            // Observe only fully bound calls, in the same order as the
            // accumulator (including buffered arguments that preceded IDs).
            if self.queue.len() > start {
                self.thinking_open = false;
                if self.capture.as_mut().is_some_and(|capture| {
                    self.queue.iter().skip(start).any(|item| {
                        item.as_ref()
                            .is_ok_and(|chunk| capture.observe(chunk).is_none())
                    })
                }) {
                    self.capture = None;
                }
            }
        }
    }

    fn argument_format(&self) -> Option<routes::ChatArguments> {
        // A direct provider's dialect is fixed. Generic gateways with an
        // advertised tool registry may send full objects instead of strings.
        // Keep unsolicited extensions out of text-only compatibility streams.
        self.direct_chat.or_else(|| {
            self.tools_requested
                .then_some(routes::ChatArguments::StringOrObject)
        })
    }

    fn reject_tool_delta(&mut self) {
        self.reject_chat("Chat provider sent a malformed tool call delta.");
    }

    fn reject_chat(&mut self, message: &'static str) {
        self.chat_failure = Some(message);
        self.private_errors = true;
        self.capture = None;
        self.google = None;
    }

    fn handle_tool_call_delta(&mut self, item: &Value, position: usize, batch_len: usize) {
        let Some(object) = item.as_object() else {
            return;
        };
        let explicit_index = object.get("index").and_then(value_as_u64);
        let id = object
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let function = object.get("function").and_then(Value::as_object);
        let name = function
            .and_then(|function| function.get("name"))
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty());
        let raw = function.and_then(|function| function.get("arguments"));
        // Mistral and some compatible gateways send one whole object.
        // Never silently execute such a call with empty input.
        let object = raw
            .filter(|value| {
                value.is_object()
                    && self.argument_format() == Some(routes::ChatArguments::StringOrObject)
            })
            .map(Value::to_string);
        let arguments = raw.and_then(Value::as_str).or(object.as_deref());
        if explicit_index.is_none() && id.is_none() && name.is_none() && arguments.is_none() {
            // Unknown tool-call shape: ignore it (forward compatibility).
            return;
        }
        // Generic Chat relays such as Ollama can send multiple complete
        // function headers at the same index. An isolated change to the id
        // or name still fails. Never apply this convention to native routes.
        let header = self.native_chat.is_none()
            && self.direct_chat.is_none()
            && id.is_some_and(|value| !value.trim().is_empty())
            && name.is_some_and(|value| !value.trim().is_empty())
            && raw.is_none_or(|v| v.is_null() || v.is_string())
            && item
                .get("type")
                .is_none_or(|v| v.is_null() || v.as_str() == Some("function"));
        let slot = match self.chat_slot(explicit_index, id, position, batch_len, header) {
            Ok(slot) => slot,
            Err(message) => {
                self.fail_stream(message.into());
                return;
            }
        };
        self.argument_bytes = self
            .argument_bytes
            .saturating_add(arguments.map_or(0, str::len));
        if self.argument_bytes > stream_limits::MAX_TOOL_INPUT_BYTES
            || (self.tools.len() >= stream_limits::MAX_TOOL_CALLS_PER_STEP
                && !self.tools.contains_key(&slot))
            || [id, name]
                .into_iter()
                .flatten()
                .any(|s| s.len() > stream_limits::MAX_TOOL_IDENTITY_BYTES)
        {
            self.fail(ProviderError::Decode {
                message: "Provider tool input exceeded the limit.".into(),
            });
            return;
        }
        self.last_tool_index = Some(slot);
        let index = slot.wire;
        let call = self.tools.entry(slot).or_default();
        if arguments.is_some_and(|part| !part.trim().is_empty()) {
            let whole = object.is_some();
            // Never blend an object with fragments or let a subsequent
            // object replace an earlier complete input for the same call.
            if call.whole_input.is_some_and(|previous| previous || whole) {
                self.reject_tool_delta();
                return;
            }
            call.whole_input = Some(whole);
        }
        if call.started_call_id.is_some()
            && (id.is_some_and(|value| call.id.as_deref() != Some(value))
                || name.is_some_and(|value| call.name.as_deref() != Some(value)))
        {
            self.fail_stream(format!(
                "Provider changed the identity of tool call at index {index}."
            ));
            return;
        }
        if let Some(id) = id {
            merge_identity(&mut call.id, id);
        }
        if let Some(name) = name {
            merge_identity(&mut call.name, name);
        }
        if [call.id.as_deref(), call.name.as_deref()]
            .into_iter()
            .flatten()
            .any(|s| s.len() > stream_limits::MAX_TOOL_IDENTITY_BYTES)
        {
            self.fail(ProviderError::Decode {
                message: "Provider tool identity exceeded the limit.".into(),
            });
            return;
        }
        if call.started_call_id.is_none() {
            if let (Some(call_id), Some(name)) = (call.id.clone(), call.name.clone()) {
                self.queue.push_back(Ok(StreamChunk::ToolCallStart {
                    call_id: call_id.clone(),
                    name,
                }));
                call.started_call_id = Some(call_id.clone());
                if !call.pending_args.is_empty() {
                    let delta = std::mem::take(&mut call.pending_args);
                    self.queue
                        .push_back(Ok(StreamChunk::ToolCallArgsDelta { call_id, delta }));
                }
            }
        }
        if let Some(arguments) = arguments {
            if !arguments.is_empty() {
                match call.started_call_id.clone() {
                    Some(call_id) => {
                        self.queue.push_back(Ok(StreamChunk::ToolCallArgsDelta {
                            call_id,
                            delta: arguments.to_string(),
                        }));
                    }
                    None => call.pending_args.push_str(arguments),
                }
            }
        }
        if self
            .google
            .as_mut()
            .is_some_and(|capture| capture.tool(index, item, call).is_none())
        {
            self.google = None;
        }
    }

    fn fail_stream(&mut self, message: String) {
        self.fail(ProviderError::Stream { message });
    }

    fn fail(&mut self, error: ProviderError) {
        if self.terminal {
            return;
        }
        if let Some(usage) = self.usage.take() {
            self.queue.push_back(Ok(StreamChunk::Usage(usage)));
        }
        self.queue.push_back(Err(error));
        self.terminal = true;
    }

    /// Emit the final `Usage` (when seen) and exactly one terminal result.
    fn finalize_completion(&mut self) {
        if self.terminal || self.done_emitted {
            return;
        }
        if self.responses.is_some() {
            self.fail_stream("Responses stream ended without a terminal response".into());
            return;
        }
        if let Some(message) = self.chat_failure {
            self.fail_stream(message.into());
            return;
        }
        if self.conflicting_finish {
            self.fail_stream("Provider stream reported conflicting finish reasons.".into());
            return;
        }
        if self.late_content {
            self.fail_stream("Chat provider sent content after the finish reason.".into());
            return;
        }
        // [DONE] closes the SSE connection. It cannot confirm a pending
        // tool call or authorize replay of an unfinished assistant turn.
        let pending_operation = self.tools.values().any(PendingToolCall::has_payload);
        if self.paused && pending_operation {
            self.fail_stream("Chat provider paused before completing the tool call.".into());
            return;
        }
        if (self.direct_chat.is_some()
            || self.native_finish.reported()
            || self.native_chat == Some(PrivateHistory::Mistral)
            || (self.tools_requested && pending_operation))
            && self.finish_reason.is_none()
        {
            let reason = if self.native_chat == Some(PrivateHistory::Mistral) {
                "Mistral Chat stream ended without a finish reason."
            } else {
                "Chat stream ended without a finish reason."
            };
            self.fail_stream(reason.into());
            return;
        }
        match crate::interruption(self.finish_reason.as_deref().unwrap_or("stop")) {
            Err(message) => {
                self.fail_stream(message.into());
                return;
            }
            Ok(Some(stop)) => self.finish_reason = Some(stop.into()),
            Ok(None) => {}
        }
        if self.refused {
            self.finish_reason = Some("refusal".into());
        }
        let truncated = matches!(
            self.finish_reason.as_deref(),
            Some("length" | "content_filter" | "refusal")
        );
        if !truncated {
            if let Some(index) = self.unbound_tool() {
                self.fail_stream(format!(
                    "tool call at index {index} ended before its id and name were received"
                ));
                return;
            }
        }
        if !self.paused
            && matches!(
                self.finish_reason.as_deref(),
                Some("stop" | "tool_calls" | "function_call")
            )
        {
            if let Some(replay) = self.google.take().and_then(google::Capture::finish) {
                self.queue.push_back(Ok(replay));
            }
            if let Some(replay) = self.capture.take().and_then(ChatCapture::finish) {
                self.queue.push_back(Ok(replay));
            }
        }
        if let Some(usage) = self.usage.take() {
            self.queue.push_back(Ok(StreamChunk::Usage(usage)));
        }
        let stop_reason = self
            .finish_reason
            .clone()
            .unwrap_or_else(|| "stop".to_string());
        self.queue.push_back(Ok(StreamChunk::Done { stop_reason }));
        self.done_emitted = true;
        self.terminal = true;
    }

    fn finalize_on_eof(&mut self) {
        if self.terminal {
            return;
        }
        if let Err(error) = self.flush_pending() {
            self.fail(error);
            return;
        }
        if self.terminal {
            return;
        }
        if self.interactions.is_some() {
            self.fail_stream("Google Interactions stream ended before completion.".into());
        } else if self.responses.is_some()
            || self.finish_reason.is_some()
            || self.chat_failure.is_some()
        {
            self.finalize_completion();
        } else {
            let message = redact_secret(
                "stream ended before completion (no finish_reason or [DONE])",
                &self.api_key,
            );
            self.fail_stream(message);
        }
    }

    /// Flush a trailing line/event that was not terminated by a blank line.
    fn flush_pending(&mut self) -> Result<(), ProviderError> {
        if !self.buffer.is_empty() {
            let mut line = std::mem::take(&mut self.buffer);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            self.process_line(&line)?;
        }
        if !self.terminal && self.has_event_data {
            self.dispatch_event();
        }
        Ok(())
    }
}

#[derive(Default)]
struct PendingToolCall {
    id: Option<String>,
    name: Option<String>,
    started_call_id: Option<String>,
    pending_args: String,
    /// None until the first non-whitespace fragment. A whole JSON object
    /// is a single value, whereas text may be delivered over many deltas.
    whole_input: Option<bool>,
}

impl PendingToolCall {
    fn has_payload(&self) -> bool {
        self.id.is_some() || self.name.is_some() || !self.pending_args.is_empty()
    }
}

/// Missing or null fields are normal for incremental Chat frames. A field
/// of the wrong type must never silently turn into an omitted argument,
/// name or id and authorize a preceding fragment as a complete operation.
fn malformed_tool_batch(calls: &Value, format: routes::ChatArguments) -> bool {
    let invalid_identity = |value: &Value| match value {
        Value::Null => false,
        // Some providers repeat empty strings on continuation deltas.
        Value::String(text) => !text.is_empty() && text.trim().is_empty(),
        _ => true,
    };
    let Some(calls) = calls.as_array() else {
        return !calls.is_null();
    };
    calls.iter().any(|call| {
        if !call.is_object()
            || !call["error"].is_null()
            || call
                .get("index")
                .is_some_and(|i| !i.is_null() && !i.is_u64())
            || call.get("id").is_some_and(invalid_identity)
            || call
                .get("type")
                .is_some_and(|value| !value.is_null() && value != "function")
        {
            return true;
        }
        let Some(function) = call.get("function").filter(|v| !v.is_null()) else {
            return false;
        };
        !function.is_object()
            || !function["error"].is_null()
            || function.get("name").is_some_and(invalid_identity)
            || function.get("arguments").is_some_and(|v| match v {
                Value::String(_) | Value::Null => false,
                Value::Object(_) => format != routes::ChatArguments::StringOrObject,
                _ => true,
            })
    })
}

/// Merge a streamed identity fragment with what was already observed.
///
/// OpenAI normally repeats the complete `id`/`name` (or omits them) on later
/// fragments, while some compatible servers append the value piecewise; this
/// accepts both without duplicating a repeated full value.
fn merge_identity(slot: &mut Option<String>, fragment: &str) {
    match slot {
        None => *slot = Some(fragment.to_string()),
        Some(existing) => {
            if existing == fragment || existing.ends_with(fragment) {
                // Repeated complete value (or repeated suffix): keep as-is.
            } else if fragment.starts_with(existing.as_str()) {
                *slot = Some(fragment.to_string());
            } else {
                existing.push_str(fragment);
            }
        }
    }
}

fn is_pause(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("pause_turn"))
}

fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64().or_else(|| {
            number
                .as_i64()
                .and_then(|number| u64::try_from(number).ok())
        }),
        _ => None,
    }
}

fn value_as_u32(value: &Value) -> Option<u32> {
    value
        .as_u64()
        .map(|number| u32::try_from(number).unwrap_or(u32::MAX))
}

// Never stringify a whole response as the diagnostic for a missing
// message. Error objects can sit next to prompts and tool arguments.
fn chat_error_detail(value: &Value, secret: &str) -> String {
    let mut message = value
        .as_str()
        .or_else(|| value["message"].as_str())
        .map(|s| stream_excerpt(s, secret))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "OpenAI Chat stream error".to_string());
    let label = |s: &str| {
        !s.is_empty()
            && s.len() <= 64
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
            && (secret.is_empty() || !s.contains(secret))
    };
    if let Some(code) = value["code"].as_str().filter(|s| label(s)) {
        message.push_str(&format!(" (code {code})"));
    } else if let Some(code) = value["code"].as_i64() {
        message.push_str(&format!(" (code {code})"));
    } else if let Some(kind) = value["type"].as_str().filter(|s| label(s)) {
        message.push_str(&format!(" ({kind})"));
    }
    redact_secret(&bounded_excerpt(&message), secret)
}

fn stream_excerpt(text: &str, secret: &str) -> String {
    // Check before clipping. Even a partial key at the excerpt boundary
    // must not escape, and an echoed key can signal other private material.
    if !secret.is_empty() && text.contains(secret) {
        return "[redacted]".into();
    }
    bounded_excerpt(text).chars().map(|c|if c.is_control() || matches!(c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'){' '}else{c}).collect::<String>().trim().to_string()
}

fn bounded_excerpt(text: &str) -> String {
    let trimmed = text.trim();
    let mut excerpt: String = trimmed.chars().take(ERROR_EXCERPT_CHARS).collect();
    if trimmed.chars().count() > ERROR_EXCERPT_CHARS {
        excerpt.push_str("...");
    }
    excerpt
}

fn redact_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "[redacted]")
    }
}

/// Turn a provider error excerpt into a user-facing message (T16).
///
/// OpenCode's inference gateway returns HTTP 429 with a JSON body of the form
/// `{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage
/// limit reached. …"}}`. That raw body is replaced with one actionable
/// sentence explaining that OpenCode's free models only work inside OpenCode;
/// every other error excerpt is returned unchanged (including OpenRouter's 429
/// bodies), so existing error behaviour stays intact.
fn is_free_usage_limit(status: u16, excerpt: &str) -> bool {
    status == 429
        && (excerpt.contains("FreeUsageLimitError") || excerpt.contains("Free usage limit reached"))
}

pub fn friendly_error_message(status: u16, excerpt: &str) -> String {
    if is_free_usage_limit(status, excerpt) {
        return "OpenCode free usage limit reached. OpenCode's free models only work inside OpenCode — add an OpenCode API key or paid plan, or use OpenRouter free models with your own OpenRouter key.".to_owned();
    }
    excerpt.to_owned()
}

/// Jitter fraction in `[0.5, 1.0)` sourced from the clock without a `rand` dep.
fn jitter_fraction() -> f64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    let mixed = nanos.wrapping_mul(2_654_435_761);
    0.5 + f64::from(mixed % 1000) / 2000.0
}

#[cfg(test)]
mod image_wire_tests {
    use super::build_request_body;
    use opencode_core::message::{Message, MessagePart, Role, ToolResultImage};
    use opencode_core::provider::CompletionRequest;
    use serde_json::{json, Value};
    use uuid::Uuid;

    fn message(id: u128, role: Role, parts: Vec<MessagePart>) -> Message {
        Message {
            id: Uuid::from_u128(id),
            session_id: Uuid::from_u128(0x0a11_a000),
            role,
            parts,
            created_at: 1_700_000_000_000,
        }
    }

    fn request(messages: Vec<Message>) -> CompletionRequest {
        CompletionRequest {
            model_id: "gpt-4.1".to_owned(),
            system_prompt: "You are helpful.".to_owned(),
            messages,
            tools: Vec::new(),
            max_tokens: 1_024,
            temperature: None,
            reasoning_effort: None,
            prompt_cache_breakpoints: Vec::new(),
        }
    }

    fn body(messages: Vec<Message>) -> Value {
        serde_json::to_value(build_request_body(&request(messages), None)).expect("serialize body")
    }

    fn chat_client(id: &str, base: &str) -> super::OpenAiCompatProvider {
        super::OpenAiCompatProvider::new(super::OpenAiCompatConfig {
            base_url: base.into(),
            api_key: "test-key".into(),
        })
        .with_provider_id(id)
    }

    #[test]
    fn inert_chat_history_filter_does_not_hide_live_thought_whitespace_or_usage() {
        use opencode_core::{StreamChunk, TokenUsage};
        let client = chat_client("openai", "https://api.openai.com/v1");
        let mut state =
            super::ResponseState::new(Box::pin(futures::stream::empty()), "test-key".into());
        state.configure(&client, client.protocol(&client.endpoint(), "gpt-4.1"));
        for frame in [
            json!({"choices":[{"index":0,"delta":{"reasoning_content":"thinking"}}]}),
            json!({"choices":[{"index":0,"delta":{"content":" \t"},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":21,"completion_tokens":33}}),
        ] {
            state.handle_json(&frame);
        }
        state.finalize_on_eof();
        assert_eq!(
            state
                .queue
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
            [
                StreamChunk::ReasoningDelta("thinking".into()),
                StreamChunk::TextDelta(" \t".into()),
                StreamChunk::Usage(TokenUsage {
                    input_tokens: 21,
                    output_tokens: 33,
                    ..TokenUsage::default()
                }),
                StreamChunk::Done {
                    stop_reason: "stop".into()
                },
            ]
        );
    }

    #[test]
    fn inert_chat_history_skips_only_direct_empty_assistants_between_user_messages() {
        let req = request(vec![
            message(1, Role::User, vec![MessagePart::text("Before.")]),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::reasoning("hidden", None)],
            ),
            message(
                3,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("still thinking", None),
                    MessagePart::text(" \n\t "),
                    MessagePart::step_meta("gpt-4.1", 21, 33, 4, 2, 0.05),
                ],
            ),
            message(
                4,
                Role::Assistant,
                vec![MessagePart::text("\u{2003}"), MessagePart::text("\n")],
            ),
            message(5, Role::User, vec![MessagePart::text(" \t ")]),
            message(6, Role::User, vec![MessagePart::text("Retry.")]),
        ]);
        let original = req.messages.clone();
        for base in [
            "https://api.openai.com/v1",
            "https://api.openai.com/v1/chat/completions/",
        ] {
            let (_, protocol, mut prepared) =
                chat_client("openai", base).prepare(&req, false).unwrap();
            protocol
                .constrain(&mut prepared, &json!({"type":"object"}))
                .unwrap();
            assert_eq!(
                prepared["messages"],
                json!([
                    {"role":"system","content":"You are helpful."},
                    {"role":"user","content":"Before."},
                    {"role":"user","content":" \t "},
                    {"role":"user","content":"Retry."},
                ])
            );
            assert_eq!(prepared["response_format"]["json_schema"]["strict"], true);
        }
        let ordinary = body(req.messages.clone());
        assert_eq!(ordinary["messages"][2]["reasoning_content"], "hidden");
        assert_eq!(ordinary["messages"][3]["content"], " \n\t ");
        for (id, base) in [
            ("relay", "https://api.openai.com/v1"),
            ("openai", "https://api.openai.com/v1//"),
            ("openai", "https://example.invalid/v1"),
            ("gateway", "https://example.invalid/v1"),
            ("opencode", "https://opencode.ai/inference/openai/v1"),
        ] {
            let (_, _, prepared) = chat_client(id, base).prepare(&req, false).unwrap();
            assert_eq!(prepared["messages"], ordinary["messages"], "{id} {base}");
        }
        let (_, _, responses) = chat_client("openai", "https://api.openai.com/v1/responses")
            .prepare(&req, false)
            .unwrap();
        assert!(responses["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["role"] == "assistant" && row["content"] == " \n\t "));
        assert_eq!(req.messages, original);
    }

    #[test]
    fn inert_chat_history_preserves_nonblank_and_provider_owned_rows_byte_for_byte() {
        let req = request(vec![
            message(1, Role::User, vec![MessagePart::text("inspect")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("explanation", None),
                    MessagePart::text(" \n"),
                    MessagePart::text("  visible △ \t"),
                ],
            ),
            message(
                3,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("private", Some("signed".into())),
                    MessagePart::text("\t"),
                ],
            ),
            message(
                4,
                Role::Assistant,
                vec![
                    MessagePart::ProviderReplay(opencode_core::ProviderReplay {
                        provider: "chat_content".into(),
                        data: json!("thinking"),
                    }),
                    MessagePart::reasoning("private", None),
                    MessagePart::text(" "),
                ],
            ),
            message(
                5,
                Role::Assistant,
                vec![MessagePart::compaction("\n", Uuid::from_u128(2))],
            ),
            message(6, Role::User, vec![MessagePart::text("next")]),
        ]);
        let (_, _, prepared) = chat_client("openai", "https://api.openai.com/v1")
            .prepare(&req, false)
            .unwrap();
        let rows = &prepared["messages"];
        assert_eq!(rows.as_array().unwrap().len(), 7);
        assert_eq!(*rows, body(req.messages.clone())["messages"]);
        assert_eq!(rows[2]["reasoning_content"], "explanation");
        assert_eq!(rows[2]["content"], " \n\n  visible △ \t");
        assert_eq!(rows[3]["content"], "\t");
        assert_eq!(rows[4]["content"], " ");
        assert_eq!(rows[5]["content"], "\n");
        assert!(!prepared.to_string().contains("private"));
        assert!(!prepared.to_string().contains("signed"));
    }

    #[test]
    fn inert_chat_history_keeps_tool_batches_adjacent_and_flushes_attachments_in_order() {
        let req = request(vec![
            message(1, Role::User, vec![MessagePart::text("inspect")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("plan", None),
                    MessagePart::text("\n"),
                    MessagePart::tool_call("shot", "browser_screenshot", json!({})),
                    MessagePart::tool_call("read", "read", json!({"path":"a.txt"})),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "shot",
                    "browser_screenshot",
                    "shot",
                    false,
                    false,
                    vec![tool_image("image/png", None)],
                )],
            ),
            message(
                4,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "read", "read", "   ", false, false,
                )],
            ),
            message(
                5,
                Role::Assistant,
                vec![MessagePart::reasoning("no answer", None)],
            ),
            message(6, Role::User, vec![MessagePart::text("next")]),
        ]);
        let (_, _, prepared) = chat_client("openai", "https://api.openai.com/v1")
            .prepare(&req, false)
            .unwrap();
        let rows = &prepared["messages"];
        assert_eq!(rows.as_array().unwrap().len(), 7);
        assert_eq!(rows[2]["reasoning_content"], "plan");
        assert_eq!(rows[2]["content"], "\n");
        assert_eq!(rows[2]["tool_calls"][0]["id"], "shot");
        assert_eq!(rows[2]["tool_calls"][1]["id"], "read");
        assert_eq!(rows[3]["tool_call_id"], "shot");
        assert_eq!(rows[4]["tool_call_id"], "read");
        assert_eq!(rows[4]["content"], "   ");
        assert_eq!(rows[5]["role"], "user");
        assert_eq!(rows[5]["content"][1]["type"], "image_url");
        assert_eq!(rows[6], json!({"role":"user","content":"next"}));
    }

    #[test]
    fn user_text_and_images_use_ordered_content_parts_with_data_urls() {
        let body = body(vec![message(
            1,
            Role::User,
            vec![
                MessagePart::text("What colour is this?"),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
                MessagePart::image("image/webp", "UklGRg==", None),
            ],
        )]);
        assert_eq!(body["messages"][0]["role"], "system");
        // Text-only system content keeps the historical plain-string shape.
        assert_eq!(body["messages"][0]["content"], "You are helpful.");
        assert_eq!(
            body["messages"][1]["content"],
            json!([
                {"type": "text", "text": "What colour is this?"},
                {
                    "type": "image_url",
                    "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}
                },
                {
                    "type": "image_url",
                    "image_url": {"url": "data:image/webp;base64,UklGRg=="}
                }
            ])
        );
    }

    #[test]
    fn image_only_user_turn_has_no_text_part() {
        let body = body(vec![message(
            1,
            Role::User,
            vec![MessagePart::image("image/png", "iVBORw0KGgo=", None)],
        )]);
        assert_eq!(
            body["messages"][1]["content"],
            json!([{
                "type": "image_url",
                "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}
            }])
        );
    }

    #[test]
    fn text_only_messages_keep_plain_string_content() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("hello")]),
            message(2, Role::Assistant, vec![MessagePart::text("hi there")]),
        ]);
        assert_eq!(body["messages"][1]["content"], "hello");
        assert_eq!(body["messages"][2]["content"], "hi there");
        assert!(body["messages"][1]["content"].is_string());
        assert!(body["messages"][2]["content"].is_string());
    }

    const PDF_B64: &str = "JVBERi0xLjQK";

    #[test]
    fn user_text_image_and_pdf_use_ordered_parts_with_a_data_url_file_part() {
        let body = body(vec![message(
            1,
            Role::User,
            vec![
                MessagePart::text("Read these."),
                MessagePart::image("image/png", "iVBORw0KGgo=", Some("red.png".to_owned())),
                MessagePart::document("application/pdf", PDF_B64, Some("report.pdf".to_owned())),
                MessagePart::text("Then summarize."),
            ],
        )]);
        assert_eq!(
            body["messages"][1]["content"],
            json!([
                {"type": "text", "text": "Read these."},
                {
                    "type": "image_url",
                    "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}
                },
                {
                    "type": "file",
                    "file": {
                        "filename": "report.pdf",
                        "file_data": format!("data:application/pdf;base64,{PDF_B64}")
                    }
                },
                {"type": "text", "text": "Then summarize."}
            ])
        );
    }

    #[test]
    fn pdf_only_user_turn_emits_only_a_file_part_with_safe_filename() {
        let body = body(vec![
            message(
                1,
                Role::User,
                vec![MessagePart::document(
                    "application/pdf",
                    PDF_B64,
                    Some("report.pdf".to_owned()),
                )],
            ),
            message(
                2,
                Role::User,
                vec![MessagePart::document("application/pdf", PDF_B64, None)],
            ),
            message(
                3,
                Role::User,
                vec![MessagePart::document(
                    "application/pdf",
                    PDF_B64,
                    Some("/tmp/private/quarterly.pdf".to_owned()),
                )],
            ),
        ]);
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(
            messages[1]["content"],
            json!([{
                "type": "file",
                "file": {
                    "filename": "report.pdf",
                    "file_data": format!("data:application/pdf;base64,{PDF_B64}")
                }
            }])
        );
        assert!(messages[1]["content"]
            .as_array()
            .expect("content array")
            .iter()
            .all(|part| part["type"] != "text"));
        // Missing names fall back to document.pdf; paths never leak.
        assert_eq!(
            messages[2]["content"],
            json!([{
                "type": "file",
                "file": {
                    "filename": "document.pdf",
                    "file_data": format!("data:application/pdf;base64,{PDF_B64}")
                }
            }])
        );
        assert_eq!(
            messages[3]["content"][0]["file"]["filename"],
            "quarterly.pdf"
        );
        assert!(!body.to_string().contains("/tmp/private"));
    }

    #[test]
    fn pdf_before_image_keeps_canonical_part_order_without_invented_text() {
        let body = body(vec![message(
            1,
            Role::User,
            vec![
                MessagePart::document("application/pdf", PDF_B64, Some("first.pdf".to_owned())),
                MessagePart::image("image/webp", "UklGRg==", None),
                MessagePart::document("application/pdf", PDF_B64, Some("second.pdf".to_owned())),
            ],
        )]);
        let parts = body["messages"][1]["content"]
            .as_array()
            .expect("content array");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["type"], "file");
        assert_eq!(parts[0]["file"]["filename"], "first.pdf");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[2]["type"], "file");
        assert_eq!(parts[2]["file"]["filename"], "second.pdf");
        // No text content part was invented for the media-only prompt.
        assert!(parts.iter().all(|part| part["type"] != "text"));
    }

    #[test]
    fn stray_or_non_pdf_documents_on_assistant_and_tool_rows_are_ignored() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("hi")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::text("calling tool"),
                    MessagePart::document("application/pdf", PDF_B64, Some("a.pdf".to_owned())),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![
                    MessagePart::tool_result("call_1", "read", "file body", false, false),
                    MessagePart::document("application/pdf", PDF_B64, Some("b.pdf".to_owned())),
                ],
            ),
            // A non-PDF "document" on a user row is skipped (text stays a
            // plain string; nothing invalid goes on the wire).
            message(
                4,
                Role::User,
                vec![
                    MessagePart::text("next"),
                    MessagePart::document("text/plain", "aGVsbG8=", Some("a.txt".to_owned())),
                ],
            ),
        ]);
        assert_eq!(body["messages"][2]["role"], "assistant");
        assert_eq!(body["messages"][2]["content"], "calling tool");
        assert_eq!(
            body["messages"][3],
            json!({
                "role": "tool",
                "content": "file body",
                "tool_call_id": "call_1"
            })
        );
        assert_eq!(body["messages"][4]["content"], "next");
        assert!(!body.to_string().contains("\"file\""));
        assert!(!body.to_string().contains("file_data"));
        assert!(!body.to_string().contains(PDF_B64));
    }

    #[test]
    fn stray_images_on_assistant_and_tool_rows_are_ignored_and_tool_messages_stay_text() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("hi")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::text("calling tool"),
                    MessagePart::image("image/png", "iVBORw0KGgo=", None),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![
                    MessagePart::tool_result("call_1", "read", "file body", false, false),
                    MessagePart::image("image/png", "iVBORw0KGgo=", None),
                ],
            ),
        ]);
        // Assistant with text keeps the plain string and drops the stray image.
        assert_eq!(body["messages"][2]["role"], "assistant");
        assert_eq!(body["messages"][2]["content"], "calling tool");
        // Tool results keep their dedicated role + plain string content.
        assert_eq!(
            body["messages"][3],
            json!({
                "role": "tool",
                "content": "file body",
                "tool_call_id": "call_1"
            })
        );
        assert!(!body.to_string().contains("image_url"));
        assert!(!body.to_string().contains("data:image/png"));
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
    fn tool_result_images_keep_tool_text_and_inject_a_user_image_message() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("open the browser")]),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call("call_1", "browser_screenshot", json!({}))],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "call_1",
                    "browser_screenshot",
                    "Screenshot of Example (https://example.com) — 800×600, attached as tool-result image.",
                    false,
                    false,
                    vec![tool_image("image/png", Some("browser-screenshot.png"))],
                )],
            ),
        ]);
        assert_eq!(body["messages"].as_array().expect("messages").len(), 5);
        // assistant tool_calls pairing is untouched
        assert_eq!(body["messages"][2]["role"], "assistant");
        assert_eq!(body["messages"][2]["tool_calls"][0]["id"], "call_1");
        // tool message stays a plain string with a note that an image is attached
        assert_eq!(
            body["messages"][3],
            json!({
                "role": "tool",
                "content": "Screenshot of Example (https://example.com) — 800×600, attached as tool-result image.\n[image attached: browser-screenshot.png]",
                "tool_call_id": "call_1"
            })
        );
        // a user message with text + data-URL image_url follows the tool result
        assert_eq!(
            body["messages"][4],
            json!({
                "role": "user",
                "content": [
                    {"type": "text", "text": "The tool call(s) above returned the attached image(s)."},
                    {
                        "type": "image_url",
                        "image_url": {"url": format!("data:image/png;base64,{TOOL_PNG_B64}")}
                    }
                ]
            })
        );
        // The canonical user turn before it is unchanged.
        assert_eq!(body["messages"][1]["content"], "open the browser");
    }

    #[test]
    fn multiple_tool_results_and_images_are_grouped_after_all_tool_messages() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("inspect the page")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("call_1", "browser_screenshot", json!({})),
                    MessagePart::tool_call("call_2", "read", json!({"path": "a.txt"})),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![
                    MessagePart::tool_result_with_images(
                        "call_1",
                        "browser_screenshot",
                        "shot one",
                        false,
                        false,
                        vec![
                            tool_image("image/png", None),
                            tool_image("image/jpeg", Some("second.jpg")),
                        ],
                    ),
                    MessagePart::tool_result("call_2", "read", "file body", false, false),
                ],
            ),
            message(
                4,
                Role::User,
                vec![MessagePart::text("what color is the square?")],
            ),
        ]);
        let messages = body["messages"].as_array().expect("messages");
        // system, user, assistant, tool_1, tool_2, synthetic image user, real user
        assert_eq!(messages.len(), 7);
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["tool_call_id"], "call_1");
        assert_eq!(
            messages[3]["content"],
            "shot one\n[image attached]\n[image attached: second.jpg]"
        );
        assert_eq!(messages[4]["role"], "tool");
        assert_eq!(messages[4]["tool_call_id"], "call_2");
        assert_eq!(messages[4]["content"], "file body");
        assert_eq!(messages[5]["role"], "user");
        let parts = messages[5]["content"]
            .as_array()
            .expect("synthetic image user parts");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(
            parts[1]["image_url"]["url"]
                .as_str()
                .map(|url| url.starts_with("data:image/png;base64,")),
            Some(true)
        );
        assert_eq!(
            parts[2]["image_url"]["url"]
                .as_str()
                .map(|url| url.starts_with("data:image/jpeg;base64,")),
            Some(true)
        );
        assert_eq!(messages[6]["role"], "user");
        assert_eq!(messages[6]["content"], "what color is the square?");
    }

    #[test]
    fn images_from_consecutive_tool_messages_flush_after_the_whole_tool_run() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("go")]),
            message(
                2,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("call_1", "browser_screenshot", json!({})),
                    MessagePart::tool_call("call_2", "browser_screenshot", json!({})),
                ],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "call_1",
                    "browser_screenshot",
                    "first",
                    false,
                    false,
                    vec![tool_image("image/png", Some("one.png"))],
                )],
            ),
            message(
                4,
                Role::Tool,
                vec![MessagePart::tool_result_with_images(
                    "call_2",
                    "browser_screenshot",
                    "second",
                    false,
                    false,
                    vec![tool_image("image/png", Some("two.png"))],
                )],
            ),
            message(5, Role::User, vec![MessagePart::text("compare them")]),
        ]);
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 7);
        // tool, tool, then one synthetic user image message, then the real user turn
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[4]["role"], "tool");
        assert_eq!(messages[5]["role"], "user");
        assert!(messages[5]["content"].is_array());
        assert_eq!(
            messages[5]["content"].as_array().expect("parts").len(),
            3,
            "one text + two images"
        );
        assert_eq!(messages[6]["role"], "user");
        assert_eq!(messages[6]["content"], "compare them");
        assert_eq!(messages[4]["content"], "second\n[image attached: two.png]");
    }

    #[test]
    fn text_only_tool_results_never_get_a_synthetic_user_message() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("read")]),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "call_1",
                    "read",
                    json!({"path": "a.txt"}),
                )],
            ),
            message(
                3,
                Role::Tool,
                vec![MessagePart::tool_result(
                    "call_1",
                    "read",
                    "file body",
                    false,
                    false,
                )],
            ),
            message(4, Role::User, vec![MessagePart::text("thanks")]),
        ]);
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 5);
        assert_eq!(messages[3]["role"], "tool");
        assert_eq!(messages[3]["content"], "file body");
        assert_eq!(messages[4]["role"], "user");
        assert_eq!(messages[4]["content"], "thanks");
        assert!(!body.to_string().contains("image_url"));
    }

    #[test]
    fn stray_image_parts_on_tool_rows_still_ignored_alongside_tool_result_images() {
        let body = body(vec![
            message(1, Role::User, vec![MessagePart::text("hi")]),
            message(
                2,
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "call_1",
                    "browser_screenshot",
                    json!({}),
                )],
            ),
            message(
                3,
                Role::Tool,
                vec![
                    MessagePart::tool_result_with_images(
                        "call_1",
                        "browser_screenshot",
                        "shot",
                        false,
                        false,
                        vec![tool_image("image/png", Some("real.png"))],
                    ),
                    MessagePart::image("image/gif", "R0lGODlh", Some("stray.gif".to_owned())),
                ],
            ),
        ]);
        let messages = body["messages"].as_array().expect("messages");
        assert_eq!(messages.len(), 5);
        let synthetic = messages[4]["content"].as_array().expect("parts");
        assert_eq!(
            synthetic.len(),
            2,
            "only the ToolResult image, not the stray Image part"
        );
        assert_eq!(
            synthetic[1]["image_url"]["url"],
            format!("data:image/png;base64,{TOOL_PNG_B64}")
        );
        assert!(!body.to_string().contains("R0lGODlh"));
    }

    #[test]
    fn adjacent_user_messages_keep_their_own_image_parts() {
        let body = body(vec![
            message(
                1,
                Role::User,
                vec![
                    MessagePart::text("first"),
                    MessagePart::image("image/png", "iVBORw0KGgo=", None),
                ],
            ),
            message(
                2,
                Role::User,
                vec![
                    MessagePart::text("second"),
                    MessagePart::image("image/jpeg", "/9j/4AAQ", None),
                ],
            ),
        ]);
        let first = body["messages"][1]["content"]
            .as_array()
            .expect("content parts array");
        let second = body["messages"][2]["content"]
            .as_array()
            .expect("content parts array");
        assert_eq!(first.len(), 2);
        assert_eq!(first[0], json!({"type": "text", "text": "first"}));
        assert_eq!(first[1]["type"], "image_url");
        assert_eq!(
            first[1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
        assert_eq!(second.len(), 2);
        assert_eq!(second[0], json!({"type": "text", "text": "second"}));
        assert_eq!(second[1]["type"], "image_url");
        assert_eq!(
            second[1]["image_url"]["url"],
            "data:image/jpeg;base64,/9j/4AAQ"
        );
    }
}

#[cfg(test)]
mod reasoning_wire_tests {
    use super::{build_request_body, OpenAiCompatConfig, OpenAiCompatProvider, ResponseState};
    use opencode_core::provider::{CompletionRequest, ReasoningEffort};
    use opencode_core::{ServiceTier, StreamChunk};
    use serde_json::{json, Value};

    fn request(effort: ReasoningEffort) -> CompletionRequest {
        CompletionRequest {
            model_id: "muse-ember-1.1".to_owned(),
            system_prompt: "You are helpful.".to_owned(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_tokens: 1_024,
            temperature: None,
            reasoning_effort: Some(effort),
            prompt_cache_breakpoints: Vec::new(),
        }
    }

    #[tokio::test]
    async fn ineligible_route_errors_precede_credential_validation() {
        use super::Provider;
        let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: super::interactions::ENDPOINT.into(),
            api_key: "invalid\nkey".into(),
        })
        .with_provider_id("relay");
        assert!(matches!(
            provider.stream(request(ReasoningEffort::Medium)).await,
            Err(super::ProviderError::Unsupported { .. })
        ));
    }

    #[tokio::test]
    async fn malformed_key_preserves_private_google_auth_and_leaves_socket_upgrade_available() {
        use super::{interactions, responses_socket, Provider, ProviderError};
        use futures::FutureExt;
        use opencode_core::{Message, Role};
        use std::sync::Arc;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use uuid::Uuid;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = format!("http://{}", listener.local_addr().unwrap());
        // Exercise exact routing with all clients confined to loopback.
        let client = reqwest::Client::builder()
            .no_proxy()
            .proxy(reqwest::Proxy::all(&local).unwrap())
            .build()
            .unwrap();
        for (id, endpoint, model, socket) in [
            ("google", interactions::ENDPOINT, "gemini-4-neon", false),
            ("openai", responses_socket::ENDPOINT, "gpt-4.1", false),
            ("openai", responses_socket::ENDPOINT, "gpt-4.1", true),
        ] {
            let mut provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
                base_url: endpoint.into(),
                api_key: "private-key\nInjected: private".into(),
            })
            .with_provider_id(id);
            provider.client = Ok(client.clone());
            provider.socket = socket.then(|| responses_socket::Pool::new(client.clone()));
            let mut req = request(ReasoningEffort::Medium);
            req.model_id = model.to_owned();
            req.reasoning_effort = None;
            req.messages.push(Message::text(
                Uuid::new_v4(),
                Role::User,
                "private prompt",
                1,
            ));
            let (url, protocol, body) = provider.prepare(&req, false).unwrap();
            if id == "google" {
                assert!(matches!(protocol, super::Protocol::Interactions(_)));
                assert!(protocol.private_history(&body).is_some());
            }
            let key = responses_socket::eligible(id, &url, &req, &body);
            let error = provider
                .stream_observed(
                    req,
                    false,
                    Arc::new(|_, _, _| panic!("malformed key retried")),
                )
                .now_or_never()
                .unwrap()
                .err()
                .unwrap();
            assert!(matches!(error, ProviderError::Auth { .. }));
            assert!(!format!("{error:?}").contains("private"));
            assert!(listener.accept().now_or_never().is_none());
            if let Some(pool) = &provider.socket {
                // An attempted upgrade with the bad key would have disabled
                // this pool. A fresh local probe must still reach the server.
                let probe = pool.acquire(key.unwrap(), &local, "test", provider.timeouts);
                let server = async {
                    let (stream, _) = listener.accept().await.unwrap();
                    let mut stream = BufReader::new(stream);
                    let mut line = String::new();
                    loop {
                        line.clear();
                        assert!(stream.read_line(&mut line).await.unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                    }
                    stream
                        .get_mut()
                        .write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n")
                        .await
                        .unwrap();
                };
                let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(4), async {
                    tokio::join!(probe, server)
                })
                .await
                .unwrap();
                assert!(matches!(
                    result,
                    Err(ProviderError::Http { status: 401, .. })
                ));
            }
        }
    }

    #[test]
    fn persistent_is_disabled_effort_on_responses_and_rejected_for_chat() {
        let provider = |url: &str| {
            OpenAiCompatProvider::new(OpenAiCompatConfig {
                base_url: url.into(),
                api_key: String::new(),
            })
            .with_provider_id("openai")
        };
        let mut req = request(ReasoningEffort::Persistent);
        req.model_id = "gpt-6.3-astra".into();
        for url in [
            "https://api.openai.com/v1/responses",
            "https://example.org/local/responses/",
        ] {
            let (_, _, body) = provider(url).prepare(&req, false).unwrap();
            assert_eq!(
                body["reasoning"],
                json!({"effort": "disabled", "summary":"auto"})
            );
            assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
            assert_eq!(body["store"], false);
            assert!(body.get("reasoning_effort").is_none());
            assert!(!body.to_string().contains("persistent"));
        }
        for url in [
            "https://api.openai.com/v1",
            "https://example.org/chat/completions",
        ] {
            assert!(matches!(
                provider(url).prepare(&req, false),
                Err(super::ProviderError::Unsupported { .. })
            ));
        }
        assert_eq!(req.reasoning_effort, Some(ReasoningEffort::Persistent));
    }

    #[test]
    fn concise_responses_are_opt_in_and_compose_with_typed_output_and_fast_mode() {
        let base = super::responses_socket::ENDPOINT;
        let make = |websocket| {
            OpenAiCompatProvider::with_responses_transport(
                OpenAiCompatConfig {
                    base_url: format!("{base}/"),
                    api_key: String::new(),
                },
                Vec::new(),
                websocket,
            )
            .with_provider_id("openai")
        };
        let default = make(false);
        let http = make(false).with_concise_responses(true);
        let socket = make(true).with_concise_responses(true);
        for model in [
            "gpt-6.3-astra",
            "gpt-6.2-sol",
            "gpt-6.1-terra",
            "gpt-6-luna",
            "gpt-6-sol",
            "gpt-5.6",
            "gpt-5.4-mini",
        ] {
            let mut req = request(ReasoningEffort::High);
            req.model_id = model.into();
            let fast = model == "gpt-6.3-astra";
            let (_, _, mut expected) = default.prepare(&req, fast).unwrap();
            assert!(expected.get("text").is_none());
            let (_, _, compact) = http.prepare_at(&req, fast, base.into()).unwrap();
            assert_eq!(compact, expected);
            expected["text"] = json!({"verbosity":"low"});
            for provider in [&http, &socket] {
                let (_, protocol, mut body) = provider.prepare(&req, fast).unwrap();
                assert_eq!(body, expected);
                let schema = json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
                protocol.constrain(&mut body, &schema).unwrap();
                assert_eq!(
                    body["text"],
                    json!({"verbosity":"low", "format":{
                        "name":"answer","type":"json_schema","strict":true,"schema":schema
                    }})
                );
            }
        }
    }

    #[test]
    fn concise_responses_do_not_change_chat_gateways_aliases_or_unlisted_models() {
        let base = super::responses_socket::ENDPOINT;
        for (id, url, model) in [
            ("openai", "https://api.openai.com/v1", "gpt-6.3-astra"),
            (
                "openai",
                "https://example.org/v1/responses",
                "gpt-6.3-astra",
            ),
            ("other", base, "gpt-6.3-astra"),
            ("openai", base, "gpt-6.3-astra-chat"),
            ("openai", base, "openai/gpt-6.3-astra"),
            ("openai", base, "gpt-5.7"),
            ("openai", base, "gpt-5.6-image"),
            ("openai", base, "muse-ember-1.1"),
        ] {
            let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
                base_url: url.into(),
                api_key: String::new(),
            })
            .with_provider_id(id);
            let mut req = request(ReasoningEffort::High);
            req.reasoning_effort = None;
            req.model_id = model.into();
            let (_, _, expected) = provider.prepare(&req, false).unwrap();
            let (_, _, actual) = provider
                .with_concise_responses(true)
                .prepare(&req, false)
                .unwrap();
            assert_eq!(actual, expected, "{id} {url} {model}");
            assert!(actual.pointer("/text/verbosity").is_none());
        }
    }

    #[test]
    fn structured_responses_use_text_format_without_enabling_strict_tool_calls() {
        let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: "https://api.openai.com/v1/responses/".into(),
            api_key: String::new(),
        })
        .with_provider_id("openai");
        let mut req = request(ReasoningEffort::High);
        req.model_id = "gpt-6.2-sol".into();
        req.tools.push(opencode_core::ToolDefinition::new(
            "read",
            "inspect",
            json!({"type":"object"}),
        ));
        let (_, protocol, mut body) = provider.prepare(&req, true).unwrap();
        let before = body.clone();
        let schema =
            json!({"type":"object","properties":{},"required":[],"additionalProperties":false});
        protocol.constrain(&mut body, &schema).unwrap();
        assert_eq!(
            body["text"]["format"],
            json!({"name":"answer","type":"json_schema","strict":true,"schema":schema})
        );
        assert_eq!(body["service_tier"], "fast");
        assert_eq!(
            body["tools"].as_array().unwrap().last().unwrap()["strict"],
            false
        );
        body.as_object_mut().unwrap().remove("text");
        assert_eq!(body, before);
    }

    #[test]
    fn fast_responses_set_only_service_tier_for_one_request() {
        let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: "https://api.openai.com/v1/responses/".into(),
            api_key: String::new(),
        })
        .with_provider_id("openai");
        for model in [
            "gpt-6.3-astra",
            "gpt-6.2-sol",
            "gpt-6.1-terra",
            "gpt-6-luna",
        ] {
            let mut req = request(ReasoningEffort::XHigh);
            req.model_id = model.into();
            let (_, _, plain) = provider.prepare(&req, false).unwrap();
            assert!(plain.get("service_tier").is_none());
            let (url, _, mut body) = provider.prepare(&req, true).unwrap();
            assert_eq!(url, "https://api.openai.com/v1/responses");
            assert_eq!(body["model"], model);
            assert_eq!(body["reasoning"]["effort"], "xhigh");
            assert_eq!(body["store"], false);
            assert!(body.get("speed").is_none());
            assert_eq!(
                body.as_object_mut().unwrap().remove("service_tier"),
                Some(json!("fast"))
            );
            assert_eq!(body, plain);
            assert_eq!(provider.prepare(&req, false).unwrap().2, plain);
        }
    }

    #[tokio::test]
    async fn only_eligible_native_responses_report_terminal_billing_tiers() {
        let mut req = request(ReasoningEffort::High);
        req.model_id = "gpt-6.3-astra".into();
        let direct = "https://api.openai.com/v1/responses";
        for (id, url, fast, actual, expected) in [
            (
                "openai",
                direct,
                true,
                json!("fast"),
                Some(ServiceTier::Fast),
            ),
            (
                "openai",
                direct,
                false,
                json!("priority"),
                Some(ServiceTier::Fast),
            ),
            (
                "openai",
                direct,
                true,
                json!("default"),
                Some(ServiceTier::Standard),
            ),
            ("openai", direct, true, json!("auto"), None),
            ("openai", direct, true, json!("ultrafast"), None),
            ("openai", direct, true, Value::Null, None),
            ("other", direct, false, json!("fast"), None),
            (
                "openai",
                "https://gateway.example/v1/responses",
                false,
                json!("fast"),
                None,
            ),
        ] {
            let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
                base_url: url.into(),
                api_key: String::new(),
            })
            .with_provider_id(id);
            let (_, protocol, _) = provider.prepare(&req, fast).unwrap();
            let started = json!({"type":"response.created","response":{"service_tier":"fast"}});
            let completed = json!({"type":"response.completed","response":{
                "service_tier":actual,"status":"completed","output":[],
                "usage":{"input_tokens":20,"output_tokens":2,"input_tokens_details":{"cached_tokens":4}}
            }});
            let events = format!("data: {started}\n\ndata: {completed}\n\n");
            let mut stream = ResponseState::new(
                Box::pin(futures::stream::iter([Ok(events.into_bytes())])),
                String::new(),
            );
            stream.set_protocol(protocol);
            if let Some(tier) = expected {
                assert_eq!(
                    stream.next_item().await,
                    Some(Ok(StreamChunk::ServiceTier(tier)))
                );
            }
            assert!(
                matches!(stream.next_item().await,Some(Ok(StreamChunk::Usage(usage))) if usage.input_tokens==20 && usage.cache_read_tokens==4)
            );
            assert!(matches!(
                stream.next_item().await,
                Some(Ok(StreamChunk::Done { .. }))
            ));
            assert!(stream.next_item().await.is_none());
        }
    }

    #[test]
    fn native_openai_budget_is_endpoint_scoped() {
        let mut request = request(ReasoningEffort::High);
        request.model_id = "gpt-5.6".into();
        let native = super::encode_for_endpoint(
            &request,
            "https://api.openai.com/v1/chat/completions",
            None,
        )
        .unwrap();
        assert_eq!(native["max_completion_tokens"], request.max_tokens);
        assert!(native.get("max_tokens").is_none());
        for endpoint in [
            "http://localhost:11434/v1",
            "https://api.openai.com.example.org/v1",
            "https://openrouter.ai/api/v1",
        ] {
            let other = super::encode_for_endpoint(&request, endpoint, None).unwrap();
            assert_eq!(other["max_tokens"], request.max_tokens);
            assert!(other.get("max_completion_tokens").is_none());
        }
    }

    #[test]
    fn xhigh_and_max_serialize_as_openai_reasoning_effort_values() {
        let xhigh =
            serde_json::to_value(build_request_body(&request(ReasoningEffort::XHigh), None))
                .expect("serialize xhigh body");
        assert_eq!(xhigh["reasoning_effort"], Value::String("xhigh".to_owned()));
        let max = serde_json::to_value(build_request_body(&request(ReasoningEffort::Max), None))
            .expect("serialize max body");
        assert_eq!(max["reasoning_effort"], Value::String("max".to_owned()));
        // Existing values keep their OpenAI spelling; None omits the field.
        let high = serde_json::to_value(build_request_body(&request(ReasoningEffort::High), None))
            .expect("serialize high body");
        assert_eq!(high["reasoning_effort"], Value::String("high".to_owned()));
        let mut none = request(ReasoningEffort::Low);
        none.reasoning_effort = None;
        let omitted =
            serde_json::to_value(build_request_body(&none, None)).expect("serialize none");
        assert!(omitted.get("reasoning_effort").is_none());
    }
}

#[cfg(test)]
mod free_limit_error_tests {
    use std::time::Duration;

    use opencode_core::provider::ProviderError;

    use super::{friendly_error_message, is_free_usage_limit};

    const FREE_LIMIT_BODY: &str = r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached. Free models work in OpenCode (https://opencode.ai); subscribe to OpenCode Go to keep going: https://opencode.ai/go"}}"#;

    #[test]
    fn free_usage_limit_429_becomes_an_actionable_message() {
        let message = friendly_error_message(429, FREE_LIMIT_BODY);
        assert!(message.starts_with("OpenCode free usage limit reached."));
        assert!(message.contains("only work inside OpenCode"));
        assert!(message.contains("add an OpenCode API key or paid plan"));
        assert!(message.contains("OpenRouter free models"));
        assert!(!message.contains("FreeUsageLimitError"));
        assert!(!message.contains("{"));
    }

    #[test]
    fn other_errors_pass_through_unchanged() {
        let openrouter =
            r#"{"error":{"message":"Rate limit exceeded: free-models-per-min","code":429}}"#;
        assert_eq!(friendly_error_message(429, openrouter), openrouter);
        assert_eq!(
            friendly_error_message(500, FREE_LIMIT_BODY),
            FREE_LIMIT_BODY
        );
        assert_eq!(friendly_error_message(400, "bad request"), "bad request");
        assert_eq!(friendly_error_message(429, ""), "");
    }

    #[test]
    fn free_usage_limit_429_is_not_retryable_but_other_429s_are() {
        assert!(is_free_usage_limit(429, FREE_LIMIT_BODY));
        assert!(!is_free_usage_limit(
            429,
            r#"{"error":{"message":"temporarily rate-limited"}}"#
        ));
        assert!(!is_free_usage_limit(500, FREE_LIMIT_BODY));
        // Other 429s remain RateLimited and retryable.
        assert!(ProviderError::RateLimited {
            message: "normal".to_owned(),
            retry_after: Some(Duration::from_secs(1)),
        }
        .is_retryable());
    }
}

#[cfg(test)]
mod refusal_tests {
    use super::*;
    use serde_json::json;

    fn assert_interrupted(mut state: ResponseState, expected: Option<&str>) {
        assert!(state.terminal);
        assert!(
            matches!(state.queue.pop_front(), Some(Ok(StreamChunk::Usage(usage))) if usage.input_tokens==12 && usage.output_tokens==6)
        );
        match expected {
            Some(reason) => assert_eq!(
                state.queue.pop_front(),
                Some(Ok(StreamChunk::Done {
                    stop_reason: reason.into()
                }))
            ),
            None => assert!(
                matches!(state.queue.pop_front(), Some(Err(ProviderError::Stream { message })) if !message.contains("PRIVATE"))
            ),
        }
        assert!(state.queue.is_empty());
    }

    #[test]
    fn google_policy_stops_keep_usage_without_accepting_tools_or_private_finish_messages() {
        for reason in [
            "ESCALATION",
            "PUP_LIMITED_DISABLED",
            " escalation ",
            "CONTENT_BLOCKED",
            "RECITATION",
            "BLOCKLIST",
            "PROHIBITED_CONTENT",
            "SPII",
            "MODEL_ARMOR",
            "IMAGE_SAFETY",
            "IMAGE_RECITATION",
            "IMAGE_PROHIBITED_CONTENT",
            "LANGUAGE",
        ] {
            for finish in [reason, "content_filter", "tool_calls"] {
                let mut state =
                    ResponseState::new(Box::pin(futures::stream::empty()), String::new());
                state.handle_json(&json!({"choices":[{
                    "delta":{"tool_calls":[{"index":0,"function":{"arguments":"PRIVATE"}}]},
                    "finish_reason":finish,"native_finish_reason":reason,
                    "finishMessage":"PRIVATE","finish_message":"PRIVATE"
                }]}));
                state.handle_json(
                    &json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":6}}),
                );
                state.finalize_on_eof();
                let expected = (finish != "tool_calls").then_some("content_filter");
                assert_interrupted(state, expected);
            }
        }
    }

    #[test]
    fn chat_terminal_aliases_keep_late_usage_and_never_rebind_partial_calls() {
        for (reason, expected) in [
            ("model_context_window_exceeded", Some("length")),
            ("model_length", Some("length")),
            ("truncated", Some("length")),
            ("max_tokens", Some("length")),
            ("max_output_tokens", Some("length")),
            ("sensitive", Some("content_filter")),
            ("content-filter", Some("content_filter")),
            ("safety", Some("content_filter")),
            ("error", None),
            (" NETWORK_ERROR ", None),
        ] {
            for args in ["{", "{}"] {
                let mut state =
                    ResponseState::new(Box::pin(futures::stream::empty()), String::new());
                state.handle_json(&json!({"choices":[{"delta":{"tool_calls":[
                    {"index":0,"id":"bound","function":{"name":"edit","arguments":args}},
                    {"index":1,"function":{"arguments":"PRIVATE"}}
                ]},"finish_reason":reason}]}));
                state.handle_json(
                    &json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":6}}),
                );
                state.finalize_on_eof();
                assert!(
                    matches!(state.queue.pop_front(), Some(Ok(StreamChunk::ToolCallStart{call_id,name})) if call_id=="bound" && name=="edit")
                );
                assert!(
                    matches!(state.queue.pop_front(), Some(Ok(StreamChunk::ToolCallArgsDelta{call_id,delta})) if call_id=="bound" && delta==args)
                );
                assert_interrupted(state, expected);
            }
        }
    }

    #[test]
    fn responses_preserve_billing_but_never_release_calls_on_failed_terminal_events() {
        for (reason, expected) in [
            ("pause_turn", None),
            ("model_context_window_exceeded", Some("length")),
            ("truncated", Some("length")),
            ("sensitive", Some("content_filter")),
            ("safety", Some("content_filter")),
            ("error", None),
            ("network_error", None),
            ("cancelled", None),
            ("PRIVATE unknown", None),
        ] {
            for kind in [
                "response.incomplete",
                "response.completed",
                "response.failed",
            ] {
                let mut state =
                    ResponseState::new(Box::pin(futures::stream::empty()), String::new());
                state.responses = Some(responses_stream::Decoder::default());
                state.private_errors = true;
                let mut call = json!({"id":"fc","type":"function_call","name":"edit","call_id":"c","arguments":"{"});
                state.handle_event(
                    "",
                    &json!({"type":"response.output_item.added","output_index":0,"item":call})
                        .to_string(),
                );
                assert!(state.queue.is_empty());
                call["arguments"] = json!("{}");
                let mut response =
                    json!({"usage":{"input_tokens":12,"output_tokens":6},"output":[call]});
                match kind {
                    "response.incomplete" => {
                        response["incomplete_details"] = json!({"reason":reason})
                    }
                    "response.failed" => response["error"] = json!({"message":"PRIVATE"}),
                    _ => response["finish_reason"] = json!(reason),
                }
                state.handle_event("", &json!({"type":kind,"response":response}).to_string());
                assert_interrupted(
                    state,
                    if kind == "response.failed" {
                        None
                    } else {
                        expected
                    },
                );
            }
        }
    }

    #[test]
    fn conflicting_named_response_events_reject_a_complete_standard_function() {
        let completed = json!({
            "type":"response.completed",
            "response":{"status":"completed","usage":{"input_tokens":12,"output_tokens":6},
                "output":[{"type":"function_call","name":"edit","call_id":"c","arguments":"{}"}]}
        });
        for kind in [
            " error ",
            "response.failed",
            "response.cancelled",
            "response.incomplete",
            "response.output_item.done",
        ] {
            let mut state = ResponseState::new(Box::pin(futures::stream::empty()), String::new());
            state.responses = Some(responses_stream::Decoder::default());
            state.private_errors = true;
            state.handle_event(kind, &completed.to_string());
            assert_interrupted(state, None);
        }
    }

    #[test]
    fn outer_stop_marker_cannot_be_shadowed_by_a_completed_response() {
        let mut state = ResponseState::new(Box::pin(futures::stream::empty()), String::new());
        state.responses = Some(responses_stream::Decoder::default());
        state.private_errors = true;
        let event = json!({
            "type":"response.completed", "stop_reason":"network_error",
            "response":{"status":"completed","finish_reason":"stop",
                "usage":{"input_tokens":12,"output_tokens":6},
                "output":[{"type":"function_call","name":"edit","call_id":"c","arguments":"{}"}]}
        });
        state.handle_event("", &event.to_string());
        assert_interrupted(state, None);
    }

    #[test]
    fn conflicting_finish_reasons_keep_usage_and_fail_without_done() {
        for (first, second) in [("content_filter", "stop"), ("length", "tool_calls")] {
            let mut state = ResponseState::new(Box::pin(futures::stream::empty()), String::new());
            for reason in [first, second] {
                state.handle_json(&json!({"choices":[{"index":0,"finish_reason":reason}]}));
            }
            state.handle_json(&json!({"choices":[],"usage":{"completion_tokens":17}}));
            state.finalize_on_eof();
            assert!(
                matches!(state.queue.pop_front(), Some(Ok(StreamChunk::Usage(usage))) if usage.output_tokens == 17)
            );
            assert!(
                matches!(state.queue.pop_front(), Some(Err(ProviderError::Stream { message })) if message.contains("conflicting"))
            );
            assert!(state.queue.is_empty() && state.terminal);
        }
    }

    #[test]
    fn streamed_refusal_remains_terminal_even_if_finish_reason_is_stop() {
        let mut state = ResponseState::new(Box::pin(futures::stream::empty()), String::new());
        state.handle_json(&json!({"choices":[{"index":0,"delta":{"refusal":"Filtered"}}]}));
        state.handle_json(&json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}));
        state.finalize_completion();
        assert!(
            matches!(state.queue.back(),Some(Ok(StreamChunk::Done{stop_reason})) if stop_reason=="refusal")
        );
    }
}

#[cfg(test)]
mod bounded_input_tests {
    use super::*;
    fn state(parts: Vec<Vec<u8>>) -> ResponseState {
        ResponseState::new(
            Box::pin(futures::stream::iter(parts.into_iter().map(Ok))),
            "KEY".into(),
        )
    }

    #[tokio::test]
    async fn non_clone_packets_survive_split_utf8_and_drop_at_cancellation() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        struct Packet(&'static [u8], Arc<AtomicUsize>);
        impl AsRef<[u8]> for Packet {
            fn as_ref(&self) -> &[u8] {
                self.0
            }
        }
        impl Drop for Packet {
            fn drop(&mut self) {
                self.1.fetch_add(1, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicUsize::new(0));
        let packets = [
            Packet(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"\xe7",
                dropped.clone(),
            ),
            Packet(b"\x8c\xab\"}}]}\n\ndata: [DONE]\n\n", dropped.clone()),
        ];
        let body = futures::stream::iter(packets.into_iter().map(Ok)).chain(
            futures::stream::poll_fn(|_| panic!("read past the first event")),
        );
        let mut stream = ResponseState::streamed(Box::pin(body), String::new());
        assert_eq!(
            stream.next_item().await.unwrap().unwrap(),
            StreamChunk::TextDelta("猫".into())
        );
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        drop(stream);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn line_endings_and_packet_boundaries_keep_identical_stream_order() {
        for newline in ["\r\n", "\n", "\r"] {
            let data = [
                "\u{feff}: comment",
                "data: {\"choices\":[{\"delta\":{\"content\":\"👩‍💻\"}}]}",
                "",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}",
                "",
                "data: [DONE]",
                "",
                "",
            ]
            .join(newline);
            for n in [1, 2, 9, data.len()] {
                let mut stream = state(data.as_bytes().chunks(n).map(<[u8]>::to_vec).collect());
                assert_eq!(
                    stream.next_item().await.unwrap().unwrap(),
                    StreamChunk::TextDelta("👩‍💻".into())
                );
                assert!(matches!(
                    stream.next_item().await,
                    Some(Ok(StreamChunk::Done { .. }))
                ));
                assert!(stream.next_item().await.is_none());
            }
        }
    }

    #[tokio::test]
    async fn unfurnished_calls_are_bounded_before_an_id_or_name_is_available() {
        let mut state = state(vec![b"data: [DONE]\n\n".to_vec()]);
        state.argument_bytes = stream_limits::MAX_TOOL_INPUT_BYTES - 3;
        let fragment = serde_json::json!({"index":2,"function":{"arguments":"猫"}});
        state.handle_tool_call_delta(&fragment, 0, 1);
        assert_eq!(state.tools.values().next().unwrap().pending_args, "猫");
        assert!(state.queue.is_empty());
        state.handle_tool_call_delta(&fragment, 0, 1);
        assert!(
            matches!(state.next_item().await,Some(Err(ProviderError::Decode{message})) if message=="Provider tool input exceeded the limit.")
        );
        assert_eq!(state.tools.values().next().unwrap().pending_args, "猫");
        assert!(state.next_item().await.is_none());
    }

    #[tokio::test]
    async fn slot_and_fragmented_identity_limits_are_terminal_and_content_free() {
        let mut slots = state(Vec::new());
        for i in 0..stream_limits::MAX_TOOL_CALLS_PER_STEP {
            slots.handle_tool_call_delta(
                &serde_json::json!({"index":i,"function":{"arguments":"{"}}),
                0,
                1,
            );
        }
        assert!(slots.queue.is_empty());
        slots.handle_tool_call_delta(&serde_json::json!({"index":stream_limits::MAX_TOOL_CALLS_PER_STEP,"function":{"arguments":"}"}}),0,1);
        assert!(matches!(
            slots.next_item().await,
            Some(Err(ProviderError::Decode { .. }))
        ));
        let mut names = state(Vec::new());
        names.handle_tool_call_delta(&serde_json::json!({"index":0,"function":{"name":"n".repeat(stream_limits::MAX_TOOL_IDENTITY_BYTES)}}),0,1);
        assert!(names.queue.is_empty());
        names.handle_tool_call_delta(
            &serde_json::json!({"index":0,"function":{"name":"PRIVATE"}}),
            0,
            1,
        );
        assert!(
            matches!(names.next_item().await,Some(Err(ProviderError::Decode{message})) if !message.contains("PRIVATE"))
        );
        assert!(names.next_item().await.is_none());
    }
}
