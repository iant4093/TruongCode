//! A disconnected SSE reply can be read once, never resubmitted. Keep the
//! cursor on the stack of the original call and inside its deadline.

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_LENGTH, CONTENT_TYPE};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;

use super::{HttpTransport, RpcTransport, MCP_PROTOCOL_VERSION, PROTOCOL_HEADER, SESSION_HEADER};

const CURSOR: &str = "last-event-id";
pub(super) const MAX_PRIMER: usize = 1024;

/// The transport owns the URL and static headers for its entire lifetime.
/// A generation change invalidates a pending read, even for a reused ID.
pub(super) struct Owner {
    session: String,
    version: String,
    generation: u64,
    auth_order: u64,
}

impl Owner {
    pub(super) fn capture(http: &HttpTransport, method: &str, modern: bool) -> Option<Self> {
        if method != "tools/call"
            || modern
            || [
                CURSOR,
                "x-http-method-override",
                "x-method-override",
                "x-http-method",
            ]
            .iter()
            .any(|&name| http.custom_headers.contains_key(name))
        {
            return None;
        }
        let owner = Self {
            generation: http.session_generation(),
            // Each OAuth-bearing POST increments this before going on the wire.
            auth_order: http.auth_order.load(Ordering::SeqCst),
            session: http.session_id()?,
            version: http.protocol_version()?,
        };
        (matches!(owner.version.as_str(), MCP_PROTOCOL_VERSION | "2025-11-25")
            && owner.current(http))
        .then_some(owner)
    }

    fn current(&self, http: &HttpTransport) -> bool {
        !http.closed.load(Ordering::SeqCst)
            && http.session_id().as_ref() == Some(&self.session)
            && http.protocol_version().as_ref() == Some(&self.version)
            && http.session_generation() == self.generation
            && http.auth_order.load(Ordering::SeqCst) == self.auth_order
    }

    pub(super) fn accepts(&self, http: &HttpTransport, response: &reqwest::Response) -> bool {
        let headers = response.headers();
        self.current(http)
            && response.url() == &http.url
            && response.status() == reqwest::StatusCode::OK
            && headers.get_all(CONTENT_TYPE).iter().count() == 1
            && HttpTransport::response_content_type(response)
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim() == "text/event-stream")
            && matches_header(headers, SESSION_HEADER, &self.session)
            && matches_header(headers, PROTOCOL_HEADER, &self.version)
    }

    pub(super) async fn receive(
        self,
        http: &HttpTransport,
        bytes: &[u8],
        id: u64,
        mut remaining: usize,
    ) -> Option<Value> {
        let primer = Frame::parse(bytes)?;
        let first = primer.cursor?;
        if !primer.data.is_empty() || !self.current(http) {
            return None;
        }
        if let Some(delay) = primer.retry {
            tokio::time::sleep(delay).await;
        }
        let mut cursor = HeaderValue::from_str(first).ok()?;
        cursor.set_sensitive(true);
        let mut headers = http.custom_headers.clone();
        headers.remove(reqwest::header::TRANSFER_ENCODING);
        headers.remove(CONTENT_TYPE);
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("0"));
        headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        headers.insert(SESSION_HEADER, HeaderValue::from_str(&self.session).ok()?);
        headers.insert(PROTOCOL_HEADER, HeaderValue::from_str(&self.version).ok()?);
        headers.insert(CURSOR, cursor);

        // The same redirect-free client, no OAuth, no reconnect path and no
        // cloneable body for a transparent retry. No bytes are sent as data.
        if !self.current(http) {
            return None;
        }
        let empty = futures::stream::empty::<Result<Vec<u8>, std::io::Error>>();
        let mut response = http
            .client
            .get(http.url.clone())
            .headers(headers)
            .body(reqwest::Body::wrap_stream(empty))
            .send()
            .await
            .ok()?;
        if !self.accepts(http, &response) {
            return None;
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            remaining = remaining.checked_sub(chunk.len())?;
            body.extend_from_slice(&chunk);
        }
        let reply = Frame::parse(&body)?;
        if reply.cursor == Some(first) || reply.retry.is_some() || !self.current(http) {
            return None;
        }
        let value = correlated_success(reply.data, id)?;
        self.current(http).then_some(value)
    }
}

fn matches_header(headers: &HeaderMap, name: &str, expected: &str) -> bool {
    let mut values = headers.get_all(name).iter();
    values.next().is_none_or(|value| value == expected) && values.next().is_none()
}

/// This narrow continuation accepts exactly one complete, unambiguous SSE
/// message. Neither partial events nor a stream of callbacks may authorize
/// a read or become a tool reply.
struct Frame<'a> {
    cursor: Option<&'a str>,
    data: &'a str,
    retry: Option<Duration>,
}

impl<'a> Frame<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if !bytes.ends_with(b"\n") {
            return None;
        }
        let mut cursor = None;
        let mut retry = None;
        let mut data = None;
        let mut event = false;
        let mut lines = std::str::from_utf8(bytes).ok()?.split_terminator('\n');
        while let Some(line) = lines.next() {
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.contains('\r') {
                return None;
            }
            if line.is_empty() {
                return lines.next().is_none().then_some(Self {
                    cursor,
                    retry,
                    data: data?,
                });
            }
            let (field, raw) = line.split_once(':')?;
            let value = raw.strip_prefix(' ').unwrap_or(raw);
            match field {
                "event" if !event && value == "message" => event = true,
                "id" if cursor.is_none()
                    && (1..=128).contains(&value.len())
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=:".contains(&b)) =>
                {
                    cursor = Some(value)
                }
                "data" if data.is_none() => data = Some(value),
                "retry" if retry.is_none() && value.bytes().all(|b| b.is_ascii_digit()) => {
                    let ms = value.parse::<u64>().ok()?;
                    if ms > 60_000 {
                        return None;
                    }
                    retry = Some(Duration::from_millis(ms));
                }
                _ => return None,
            }
        }
        None
    }
}

