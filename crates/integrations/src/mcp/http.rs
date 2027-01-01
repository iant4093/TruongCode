//! Streamable HTTP transport: POST JSON-RPC and accept JSON or SSE responses.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, WWW_AUTHENTICATE,
};
use reqwest::StatusCode;
use serde_json::Value;
use tokio::task::JoinHandle;

use super::client::{InitializeOutcome, McpClient};
use super::oauth::{HttpOAuth, OAuthError};
use super::protocol::{self, SseDecoder};
use super::transport::{NotificationHandler, RpcTransport, SessionBinding};
use super::{McpError, McpServerConfig, MCP_PROTOCOL_VERSION};

mod resume;
mod startup;

const SESSION_HEADER: &str = "mcp-session-id";
const PROTOCOL_HEADER: &str = "mcp-protocol-version";
const SESSION_DELETE_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_ERROR_BODY_CHARS: usize = 300;

// A GET reconnect or best-effort DELETE belongs to the session which
// accepted this credential. It must not read a different account from the
// current token file or initiate a refresh as the transport shuts down.
struct SessionBearer {
    order: u64,
    session: Option<String>,
    value: HeaderValue,
}

#[derive(Default)]
struct AcceptedBearer(StdMutex<Option<SessionBearer>>);

impl AcceptedBearer {
    fn accept(&self, mut bearer: SessionBearer, response: &HeaderMap) {
        if let Some(value) = session_header(response) {
            bearer.session = Some(value.to_owned());
        }
        let mut previous = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if previous
            .as_ref()
            .is_none_or(|prior| prior.order < bearer.order)
        {
            *previous = Some(bearer);
        }
    }
    fn apply(&self, headers: &mut HeaderMap, session: Option<&str>) {
        let saved = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(bearer) = saved.as_ref().filter(|s| s.session.as_deref() == session) {
            headers.insert(AUTHORIZATION, bearer.value.clone());
        }
    }
}

fn session_header(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

// Only the task refreshing this transport may use the replacement
// session while its catalog is being rebuilt. Keep authorization scoped
// to this operation, never in manager state.
struct Recovery {
    client: Weak<McpClient>,
    authorization: Option<HeaderValue>,
}

tokio::task_local! {
    static RECOVERY: Recovery;
}

struct RecoveryLock<'a>(&'a AtomicU64);

impl Drop for RecoveryLock<'_> {
    fn drop(&mut self) {
        self.0.store(0, Ordering::SeqCst);
    }
}

fn session_changed() -> McpError {
    McpError::Protocol("MCP session changed. Review the server catalog before retrying.".into())
}

/// Streamable HTTP JSON-RPC transport.
pub(crate) struct HttpTransport {
    app_views: bool,
    server: String,
    url: reqwest::Url,
    client: reqwest::Client,
    custom_headers: HeaderMap,
    /// OAuth token provider for an OAuth-enabled server (T67). `None` means the
    /// transport only sends the configured headers (stdio/`oauth = false`/plain
    /// HTTP servers keep the pre-T67 behaviour).
    oauth: Option<Arc<HttpOAuth>>,
    accepted: Arc<AcceptedBearer>,
    auth_order: AtomicU64,
    session_id: StdMutex<Option<String>>,
    generation: AtomicU64,
    owner: std::sync::OnceLock<(Weak<McpClient>, StdMutex<InitializeOutcome>)>,
    renewing: AtomicU64,
    skills: bool,
    skill_generation: std::sync::OnceLock<u64>,
    renewed_app_resources: AtomicU64,
    protocol_version: StdMutex<Option<String>>,
    /// T87: handler for server notifications received on SSE/JSON payloads.
    notification_handler: NotificationHandler,
    /// T87: background standalone `GET` SSE stream task (opened when the server advertises
    /// `listChanged`/`subscribe` capabilities; aborted on close/shutdown).
    event_stream: StdMutex<Option<JoinHandle<()>>>,
    next_id: AtomicU64,
    handshake_fallback: AtomicBool,
    closed: Arc<AtomicBool>,
}

