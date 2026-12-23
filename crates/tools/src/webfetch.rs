//! Permission-checked HTTP(S) retrieval of bounded textual content.

mod format;

use std::time::Duration;

use async_trait::async_trait;
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use serde::Deserialize;
use serde_json::{json, Value};

use self::format::{Content, Format};
use crate::truncate::MAX_TOOL_OUTPUT_BYTES;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TIMEOUT_SECONDS: u64 = 120;
const MAX_TIMEOUT_MS: u64 = MAX_TIMEOUT_SECONDS * 1_000;

/// Hard cap on the response body read from the network (5 MiB).
const MAX_RESPONSE_BYTES: usize = 5 * 1024 * 1024;

/// Marker appended when converted content is cut to [`MAX_TOOL_OUTPUT_BYTES`].
const TRUNCATION_MARKER: &str = "\n\n... [response truncated to 32 KiB]";

/// Fetch an HTTP(S) URL as Markdown, plain text or HTML source.
#[derive(Debug, Default, Clone, Copy)]
pub struct WebfetchTool;

impl WebfetchTool {
    pub fn new() -> Self {
        Self
    }

    /// For the runtime's redaction and session cache pipeline. Standalone
    /// callers keep the original bounded preview returned by Self::new().
    pub fn for_agent() -> impl Tool {
        SessionFetch
    }
}

struct SessionFetch;

#[async_trait]
impl Tool for SessionFetch {
    fn name(&self) -> &str {
        WebfetchTool.name()
    }
    fn definition(&self) -> ToolDefinition {
        let mut definition = WebfetchTool.definition();
        definition.description = concat!(
            "Fetch an HTTP or HTTPS URL as Markdown (default), plain text or raw HTML. ",
            "Binary files and redirects are rejected. Fetch the final URL directly. ",
            "Responses are capped at 5 MiB. For large results, use read on the returned ",
            "output:// handle with offset, column and limit to continue without another request."
        )
        .into();
        definition
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        WebfetchTool.permission_action()
    }
    fn is_read_only(&self) -> bool {
        WebfetchTool.is_read_only()
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let result = WebfetchTool::fetch(args, ctx).await?;
        // HTML conversion can expand a valid body. Do not split a
        // credential before redaction or offer a partial document as full.
        if result.content.len() > MAX_RESPONSE_BYTES {
            return Err(ToolError::InvalidInput(
                "The converted page exceeds 5 MiB. Try a smaller page or request plain text."
                    .into(),
            ));
        }
        Ok(result)
    }
}

#[derive(Debug, Deserialize)]
struct WebfetchArgs {
    url: String,
    #[serde(default)]
    format: Format,
    timeout: Option<f64>,
    timeout_ms: Option<u64>,
}

impl WebfetchArgs {
    fn deadline(&self) -> Result<Duration, ToolError> {
        match (self.timeout, self.timeout_ms) {
            (None, None) => Ok(DEFAULT_TIMEOUT),
            (Some(_), Some(_)) => Err(ToolError::InvalidInput(
                "Use either timeout in seconds or timeout_ms in milliseconds.".into(),
            )),
            (Some(seconds), None) if seconds > 0.0 && seconds <= MAX_TIMEOUT_SECONDS as f64 => {
                // The network timer has millisecond precision. A small
                // positive duration must never round down to a zero timeout.
                Ok(Duration::from_secs_f64(seconds).max(Duration::from_millis(1)))
            }
            (Some(_), None) => Err(ToolError::InvalidInput(format!(
                "timeout must be positive and at most {MAX_TIMEOUT_SECONDS} seconds."
            ))),
            (None, Some(ms @ 1..=MAX_TIMEOUT_MS)) => Ok(Duration::from_millis(ms)),
            (None, Some(_)) => Err(ToolError::InvalidInput(format!(
                "timeout_ms must be between 1 and {MAX_TIMEOUT_MS} milliseconds."
            ))),
        }
    }
}

#[async_trait]
impl Tool for WebfetchTool {
    fn name(&self) -> &str {
        "webfetch"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Fetch an HTTP or HTTPS URL as Markdown (default), plain text or raw HTML. Binary files are rejected; \
             other text passes through. Responses are capped at 5 MB and returned output at 32 KiB. \
             Redirects are not followed; fetch the final URL directly.",
            json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "The HTTP or HTTPS URL to fetch, without embedded credentials."
                    },
                    "format": {
                        "type": "string",
                        "enum": ["text", "markdown", "html"],
                        "default": "markdown",
                        "description": "For HTML pages return plain text, Markdown with links, or raw HTML source. Other textual responses are returned as received."
                    },
                    "timeout": {
                        "type": "number",
                        "exclusiveMinimum": 0,
                        "maximum": MAX_TIMEOUT_SECONDS,
                        "description": "Optional timeout in seconds (default 30). Fractions are supported. Omit timeout_ms when supplied."
                    },
                    "timeout_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": MAX_TIMEOUT_MS,
                        "description": "Optional timeout in milliseconds (default 30000). Omit timeout when supplied."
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
        let mut result = WebfetchTool::fetch(args, ctx).await?;
        (result.content, result.truncated) =
            truncate_to_byte_cap(result.content, MAX_TOOL_OUTPUT_BYTES);
        result.metadata["truncated"] = json!(result.truncated);
        Ok(result)
    }
}

