//! Time limits shared by both HTTP adapters. There is no total generation
//! deadline. A long answer can keep streaming as long as it makes progress.
use std::{
    future::Future,
    time::{Duration, SystemTime},
};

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
    // A zero Tokio timeout can still poll its future once. Do not let a
    // configuration error start a billable request or a socket upgrade.
    pub(crate) fn validate(self) -> Result<(), ProviderError> {
        for (stage, limit) in [
            ("headers", self.headers),
            ("stream_idle", self.stream_idle),
            ("error_body", self.error_body),
        ] {
            if limit.is_zero() {
                return Err(ProviderError::Other(format!(
                    "Provider timeout {stage} must be greater than zero."
                )));
            }
        }
        Ok(())
    }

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

/// Check only HTTP header encoding. Empty keys and local credentials are
/// allowed on the same routes as before. Never include key bytes in errors.
pub(crate) fn api_key_header(key: &str) -> Result<reqwest::header::HeaderValue, ProviderError> {
    let mut value =
        reqwest::header::HeaderValue::from_str(key).map_err(|_| ProviderError::Auth {
            message: "Invalid characters in the provider API key.".into(),
        })?;
    value.set_sensitive(true);
    Ok(value)
}

fn build_error() -> ProviderError {
    ProviderError::Other(
        "Could not build the provider request. Check the API endpoint and configuration.".into(),
    )
}

/// Produce only the next authorized attempt. Buffered JSON requests share
/// immutable body bytes. A failed builder or streaming body must fail closed
/// rather than reconstruct the POST, change authentication or trigger repair.
pub(crate) fn buffered_attempt(
    post: &reqwest::RequestBuilder,
) -> Result<reqwest::RequestBuilder, ProviderError> {
    post.try_clone().ok_or_else(build_error)
}

