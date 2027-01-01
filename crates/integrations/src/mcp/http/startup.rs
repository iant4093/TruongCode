//! Bounded recovery of the initial MCP HTTP exchange. No detached jobs:
//! backoff is inside the manager's shared startup deadline.
use super::{McpError, SESSION_HEADER};
use reqwest::{
    header::{CONTENT_TYPE, RETRY_AFTER, WWW_AUTHENTICATE},
    Response,
};
use std::{error::Error, io::ErrorKind, time::Duration};
use tokio::time::Instant;

pub(super) struct Probe {
    attempts: usize,
    started: Instant,
}

impl Probe {
    pub(super) fn new(message: &serde_json::Value, method: &str) -> Option<Self> {
        // Re-initialization after a session 404 gets a later wire ID.
        // A tool or a notification cannot opt into this path.
        (message["id"].as_u64() == Some(1) && matches!(method, "initialize" | "server/discover"))
            .then(|| Self {
                attempts: 0,
                started: Instant::now(),
            })
    }

    pub(super) fn retry(&mut self, result: &Result<Response, reqwest::Error>) -> Option<Duration> {
        let delay = [100, 250]
            .get(self.attempts)
            .copied()
            .map(Duration::from_millis)?;
        let after = match result {
            Ok(response) => wait(response)?,
            // An OS connect attempt can itself take multiple seconds,
            // especially for a refused loopback connection on Windows.
            Err(error)
                if self.started.elapsed() < Duration::from_secs(1)
                    && network_cause(error).is_some() =>
            {
                Duration::ZERO
            }
            Err(_) => return None,
        };
        self.attempts += 1;
        Some(delay.max(after))
    }
}

pub(super) fn permits_fallback(response: &Response) -> bool {
    let headers = response.headers();
    !matches!(response.status().as_u16(), 401 | 403 | 408 | 429)
        && !headers.contains_key(SESSION_HEADER)
        && !headers.contains_key(WWW_AUTHENTICATE)
        && !super::HttpTransport::retry_veto(headers)
}

fn wait(response: &Response) -> Option<Duration> {
    let headers = response.headers();
    if headers.contains_key(SESSION_HEADER)
        || headers.contains_key(WWW_AUTHENTICATE)
        || super::HttpTransport::server_veto(headers)
    {
        return None;
    }
    match response.status().as_u16() {
        408 | 429 | 502..=599 => {}
        // HTTP 500 is also used for MCP JSON-RPC negotiation failures.
        // Keep those and oversized/streaming diagnostics on the parser path.
        500 if response
            .content_length()
            .is_some_and(|n| n <= (super::MAX_ERROR_BODY_CHARS * 4) as u64)
            && headers
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| {
                    s.split(';')
                        .next()
                        .is_some_and(|ty| ty.trim().eq_ignore_ascii_case("text/plain"))
                }) => {}
        _ => return None,
    }
    // Do not retry sooner than the server requested. Return long or
    // ambiguous hints to the caller instead of stalling chat startup.
    let mut hints = headers.get_all(RETRY_AFTER).iter();
    let Some(first) = hints.next() else {
        return Some(Duration::ZERO);
    };
    let hint = first.to_str().ok()?.trim();
    if hints.next().is_some() || !hint.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = hint.parse::<u64>().ok()?;
    (seconds <= 1).then(|| Duration::from_secs(seconds))
}

fn network_cause(error: &reqwest::Error) -> Option<&'static str> {
    if !error.is_connect() {
        return None;
    }
    if error.is_timeout() {
        return Some("connection timed out");
    }
    let mut source = error.source();
    while let Some(cause) = source {
        // Hyper's resolver exposes the phase but its inner OS lookup
        // error often has no portable ErrorKind. Never print its text.
        if cause.to_string() == "dns error" {
            return Some("DNS lookup failed");
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            return match io.kind() {
                ErrorKind::ConnectionRefused => Some("connection refused"),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted => {
                    Some("connection reset")
                }
                ErrorKind::NotConnected
                | ErrorKind::NetworkUnreachable
                | ErrorKind::HostUnreachable
                | ErrorKind::NetworkDown => Some("network unreachable"),
                ErrorKind::TimedOut => Some("connection timed out"),
                _ => None,
            };
        }
        source = cause.source();
    }
    None
}

pub(super) fn failure(method: &str, error: reqwest::Error) -> McpError {
    let detail =
        network_cause(&error).map_or_else(|| error.without_url().to_string(), str::to_owned);
    McpError::Http(format!("`{method}` request failed: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn retry_is_limited_to_the_first_handshake_not_reinitialization_or_calls() {
        assert!(Probe::new(&json!({"id":1}), "initialize").is_some());
        assert!(Probe::new(&json!({"id":1}), "server/discover").is_some());
        assert!(Probe::new(&json!({"id":3}), "initialize").is_none());
        assert!(Probe::new(&json!({}), "notifications/initialized").is_none());
        for method in [
            "tools/list",
            "tools/call",
            "resources/read",
            "prompts/get",
            "events/stream",
        ] {
            assert!(Probe::new(&json!({"id":1}), method).is_none());
        }
    }

    #[tokio::test]
    async fn refused_transport_retains_only_the_network_cause_and_never_the_endpoint() {
        // A bound but non-listening socket can silently drop SYNs on
        // macOS. Close the listener to exercise a real refusal.
        let socket = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let url = format!(
            "http://{}/secret-path?key=hidden",
            socket.local_addr().unwrap()
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap();
        drop(socket);
        let response = client.post(url).send().await;
        assert!(
            response.as_ref().is_err_and(|e| e.is_connect()),
            "{response:?}"
        );
        let mut probe = Probe::new(&json!({"id":1}), "initialize").unwrap();
        assert_eq!(
            probe.retry(&response),
            Some(Duration::from_millis(100)),
            "{response:?}"
        );
        assert_eq!(probe.retry(&response), Some(Duration::from_millis(250)));
        assert_eq!(probe.retry(&response), None);
        let error = failure("initialize", response.unwrap_err()).to_string();
        assert!(error.contains("connection refused"), "{error}");
        for private in ["secret-path", "hidden", "127.0.0.1"] {
            assert!(!error.contains(private));
        }
    }
}