fn correlated_success(data: &str, id: u64) -> Option<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reply {
        id: u64,
        jsonrpc: String,
        result: Success,
    }

    #[derive(Deserialize)]
    struct Success {
        #[serde(default, rename = "isError")]
        failed: bool,
        content: Vec<Value>,
        #[serde(flatten)]
        fields: Map<String, Value>,
    }

    // Derived struct deserialization may also accept a positional array.
    // Only JSON objects are response envelopes.
    if !data.trim_ascii_start().starts_with('{') {
        return None;
    }
    let reply: Reply = serde_json::from_str(data).ok()?;
    let Success {
        failed,
        content,
        mut fields,
    } = reply.result;
    if reply.id != id
        || reply.jsonrpc != "2.0"
        || failed
        || fields.contains_key("resultType")
        || !content.iter().all(valid_part)
    {
        return None;
    }
    // Preserve annotations, including audience restrictions. The ordinary
    // tool result path still owns content/media validation and disclosure.
    fields.insert("content".into(), Value::Array(content));
    Some(Value::Object(fields))
}

fn valid_part(item: &Value) -> bool {
    match item["type"].as_str() {
        Some("text") => item["text"].is_string(),
        Some("image" | "audio") => item["mimeType"].is_string() && item["data"].is_string(),
        Some("resource_link") => item["uri"].is_string() && item["name"].is_string(),
        Some("resource") => {
            let resource = &item["resource"];
            resource["uri"].is_string()
                && (resource["text"].is_string() ^ resource["blob"].is_string())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::McpServerConfig;
    use std::sync::Arc;

    #[test]
    fn legacy_resume_requires_an_unambiguous_success_with_a_numeric_id() {
        let sample = r#"{"jsonrpc":"2.0","id":7,"result":{"content":[{"type":"text","text":"answer"}],"annotations":{"audience":["user"]},"isError":false}}"#;
        let result = correlated_success(sample, 7).unwrap();
        assert_eq!(result["annotations"]["audience"][0], "user");
        assert!(correlated_success(sample, 8).is_none());
        for malformed in [
            sample.replace(r#""id":7"#, r#""id":7,"id":7"#),
            sample.replace(r#""id":7"#, r#""id":"7""#),
            sample.replace("false", "true"),
            sample.replace("false", "null"),
            sample.replace("false", r#"true,"isError":false"#),
            sample.replace("false", r#"false,"resultType":"input_required""#),
            sample.replace(r#""answer""#, "null"),
            sample.replace("2.0", "1.0"),
            format!("[{sample}]"),
            format!("{sample}{sample}"),
            r#"[7,"2.0",{"content":[]}]"#.into(),
            r#"{"id":7,"jsonrpc":"2.0","result":[false,[]]}"#.into(),
        ] {
            assert!(correlated_success(&malformed, 7).is_none(), "{malformed}");
        }
    }

    #[test]
    fn legacy_resume_rejects_incomplete_or_ambiguous_event_fields() {
        let limit = "A".repeat(128);
        assert!(Frame::parse(format!("id: {limit}\nretry: 60000\ndata:\n\n").as_bytes()).is_some());
        for malformed in [
            "id: \ndata:\n\n",
            "id: a\0b\ndata:\n\n",
            "id: a\rb\ndata:\n\n",
            "id: a\ndata:\n",
            "id: p\ndata:\ndata:\n\n",
            "id: p\nretry: 1\nretry: 2\ndata:\n\n",
            "id: p\nretry: 60001\ndata:\n\n",
            "id: p\ndata:\n\ntail\n",
            "id: p\nevent: callback\ndata:\n\n",
            &format!("id: {limit}X\ndata:\n\n"),
        ] {
            assert!(Frame::parse(malformed.as_bytes()).is_none());
        }
    }

    #[test]
    fn legacy_resume_owner_rejects_a_reused_session_and_changes_in_authority() {
        let config = McpServerConfig::streamable_http("demo", "http://127.0.0.1:1/mcp");
        let http = HttpTransport::new("demo", &config, Arc::new(|_| {})).unwrap();
        let capture = || Owner::capture(&http, "tools/call", false);
        assert!(capture().is_none());
        let mut headers = HeaderMap::new();
        headers.insert(SESSION_HEADER, HeaderValue::from_static("same"));
        http.remember_session(&headers);
        http.remember_protocol_version(&Value::Null);
        let original = capture().unwrap();
        assert!(Owner::capture(&http, "tools/call", true).is_none());
        assert!(Owner::capture(&http, "resources/read", false).is_none());
        http.clear_session();
        http.remember_session(&headers);
        http.remember_protocol_version(&Value::Null);
        assert!(!original.current(&http));
        let other = capture().unwrap();
        http.auth_order.fetch_add(1, Ordering::SeqCst);
        assert!(!other.current(&http));
        let last = capture().unwrap();
        http.close_sync();
        assert!(!last.current(&http));
    }
}