/// Builder failures precede delivery. They cannot incur charges and
/// retrying the same endpoint and configuration cannot repair them.
pub(crate) fn send_error(
    error: reqwest::Error,
    transport: impl FnOnce(reqwest::Error) -> String,
) -> ProviderError {
    if error.is_builder() {
        return build_error();
    }
    ProviderError::Transport {
        message: transport(error.without_url()),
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

// Long reasoning turns can be quiet. Check only active connections for
// liveness. A transport PING never renews the decoded progress budget.
fn client_builder(upgrade: bool, interval: Duration, grace: Duration) -> reqwest::ClientBuilder {
    // A 307/308 would otherwise forward the serialized conversation and
    // potentially custom auth headers to a server-selected endpoint.
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(8);
    if upgrade {
        return builder.http1_only();
    }
    // Leave ALPN and HTTP/1 fallback to the normal reqwest TLS backend.
    builder
        .http2_keep_alive_interval(interval)
        .http2_keep_alive_timeout(grace)
        .http2_keep_alive_while_idle(false)
}

#[cfg(test)]
mod transport;

fn build_http_client(
    roots: Vec<reqwest::Certificate>,
    upgrade: bool,
) -> Result<reqwest::Client, ProviderError> {
    let client = || client_builder(upgrade, Duration::from_secs(30), Duration::from_secs(10));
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
/// values fall back to Retry-After seconds or an HTTP date (RFC 9110 §10.2.3).
/// Saturation at the shared cap surfaces the response without sleeping.
pub(crate) fn response_retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    response_retry_after_at(headers, SystemTime::now())
}

fn response_retry_after_at(
    headers: &reqwest::header::HeaderMap,
    now: SystemTime,
) -> Option<Duration> {
    // A gateway can add its own field or fold multiple occurrences into
    // a comma-separated list. Do not shorten another hop's wait.
    let millis = headers
        .get_all("retry-after-ms")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|values| values.split(','))
        .filter_map(|raw| raw.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| Duration::from_millis(value.ceil() as u64).min(MAX_RETRY_AFTER))
        .max();
    millis.or_else(|| {
        headers
            .get_all(reqwest::header::RETRY_AFTER)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .filter_map(|raw| {
                let raw = raw.trim();
                seconds_list(raw).or_else(|| {
                    let at = httpdate::parse_http_date(raw).ok()?;
                    Some(
                        at.duration_since(now)
                            .unwrap_or_default()
                            .min(MAX_RETRY_AFTER),
                    )
                })
            })
            .max()
    })
}

// Only interpret a list as numeric if every item is numeric. A single
// HTTP date can itself contain a comma.
fn seconds_list(raw: &str) -> Option<Duration> {
    raw.split(',').try_fold(Duration::ZERO, |longest, value| {
        Some(longest.max(parse_retry_after(value)?))
    })
}

/// Only narrow the local retry policy. A remote true cannot trigger a
/// replay of a request rejected by the authentication or safety checks.
pub(crate) fn retry_veto(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get_all("x-should-retry")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|values| values.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case("false"))
        // A date mixed with other delays cannot safely be split at
        // commas. Surface the rejection instead of guessing a deadline.
        || headers.get_all(reqwest::header::RETRY_AFTER).iter()
            .filter_map(|value| value.to_str().ok())
            .map(str::trim)
            .any(|raw| raw.contains(',') && seconds_list(raw).is_none()
                && httpdate::parse_http_date(raw).is_err())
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
    fn buffered_attempts_share_only_the_immutable_payload_and_preserve_sensitive_headers() {
        let client = http_client(vec![]).unwrap();
        let url = "http://127.0.0.1:1/v1/messages";
        let input = serde_json::json!({"query":"private".repeat(64*1024)});
        let data = serde_json::to_vec(&input).unwrap();
        for post in [
            client.post(url).json(&input),
            client.post(url).body(data.clone()),
        ] {
            let post = post.header("x-test", api_key_header("synthetic").unwrap());
            let mut first = buffered_attempt(&post).unwrap().build().unwrap();
            let second = buffered_attempt(&post).unwrap().build().unwrap();
            let bytes = first.body().unwrap().as_bytes().unwrap();
            assert_eq!(bytes.len(), data.len());
            assert!(bytes == data);
            assert!(std::ptr::eq(
                bytes,
                second.body().unwrap().as_bytes().unwrap()
            ));
            assert!(first.headers()["x-test"].is_sensitive());
            first.headers_mut().clear();
            assert!(second.headers()["x-test"].is_sensitive());
            assert_eq!(second.url().as_str(), url);
            assert_eq!(second.method(), reqwest::Method::POST);
        }
    }

    #[test]
    fn a_broken_request_builder_never_replays_or_prints_the_address() {
        let post = http_client(vec![])
            .unwrap()
            .post("bad address private-sentinel");
        let error = buffered_attempt(&post).unwrap_err();
        assert!(matches!(error, ProviderError::Other(_)));
        assert!(!should_retry(&error));
        assert!(!error.to_string().contains("private-sentinel"));
    }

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
    fn retry_after_dates_accept_all_http_formats_and_use_a_bounded_clock_delta() {
        use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
        let mut headers = HeaderMap::new();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(784111777);
        for date in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
        ] {
            headers.insert(RETRY_AFTER, HeaderValue::from_static(date));
            for (now, expected) in [
                (
                    at - Duration::from_millis(1250),
                    Duration::from_millis(1250),
                ),
                (at - MAX_RETRY_AFTER, MAX_RETRY_AFTER),
                (at - Duration::from_secs(901), MAX_RETRY_AFTER),
                (at, Duration::ZERO),
                (at + Duration::from_secs(1), Duration::ZERO),
            ] {
                assert_eq!(
                    response_retry_after_at(&headers, now),
                    Some(expected),
                    "{date}"
                );
            }
        }
        for invalid in ["2025-12-01", "Sun, 37 Nov 1994 08:49:37 GMT", "NaN", "soon"] {
            headers.insert(RETRY_AFTER, HeaderValue::from_static(invalid));
            assert_eq!(response_retry_after_at(&headers, at), None);
        }
    }

    #[test]
    fn retry_after_milliseconds_still_win_and_invalid_values_fall_back_to_dates() {
        use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
        let mut headers = HeaderMap::new();
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(784111776);
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("  Sun, 06 Nov 1994 08:49:37 GMT "),
        );
        for (hint, expected) in [("0", 0), ("152.2", 153), ("-1", 1000), ("NaN", 1000)] {
            headers.insert("retry-after-ms", HeaderValue::from_static(hint));
            assert_eq!(
                response_retry_after_at(&headers, now),
                Some(Duration::from_millis(expected))
            );
        }
    }

    #[test]
    fn merged_gateway_hints_preserve_dates_priority_and_slowest_valid_delay() {
        use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(784111770);
        let mut headers = HeaderMap::new();
        headers.append(RETRY_AFTER, HeaderValue::from_static("0, 2.5, 1"));
        assert_eq!(
            response_retry_after_at(&headers, now),
            Some(Duration::from_millis(2500))
        );
        headers.append(
            RETRY_AFTER,
            HeaderValue::from_static("Sun, 06 Nov 1994 08:49:37 GMT"),
        );
        headers.append(RETRY_AFTER, HeaderValue::from_static("0"));
        assert_eq!(
            response_retry_after_at(&headers, now),
            Some(Duration::from_secs(7))
        );
        assert!(!retry_veto(&headers));
        headers.append("retry-after-ms", HeaderValue::from_static("0, 9.3, 4"));
        headers.append("retry-after-ms", HeaderValue::from_static("8"));
        assert_eq!(
            response_retry_after_at(&headers, now),
            Some(Duration::from_millis(10))
        );
        headers.append("x-should-retry", HeaderValue::from_static(" true, True "));
        assert!(!retry_veto(&headers));
        headers.append("x-should-retry", HeaderValue::from_static(" TRUE , false "));
        assert!(retry_veto(&headers));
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