impl HttpTransport {
    /// Validate `config.url`/`config.headers` and build the HTTP client.
    pub(crate) fn new(
        server: &str,
        config: &McpServerConfig,
        notification_handler: NotificationHandler,
    ) -> Result<Self, McpError> {
        let raw_url = config
            .url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| McpError::InvalidConfig {
                server: server.to_owned(),
                message: "streamable HTTP transport requires a non-empty `url`".to_owned(),
            })?;
        let url = reqwest::Url::parse(raw_url).map_err(|error| McpError::InvalidConfig {
            server: server.to_owned(),
            message: format!("invalid `url` `[redacted]`: {error}"),
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(McpError::InvalidConfig {
                server: server.to_owned(),
                message: format!(
                    "unsupported URL scheme `{}`; expected http or https",
                    url.scheme()
                ),
            });
        }

        let mut custom_headers = HeaderMap::new();
        for (name, value) in &config.headers {
            let header_name = HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                McpError::InvalidConfig {
                    server: server.to_owned(),
                    message: format!("invalid header name `{name}`: {error}"),
                }
            })?;
            // Never echo the header value: it may carry credentials.
            let header_value =
                HeaderValue::from_str(value).map_err(|error| McpError::InvalidConfig {
                    server: server.to_owned(),
                    message: format!("invalid value for header `{name}`: {error}"),
                })?;
            custom_headers.insert(header_name, header_value);
        }

        // Session headers, tool arguments and arbitrary configured credentials
        // belong only to the configured endpoint. Local servers never need a
        // system proxy, including during a concurrent cold start.
        let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
        if url.host_str().is_some_and(super::oauth::is_loopback_host) {
            builder = builder.no_proxy();
        }
        let client = builder
            .user_agent(concat!("opencode-rs/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| {
                McpError::Http(format!(
                    "failed to build HTTP client for `{server}`: {error}"
                ))
            })?;

        Ok(Self {
            server: server.to_owned(),
            url,
            client,
            custom_headers,
            oauth: None,
            app_views: false,
            accepted: Arc::default(),
            auth_order: AtomicU64::new(0),
            session_id: StdMutex::new(None),
            generation: AtomicU64::new(0),
            owner: std::sync::OnceLock::new(),
            renewing: AtomicU64::new(0),
            skills: config.skills,
            skill_generation: std::sync::OnceLock::new(),
            renewed_app_resources: AtomicU64::new(0),
            protocol_version: StdMutex::new(None),
            notification_handler,
            event_stream: StdMutex::new(None),
            next_id: AtomicU64::new(1),
            handshake_fallback: AtomicBool::new(true),
            closed: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Attach the OAuth token provider after URL validation (T67).
    pub(crate) fn with_oauth(mut self, oauth: Arc<HttpOAuth>) -> Self {
        self.oauth = Some(oauth);
        self
    }

    pub(super) fn with_app_views(mut self, enabled: bool) -> Self {
        self.app_views = enabled;
        self
    }

    fn session_id(&self) -> Option<String> {
        self.session_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn skill_bound(&self, method: &str) -> bool {
        // Skill files and ordinary resources use the same wire method.
        self.skills && matches!(method, "skills/list" | "skills/get" | "resources/read")
    }

    fn check_skill_session(&self, method: &str, modern: bool) -> Result<(), McpError> {
        if !modern
            && self.skill_bound(method)
            && self.skill_generation.get() != Some(&self.session_generation())
        {
            return Err(McpError::Protocol(
                "MCP Skills session expired. Reconnect the server.".into(),
            ));
        }
        Ok(())
    }

    fn in_recovery(&self) -> bool {
        self.owner.get().is_some_and(|(client, _)| {
            RECOVERY
                .try_with(|scope| scope.client.ptr_eq(client))
                .unwrap_or(false)
        })
    }

    fn check_session(
        &self,
        method: &str,
        modern: bool,
        reviewed: Option<u64>,
    ) -> Result<(), McpError> {
        if self.closed.load(Ordering::SeqCst)
            || (self.renewing.load(Ordering::SeqCst) != 0 && !self.in_recovery())
        {
            return Err(session_changed());
        }
        if reviewed.is_some_and(|generation| self.session_generation() != generation) {
            return Err(McpError::Protocol(
                "MCP resource session changed. Review the destination again.".into(),
            ));
        }
        self.check_skill_session(method, modern)
    }

    fn protocol_version(&self) -> Option<String> {
        self.protocol_version
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    fn remember_session(&self, headers: &HeaderMap) {
        self.accept_session(headers, self.session_generation())
            .unwrap();
    }

    fn accept_session(&self, headers: &HeaderMap, expected: u64) -> Result<u64, McpError> {
        let mut current = self
            .session_id
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if expected != self.generation.load(Ordering::SeqCst) {
            return Err(session_changed());
        }
        if let Some(value) = session_header(headers) {
            if current.as_deref() != Some(value) {
                self.generation.fetch_add(1, Ordering::SeqCst);
                *current = Some(value.to_owned());
            }
        }
        Ok(self.session_generation())
    }

    fn remember_protocol_version(&self, result: &Value) {
        let negotiated = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(MCP_PROTOCOL_VERSION)
            .to_owned();
        *self
            .protocol_version
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(negotiated);
    }

    /// Forget the current session so the next request is sent without `Mcp-Session-Id` and
    /// `MCP-Protocol-Version` headers (the 2025-06-18 re-initialization rule).
    fn clear_session(&self) {
        if let Some(stream) = self
            .event_stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            stream.abort();
        }
        {
            let mut current = self
                .session_id
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            self.generation.fetch_add(1, Ordering::SeqCst);
            *current = None;
        }
        *self
            .protocol_version
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Start a fresh session after the server answered HTTP 404 for an expired one: send
    /// `initialize` without the stale session id, remember the new `Mcp-Session-Id` and
    /// negotiated protocol version, then send `notifications/initialized`.
    ///
    /// Only replayable requests retry on a replacement session. Skills require
    /// a fresh connection, even if the server reuses its previous session ID.
    async fn reinitialize(&self) -> Result<Value, McpError> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let mut params = protocol::initialize_params();
        if self.app_views {
            super::app_views::advertise(&mut params["capabilities"]);
        }
        let message = protocol::request_message(id, "initialize", Some(params));
        let before = self.session_generation();
        let (response, _) = self
            .send_post(&message, "initialize", None, None, before)
            .await?;
        let status = response.status();
        if !status.is_success() {
            return Err(self.status_error("initialize", status, ""));
        }
        let generation = self.accept_session(response.headers(), before)?;
        let result = self
            .read_response(response, id, "initialize", None)
            .await
            .map_err(|e| self.recovery_error(e))?;
        self.remember_protocol_version(&result);
        if advertised_notification_stream(&result) {
            self.start_event_stream();
        }
        // The initialized notification must carry the new session id, so `notify` runs after the
        // session/protocol headers have been recorded above.
        self.notify("notifications/initialized", None).await?;
        // clear_session already advanced the generation, even if the
        // server reused its previous ID. A failed handshake grants nothing.
        if result["capabilities"]["resources"].is_object()
            && self.session_generation() == generation
        {
            self.renewed_app_resources
                .store(generation, Ordering::SeqCst);
        }
        if generation != self.session_generation() || self.session_id().is_none() {
            return Err(session_changed());
        }
        Ok(result)
    }

    // A transport failure after posting a call says nothing about whether
    // the tool changed anything. Never expose partial data or the endpoint.
    fn lost_tool_reply() -> McpError {
        McpError::Http(
            "The tool reply was lost. The tool may already have run. Check its effects before retrying."
                .into(),
        )
    }

    fn recovery_error(&self, error: McpError) -> McpError {
        match error {
            McpError::Rpc { code, .. } if self.in_recovery() => McpError::Rpc {
                code,
                message: "MCP request rejected during session recovery.".into(),
            },
            error => error,
        }
    }

    /// Read a successful response (JSON, JSON batch, SSE, or JSON body containing SSE events) into
    /// the JSON-RPC result for `expected_id`.
    async fn read_response(
        &self,
        response: reqwest::Response,
        expected_id: u64,
        method: &str,
        owner: Option<resume::Owner>,
    ) -> Result<Value, McpError> {
        let content_type = Self::response_content_type(&response);
        if content_type.contains("text/event-stream") {
            return self
                .read_sse_response(response, expected_id, method, owner)
                .await;
        }
        let limit = super::limits::response_limit(method);
        let too_large =
            || McpError::Protocol(format!("MCP {method} response exceeded {limit} bytes"));
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(too_large());
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|error| {
                if method == "tools/call" {
                    return Self::lost_tool_reply();
                }
                McpError::Http(format!(
                    "failed to read `{method}` response body: {}",
                    error.without_url()
                ))
            })?;
            if chunk.len() > limit.saturating_sub(body.len()) {
                return Err(too_large());
            }
            body.extend_from_slice(&chunk);
        }
        match serde_json::from_slice::<Value>(&body) {
            Ok(payload) => {
                self.dispatch_notifications(&payload);
                protocol::take_response_from_payload(&payload, expected_id)
            }
            Err(error) => match self.take_sse_payloads(&body, expected_id)? {
                Some(value) => Ok(value),
                None => Err(McpError::Protocol(format!(
                    "invalid JSON in `{method}` response: {error}"
                ))),
            },
        }
    }

    fn base_headers(&self) -> HeaderMap {
        let mut headers = self.custom_headers.clone();
        // Protocol headers are inserted after custom headers so config cannot break the wire format.
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        if let Some(session) = self.session_id() {
            if let Ok(value) = HeaderValue::from_str(&session) {
                headers.insert(HeaderName::from_static(SESSION_HEADER), value);
            }
        }
        if let Some(version) = self.protocol_version() {
            if let Ok(value) = HeaderValue::from_str(&version) {
                headers.insert(HeaderName::from_static(PROTOCOL_HEADER), value);
            }
        }
        headers
    }

    fn auth_required(&self, error: OAuthError) -> McpError {
        McpError::AuthRequired {
            server: self.server.clone(),
            message: error.message().to_owned(),
        }
    }

    /// POST one JSON-RPC message. For OAuth-enabled servers the bearer token is
    /// attached; a `401` can trigger one refresh + retry of a replayable
    /// request. A second `401` (or a failed refresh) becomes
    /// [`McpError::AuthRequired`] and marks the server `needs_auth`.
    async fn send_post(
        &self,
        message: &Value,
        method: &str,
        schema: Option<&Value>,
        reviewed: Option<u64>,
        generation: u64,
    ) -> Result<(reqwest::Response, Option<HeaderValue>), McpError> {
        let body = serde_json::to_vec(message).map_err(|error| {
            McpError::Protocol(format!("failed to encode `{method}` request: {error}"))
        })?;
        let mut probe = startup::Probe::new(message, method);
        let modern = super::modern::is_modern(message);
        let single_attempt = reviewed.is_some()
            || method == "events/poll"
            || self.skill_bound(method)
            || self.in_recovery();
        let mut forced_token: Option<String> = None;
        let mut refreshed_once = false;
        loop {
            let token = match forced_token.take() {
                Some(token) => Some(token),
                None => match &self.oauth {
                    Some(oauth) => oauth
                        .access_token()
                        .await
                        .map_err(|error| self.auth_required(error))?,
                    None => None,
                },
            };
            let mut headers = self.base_headers();
            // OAuth may have yielded while another request renewed this
            // session. Check again after capturing the actual session header.
            self.check_session(method, modern, reviewed)?;
            if generation != self.session_generation() {
                return Err(session_changed());
            }
            if modern {
                super::modern::route(&mut headers, message, method, schema)?;
            }
            let sent = if let Some(token) = token.as_deref() {
                let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                    McpError::AuthRequired {
                        server: self.server.clone(),
                        message: format!(
                            "MCP server `{}` has an unusable OAuth access token. Sign in again from Settings → MCP servers.",
                            self.server
                        ),
                    }
                })?;
                value.set_sensitive(true);
                headers.insert(AUTHORIZATION, value.clone());
                Some(SessionBearer {
                    order: self.auth_order.fetch_add(1, Ordering::Relaxed),
                    session: session_header(&headers).map(str::to_owned),
                    value,
                })
            } else {
                None
            };
            let authorization = headers.get(AUTHORIZATION).cloned();
            if self.in_recovery() && RECOVERY.with(|scope| scope.authorization != authorization) {
                return Err(session_changed());
            }
            // Retry at the transport boundary while connection causes and
            // response headers are still available. This never retries
            // an established session or a refreshed credential.
            let first = !refreshed_once && !headers.contains_key(SESSION_HEADER);
            let payload = if single_attempt {
                // A stream body is not cloneable, disabling transparent HTTP
                // retries for a manually approved, single-page request.
                headers.remove(reqwest::header::TRANSFER_ENCODING);
                headers.insert(
                    reqwest::header::CONTENT_LENGTH,
                    HeaderValue::from(body.len()),
                );
                let frame = Ok::<_, std::io::Error>(body.clone());
                reqwest::Body::wrap_stream(futures::stream::once(std::future::ready(frame)))
            } else {
                reqwest::Body::from(body.clone())
            };
            let response = self
                .client
                .post(self.url.clone())
                .headers(headers)
                .body(payload)
                .send()
                .await;
            if let Some(probe) = &mut probe {
                let delay = if first && !self.in_recovery() {
                    probe.retry(&response)
                } else {
                    None
                };
                // A fresh transport would discard backoff and response headers.
                // Keep the veto through the wait *and* the next in-flight request.
                let allowed =
                    delay.is_none() && response.as_ref().is_ok_and(startup::permits_fallback);
                self.handshake_fallback.store(allowed, Ordering::Release);
                if let Some(delay) = delay {
                    drop(response);
                    tokio::time::sleep(delay).await;
                    if self.closed.load(Ordering::SeqCst) {
                        return Err(McpError::TransportClosed {
                            server: self.server.clone(),
                            message: "transport is closed".into(),
                        });
                    }
                    continue;
                }
            }
            let response = response.map_err(|error| {
                if method == "tools/call" && !error.is_connect() && !error.is_builder() {
                    Self::lost_tool_reply()
                } else {
                    startup::failure(method, error)
                }
            })?;
            if response.status().is_redirection() {
                return Err(McpError::Http(format!(
                    "MCP redirect refused (HTTP {}). Configure the final server URL.",
                    response.status().as_u16()
                )));
            }
            if response.status().is_success() {
                if let Some(bearer) = sent {
                    self.accepted.accept(bearer, response.headers());
                }
            }
            if response.status() != StatusCode::UNAUTHORIZED {
                return Ok((response, authorization));
            }
            let Some(oauth) = &self.oauth else {
                // OAuth disabled: keep the pre-T67 plain HTTP error path.
                return Ok((response, authorization));
            };
            if single_attempt {
                // Expiry requires another user-initiated attempt. Never resend
                // a private cursor or resource URI after authentication.
                let message = if method == "events/poll" {
                    "MCP event polling requires authentication. Sign in again from Settings."
                } else if self.in_recovery() {
                    "MCP session recovery requires authentication. Sign in again from Settings."
                } else if reviewed.is_some() {
                    "MCP resource access requires authentication. Sign in again from Settings."
                } else {
                    "MCP Skills requires authentication. Sign in again from Settings."
                }
                .to_owned();
                oauth.mark_needs_auth(&message);
                return Err(McpError::AuthRequired {
                    server: self.server.clone(),
                    message,
                });
            }
            if refreshed_once {
                let message = format!(
                    "MCP server `{}` rejected the refreshed OAuth token. Sign in again from Settings → MCP servers.",
                    self.server
                );
                oauth.mark_needs_auth(&message);
                return Err(McpError::AuthRequired {
                    server: self.server.clone(),
                    message,
                });
            }
            let hint = response
                .headers()
                .get(WWW_AUTHENTICATE)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            drop(response);
            refreshed_once = true;
            let refreshed = oauth
                .refresh_after_unauthorized(token.as_deref(), hint.as_deref())
                .await
                .map_err(|error| self.auth_required(error))?;
            forced_token = Some(refreshed);
        }
    }

    fn status_error(&self, method: &str, status: StatusCode, body: &str) -> McpError {
        let snippet: String = body.trim().chars().take(MAX_ERROR_BODY_CHARS).collect();
        let mut message = format!("`{method}` returned HTTP {}", status.as_u16());
        if !snippet.is_empty() {
            message.push_str(": ");
            message.push_str(&snippet);
        }
        if matches!(status.as_u16(), 401 | 403) {
            if self.oauth.is_some() {
                message.push_str(
                    " (OAuth authorization was rejected; sign in again from Settings → MCP servers)",
                );
            } else {
                message.push_str(" (check the server's configured `headers`)");
            }
        }
        McpError::Http(message)
    }

    /// Do not use a diagnostic excerpt as evidence that a side effect
    /// never ran. Require a complete, bounded JSON response from the same
    /// POST. An explicit retry veto takes precedence over the body.
    async fn header_mismatch(response: reqwest::Response, id: u64) -> bool {
        let headers = response.headers();
        if headers.get_all(CONTENT_TYPE).iter().count() != 1
            || Self::response_content_type(&response)
                .split(';')
                .next()
                .is_none_or(|mime| mime.trim() != "application/json")
            || Self::retry_veto(headers)
        {
            return false;
        }
        Self::bounded_rejection(response)
            .await
            .is_some_and(|body| protocol::header_mismatch(&body, id))
    }

    fn retry_veto(headers: &HeaderMap) -> bool {
        headers.contains_key(reqwest::header::RETRY_AFTER) || Self::server_veto(headers)
    }

    fn server_veto(headers: &HeaderMap) -> bool {
        headers.get_all("x-should-retry").iter().any(|v| {
            !v.to_str()
                .is_ok_and(|s| s.trim().eq_ignore_ascii_case("true"))
        })
    }

    async fn bounded_rejection(mut response: reqwest::Response) -> Option<Vec<u8>> {
        const MAX: usize = 16 * 1024;
        let read = async {
            let mut bytes = Vec::new();
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) if chunk.len() <= MAX - bytes.len() => {
                        bytes.extend_from_slice(&chunk)
                    }
                    Ok(None) => return Some(bytes),
                    _ => return None,
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(1), read)
            .await
            .ok()
            .flatten()
    }

    fn explicit_expiry(content_type: &str, body: &[u8]) -> bool {
        match content_type.split(';').next().map(str::trim) {
            Some("application/json") => protocol::expired_session(body),
            Some("" | "text/plain") => {
                body.is_empty() || body.trim_ascii().eq_ignore_ascii_case(b"session expired")
            }
            _ => false,
        }
    }

    async fn read_error_body(mut response: reqwest::Response) -> String {
        // A failed endpoint can stream forever or omit Content-Length. Keep
        // only enough bytes for a diagnostic, even when a chunk is huge.
        const LIMIT: usize = MAX_ERROR_BODY_CHARS * 4;
        let mut body = Vec::with_capacity(LIMIT);
        let read = async {
            while body.len() < LIMIT {
                let Ok(Some(chunk)) = response.chunk().await else {
                    break;
                };
                body.extend_from_slice(&chunk[..chunk.len().min(LIMIT - body.len())]);
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(1), read).await;
        String::from_utf8_lossy(&body).into_owned()
    }

    fn response_content_type(response: &reqwest::Response) -> String {
        response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase()
    }

    /// T87: hand every server notification in a JSON-RPC payload (single message or batch) to
    /// the installed handler. Malformed notifications are ignored by the parser.
    fn dispatch_notifications(&self, payload: &Value) {
        for notification in protocol::notifications_in_payload(payload) {
            (self.notification_handler)(notification);
        }
    }

    /// T87: open the optional standalone `GET` SSE stream after `initialize` when the server
    /// advertises `listChanged` on tools/prompts/resources or `resources.subscribe`.
    ///
    /// The stream is best-effort: a `405`/non-SSE answer, or a stream that keeps closing right
    /// away, ends the task silently (the server may only send notifications on POST response
    /// streams). The task is aborted on `close`/`close_sync`/drop and restarted after a session
    /// re-initialization. It never blocks requests.
    fn start_event_stream(&self) {
        if self.closed.load(Ordering::SeqCst) {
            return;
        }
        if let Some(previous) = self
            .event_stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            previous.abort();
        }
        let handler = Arc::clone(&self.notification_handler);
        let client = self.client.clone();
        let url = self.url.clone();
        let accepted = Arc::clone(&self.accepted);
        let closed = Arc::clone(&self.closed);
        let custom_headers = self.custom_headers.clone();
        let session = self.session_id();
        let protocol_version = self.protocol_version();
        let handle = tokio::spawn(async move {
            let mut quick_closes = 0u32;
            loop {
                if closed.load(Ordering::SeqCst) {
                    break;
                }
                let mut headers = custom_headers.clone();
                headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
                if let Some(session) = session.as_deref() {
                    if let Ok(value) = HeaderValue::from_str(session) {
                        headers.insert(HeaderName::from_static(SESSION_HEADER), value);
                    }
                }
                if let Some(version) = protocol_version.as_deref() {
                    if let Ok(value) = HeaderValue::from_str(version) {
                        headers.insert(HeaderName::from_static(PROTOCOL_HEADER), value);
                    }
                }
                accepted.apply(&mut headers, session.as_deref());
                let started = tokio::time::Instant::now();
                let response = match client.get(url.clone()).headers(headers).send().await {
                    Ok(response) => response,
                    Err(error) => {
                        tracing::debug!(
                            target: "opencode_integrations::mcp",
                            "MCP notification stream connection failed: {}",
                            error.without_url()
                        );
                        break;
                    }
                };
                let status = response.status();
                let content_type = response
                    .headers()
                    .get(CONTENT_TYPE)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !status.is_success() || !content_type.contains("text/event-stream") {
                    tracing::debug!(
                        target: "opencode_integrations::mcp",
                        status = status.as_u16(),
                        "MCP server did not open a standalone notification stream; notifications rely on POST response streams"
                    );
                    break;
                }
                let mut decoder = SseDecoder::new();
                let mut stream = response.bytes_stream();
                while let Some(chunk) = stream.next().await {
                    match chunk {
                        Ok(chunk) => {
                            if !decoder.can_buffer(chunk.len(), super::limits::MAX_WIRE_BYTES) {
                                tracing::warn!("MCP notification exceeded message limit");
                                return;
                            }
                            decoder.push(&chunk);
                            while let Some(payload) = decoder.next_event() {
                                let Ok(value) = serde_json::from_str::<Value>(&payload) else {
                                    continue;
                                };
                                for notification in protocol::notifications_in_payload(&value) {
                                    handler(notification);
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                if closed.load(Ordering::SeqCst) {
                    break;
                }
                // The server ended the stream. Reconnect after a short pause unless it keeps
                // closing immediately (then stop rather than spin).
                if started.elapsed() < Duration::from_secs(2) {
                    quick_closes += 1;
                    if quick_closes >= 3 {
                        break;
                    }
                } else {
                    quick_closes = 0;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
        *self
            .event_stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(handle);
    }

    /// Deliver all complete events already received, including notifications
    /// after the matching reply. Never wait for another chunk or let a second
    /// reply override the first result (including an RPC error).
    fn drain_sse_events(
        &self,
        decoder: &mut SseDecoder,
        expected_id: u64,
    ) -> Result<Option<Value>, McpError> {
        let mut outcome = None;
        while let Some(payload) = decoder.next_event() {
            if payload.is_empty() {
                // An empty data event can prime a resumable stream.
                continue;
            }
            let value: Value = match serde_json::from_str(&payload) {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(
                        target: "opencode_integrations::mcp",
                        server = %self.server,
                        "ignoring invalid JSON in MCP SSE event: {error}"
                    );
                    continue;
                }
            };
            self.dispatch_notifications(&value);
            if outcome.is_some() {
                continue;
            }
            let candidates = match &value {
                Value::Array(items) => items.as_slice(),
                other => std::slice::from_ref(other),
            };
            for candidate in candidates {
                if let Some(reply) = protocol::take_response(candidate, expected_id) {
                    outcome = Some(reply);
                    break;
                }
                if protocol::server_request_reply(candidate).is_some() {
                    tracing::debug!(
                        target: "opencode_integrations::mcp",
                        server = %self.server,
                        "ignoring a server-initiated request received on an MCP SSE response stream"
                    );
                }
            }
        }
        outcome.transpose()
    }

    /// Read a `text/event-stream` response until the matching JSON-RPC response arrives.
    async fn read_sse_response(
        &self,
        response: reqwest::Response,
        expected_id: u64,
        method: &str,
        owner: Option<resume::Owner>,
    ) -> Result<Value, McpError> {
        let mut owner = owner.filter(|o| o.accepts(self, &response));
        let mut primer = Vec::new();
        let mut decoder = SseDecoder::new();
        let mut stream = response.bytes_stream();
        let mut remaining = super::limits::response_limit(method);
        loop {
            match stream.next().await {
                Some(Ok(chunk)) => {
                    remaining = remaining.checked_sub(chunk.len()).ok_or_else(|| {
                        McpError::Protocol(format!(
                            "MCP {method} event stream exceeded response limit"
                        ))
                    })?;
                    if owner.is_some() {
                        if chunk.len() <= resume::MAX_PRIMER - primer.len() {
                            primer.extend_from_slice(&chunk);
                        } else {
                            owner = None;
                        }
                    }
                    decoder.push(&chunk);
                    if let Some(result) = self.drain_sse_events(&mut decoder, expected_id)? {
                        return Ok(result);
                    }
                }
                Some(Err(_)) if method == "tools/call" => return Err(Self::lost_tool_reply()),
                Some(Err(error)) => {
                    return Err(McpError::Http(format!(
                        "failed to read SSE response for `{method}`: {}",
                        error.without_url()
                    )));
                }
                None => {
                    // Tolerate a final event without the trailing blank line.
                    decoder.push(b"\n\n");
                    if let Some(result) = self.drain_sse_events(&mut decoder, expected_id)? {
                        return Ok(result);
                    }
                    if let Some(owner) = owner {
                        if let Some(result) =
                            owner.receive(self, &primer, expected_id, remaining).await
                        {
                            return Ok(result);
                        }
                    }
                    if method == "tools/call" {
                        return Err(Self::lost_tool_reply());
                    }
                    return Err(McpError::Protocol(format!(
                        "SSE stream for `{method}` ended before a JSON-RPC response arrived"
                    )));
                }
            }
        }
    }

    fn take_sse_payloads(&self, bytes: &[u8], expected_id: u64) -> Result<Option<Value>, McpError> {
        let mut decoder = SseDecoder::new();
        decoder.push(bytes);
        decoder.push(b"\n\n");
        self.drain_sse_events(&mut decoder, expected_id)
    }
}

impl HttpTransport {
    async fn confirm_expiry(
        &self,
        response: reqwest::Response,
        id: u64,
        method: &str,
        generation: u64,
        discovery: bool,
    ) -> Result<(), McpError> {
        let status = response.status();
        // Legacy servers may map an unknown RPC method to HTTP 404.
        // Keep the current session and never resend a rejected call,
        // including after an earlier, genuine expiry.
        let content_type = Self::response_content_type(&response);
        let headers = response.headers();
        let retry_allowed = !Self::retry_veto(headers)
            && (!headers.contains_key(CONTENT_TYPE)
                || (!content_type.trim().is_empty()
                    && headers.get_all(CONTENT_TYPE).iter().count() == 1))
            && (!headers.contains_key(SESSION_HEADER)
                || (headers.get_all(SESSION_HEADER).iter().count() == 1
                    && session_header(headers) == self.session_id().as_deref()));
        let rejection = Self::bounded_rejection(response).await;
        if rejection
            .as_ref()
            .is_some_and(|body| protocol::method_not_found(body, id))
        {
            return Err(McpError::Rpc {
                code: -32601,
                message: "Method not found.".into(),
            });
        }
        // A malformed or unrelated JSON-RPC reply never justifies
        // resending tool arguments to a new session.

        if generation != self.session_generation()
            || (!discovery
                && (!retry_allowed
                    || rejection
                        .as_ref()
                        .is_none_or(|body| !Self::explicit_expiry(&content_type, body))))
        {
            return Err(if method == "tools/call" {
                Self::lost_tool_reply()
            } else {
                self.status_error(method, status, "")
            });
        }
        if self.in_recovery() {
            // A second expiry ends this owner. Never publish its
            // catalog or trigger another attempt.
            if let Some(client) = self.owner.get().and_then(|(client, _)| client.upgrade()) {
                drop(client.catalog.begin_renewal(&client));
            }
            return Err(self.status_error(method, status, ""));
        }
        Ok(())
    }

    async fn recover(
        &self,
        method: &str,
        message: &Value,
        schema: Option<&Value>,
        binding: Option<SessionBinding>,
        generation: u64,
        authorization: Option<HeaderValue>,
    ) -> Result<Value, McpError> {
        let (owner, previous) = self.owner.get().ok_or_else(session_changed)?;
        let client = owner.upgrade().ok_or_else(session_changed)?;
        // Session ids are only available after a nonzero generation.
        // Publish that generation until the replacement is installed.
        if generation == 0
            || self
                .renewing
                .compare_exchange(0, generation, Ordering::SeqCst, Ordering::SeqCst)
                .is_err()
        {
            return Err(session_changed());
        }
        let _lock = RecoveryLock(&self.renewing);
        if generation != self.generation.load(Ordering::SeqCst)
            || self.closed.load(Ordering::SeqCst)
        {
            return Err(session_changed());
        }
        let recovery = Recovery {
            client: owner.clone(),
            authorization,
        };
        RECOVERY
            .scope(recovery, async {
                let pending = client.catalog.begin_renewal(&client);
                self.clear_session();
                let discovery = matches!(binding, Some(SessionBinding::Discovery(_)));
                if pending.is_none() && !discovery {
                    // An unregistered or disconnected client cannot
                    // be promoted to startup discovery by a 404.
                    return Err(session_changed());
                }
                let mut handshake = client.parse_initialization(&self.reinitialize().await?)?;
                let unchanged = {
                    let mut previous = previous.lock().unwrap_or_else(PoisonError::into_inner);
                    // Legacy servers can omit capabilities entirely.
                    // An explicit withdrawal after advertising tools
                    // must not keep the previous tool list alive.
                    if !handshake.advertised_tools
                        && (previous.advertised_tools || !previous.capabilities.tools)
                    {
                        handshake.capabilities.tools = false;
                    }
                    let same = *previous == handshake;
                    *previous = handshake.clone();
                    same
                };
                let params = message.get("params");
                let eligible = if let Some(pending) = pending {
                    pending
                        .refresh(&self.server, handshake, method, &message["params"])
                        .await?
                } else {
                    // The first discovery page can expire before this
                    // client has a public catalog. Never transfer a cursor.
                    discovery
                };
                if matches!(binding, Some(SessionBinding::Reviewed(_))) {
                    return Err(session_changed());
                }
                self.check_session(method, false, None)?;
                if !eligible || !unchanged {
                    return Err(session_changed());
                }
                Box::pin(self.request_in_session(method, params.cloned(), schema, None)).await
            })
            .await
    }

    async fn request_in_session(
        &self,
        method: &str,
        params: Option<Value>,
        schema: Option<&Value>,
        binding: Option<SessionBinding>,
    ) -> Result<Value, McpError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(McpError::TransportClosed {
                server: self.server.clone(),
                message: "transport is closed".to_owned(),
            });
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let message = protocol::request_message(id, method, params);
        let modern = super::modern::is_modern(&message);
        let owner = resume::Owner::capture(self, method, modern);
        let generation = self.session_generation();
        if let Some(binding) = binding {
            binding.check(generation)?;
        }
        let reviewed = match binding {
            Some(SessionBinding::Reviewed(generation)) => Some(generation),
            _ => None,
        };
        self.check_session(method, modern, reviewed)?;
        let (response, authorization) = self
            .send_post(&message, method, schema, reviewed, generation)
            .await?;
        self.check_session(method, modern, reviewed)?;
        if generation != self.session_generation() {
            return Err(session_changed());
        }
        let status = response.status();
        if status == StatusCode::NOT_FOUND
            && !modern
            && method != "initialize"
            && self.session_id().is_some()
        {
            self.confirm_expiry(
                response,
                id,
                method,
                generation,
                matches!(binding, Some(SessionBinding::Discovery(_))),
            )
            .await?;
            return self
                .recover(method, &message, schema, binding, generation, authorization)
                .await;
        }
        let accepted = if modern {
            generation
        } else {
            self.accept_session(response.headers(), generation)?
        };
        self.check_session(method, modern, reviewed)?;
        if !status.is_success() {
            if self.in_recovery()
                || reviewed.is_some()
                || method == "events/poll"
                || self.skill_bound(method)
            {
                // A rejection can echo arguments, header values or a
                // cursor. Do not read or return the error body.
                return Err(self.status_error(method, status, ""));
            }
            if modern && method == "tools/call" && status == StatusCode::BAD_REQUEST {
                let params = &message["params"];
                if schema.is_some()
                    && params.get("inputResponses").is_none()
                    && params.get("requestState").is_none()
                    && Self::header_mismatch(response, id).await
                {
                    return Err(McpError::HeaderMismatch);
                }
                // A malformed error may echo private arguments, form
                // answers or header values. Do not quote that body.
                return Err(self.status_error(method, status, ""));
            }
            let body = Self::read_error_body(response).await;
            if matches!(method, "server/discover" | "initialize")
                && (matches!(status.as_u16(), 400 | 404 | 405 | 406 | 415 | 500)
                    || (method == "server/discover" && status == StatusCode::NOT_IMPLEMENTED))
            {
                if let Ok(payload) = serde_json::from_str::<Value>(&body) {
                    if let Some(Err(error)) = protocol::take_response(&payload, id) {
                        return Err(error);
                    }
                    if payload["error"]["code"]
                        .as_i64()
                        .is_some_and(|code| (-32022..=-32020).contains(&code))
                    {
                        return Err(McpError::Protocol(
                            "MCP negotiation error with a mismatched request id".into(),
                        ));
                    }
                }
                if method == "server/discover" {
                    return Err(McpError::HandshakeRejected {
                        method: "server/discover",
                        status: status.as_u16(),
                    });
                }
            }
            return Err(self.status_error(method, status, &body));
        }
        let result = self
            .read_response(response, id, method, owner)
            .await
            .map_err(|e| self.recovery_error(e))?;
        self.check_session(method, modern, reviewed)?;
        if accepted != self.session_generation() {
            return Err(session_changed());
        }
        if method == "initialize" {
            if self.skills {
                let _ = self.skill_generation.set(self.session_generation());
            }
            self.remember_protocol_version(&result);
            if advertised_notification_stream(&result) {
                self.start_event_stream();
            }
        }
        Ok(result)
    }
}

#[async_trait]
impl RpcTransport for HttpTransport {
    fn permits_handshake_fallback(&self) -> bool {
        self.handshake_fallback.load(Ordering::Acquire)
    }

    fn register(&self, client: Weak<McpClient>, initialized: InitializeOutcome) {
        let _ = self.owner.set((client, StdMutex::new(initialized)));
    }

    fn session_generation(&self) -> u64 {
        let generation = self.generation.load(Ordering::SeqCst);
        let pending = self.renewing.load(Ordering::SeqCst);
        if pending != 0 && !self.in_recovery() {
            pending
        } else {
            generation
        }
    }

    fn renewed_app_resources(&self) -> Option<u64> {
        let generation = self.renewed_app_resources.load(Ordering::SeqCst);
        (generation != 0).then_some(generation)
    }

    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        schema: Option<&Value>,
    ) -> Result<Value, McpError> {
        self.request_in_session(method, params, schema, None).await
    }

    async fn request_bound(
        &self,
        method: &str,
        params: Value,
        schema: Option<&Value>,
        binding: SessionBinding,
    ) -> Result<Value, McpError> {
        self.request_in_session(method, Some(params), schema, Some(binding))
            .await
    }

    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(McpError::TransportClosed {
                server: self.server.clone(),
                message: "transport is closed".to_owned(),
            });
        }
        let message = protocol::notification_message(method, params);
        let generation = self.session_generation();
        let (response, _) = self
            .send_post(&message, method, None, None, generation)
            .await?;
        self.accept_session(response.headers(), generation)?;
        let status = response.status();
        if !status.is_success() {
            if self.in_recovery() {
                return Err(self.status_error(method, status, ""));
            }
            let body = Self::read_error_body(response).await;
            return Err(self.status_error(method, status, &body));
        }
        // One-way notifications have no result to consume. Never wait for
        // the server to close an optional response stream.
        Ok(())
    }

    async fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(handle) = self
            .event_stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
        let Some(session) = self.session_id() else {
            return;
        };
        let mut headers = self.custom_headers.clone();
        self.accepted.apply(&mut headers, Some(&session));
        if let Ok(value) = HeaderValue::from_str(&session) {
            headers.insert(HeaderName::from_static(SESSION_HEADER), value);
        }
        if let Some(version) = self.protocol_version() {
            if let Ok(value) = HeaderValue::from_str(&version) {
                headers.insert(HeaderName::from_static(PROTOCOL_HEADER), value);
            }
        }
        let request = self.client.delete(self.url.clone()).headers(headers);
        match tokio::time::timeout(SESSION_DELETE_TIMEOUT, request.send()).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => tracing::debug!(
                target: "opencode_integrations::mcp",
                server = %self.server,
                "MCP session DELETE failed: {}", error.without_url()
            ),
            Err(_) => tracing::debug!(
                target: "opencode_integrations::mcp",
                server = %self.server,
                "MCP session DELETE timed out"
            ),
        }
    }

    fn close_sync(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(handle) = self
            .event_stream
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            handle.abort();
        }
    }
}

