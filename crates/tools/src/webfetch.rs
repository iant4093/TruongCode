//! HTML-to-Markdown web fetch tool (owned by T1.B2).

use std::time::Duration;

use async_trait::async_trait;
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::truncate::MAX_TOOL_OUTPUT_BYTES;

/// Default request timeout in milliseconds.
const DEFAULT_TIMEOUT_MS: u64 = 30_000;

/// Hard cap on the response body read from the network (5 MiB).
const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;

/// Marker appended when converted content is cut to [`MAX_TOOL_OUTPUT_BYTES`].
const TRUNCATION_MARKER: &str = "\n\n... [response truncated to 32 KiB]";

/// Fetch an HTTP(S) URL and return compact text/Markdown.
#[derive(Debug, Default, Clone, Copy)]
pub struct WebfetchTool;

impl WebfetchTool {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Debug, Deserialize)]
struct WebfetchArgs {
    url: String,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

#[async_trait]
impl Tool for WebfetchTool {
    fn name(&self) -> &str {
        "webfetch"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Fetch content from an HTTP or HTTPS URL. HTML is converted to compact Markdown with htmd; \
             other text passes through. Responses are capped at 5 MB and returned output at 32 KiB. \
             Redirects are not followed; fetch the final URL directly.",
            json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "The HTTP or HTTPS URL to fetch."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional request timeout in milliseconds (default 30000)."
                    }
                },
                "required": ["url"]
            }),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Webfetch)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: WebfetchArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(error.to_string()))?;
        if args.timeout_ms == Some(0) {
            return Err(ToolError::InvalidInput(
                "timeout_ms must be greater than 0".to_owned(),
            ));
        }

        let parsed = reqwest::Url::parse(&args.url).map_err(|error| {
            ToolError::InvalidInput(format!("invalid URL `{}`: {error}", args.url))
        })?;
        match parsed.scheme() {
            "http" | "https" => {}
            scheme => {
                return Err(ToolError::InvalidInput(format!(
                    "unsupported URL scheme `{scheme}`: only http and https are allowed"
                )));
            }
        }
        if parsed.host_str().is_none() {
            return Err(ToolError::InvalidInput(format!(
                "URL has no host: {}",
                args.url
            )));
        }

        // The permission target is the exact URL string as supplied by the model.
        ctx.check_permission(PermissionAction::Webfetch, args.url.clone())
            .await?;

        let timeout = Duration::from_millis(args.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS));
        // Redirects are never followed automatically: the permission check above
        // covers only `args.url`, and a redirect could point at a different origin
        // (including localhost / link-local metadata) that the user never
        // approved. Callers must fetch the final URL directly so it is checked.
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .user_agent(concat!("opencode-rs/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| ToolError::Other(format!("failed to build HTTP client: {error}")))?;

        let mut response = client
            .get(parsed)
            .send()
            .await
            .map_err(|error| map_request_error(&args.url, timeout, &error))?;

        let status = response.status();
        if status.is_redirection() {
            let reason = status.canonical_reason().unwrap_or("Redirect");
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .unwrap_or("(no Location header)");
            return Err(ToolError::Other(format!(
                "request to {} was redirected (HTTP {} {reason}) to {}; redirects are not followed automatically, fetch the final URL directly so it is permission-checked",
                args.url,
                status.as_u16(),
                location
            )));
        }
        if !status.is_success() {
            let reason = status.canonical_reason().unwrap_or("Unknown Status");
            return Err(ToolError::Other(format!(
                "request to {} failed with HTTP status {} {reason}",
                args.url,
                status.as_u16()
            )));
        }

        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_owned();

        if let Some(length) = response.content_length() {
            if length > MAX_RESPONSE_BYTES as u64 {
                return Err(body_too_large(&args.url, MAX_RESPONSE_BYTES));
            }
        }

        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| map_request_error(&args.url, timeout, &error))?
        {
            if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(body_too_large(&args.url, MAX_RESPONSE_BYTES));
            }
            body.extend_from_slice(&chunk);
        }

        let raw_text = String::from_utf8_lossy(&body).into_owned();
        let is_html = content_type.to_ascii_lowercase().contains("html")
            || (content_type.is_empty() && looks_like_html(&raw_text));
        let converted = if is_html {
            htmd::convert(raw_text.as_str()).map_err(|error| {
                ToolError::Other(format!(
                    "failed to convert HTML from {} to Markdown: {error}",
                    args.url
                ))
            })?
        } else {
            raw_text
        };

        let (content, truncated) = truncate_to_byte_cap(converted, MAX_TOOL_OUTPUT_BYTES);

        Ok(ToolOutput {
            content,
            diff: None,
            metadata: json!({
                "url": args.url,
                "status": status.as_u16(),
                "content_type": content_type,
                "bytes": body.len(),
                "truncated": truncated,
            }),
            truncated,
            images: Vec::new(),
        })
    }
}

/// Convert a response body into a readable typed error.
fn map_request_error(url: &str, timeout: Duration, error: &reqwest::Error) -> ToolError {
    if error.is_timeout() {
        ToolError::Timeout(format!(
            "request to {url} timed out after {} ms",
            timeout.as_millis()
        ))
    } else {
        ToolError::Other(format!("failed to fetch {url}: {error}"))
    }
}

fn body_too_large(url: &str, limit: usize) -> ToolError {
    ToolError::Other(format!(
        "response body for {url} exceeds the 5 MB limit ({limit} bytes)"
    ))
}

/// Sniff an HTML document when the server omitted `Content-Type`.
fn looks_like_html(text: &str) -> bool {
    let prefix: String = text.trim_start().chars().take(64).collect();
    let prefix = prefix.to_ascii_lowercase();
    prefix.starts_with("<!doctype html") || prefix.starts_with("<html")
}

/// Cut `text` to at most `max_bytes` UTF-8 bytes on a char boundary, appending
/// the truncation marker within the same byte budget.
fn truncate_to_byte_cap(text: String, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let budget = max_bytes.saturating_sub(TRUNCATION_MARKER.len());
    let end = floor_char_boundary(&text, budget);
    let mut content = String::with_capacity(end + TRUNCATION_MARKER.len());
    content.push_str(&text[..end]);
    content.push_str(TRUNCATION_MARKER);
    (content, true)
}

/// Largest char boundary of `text` that is `<= index`.
fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}