impl WebfetchTool {
    async fn fetch(args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let args: WebfetchArgs = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        let timeout = args.deadline()?;

        let parsed = reqwest::Url::parse(&args.url)
            .map_err(|error| ToolError::InvalidInput(format!("invalid URL: {error}")))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(ToolError::InvalidInput(
                "Unsupported URL scheme. Only http and https are allowed.".into(),
            ));
        }
        if parsed.host_str().is_none() {
            return Err(ToolError::InvalidInput("URL has no host".into()));
        }
        // Userinfo can disguise the destination in a URL permission rule.
        // Reject even an empty userinfo delimiter stripped by URL parsing.
        let authority = args.url.split_once(':').and_then(|(_, rest)| {
            rest.trim_start_matches(['/', '\\'])
                .split(['/', '\\', '?', '#'])
                .next()
        });
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || authority.is_some_and(|value| value.contains('@'))
        {
            return Err(ToolError::InvalidInput(
                "The URL must not include credentials.".into(),
            ));
        }

        // The permission target is the exact URL string as supplied by the model.
        cancellable(
            ctx,
            ctx.check_permission(PermissionAction::Webfetch, args.url.clone()),
        )
        .await??;

        // HTTP failures must not echo URLs containing credentials, query
        // tokens, private paths or server-supplied redirect destinations.
        let origin = format!("{}/", parsed.origin().ascii_serialization());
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

        let request = client.get(parsed).header(ACCEPT, args.format.accept());
        let mut response = cancellable(ctx, request.send())
            .await?
            .map_err(|error| map_request_error(&origin, timeout, error))?;

        let status = response.status();
        if status.is_redirection() {
            let reason = status.canonical_reason().unwrap_or("Redirect");
            return Err(ToolError::Other(format!(
                "request to {origin} was redirected (HTTP {} {reason}); redirects are not followed automatically, fetch the final URL directly so it is permission-checked",
                status.as_u16()
            )));
        }
        if !status.is_success() {
            let reason = status.canonical_reason().unwrap_or("Unknown Status");
            return Err(ToolError::Other(format!(
                "request to {origin} failed with HTTP status {} {reason}",
                status.as_u16()
            )));
        }

        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| value.to_str().map_err(|_| Content::unsupported()))
            .transpose()?
            .unwrap_or_default()
            .to_owned();
        let kind = Content::parse(&content_type)?;

        if let Some(length) = response.content_length() {
            if length > MAX_RESPONSE_BYTES as u64 {
                return Err(body_too_large(&origin, MAX_RESPONSE_BYTES));
            }
        }

        let mut body: Vec<u8> = Vec::new();
        while let Some(chunk) = cancellable(ctx, response.chunk())
            .await?
            .map_err(|error| map_request_error(&origin, timeout, error))?
        {
            if body.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES {
                return Err(body_too_large(&origin, MAX_RESPONSE_BYTES));
            }
            body.extend_from_slice(&chunk);
        }

        let bytes = body.len();
        let converted = cancellable(ctx, async {
            tokio::task::spawn_blocking(move || args.format.render(body, kind)).await
        })
        .await?
        .map_err(|_| ToolError::Other("Could not process the web response.".into()))??;
        Ok(ToolOutput {
            content: converted,
            diff: None,
            metadata: json!({
                "url": args.url,
                "status": status.as_u16(),
                "content_type": content_type,
                "bytes": bytes,
                "format": args.format,
                "truncated": false,
            }),
            truncated: false,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        })
    }
}

// Direct callers may keep polling after cancelling the turn. Drop an
// outstanding permission or HTTP future promptly, even when nothing arrives.
// A synchronous permission reply can cancel its own turn during this poll.
async fn cancellable<T>(
    ctx: &ToolContext,
    work: impl std::future::Future<Output = T>,
) -> Result<T, ToolError> {
    tokio::select! {
        biased;
        _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
        value = work => if ctx.cancel.is_cancelled() {Err(ToolError::Cancelled)} else {Ok(value)},
    }
}

/// Convert a response body into a readable typed error.
fn map_request_error(url: &str, timeout: Duration, error: reqwest::Error) -> ToolError {
    if error.is_timeout() {
        ToolError::Timeout(format!(
            "request to {url} timed out after {} ms",
            timeout.as_millis()
        ))
    } else {
        ToolError::Other(format!("failed to fetch {url}: {}", error.without_url()))
    }
}

fn body_too_large(url: &str, limit: usize) -> ToolError {
    ToolError::Other(format!(
        "response body for {url} exceeds the 5 MB limit ({limit} bytes)"
    ))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_duration_defaults_to_thirty_seconds_and_supports_fractional_seconds() {
        for (mut value, expected_ms) in [
            (json!({}), 30_000),
            (json!({"timeout":0.0001}), 1),
            (json!({"timeout":1.125}), 1_125),
            (json!({"timeout_ms":1_125}), 1_125),
            (json!({"timeout":120}), 120_000),
        ] {
            value["url"] = json!("https://example.com/");
            let args: WebfetchArgs = serde_json::from_value(value).unwrap();
            assert_eq!(args.deadline().unwrap(), Duration::from_millis(expected_ms));
        }
    }
}
