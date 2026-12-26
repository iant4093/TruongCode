//! Time limits shared by both HTTP adapters. There is no total generation
//! deadline. A long answer can keep streaming as long as it makes progress.
use std::{future::Future, time::Duration};

use futures::StreamExt;
use opencode_core::{ProviderError, ProviderStream};

pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_secs(15 * 60);

/// Limits apply independently to each stage, so time spent waiting for
/// headers does not eat into the first chunk's reasoning budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderTimeouts {
    /// Maximum time from sending a request to receiving response headers.
    pub headers: Duration,
    /// Maximum gap between decoded provider chunks, including the first.
    pub stream_idle: Duration,
    /// Maximum time to read the diagnostic body of an HTTP error.
    pub error_body: Duration,
}

impl Default for ProviderTimeouts {
    fn default() -> Self {
        Self {
            // Queueing and reasoning can both precede the first header.
            headers: Duration::from_secs(10 * 60),
            stream_idle: Duration::from_secs(15 * 60),
            error_body: Duration::from_secs(10),
        }
    }
}

impl ProviderTimeouts {
    /// A slow response may already have been billed. Return the timeout
    /// outside the normal transient transport retry path.
    pub(crate) async fn wait_for_headers<F: Future>(
        self,
        send: F,
    ) -> Result<F::Output, ProviderError> {
        tokio::time::timeout(self.headers, send)
            .await
            .map_err(|_| ProviderError::Transport {
                message: "Timed out waiting for provider response headers.".into(),
            })
    }

    pub(crate) async fn read_error(self, read: impl Future<Output = String>) -> String {
        tokio::time::timeout(self.error_body, read)
            .await
            .unwrap_or_else(|_| "Timed out reading the provider error response.".into())
    }

    /// Poll on demand. Dropping the stream cancels the request, and a timeout
    /// drops the body before reporting a single terminal stream error.
    pub(crate) fn guard_stream(self, stream: ProviderStream) -> ProviderStream {
        Box::pin(futures::stream::unfold(
            Some(stream),
            move |state| async move {
                let mut stream = state?;
                match tokio::time::timeout(self.stream_idle, stream.next()).await {
                    Ok(Some(item)) => Some((item, Some(stream))),
                    Ok(None) => None,
                    Err(_) => Some((
                        Err(ProviderError::Stream {
                            message: "Timed out waiting for the next provider stream chunk.".into(),
                        }),
                        None,
                    )),
                }
            },
        ))
    }
}

pub(crate) fn http_client(
    roots: Vec<reqwest::Certificate>,
) -> Result<reqwest::Client, ProviderError> {
    build_http_client(roots, false)
}

/// WebSocket upgrade uses the same platform and custom roots and proxy
/// settings. ALPN must not select HTTP/2 for an HTTP/1 upgrade request.
pub(crate) fn upgrade_client(
    roots: Vec<reqwest::Certificate>,
) -> Result<reqwest::Client, ProviderError> {
    build_http_client(roots, true)
}

fn build_http_client(
    roots: Vec<reqwest::Certificate>,
    upgrade: bool,
) -> Result<reqwest::Client, ProviderError> {
    // A 307/308 would otherwise forward the serialized conversation and
    // potentially custom auth headers to a server-selected endpoint.
    let client = || {
        let builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30));
        if upgrade {
            builder.http1_only()
        } else {
            builder
        }
    };
    // A bad launch-time certificate can only fall back to normal
    // platform validation. No request has been sent at this point.
    if roots.is_empty() {
        client().build()
    } else {
        client()
            .tls_certs_merge(roots)
            .build()
            .or_else(|_| client().build())
    }
    .map_err(|_| ProviderError::Transport {
        message: "Could not initialize the provider HTTP client.".into(),
    })
}

/// Numeric seconds only. Invalid hints fall back to local backoff. Saturate
/// before conversion to avoid panics even on out-of-range finite decimals.
pub(crate) fn parse_retry_after(raw: &str) -> Option<Duration> {
    let seconds = raw.trim().parse::<f64>().ok()?;
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(seconds.min(MAX_RETRY_AFTER.as_secs_f64())).ok()
}

/// Milliseconds are the more specific gateway hint. Honor zero. Invalid
/// values fall back to numeric Retry-After seconds. Saturation at the shared
/// cap causes the caller to surface the response without sleeping.
pub(crate) fn response_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    if let Some(millis) = headers
        .get("retry-after-ms")
        .and_then(|header| header.to_str().ok())
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
    {
        return Some(Duration::from_millis(millis.ceil() as u64).min(MAX_RETRY_AFTER));
    }
    headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()
        .and_then(parse_retry_after)
}

/// Only narrow the local retry policy. A remote true cannot trigger a
/// replay of a request rejected by the authentication or safety checks.
pub(crate) fn retry_veto(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get_all("x-should-retry")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.trim().eq_ignore_ascii_case("false"))
}

/// A veto must also prevent the runner from immediately resubmitting a
/// modified request. Even a 413 without a body can trigger a media retry.
/// Keep unrelated HTTP, quota and authentication errors intact.
pub(crate) fn veto_repair(error: ProviderError) -> ProviderError {
    if let ProviderError::Http {
        status, message, ..
    } = &error
    {
        if let Some(limit) = opencode_core::agent::InputLimit::classify(*status, message) {
            return ProviderError::Other(format!(
                "HTTP {status}: {}. The provider disabled retries.",
                limit.diagnostic()
            ));
        }
    }
    error
}

/// A very long server delay is a reason to surface the original status,
/// not to silently block a turn or retry earlier than requested.
pub(crate) fn should_retry(error: &ProviderError) -> bool {
    error.is_retryable()
        && error
            .retry_after()
            .is_none_or(|delay| delay < MAX_RETRY_AFTER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::StreamChunk;

    #[test]
    fn retry_veto_also_prevents_pre_stream_context_and_media_repairs() {
        for (status, message) in [
            (400, "prompt too long: private echo"),
            (422, "too many documents"),
            (413, ""),
        ] {
            let error = veto_repair(ProviderError::Http {
                status,
                message: message.into(),
                retry_after: None,
            });
            assert!(matches!(&error, ProviderError::Other(text)
                if text.contains("disabled retries") && !text.contains("private echo")));
            assert!(!should_retry(&error));
        }
        let unrelated = ProviderError::Http {
            status: 400,
            message: "invalid field".into(),
            retry_after: None,
        };
        assert!(matches!(
            veto_repair(unrelated),
            ProviderError::Http { status: 400, .. }
        ));
    }

    #[tokio::test]
    async fn progress_restarts_the_inactivity_budget() {
        let limits = ProviderTimeouts {
            stream_idle: Duration::from_millis(120),
            ..ProviderTimeouts::default()
        };
        // The whole answer outlives one inactivity interval.
        let input = futures::stream::iter(0..8).then(|i| async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(StreamChunk::TextDelta(i.to_string()))
        });
        let mut stream = limits.guard_stream(Box::pin(input));
        for i in 0..8 {
            assert_eq!(
                stream.next().await,
                Some(Ok(StreamChunk::TextDelta(i.to_string())))
            );
        }
        assert!(stream.next().await.is_none());
    }

    #[test]
    fn retry_after_nonfinite_values_cannot_enter_the_timer() {
        for raw in ["NaN", "inf", "-inf", "1e999", "-0.25"] {
            assert_eq!(parse_retry_after(raw), None);
        }
        assert_eq!(
            parse_retry_after("899.5"),
            Some(Duration::from_millis(899500))
        );
    }
}