impl Drop for HttpTransport {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.event_stream.try_lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }
}

/// T87: true when an `initialize` result advertises that the server may push catalog/resource
/// notifications (tools/prompts/resources `listChanged`, or resource `subscribe`). Only then is
/// the optional standalone `GET` SSE stream opened.
fn advertised_notification_stream(result: &Value) -> bool {
    let Some(capabilities) = result.get("capabilities").and_then(Value::as_object) else {
        return false;
    };
    let list_changed = |kind: &str| {
        capabilities
            .get(kind)
            .and_then(|value| value.get("listChanged"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    let subscribe = capabilities
        .get("resources")
        .and_then(|value| value.get("subscribe"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    list_changed("tools") || list_changed("prompts") || list_changed("resources") || subscribe
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_operations_cannot_cross_legacy_renewal_even_with_a_reused_id() {
        let mut config = McpServerConfig::streamable_http("remote", "http://127.0.0.1:1/mcp");
        config.skills = true;
        let client = HttpTransport::new("remote", &config, Arc::new(|_| {})).unwrap();
        let methods = ["skills/list", "skills/get", "resources/read"];
        for method in methods {
            assert!(client.check_skill_session(method, false).is_err());
        }
        let mut headers = HeaderMap::new();
        headers.insert(SESSION_HEADER, HeaderValue::from_static("reused"));
        client.remember_session(&headers);
        client
            .skill_generation
            .set(client.session_generation())
            .unwrap();
        for method in methods {
            client.check_skill_session(method, false).unwrap();
        }
        client.clear_session();
        client.remember_session(&headers);
        for method in methods {
            assert!(client.check_skill_session(method, false).is_err());
        }
        client.check_skill_session("resources/list", false).unwrap();
    }
}
