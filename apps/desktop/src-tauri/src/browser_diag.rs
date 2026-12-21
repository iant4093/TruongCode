//! T76 — browser console and network diagnostics: bounded, redacted,
//! per-document capture plus the pure parser that the host trusts.
//!
//! The capture script ([`DIAGNOSTICS_INIT_SCRIPT`]) is installed as a child
//! webview initialization script (document start, before any page script) and
//! re-evaluated after load as a fallback. It keeps per-document ring buffers
//! behind a frozen `window.__tcDiag.read(options)` / `.clear(kind)` API. The
//! host reads it with an `eval` and then **re-validates, re-redacts and
//! bounds every field** in this module: page data is untrusted, so a page
//! that tampers with the global or returns malformed JSON can never make the
//! tools or the Browser dock emit unbounded, unsanitized content.
//!
//! Safe defaults for privacy: no request headers, cookies, auth tokens or
//! request bodies are ever stored. A network entry keeps only method,
//! sanitized URL, status, timing, byte size (`Content-Length` or a capped read
//! of a cloned text/JSON response body) and a failure reason. T88 adds an
//! **opt-in, bounded response-body snippet** for text-like fetch/XHR
//! responses: at most 2,000 characters and 2 KiB of raw body, best-effort
//! redacted in the page and **re-redacted, re-bounded and re-validated here**
//! (the host never trusts a snippet, a content type or a truncation flag).
//! T94 adds **WebSocket connection diagnostics** on the same 250-entry network
//! ring (one entry per connection, updated in place): `kind: "websocket"` with
//! a bounded `ws` sub-object (`state` connecting/open/closing/closed/error/
//! failed, negotiated `protocol`, sent/received message counts and payload
//! byte sizes, close code/reason and a generic error label). Message payloads
//! are never stored or read — only their byte length is measured in the page;
//! the host re-validates every state/count/byte/code/reason and ignores any
//! body fields a tampered page tries to attach to a WebSocket entry.
//! Snippets exist on the wire only when the caller passes `include_bodies`
//! (agent tool / Tauri command) and are omitted entirely by default. Binary,
//! media, event-stream and >512 KiB bodies are never read; a body is read from
//! a fetch `response.clone()` stream or after XHR `loadend`, never by
//! consuming the page's original response. URL userinfo is stripped,
//! sensitive query values are replaced with `REDACTED`, the fragment is
//! dropped and `data:` URLs are omitted. Console/exception text has control
//! characters escaped and is capped (2,000 chars; stack 1,500 chars).
//!
//! Bounds: [`MAX_CONSOLE_ENTRIES`] (400) console entries and
//! [`MAX_NETWORK_ENTRIES`] (250) network entries per document. Full document
//! navigations and tab close reset the buffer (a fresh document starts with a
//! fresh buffer); same-document navigations (SPA/hash changes) keep it, like
//! a browser console. Both agent tools re-check limits and filters here.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::Url;

/// Self-contained JS installed into every child browser webview. See
/// `browser_diag_script.js` for the full contract (capture rules, redaction,
/// ring bounds and the `window.__tcDiag` read/clear API).
pub const DIAGNOSTICS_INIT_SCRIPT: &str = include_str!("browser_diag_script.js");

/// Maximum console/exception entries retained per document (JS ring buffer).
pub const MAX_CONSOLE_ENTRIES: usize = 400;
/// Maximum network entries retained per document (JS ring buffer).
pub const MAX_NETWORK_ENTRIES: usize = 250;
/// Default tool `limit` for `browser_console` (most recent entries).
pub const DEFAULT_CONSOLE_LIMIT: usize = 100;
/// Default tool `limit` for `browser_network` (most recent entries).
pub const DEFAULT_NETWORK_LIMIT: usize = 100;
/// Maximum characters retained for one console message or exception text.
pub const MAX_CONSOLE_TEXT_CHARS: usize = 2000;
/// Maximum characters retained for one stack trace.
pub const MAX_STACK_CHARS: usize = 1500;
/// Maximum characters retained for a URL (after redaction).
pub const MAX_URL_CHARS: usize = 2048;
/// Maximum characters retained for a network failure reason.
pub const MAX_ERROR_CHARS: usize = 300;
/// Maximum characters retained for an uncaught-error source URL.
pub const MAX_SOURCE_CHARS: usize = 512;
/// Maximum characters retained for the captured page title.
pub const MAX_TITLE_CHARS: usize = 300;
/// T88: maximum characters retained in one response-body snippet.
pub const MAX_BODY_CHARS: usize = 2000;
/// T88: maximum raw/UTF-8 bytes retained in one response-body snippet.
pub const MAX_BODY_BYTES: usize = 2048;
/// T88: skip reasons accepted from the page / exposed to callers.
pub const BODY_SKIP_REASONS: [&str; 7] = [
    "not-text",
    "too-large",
    "streaming",
    "empty",
    "timeout",
    "unreadable",
    "error",
];
/// Largest timestamp accepted from the page (2100-01-01T00:00:00Z, epoch ms).
pub const MAX_TIMESTAMP_MS: u64 = 4_102_444_800_000;
/// Largest duration accepted from the page (24 hours, ms).
pub const MAX_DURATION_MS: u64 = 86_400_000;
/// Largest network size accepted from the page (1 GB).
pub const MAX_SIZE_BYTES: u64 = 1_000_000_000;
/// Largest `dropped` counter accepted from the page.
pub const MAX_DROPPED_REPORTED: usize = 1_000_000;

/// Console levels accepted from the page and by the `level` filter.
pub const CONSOLE_LEVELS: [&str; 6] = ["log", "info", "warn", "error", "debug", "exception"];
/// Network entry kinds accepted from the page.
pub const NETWORK_KINDS: [&str; 4] = ["fetch", "xhr", "resource", "websocket"];
/// T94: WebSocket connection states accepted from the page (and emitted).
pub const WS_STATES: [&str; 6] = ["connecting", "open", "closing", "closed", "error", "failed"];
/// T94: maximum characters kept for a WebSocket close reason.
pub const MAX_WS_REASON_CHARS: usize = 200;
/// T94: maximum characters kept for a negotiated WebSocket subprotocol label.
pub const MAX_WS_PROTOCOL_CHARS: usize = 64;
/// T94: maximum message count accepted per direction (sent / received).
pub const MAX_WS_MESSAGES: u64 = 1_000_000;
/// T94: largest WebSocket close code accepted (application range end).
pub const MAX_WS_CLOSE_CODE: u16 = 4999;
/// T94: the only generic WebSocket error labels accepted from the page. Raw
/// error text is never stored for a WebSocket (the browser's error event has
/// no detail, and a tampered page must not smuggle secrets through it).
pub const WS_ERROR_LABELS: [&str; 3] = [
    "WebSocket error",
    "WebSocket closed abnormally",
    "WebSocket construction failed",
];

/// T94: WebSocket connection metadata stored on one network entry. No message
/// payloads, frames, headers or protocol extension data exist here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebSocketInfo {
    /// `connecting` | `open` | `closing` | `closed` | `error` | `failed`.
    pub state: String,
    /// Negotiated subprotocol (`Sec-WebSocket-Protocol`), label-filtered/capped.
    pub protocol: String,
    /// Successfully sent messages (a `send()` that threw is not counted).
    pub sent_messages: u64,
    /// Received `message` events observed on the socket.
    pub received_messages: u64,
    /// UTF-8 / binary payload bytes sent, clamped to [`MAX_SIZE_BYTES`].
    pub sent_bytes: u64,
    /// UTF-8 / binary payload bytes received, clamped to [`MAX_SIZE_BYTES`].
    pub received_bytes: u64,
    /// Close code (0 = not closed; 1005/1006 are browser pseudo-codes).
    pub close_code: u16,
    /// Close reason: untrusted text, control-escaped, single-line, ≤200 chars.
    pub close_reason: String,
    /// Generic error label (one of [`WS_ERROR_LABELS`]); never raw error text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One console/exception entry as exposed to tools and the Browser dock.
/// Field names are camelCase on the wire (matching the in-page payload).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleEntry {
    pub id: String,
    pub seq: u64,
    /// `log` | `info` | `warn` | `error` | `debug` | `exception`.
    pub level: String,
    pub text: String,
    /// Unix epoch milliseconds.
    pub timestamp: u64,
    /// Uncaught-error source URL (sanitized); console calls have no source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// Capped stack trace (console.error(Error), uncaught errors, rejections).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
}

/// One fetch/XHR/resource-failure entry. No headers, cookies or request bodies
/// are stored. T88 response-body snippet fields are present only when the
/// caller opted in with `include_bodies`; the snippet is text-like only,
/// redacted best-effort, control-escaped and capped (2,000 chars / 2 KiB).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkEntry {
    pub id: String,
    pub seq: u64,
    /// `fetch` | `xhr` | `resource` (failed subresource).
    pub kind: String,
    pub method: String,
    /// Sanitized URL: no userinfo, fragment, or token-like query values.
    pub url: String,
    /// HTTP status (0 when the request failed before a response).
    pub status: u16,
    /// True only for a settled 2xx response (recomputed by the host).
    pub ok: bool,
    pub duration_ms: u64,
    pub size_bytes: u64,
    /// Unix epoch milliseconds when the request started.
    pub started_at: u64,
    /// True while a fetch/XHR is in flight.
    pub pending: bool,
    /// Failure reason (`TypeError: …`, `Request timed out`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// `image` | `script` | `stylesheet` | `media` | … for `kind: "resource"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    /// True when `size_bytes` is a capped/partial measurement.
    pub size_capped: bool,
    /// T94: WebSocket metadata — present only for `kind: "websocket"` entries
    /// (skipped entirely for fetch/XHR/resource entries, so the T76 JSON shape
    /// is unchanged). Counts/bytes only: no message payloads exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ws: Option<WebSocketInfo>,
    /// T88: sanitized essence of the response `content-type` header (e.g.
    /// `application/json`), when bodies were requested and the page saw one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    /// T88: bounded, redacted response-body snippet (only with
    /// `include_bodies: true`; text-like responses only). UNTRUSTED page data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_snippet: Option<String>,
    /// T88: true when anything (body size, byte/char cap) cut the snippet.
    #[serde(default, skip_serializing_if = "is_false")]
    pub body_truncated: bool,
    /// T88: raw body bytes read for the snippet (capped at [`MAX_BODY_BYTES`]).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub body_bytes: u64,
    /// T88: why no snippet was kept (`not-text`, `too-large`, `streaming`,
    /// `empty`, `timeout`, `unreadable`, `error`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body_skipped: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

/// Result of reading (or clearing) a tab's console buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleDiagnostics {
    pub kind: String,
    pub tab_id: String,
    /// Page URL at read time (sanitized, untrusted data).
    pub url: String,
    /// Page title at read time (untrusted data).
    pub title: String,
    /// False when the page has no `window.__tcDiag` bridge yet.
    pub instrumented: bool,
    /// Returned entries, oldest → newest, at most `limit`.
    pub entries: Vec<ConsoleEntry>,
    /// Entries currently in the ring buffer (all levels).
    pub total: usize,
    /// Entries matching the requested level filter before `limit`.
    pub matched: usize,
    /// Number of entries actually returned.
    pub returned: usize,
    /// error + exception entries currently in the ring buffer.
    pub errors: usize,
    /// Ring-buffer evictions since creation or the last clear.
    pub dropped: usize,
    /// True when `matched > returned` (older matches were omitted).
    pub truncated: bool,
    /// Set only by a clear: number of entries removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared: Option<usize>,
}

/// Result of reading (or clearing) a tab's network buffer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkDiagnostics {
    pub kind: String,
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub instrumented: bool,
    pub entries: Vec<NetworkEntry>,
    pub total: usize,
    pub matched: usize,
    pub returned: usize,
    /// Settled non-2xx / failed requests currently in the ring buffer.
    pub errors: usize,
    pub dropped: usize,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleared: Option<usize>,
}

/// Validated `browser_console` query (also used by the Tauri command).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleQuery {
    pub clear: bool,
    pub limit: usize,
    /// `None` = all levels; otherwise one of [`CONSOLE_LEVELS`].
    pub level: Option<String>,
}

impl ConsoleQuery {
    /// Validate tool/command arguments. `limit` must be `1..=MAX_CONSOLE_ENTRIES`
    /// (default [`DEFAULT_CONSOLE_LIMIT`]); `level` is `all`/empty or one of
    /// [`CONSOLE_LEVELS`] (case-insensitive).
    pub fn new(
        clear: Option<bool>,
        limit: Option<i64>,
        level: Option<&str>,
    ) -> Result<Self, String> {
        let clear = clear.unwrap_or(false);
        let limit = parse_limit(limit, DEFAULT_CONSOLE_LIMIT, MAX_CONSOLE_ENTRIES)?;
        let level = normalize_console_level(level)?;
        Ok(Self {
            clear,
            limit,
            level,
        })
    }
}

/// Validated `browser_network` query (also used by the Tauri command).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkQuery {
    pub clear: bool,
    pub limit: usize,
    pub failed_only: bool,
    /// T88: return sanitized body-snippet fields. Default `false` keeps the
    /// T76 payload/output unchanged.
    pub include_bodies: bool,
    /// T88: per-entry snippet character cap (1..=2000, default 2000).
    pub max_body_chars: usize,
}

impl NetworkQuery {
    /// Validate tool/command arguments. `limit` must be `1..=MAX_NETWORK_ENTRIES`
    /// (default [`DEFAULT_NETWORK_LIMIT`]); `max_body_chars` must be
    /// `1..=MAX_BODY_CHARS` (default [`MAX_BODY_CHARS`]).
    pub fn new(
        clear: Option<bool>,
        limit: Option<i64>,
        failed_only: Option<bool>,
        include_bodies: Option<bool>,
        max_body_chars: Option<i64>,
    ) -> Result<Self, String> {
        let clear = clear.unwrap_or(false);
        let limit = parse_limit(limit, DEFAULT_NETWORK_LIMIT, MAX_NETWORK_ENTRIES)?;
        let max_body_chars = match max_body_chars {
            None => MAX_BODY_CHARS,
            Some(value) if (1..=MAX_BODY_CHARS as i64).contains(&value) => value as usize,
            Some(_) => {
                return Err(format!(
                    "max_body_chars must be between 1 and {MAX_BODY_CHARS}."
                ));
            }
        };
        Ok(Self {
            clear,
            limit,
            failed_only: failed_only.unwrap_or(false),
            include_bodies: include_bodies.unwrap_or(false),
            max_body_chars,
        })
    }
}

fn parse_limit(limit: Option<i64>, default: usize, max: usize) -> Result<usize, String> {
    match limit {
        None => Ok(default),
        Some(value) if value >= 1 && value <= max as i64 => Ok(value as usize),
        Some(_) => Err(format!("limit must be between 1 and {max}.")),
    }
}

/// Normalize an optional console `level` filter. `None`, empty and `all` mean
/// "all levels"; otherwise the value must be one of [`CONSOLE_LEVELS`].
pub fn normalize_console_level(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let lower = value.to_ascii_lowercase();
    if lower == "all" {
        return Ok(None);
    }
    if CONSOLE_LEVELS.contains(&lower.as_str()) {
        return Ok(Some(lower));
    }
    Err(format!(
        "Unknown console level `{}`. Use one of: all, log, info, warn, error, debug, exception.",
        clip_chars(value, 32)
    ))
}

/// JS evaluated by the host to read (or clear) the in-page console buffer. The
/// page content is never concatenated into code: only JSON options.
pub fn console_read_script(query: &ConsoleQuery) -> String {
    read_script(&serde_json::json!({
        "kind": "console",
        "limit": query.limit,
        "level": query.level,
        "clear": query.clear,
    }))
}

/// JS evaluated by the host to read (or clear) the in-page network buffer.
pub fn network_read_script(query: &NetworkQuery) -> String {
    read_script(&serde_json::json!({
        "kind": "network",
        "limit": query.limit,
        "failedOnly": query.failed_only,
        "includeBodies": query.include_bodies,
        "maxBodyChars": query.max_body_chars,
        "clear": query.clear,
    }))
}

fn read_script(options: &Value) -> String {
    let unavailable = serde_json::json!({
        "available": false,
        "entries": [],
        "total": 0,
        "matched": 0,
        "errors": 0,
        "dropped": 0,
        "cleared": 0,
    });
    format!(
        "(() => {{ const bridge = window.__tcDiag; if (!bridge || typeof bridge.read !== 'function') return {unavailable}; return bridge.read({options}); }})()"
    )
}

// ---------------------------------------------------------------------------
// URL and text sanitizing (host side defense-in-depth)
// ---------------------------------------------------------------------------

/// Clip `value` to at most `max_chars` characters, ending with `…` when cut.
pub fn clip_chars(value: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if value.chars().count() <= max_chars {
        return value.to_owned();
    }
    let mut out: String = value.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// True when a query parameter name looks secret-bearing. Mirrors
/// `sensitiveName` in `browser_diag_script.js`.
pub fn is_sensitive_query_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const NEEDLES: [&str; 13] = [
        "token",
        "secret",
        "password",
        "passwd",
        "authorization",
        "api_key",
        "api-key",
        "apikey",
        "access_key",
        "access-key",
        "accesskey",
        "session",
        "signature",
    ];
    if NEEDLES.iter().any(|needle| lower.contains(needle)) {
        return true;
    }
    if lower.contains("credential") {
        return true;
    }
    matches!(
        lower.as_str(),
        "auth" | "key" | "code" | "sig" | "jwt" | "sid" | "sso" | "otp" | "pin" | "state"
    ) || [
        "cookie",
        "csrf",
        "xsrf",
        "bearer",
        "passcode",
        "assertion",
        "verifier",
    ]
    .iter()
    .any(|part| lower.contains(part))
}

/// Diagnostic resource URLs retain ordinary query fields. A page header
/// doesn't need any query string. Neither projection is used for navigation
/// or local review.
pub fn sanitize_url(raw: &str) -> String {
    project_url(raw, true)
}

pub(crate) fn page_address(raw: &str) -> String {
    project_url(raw, false)
}

const OMITTED_URL: &str = "[URL omitted]";

fn project_url(raw: &str, diagnostic: bool) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    if raw
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return "data:[omitted]".to_owned();
    }
    // Bound both the untrusted parser input and the work spent decoding
    // query pairs. Never return a malformed URL as a fallback.
    if raw.len() > 64 * 1024 {
        return OMITTED_URL.to_owned();
    }
    let Ok(mut parsed) = Url::parse(raw) else {
        return OMITTED_URL.to_owned();
    };
    match parsed.scheme() {
        "http" | "https" => {}
        "ws" | "wss" if diagnostic => {}
        "about" if parsed.as_str() == "about:blank" => return "about:blank".to_owned(),
        "data" => return "data:[omitted]".to_owned(),
        "blob" if diagnostic => {
            let origin = parsed.origin().ascii_serialization();
            return clip_chars(&format!("blob:{origin}/[omitted]"), MAX_URL_CHARS);
        }
        _ => return OMITTED_URL.to_owned(),
    }
    if parsed.host_str().is_none()
        || parsed.set_password(None).is_err()
        || parsed.set_username("").is_err()
    {
        return OMITTED_URL.to_owned();
    }
    parsed.set_fragment(None);

    // Encoded URL syntax in a path can disguise a nested URL, userinfo
    // or a query. Do not try to decode and re-serialize those as paths.
    let path = parsed.path().to_ascii_lowercase();
    if ["%25", "%3f", "%23", "%3a", "%40", "%3d", "%26"]
        .iter()
        .any(|part| path.contains(part))
        || path.split(['/', ';']).any(|piece| {
            piece
                .split_once('=')
                .is_some_and(|(name, _)| is_sensitive_query_name(name))
        })
    {
        parsed.set_path("/[omitted]");
    }

    if !diagnostic {
        parsed.set_query(None);
    } else if parsed.query().is_some() {
        let pairs: Vec<_> = parsed
            .query_pairs()
            .take(64)
            .map(|(name, value)| {
                // query_pairs decodes one layer. A second layer, malformed
                // escapes, nested destinations or assignment syntax must not
                // bypass key redaction. Omit ambiguous keys as well as values.
                if name.is_empty()
                    || name.len() > 80
                    || !name.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'[' | b']')
                    })
                {
                    return ("param".to_owned(), "REDACTED".to_owned());
                }
                let hide = is_sensitive_query_name(&name)
                    || value.contains(['%', '?', '#', '&', '@', '=', ':', ';'])
                    || value.chars().any(char::is_control);
                (
                    name.into_owned(),
                    if hide {
                        "REDACTED".to_owned()
                    } else {
                        value.into_owned()
                    },
                )
            })
            .collect();
        parsed.set_query(None);
        if !pairs.is_empty() {
            parsed.query_pairs_mut().extend_pairs(pairs);
        }
    }
    clip_chars(parsed.as_str(), MAX_URL_CHARS)
}

/// Titles, stack frames and platform notices sometimes echo the address.
/// Keep ordinary prose, discard URL-shaped tokens with private components,
/// and bound the result again after substitutions.
pub(crate) fn metadata_text(raw: &str, limit: usize) -> String {
    let clean = sanitize_text(raw, limit);
    let mut out = String::with_capacity(clean.len());
    for part in clean.split_inclusive(char::is_whitespace) {
        let token = part.trim_end();
        let lower = token.to_ascii_lowercase();
        let private = lower
            .split_once("://")
            .is_some_and(|(_, rest)| !rest.is_empty())
            || lower.contains('?') && lower.contains('=')
            || [
                "data:",
                "blob:",
                "javascript:",
                "file:",
                "mailto:",
                "tel:",
                "sms:",
                "view-source:",
                "%25",
                "%3a",
                "%3f",
                "%40",
                "%23",
                "%3d",
                "%26",
                r"\/\/",
            ]
            .iter()
            .any(|p| lower.contains(p));
        if private {
            out.push_str(OMITTED_URL);
            out.push_str(&part[token.len()..]);
        } else {
            out.push_str(part);
        }
    }
    clip_chars(&redact_assignments(&out), limit)
}

/// Normalize and bound untrusted console/exception text: `\r\n`/`\r` → `\n`,
/// keep `\n`/`\t`, escape all other control characters (incl. DEL/C1 and
/// U+2028/U+2029) as `\uXXXX`, then cap at `max_chars` characters with `…`.
pub fn sanitize_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut out_chars = 0usize;
    let mut truncated = false;
    let mut iter = raw.chars().peekable();
    while let Some(ch) = iter.next() {
        let (piece, width): (String, usize) = if ch == '\r' {
            if iter.peek() == Some(&'\n') {
                iter.next();
            }
            ("\n".to_owned(), 1)
        } else if ch == '\n' || ch == '\t' {
            (ch.to_string(), 1)
        } else if ch.is_control() || ch == '\u{2028}' || ch == '\u{2029}' {
            (format!("\\u{:04x}", ch as u32), 6)
        } else {
            (ch.to_string(), 1)
        };
        if out_chars + width > max_chars {
            truncated = true;
            break;
        }
        out.push_str(&piece);
        out_chars += width;
    }
    if truncated || iter.peek().is_some() {
        while out.chars().count() >= max_chars {
            out.pop();
        }
        out.push('…');
    }
    out
}

// ---------------------------------------------------------------------------
// T88 response-body snippets: content-type gate, redaction, caps
// ---------------------------------------------------------------------------

/// Sanitize a response `content-type` header into its lowercase essence
/// (`type/subtype`), capped at 100 chars. Anything malformed is dropped.
pub fn sanitize_content_type(raw: &str) -> Option<String> {
    let essence = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if essence.is_empty() || essence.len() > 100 {
        return None;
    }
    let (type_part, subtype) = essence.split_once('/')?;
    let valid = |part: &str| {
        !part.is_empty()
            && part.chars().all(|ch| {
                ch.is_ascii_lowercase()
                    || ch.is_ascii_digit()
                    || matches!(ch, '.' | '+' | '-' | '_')
            })
    };
    if !valid(type_part) || !valid(subtype) {
        return None;
    }
    Some(essence)
}

/// True only for text-like response bodies: `text/*`, JSON/XML/JavaScript/
/// form-urlencoded and `+json`/`+xml` types. Event streams and media/binary
/// types are excluded. Mirrors `isTextLikeContentType` in the page script.
pub fn is_text_like_content_type(content_type: &str) -> bool {
    let ct = content_type.trim().to_ascii_lowercase();
    if ct.is_empty() || ct.contains("event-stream") {
        return false;
    }
    if ct.starts_with("text/") {
        return true;
    }
    if matches!(
        ct.as_str(),
        "application/json"
            | "application/javascript"
            | "application/xml"
            | "application/x-www-form-urlencoded"
    ) {
        return true;
    }
    ct.ends_with("+json") || ct.ends_with("+xml")
}

/// Normalize a page-reported body skip reason; unknown values are dropped.
pub fn sanitize_skip_reason(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    BODY_SKIP_REASONS
        .iter()
        .find(|reason| **reason == lower)
        .map(|reason| (*reason).to_owned())
}

fn is_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

fn is_space_char(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r')
}

/// Body keys whose values are redacted. Broader than URL query redaction:
/// includes `cookie`, `passwd`, and substring matches like `access_token`.
fn sensitive_body_key(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    const NEEDLES: [&str; 15] = [
        "token",
        "secret",
        "password",
        "passwd",
        "authorization",
        "api_key",
        "api-key",
        "apikey",
        "access_key",
        "access-key",
        "accesskey",
        "credential",
        "cookie",
        "session",
        "signature",
    ];
    if NEEDLES.iter().any(|needle| lower.contains(needle)) {
        return true;
    }
    matches!(lower.as_str(), "auth" | "key" | "code" | "sig")
}

/// Remove ANSI CSI/OSC sequences and stray ESC/C1 CSI bytes before plain-text
/// control escaping. Mirrors `stripAnsiText` in `browser_diag_script.js`.
fn strip_ansi(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\u{1b}' || ch == '\u{9b}' {
            i += 1;
            let is_csi = ch == '\u{9b}' || (i < chars.len() && chars[i] == '[');
            if is_csi {
                if ch == '\u{1b}' && i < chars.len() && chars[i] == '[' {
                    i += 1;
                }
                while i < chars.len() {
                    let c = chars[i];
                    i += 1;
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            } else if i < chars.len() && chars[i] == ']' {
                i += 1;
                while i < chars.len() {
                    let c = chars[i];
                    if c == '\u{7}' {
                        i += 1;
                        break;
                    }
                    if c == '\u{1b}' && i + 1 < chars.len() && chars[i + 1] == '\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// Replace PEM private-key blocks (BEGIN … PRIVATE KEY … END) with a marker.
fn redact_pem_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("-----BEGIN ") {
        let begin = cursor + rel;
        let after_begin = &text[begin + 11..];
        let Some(header_rel_end) = after_begin.find("-----") else {
            break;
        };
        let header_end = begin + 11 + header_rel_end + 5;
        let header = &text[begin..header_end];
        if !header.contains("PRIVATE KEY") {
            out.push_str(&text[cursor..header_end]);
            cursor = header_end;
            continue;
        }
        out.push_str(&text[cursor..begin]);
        out.push_str("[REDACTED PRIVATE KEY]");
        let rest = &text[header_end..];
        if let Some(end_rel) = rest.find("-----END ") {
            let after_end = &rest[end_rel + 9..];
            if let Some(close) = after_end.find("-----") {
                cursor = header_end + end_rel + 9 + close + 5;
                continue;
            }
        }
        cursor = text.len();
    }
    out.push_str(&text[cursor..]);
    out
}

fn is_base64url_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

fn is_token_run_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '~' | '+' | '/' | '=')
}

/// JWTs and JWT-shaped three-part base64url tokens (e.g. `eyJ…` or generic).
fn looks_like_jwt(token: &str) -> bool {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    if parts
        .iter()
        .any(|part| part.is_empty() || !part.chars().all(is_base64url_char))
    {
        return false;
    }
    if token.starts_with("eyJ") {
        return parts.iter().all(|part| part.len() >= 6) && token.len() >= 30;
    }
    parts.iter().all(|part| part.len() >= 8) && token.len() >= 40
}

/// Well-known secret token prefixes/shapes (API keys, PATs, cloud keys).
fn token_prefix_secret(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    const PREFIXES: [&str; 22] = [
        "sk-",
        "sk-ant-",
        "sk-proj-",
        "sk_live_",
        "sk_test_",
        "rk_live_",
        "rk_test_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "npm_",
        "hf_",
        "pypi-",
        "dop_v1_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
    ];
    if PREFIXES
        .iter()
        .any(|prefix| lower.starts_with(prefix) && token.len() >= prefix.len() + 8)
    {
        return true;
    }
    if token.starts_with("AKIA")
        && token.len() == 20
        && token[4..]
            .chars()
            .all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit())
    {
        return true;
    }
    if token.starts_with("AIza")
        && token.len() >= 24
        && token
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
    {
        return true;
    }
    if token.starts_with("ya29.") && token.len() >= 16 {
        return true;
    }
    false
}

/// Redact known token shapes: `Bearer`/`Basic` credentials, JWTs, API-key
/// prefixes and private-key blocks. Mirrors `redactTokenPatterns`.
fn redact_token_patterns(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    let mut pending_min: Option<usize> = None;
    while i < chars.len() {
        if is_token_run_char(chars[i]) {
            let start = i;
            while i < chars.len() && is_token_run_char(chars[i]) {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            let lower = token.to_ascii_lowercase();
            let mut redact = false;
            if let Some(min_len) = pending_min.take() {
                if token.chars().count() >= min_len {
                    redact = true;
                }
            }
            if !redact {
                if lower == "bearer" {
                    pending_min = Some(8);
                } else if lower == "basic" {
                    pending_min = Some(12);
                } else if looks_like_jwt(&token) || token_prefix_secret(&token) {
                    redact = true;
                }
            }
            if redact {
                out.push_str("REDACTED");
            } else {
                out.push_str(&token);
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Redact sensitive `key: value`, `key=value`, `"key": "value"` and header-like
/// pairs. Pure character scan (no regex dependency) so it also works on
/// truncated JSON, form bodies and plain text. Mirrors `redactAssignments`.
fn redact_assignments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < n {
        let ch = chars[i];
        let quote = if ch == '"' || ch == '\'' { ch } else { '\0' };
        if quote == '\0' && (!is_key_char(ch) || (i > 0 && is_key_char(chars[i - 1]))) {
            out.push(ch);
            i += 1;
            continue;
        }
        let start = if quote != '\0' { i + 1 } else { i };
        let mut j = start;
        while j < n && is_key_char(chars[j]) {
            j += 1;
        }
        if j == start {
            out.push(ch);
            i += 1;
            continue;
        }
        let key: String = chars[start..j].iter().collect();
        let mut k = j;
        if quote != '\0' {
            if k >= n || chars[k] != quote {
                out.push(ch);
                i += 1;
                continue;
            }
            k += 1;
        }
        while k < n && is_space_char(chars[k]) {
            k += 1;
        }
        if k >= n || (chars[k] != ':' && chars[k] != '=') {
            out.push(ch);
            i += 1;
            continue;
        }
        if !sensitive_body_key(&key) {
            out.push(ch);
            i += 1;
            continue;
        }
        k += 1;
        while k < n && is_space_char(chars[k]) {
            k += 1;
        }
        let value_quote = if k < n && (chars[k] == '"' || chars[k] == '\'') {
            let found = chars[k];
            k += 1;
            found
        } else {
            '\0'
        };
        let v_start = k;
        let mut v_end = v_start;
        let mut closed_quote = false;
        if value_quote != '\0' {
            let mut escaped = false;
            while v_end < n {
                let c = chars[v_end];
                if escaped {
                    escaped = false;
                    v_end += 1;
                    continue;
                }
                if c == '\\' {
                    escaped = true;
                    v_end += 1;
                    continue;
                }
                if c == value_quote {
                    closed_quote = true;
                    break;
                }
                v_end += 1;
            }
        } else {
            let lower = key.to_ascii_lowercase();
            let headerish = matches!(
                lower.as_str(),
                "authorization" | "cookie" | "set-cookie" | "x-api-key" | "proxy-authorization"
            );
            while v_end < n {
                let c = chars[v_end];
                if matches!(
                    c,
                    '\n' | '\r' | '&' | ',' | ';' | '}' | ']' | ')' | '>' | '<' | '"' | '\''
                ) {
                    break;
                }
                if !headerish && (c == ' ' || c == '\t') {
                    break;
                }
                v_end += 1;
            }
        }
        if v_end == v_start {
            for c in &chars[i..k] {
                out.push(*c);
            }
            i = k;
            continue;
        }
        for c in &chars[i..v_start] {
            out.push(*c);
        }
        out.push_str("REDACTED");
        if value_quote != '\0' && closed_quote {
            out.push(value_quote);
            i = v_end + 1;
        } else {
            i = v_end;
        }
    }
    out
}

/// Recursively redact parsed JSON: sensitive object keys become `REDACTED`
/// regardless of value type; string values get token-pattern redaction.
fn redact_json_value(value: Value, depth: usize) -> Value {
    if depth > 12 {
        return Value::String("[truncated]".to_owned());
    }
    match value {
        Value::String(text) => Value::String(redact_token_patterns(&text)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_json_value(item, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, value) in map {
                if sensitive_body_key(&key) {
                    out.insert(key, Value::String("REDACTED".to_owned()));
                } else {
                    out.insert(key, redact_json_value(value, depth + 1));
                }
            }
            Value::Object(out)
        }
        other => other,
    }
}

/// Redact a candidate response-body text: strip ANSI, redact PEM blocks,
/// recursively redact valid JSON, then key/value assignments and token shapes.
/// Always returns raw (control-escaped/capped by the caller) redacted text.
fn redact_body_text(raw: &str) -> String {
    let stripped = strip_ansi(raw);
    let text = redact_pem_blocks(&stripped);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
            let redacted = redact_json_value(parsed, 0);
            if let Ok(serialized) = serde_json::to_string(&redacted) {
                let with_assignments = redact_assignments(&serialized);
                return redact_token_patterns(&with_assignments);
            }
        }
    }
    let with_assignments = redact_assignments(&text);
    redact_token_patterns(&with_assignments)
}

fn bounded_excerpt(raw: &str, max_chars: usize, max_bytes: usize) -> (String, bool) {
    if raw.chars().count() <= max_chars && raw.len() <= max_bytes {
        return (raw.to_owned(), false);
    }
    let mut out = String::new();
    let mut bytes = 0usize;
    for (count, ch) in raw.chars().enumerate() {
        if count >= max_chars {
            break;
        }
        let size = ch.len_utf8();
        if bytes + size > max_bytes {
            break;
        }
        out.push(ch);
        bytes += size;
    }
    (out, true)
}

/// Host-side re-redaction and bounding of a page-supplied body snippet.
/// Returns `(sanitized_snippet, truncated)`. The page is untrusted: the
/// snippet is re-redacted (JSON keys, token patterns, assignments, PEM), ANSI
/// stripped, control-escaped, and capped at `max_chars` (<= [`MAX_BODY_CHARS`])
/// and [`MAX_BODY_BYTES`] UTF-8 bytes. `truncated` is true when the source was
/// clipped or a cap cut the redacted snippet.
pub fn redact_body_snippet(raw: &str, max_chars: usize) -> (String, bool) {
    let max_chars = max_chars.clamp(1, MAX_BODY_CHARS);
    let (excerpt, mut truncated) = bounded_excerpt(
        raw,
        max_chars.saturating_mul(2).max(64),
        MAX_BODY_BYTES.saturating_mul(2),
    );
    if excerpt.is_empty() {
        return (String::new(), false);
    }
    let redacted = redact_body_text(&excerpt);
    let clean_limit = max_chars.saturating_mul(8).max(64);
    let clean = sanitize_text(&redacted, clean_limit);
    if clean.chars().count() >= clean_limit {
        truncated = true;
    }
    let mut chars: Vec<char> = clean.chars().collect();
    if chars.len() > max_chars {
        chars.truncate(max_chars);
        truncated = true;
    }
    let byte_len = |slice: &[char]| slice.iter().map(|ch| ch.len_utf8()).sum::<usize>();
    if byte_len(&chars) > MAX_BODY_BYTES {
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if byte_len(&chars[..mid]) <= MAX_BODY_BYTES.saturating_sub(3) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        chars.truncate(lo);
        truncated = true;
    }
    if truncated {
        while chars.len() >= max_chars {
            chars.pop();
        }
        while !chars.is_empty() && byte_len(&chars) + '…'.len_utf8() > MAX_BODY_BYTES {
            chars.pop();
        }
        chars.push('…');
    }
    (chars.into_iter().collect(), truncated)
}

fn sanitize_id(raw: &str, fallback: String) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(48)
        .collect();
    if cleaned.is_empty() {
        fallback
    } else {
        cleaned
    }
}

fn sanitize_method(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(16)
        .collect::<String>()
        .to_ascii_uppercase();
    if cleaned.is_empty() {
        "GET".to_owned()
    } else {
        cleaned
    }
}

fn sanitize_label(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(24)
        .collect::<String>()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn clamp_timestamp(value: Option<&Value>) -> u64 {
    value
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(MAX_TIMESTAMP_MS)
}

fn clamp_count(value: Option<&Value>, max: usize) -> Option<usize> {
    value
        .and_then(Value::as_u64)
        .map(|count| (count.min(usize::MAX as u64) as usize).min(max))
}

fn bounded_u32(value: Option<&Value>) -> Option<u32> {
    value
        .and_then(Value::as_u64)
        .filter(|number| *number > 0)
        .map(|number| number.min(u32::MAX as u64) as u32)
}

// ---------------------------------------------------------------------------
// Payload parsing (pure; malformed entries are dropped, never trusted)
// ---------------------------------------------------------------------------

fn parse_console_entry(value: &Value, index: usize) -> Option<ConsoleEntry> {
    let obj = value.as_object()?;
    let level = obj
        .get("level")
        .and_then(Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    if !CONSOLE_LEVELS.contains(&level.as_str()) {
        return None;
    }
    let text = metadata_text(
        obj.get("text").and_then(Value::as_str).unwrap_or(""),
        MAX_CONSOLE_TEXT_CHARS,
    );
    let timestamp = clamp_timestamp(obj.get("timestamp"));
    let seq = obj
        .get("seq")
        .and_then(Value::as_u64)
        .unwrap_or((index as u64).saturating_add(1));
    let id = sanitize_id(
        obj.get("id").and_then(Value::as_str).unwrap_or(""),
        format!("c{}", index.saturating_add(1)),
    );
    let source = obj
        .get("source")
        .and_then(Value::as_str)
        .map(sanitize_url)
        .filter(|source| !source.is_empty())
        .map(|source| clip_chars(&source, MAX_SOURCE_CHARS));
    let stack = obj
        .get("stack")
        .and_then(Value::as_str)
        .map(|stack| metadata_text(stack, MAX_STACK_CHARS))
        .filter(|stack| !stack.is_empty());
    Some(ConsoleEntry {
        id,
        seq,
        level,
        text,
        timestamp,
        source,
        line: bounded_u32(obj.get("line")),
        column: bounded_u32(obj.get("column")),
        stack,
    })
}

/// T94: sanitize a negotiated WebSocket subprotocol into a small display
/// label. Only token-ish characters survive; anything else is dropped.
fn sanitize_ws_protocol(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | '/' | '+'))
        .take(MAX_WS_PROTOCOL_CHARS)
        .collect()
}

/// T94: normalize and bound an untrusted WebSocket close reason. Control
/// characters are escaped (via [`sanitize_text`]) and newlines/tabs become
/// spaces so the reason stays a single bounded line (≤200 chars).
fn sanitize_ws_reason(raw: &str) -> String {
    metadata_text(raw, MAX_WS_REASON_CHARS).replace(['\n', '\t'], " ")
}

/// T94: parse and re-validate the WebSocket metadata sub-object. A missing or
/// malformed `ws` (or an unknown state) drops the whole entry. Counts/bytes are
/// clamped, the close code is bounded, the protocol/reason are sanitized and
/// the error is limited to the three generic labels (never raw error text).
fn parse_ws_info(value: Option<&Value>) -> Option<WebSocketInfo> {
    let obj = value?.as_object()?;
    let state = obj
        .get("state")
        .and_then(Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    if !WS_STATES.contains(&state.as_str()) {
        return None;
    }
    let protocol = obj
        .get("protocol")
        .and_then(Value::as_str)
        .map(sanitize_ws_protocol)
        .unwrap_or_default();
    let count = |key: &str, max: u64| obj.get(key).and_then(Value::as_u64).unwrap_or(0).min(max);
    let sent_messages = count("sentMessages", MAX_WS_MESSAGES);
    let received_messages = count("receivedMessages", MAX_WS_MESSAGES);
    let sent_bytes = count("sentBytes", MAX_SIZE_BYTES);
    let received_bytes = count("receivedBytes", MAX_SIZE_BYTES);
    let close_code = obj
        .get("closeCode")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(MAX_WS_CLOSE_CODE as u64) as u16;
    let close_reason = obj
        .get("closeReason")
        .and_then(Value::as_str)
        .map(sanitize_ws_reason)
        .unwrap_or_default();
    let error = obj
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|label| WS_ERROR_LABELS.contains(label))
        .map(str::to_owned);
    Some(WebSocketInfo {
        state,
        protocol,
        sent_messages,
        received_messages,
        sent_bytes,
        received_bytes,
        close_code,
        close_reason,
        error,
    })
}

fn parse_network_entry(
    value: &Value,
    index: usize,
    include_bodies: bool,
    max_body_chars: usize,
) -> Option<NetworkEntry> {
    let obj = value.as_object()?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)?
        .trim()
        .to_ascii_lowercase();
    if !NETWORK_KINDS.contains(&kind.as_str()) {
        return None;
    }
    let url = sanitize_url(obj.get("url").and_then(Value::as_str).unwrap_or(""));
    if url.is_empty() {
        return None;
    }
    let is_websocket = kind == "websocket";
    // T94: a websocket entry without a valid `ws` metadata object is corrupt
    // and dropped; every value in it is re-validated/re-bounded below.
    let ws = if is_websocket {
        Some(parse_ws_info(obj.get("ws"))?)
    } else {
        None
    };
    let method = if is_websocket {
        // A WebSocket handshake is an HTTP GET; the network row/tool shows WS.
        "WS".to_owned()
    } else {
        sanitize_method(obj.get("method").and_then(Value::as_str).unwrap_or("GET"))
    };
    let raw_status = obj
        .get("status")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(999) as u16;
    let (pending, status, ok) = match ws.as_ref() {
        Some(info) => {
            // State drives pending/ok for WebSockets. Status is normalized so
            // a connection that never opened cannot claim 101, and an opened
            // one (open/closing/closed) always reports 101.
            let pending = matches!(info.state.as_str(), "connecting" | "closing");
            let status = match info.state.as_str() {
                "open" | "closing" | "closed" => 101,
                "error" if raw_status == 101 => 101,
                _ => 0,
            };
            let ok = status == 101 && matches!(info.state.as_str(), "open" | "closed");
            (pending, status, ok)
        }
        None => {
            let pending = obj.get("pending").and_then(Value::as_bool).unwrap_or(false);
            // Never trust the page's `ok`: recompute from the bounded status.
            let ok = !pending && (200..=299).contains(&raw_status);
            (pending, raw_status, ok)
        }
    };
    let duration_ms = obj
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(MAX_DURATION_MS);
    // WebSocket payload bytes live in `ws.sentBytes` / `ws.receivedBytes`;
    // `sizeBytes` is always 0 for a WS entry (never a content length).
    let size_bytes = if is_websocket {
        0
    } else {
        obj.get("sizeBytes")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(MAX_SIZE_BYTES)
    };
    let started_at = clamp_timestamp(obj.get("startedAt"));
    let seq = obj
        .get("seq")
        .and_then(Value::as_u64)
        .unwrap_or((index as u64).saturating_add(1));
    let id = sanitize_id(
        obj.get("id").and_then(Value::as_str).unwrap_or(""),
        format!("n{}", index.saturating_add(1)),
    );
    // T94: WebSocket errors are only the generic label accepted in `ws.error`;
    // any raw top-level `error` text is ignored so secrets cannot leak there.
    let error = if is_websocket {
        ws.as_ref().and_then(|info| info.error.clone())
    } else {
        obj.get("error")
            .and_then(Value::as_str)
            .map(|error| metadata_text(error, MAX_ERROR_CHARS))
            .filter(|error| !error.is_empty())
    };
    let resource_type = if is_websocket {
        None
    } else {
        obj.get("resourceType")
            .and_then(Value::as_str)
            .and_then(sanitize_label)
    };
    let size_capped = !is_websocket
        && obj
            .get("sizeCapped")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    // T88: body fields are parsed ONLY when the caller opted in, and are
    // re-validated/re-redacted/re-bounded here regardless of what the page
    // claims (text-like content type required; unknown skip reasons dropped).
    let mut content_type = None;
    let mut body_snippet = None;
    let mut body_truncated = false;
    let mut body_bytes = 0u64;
    let mut body_skipped = None;
    if include_bodies && !is_websocket {
        content_type = obj
            .get("contentType")
            .and_then(Value::as_str)
            .and_then(sanitize_content_type);
        let page_skip = obj
            .get("bodySkipped")
            .and_then(Value::as_str)
            .and_then(sanitize_skip_reason);
        let raw_snippet = obj.get("bodySnippet").and_then(Value::as_str);
        let text_like = content_type
            .as_deref()
            .is_some_and(is_text_like_content_type);
        if text_like {
            if let Some(raw) = raw_snippet {
                let (redacted, host_truncated) = redact_body_snippet(raw, max_body_chars);
                if redacted.is_empty() {
                    body_skipped = Some(page_skip.unwrap_or_else(|| "empty".to_owned()));
                } else {
                    let page_truncated = obj
                        .get("bodyTruncated")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let reported_bytes = obj
                        .get("bodyBytes")
                        .and_then(Value::as_u64)
                        .unwrap_or(0)
                        .min(MAX_BODY_BYTES as u64);
                    let fallback_bytes = raw.len().min(MAX_BODY_BYTES) as u64;
                    body_bytes = if reported_bytes > 0 {
                        reported_bytes
                    } else {
                        fallback_bytes
                    };
                    body_snippet = Some(redacted);
                    body_truncated = host_truncated || page_truncated;
                }
            } else {
                body_skipped = page_skip;
            }
        } else if raw_snippet.is_some() {
            // Never keep a snippet for a binary/missing content type.
            body_skipped = Some("not-text".to_owned());
        } else {
            body_skipped = page_skip;
        }
    }
    Some(NetworkEntry {
        id,
        seq,
        kind,
        method,
        url,
        status,
        ok,
        duration_ms,
        size_bytes,
        started_at,
        pending,
        error,
        resource_type,
        size_capped,
        ws,
        content_type,
        body_snippet,
        body_truncated,
        body_bytes,
        body_skipped,
    })
}

/// Parse a console diagnostics payload returned by the page into a bounded,
/// trusted [`ConsoleDiagnostics`]. Malformed entries are ignored; a payload
/// that is not an object yields an empty, `instrumented: false` result. The
/// host re-applies `level`/`limit` so a tampered bridge cannot bypass them.
pub fn parse_console_diagnostics(
    payload: &Value,
    tab_id: &str,
    query: &ConsoleQuery,
) -> ConsoleDiagnostics {
    let obj = payload.as_object();
    let instrumented = obj
        .and_then(|map| map.get("available"))
        .and_then(Value::as_bool)
        .unwrap_or(obj.is_some());
    let cleared = if query.clear {
        Some(
            obj.and_then(|map| clamp_count(map.get("cleared"), MAX_CONSOLE_ENTRIES))
                .unwrap_or(0),
        )
    } else {
        None
    };
    if query.clear {
        return ConsoleDiagnostics {
            kind: "console".to_owned(),
            tab_id: tab_id.to_owned(),
            url: page_url(obj),
            title: page_title(obj),
            instrumented,
            entries: Vec::new(),
            total: 0,
            matched: 0,
            returned: 0,
            errors: 0,
            dropped: 0,
            truncated: false,
            cleared,
        };
    }
    let raw_entries: Vec<ConsoleEntry> = obj
        .and_then(|map| map.get("entries"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .take(MAX_CONSOLE_ENTRIES.saturating_add(1))
                .enumerate()
                .filter_map(|(index, entry)| parse_console_entry(entry, index))
                .collect()
        })
        .unwrap_or_default();
    let raw_count = raw_entries.len();
    let entry_errors = raw_entries
        .iter()
        .filter(|entry| entry.level == "error" || entry.level == "exception")
        .count();
    let mut filtered: Vec<ConsoleEntry> = raw_entries
        .into_iter()
        .filter(|entry| {
            query
                .level
                .as_deref()
                .is_none_or(|level| entry.level == level)
        })
        .collect();
    let matched_from_entries = filtered.len();
    if filtered.len() > query.limit {
        filtered = filtered.split_off(filtered.len() - query.limit);
    }
    let returned = filtered.len();
    let total = obj
        .and_then(|map| clamp_count(map.get("total"), MAX_CONSOLE_ENTRIES))
        .unwrap_or(raw_count)
        .max(returned)
        .min(MAX_CONSOLE_ENTRIES);
    let matched = obj
        .and_then(|map| clamp_count(map.get("matched"), MAX_CONSOLE_ENTRIES))
        .unwrap_or(matched_from_entries)
        .max(returned)
        .min(MAX_CONSOLE_ENTRIES);
    let errors = obj
        .and_then(|map| clamp_count(map.get("errors"), MAX_CONSOLE_ENTRIES))
        .unwrap_or(entry_errors)
        .max(entry_errors)
        .min(MAX_CONSOLE_ENTRIES);
    let dropped = obj
        .and_then(|map| clamp_count(map.get("dropped"), MAX_DROPPED_REPORTED))
        .unwrap_or(0);
    ConsoleDiagnostics {
        kind: "console".to_owned(),
        tab_id: tab_id.to_owned(),
        url: page_url(obj),
        title: page_title(obj),
        instrumented,
        entries: filtered,
        total,
        matched,
        returned,
        errors,
        dropped,
        truncated: matched > returned,
        cleared: None,
    }
}

/// Parse a network diagnostics payload into a bounded, trusted
/// [`NetworkDiagnostics`]. Malformed entries are dropped; `failedOnly` and
/// `limit` are re-applied here; `ok` is recomputed from the status. T88 body
/// fields are only parsed with `include_bodies`; a snippet is kept only for a
/// text-like `contentType`, re-redacted and capped (`max_body_chars`), and
/// dropped for binary/missing content types.
pub fn parse_network_diagnostics(
    payload: &Value,
    tab_id: &str,
    query: &NetworkQuery,
) -> NetworkDiagnostics {
    let obj = payload.as_object();
    let instrumented = obj
        .and_then(|map| map.get("available"))
        .and_then(Value::as_bool)
        .unwrap_or(obj.is_some());
    let cleared = if query.clear {
        Some(
            obj.and_then(|map| clamp_count(map.get("cleared"), MAX_NETWORK_ENTRIES))
                .unwrap_or(0),
        )
    } else {
        None
    };
    if query.clear {
        return NetworkDiagnostics {
            kind: "network".to_owned(),
            tab_id: tab_id.to_owned(),
            url: page_url(obj),
            title: page_title(obj),
            instrumented,
            entries: Vec::new(),
            total: 0,
            matched: 0,
            returned: 0,
            errors: 0,
            dropped: 0,
            truncated: false,
            cleared,
        };
    }
    let raw_entries: Vec<NetworkEntry> = obj
        .and_then(|map| map.get("entries"))
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .take(MAX_NETWORK_ENTRIES.saturating_add(1))
                .enumerate()
                .filter_map(|(index, entry)| {
                    parse_network_entry(entry, index, query.include_bodies, query.max_body_chars)
                })
                .collect()
        })
        .unwrap_or_default();
    let raw_count = raw_entries.len();
    let entry_errors = raw_entries
        .iter()
        .filter(|entry| !entry.pending && !entry.ok)
        .count();
    let mut filtered: Vec<NetworkEntry> = raw_entries
        .into_iter()
        .filter(|entry| !query.failed_only || (!entry.pending && !entry.ok))
        .collect();
    let matched_from_entries = filtered.len();
    if filtered.len() > query.limit {
        filtered = filtered.split_off(filtered.len() - query.limit);
    }
    let returned = filtered.len();
    let total = obj
        .and_then(|map| clamp_count(map.get("total"), MAX_NETWORK_ENTRIES))
        .unwrap_or(raw_count)
        .max(returned)
        .min(MAX_NETWORK_ENTRIES);
    let matched = obj
        .and_then(|map| clamp_count(map.get("matched"), MAX_NETWORK_ENTRIES))
        .unwrap_or(matched_from_entries)
        .max(returned)
        .min(MAX_NETWORK_ENTRIES);
    let errors = obj
        .and_then(|map| clamp_count(map.get("errors"), MAX_NETWORK_ENTRIES))
        .unwrap_or(entry_errors)
        .max(entry_errors)
        .min(MAX_NETWORK_ENTRIES);
    let dropped = obj
        .and_then(|map| clamp_count(map.get("dropped"), MAX_DROPPED_REPORTED))
        .unwrap_or(0);
    NetworkDiagnostics {
        kind: "network".to_owned(),
        tab_id: tab_id.to_owned(),
        url: page_url(obj),
        title: page_title(obj),
        instrumented,
        entries: filtered,
        total,
        matched,
        returned,
        errors,
        dropped,
        truncated: matched > returned,
        cleared: None,
    }
}

fn page_url(obj: Option<&serde_json::Map<String, Value>>) -> String {
    obj.and_then(|map| map.get("pageUrl"))
        .and_then(Value::as_str)
        .map(sanitize_url)
        .unwrap_or_default()
}

fn page_title(obj: Option<&serde_json::Map<String, Value>>) -> String {
    obj.and_then(|map| map.get("pageTitle"))
        .and_then(Value::as_str)
        .map(|title| metadata_text(title, MAX_TITLE_CHARS))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn console_query(limit: Option<i64>, level: Option<&str>) -> ConsoleQuery {
        ConsoleQuery::new(Some(false), limit, level).expect("valid console query")
    }

    fn network_query(limit: Option<i64>, failed_only: bool) -> NetworkQuery {
        NetworkQuery::new(Some(false), limit, Some(failed_only), None, None)
            .expect("valid network query")
    }

    fn network_body_query(limit: Option<i64>, max_body_chars: Option<i64>) -> NetworkQuery {
        NetworkQuery::new(Some(false), limit, Some(false), Some(true), max_body_chars)
            .expect("valid network body query")
    }

    #[test]
    fn instrumentation_script_is_bounded_and_covers_console_network_and_resources() {
        // The script is embedded at compile time; keep it self-contained and
        // well under a size that would bloat every webview initialization.
        assert!(DIAGNOSTICS_INIT_SCRIPT.len() > 8_000);
        // T94 WebSocket capture adds ~12 KB of self-contained wrapper code.
        assert!(DIAGNOSTICS_INIT_SCRIPT.len() < 80_000);
        for needle in [
            "window.__tcDiag",
            "console[level]",
            "addEventListener(\n      'error'",
            "'unhandledrejection'",
            "window.fetch = function",
            "XMLHttpRequest",
            "recordResourceFailure",
            "unhandledrejection",
            "plugin:notification|is_permission_granted",
            "Content-Length",
            "content-length",
            "REDACTED",
            "MAX_CONSOLE = 400",
            "MAX_NETWORK = 250",
            "Object.defineProperty(window, '__tcDiag'",
            "TracedWebSocket",
            "recordFailedWebSocket",
            "WebSocket construction failed",
            "Payload contents are never stored",
        ] {
            assert!(
                DIAGNOSTICS_INIT_SCRIPT.contains(needle),
                "instrumentation script must contain {needle:?}"
            );
        }
        assert!(!DIAGNOSTICS_INIT_SCRIPT.contains("innerHTML"));
        assert!(!DIAGNOSTICS_INIT_SCRIPT.contains("document.write"));
        assert!(!DIAGNOSTICS_INIT_SCRIPT.contains("dangerouslySetInnerHTML"));
    }

    #[test]
    fn read_scripts_embed_only_json_options_and_call_tc_diag() {
        let script = console_read_script(&ConsoleQuery {
            clear: false,
            limit: 100,
            level: Some("error".to_owned()),
        });
        assert!(script.contains("window.__tcDiag"));
        assert!(script.contains("bridge.read("));
        assert!(script.contains("\"kind\":\"console\""));
        assert!(script.contains("\"limit\":100"));
        assert!(script.contains("\"level\":\"error\""));
        assert!(script.contains("\"clear\":false"));
        let clear = console_read_script(&ConsoleQuery {
            clear: true,
            limit: 7,
            level: None,
        });
        assert!(clear.contains("\"clear\":true"));
        let network = network_read_script(&NetworkQuery {
            clear: false,
            limit: 250,
            failed_only: true,
            include_bodies: false,
            max_body_chars: MAX_BODY_CHARS,
        });
        assert!(network.contains("\"kind\":\"network\""));
        assert!(network.contains("\"failedOnly\":true"));
        assert!(network.contains("\"limit\":250"));
        assert!(network.contains("\"includeBodies\":false"));
        assert!(network.contains("\"maxBodyChars\":2000"));
        let with_bodies = network_read_script(&network_body_query(Some(5), Some(120)));
        assert!(with_bodies.contains("\"includeBodies\":true"));
        assert!(with_bodies.contains("\"maxBodyChars\":120"));
        // Page-data injection cannot break out: only serialized JSON is spliced.
        let script = console_read_script(&ConsoleQuery {
            clear: false,
            limit: 1,
            level: None,
        });
        assert!(!script.contains("__TC_DIAG_OPTIONS__"));
        assert!(console_read_script(&console_query(None, None)).contains("window.__tcDiag"));
    }

    #[test]
    fn console_query_validates_limits_and_levels() {
        assert_eq!(
            ConsoleQuery::new(None, None, None).expect("defaults"),
            ConsoleQuery {
                clear: false,
                limit: DEFAULT_CONSOLE_LIMIT,
                level: None,
            }
        );
        assert_eq!(
            ConsoleQuery::new(Some(true), Some(400), Some("ERROR")).expect("valid"),
            ConsoleQuery {
                clear: true,
                limit: 400,
                level: Some("error".to_owned()),
            }
        );
        for level in ["all", "ALL", "  ", ""] {
            assert_eq!(
                normalize_console_level(Some(level)).expect("all levels"),
                None,
                "{level:?}"
            );
        }
        for level in ["log", "info", "warn", "error", "debug", "exception"] {
            assert_eq!(
                normalize_console_level(Some(level)).expect("known"),
                Some(level.to_owned())
            );
        }
        for bad in [Some(0_i64), Some(-1), Some(401)] {
            let error = ConsoleQuery::new(None, bad, None).expect_err("bad limit");
            assert!(error.contains("between 1 and 400"), "{error}");
        }
        let error = ConsoleQuery::new(None, None, Some("verbose")).expect_err("bad level");
        assert!(error.contains("Unknown console level `verbose`"), "{error}");
        assert!(error.contains("all, log, info, warn, error, debug, exception"));
        // Long invalid level is clipped in the error message.
        let long = "x".repeat(200);
        let error = ConsoleQuery::new(None, None, Some(&long)).expect_err("bad level");
        assert!(error.chars().count() < 200, "{error}");
    }

    #[test]
    fn network_query_validates_limits_and_defaults() {
        assert_eq!(
            NetworkQuery::new(None, None, None, None, None).expect("defaults"),
            NetworkQuery {
                clear: false,
                limit: DEFAULT_NETWORK_LIMIT,
                failed_only: false,
                include_bodies: false,
                max_body_chars: MAX_BODY_CHARS,
            }
        );
        assert_eq!(
            NetworkQuery::new(Some(false), Some(250), Some(true), Some(true), Some(500))
                .expect("valid"),
            NetworkQuery {
                clear: false,
                limit: 250,
                failed_only: true,
                include_bodies: true,
                max_body_chars: 500,
            }
        );
        for bad in [Some(0_i64), Some(-5), Some(251)] {
            let error = NetworkQuery::new(None, bad, None, None, None).expect_err("bad limit");
            assert!(error.contains("between 1 and 250"), "{error}");
        }
        for bad in [Some(0_i64), Some(-1), Some(2001)] {
            let error =
                NetworkQuery::new(None, None, None, Some(true), bad).expect_err("bad body cap");
            assert!(
                error.contains("max_body_chars must be between 1 and 2000"),
                "{error}"
            );
        }
    }

    #[test]
    fn sanitize_url_strips_credentials_fragments_tokens_and_data_urls() {
        assert_eq!(
            sanitize_url("https://user:pass@example.com/path?q=1&token=abc&x=2#frag"),
            "https://example.com/path?q=1&token=REDACTED&x=2"
        );
        assert_eq!(
            sanitize_url("http://127.0.0.1:3000/api?api_key=secret&session=s1"),
            "http://127.0.0.1:3000/api?api_key=REDACTED&session=REDACTED"
        );
        assert_eq!(
            sanitize_url("https://example.com/a?key=k&code=c&sig=s&auth=a"),
            "https://example.com/a?key=REDACTED&code=REDACTED&sig=REDACTED&auth=REDACTED"
        );
        assert_eq!(
            sanitize_url("https://example.com/a?monkey=1&filter=on"),
            "https://example.com/a?monkey=1&filter=on"
        );
        assert_eq!(sanitize_url("data:text/plain,secret"), "data:[omitted]");
        assert_eq!(sanitize_url("  "), "");
        let long = format!("https://example.com/{}", "a".repeat(5000));
        let clipped = sanitize_url(&long);
        assert_eq!(clipped.chars().count(), MAX_URL_CHARS);
        assert!(clipped.ends_with('…'));
        // Unparseable URLs still get loose credential/token redaction.
        let loose = sanitize_url("https://user:pw@example.com/x?token=abc#frag");
        assert!(!loose.contains("user:pw"), "{loose}");
        assert!(!loose.contains("abc"), "{loose}");
        assert!(!loose.contains("frag"), "{loose}");
    }

    #[test]
    fn project_urls_before_clipping_and_reject_nested_encoded_and_opaque_data() {
        for input in [
            "https://fixture.invalid/path?%74oken=fixture-canary",
            "https://fixture.invalid/path?%2574oken=fixture-canary",
            "https://fixture.invalid/path?api%255Fkey=fixture-canary",
            "https://fixture.invalid/path?redirect=https%3A%2F%2Fexample.invalid%2F%3Ffoo%3Dfixture-canary",
            "https://fixture.invalid/path?other=foo%26token%3Dfixture-canary",
            "https://fixture.invalid/path%253Fname%253Dfixture-canary",
            "https://fixture.invalid/path%3Fname%3Dfixture-canary",
            "https://fixture.invalid/token=fixture-canary",
            "https://user:fixture-canary@fixture.invalid/path#fixture-canary",
            "https://user:fixture-canary@[broken/",
            "https%3A%2F%2Fuser%3Afixture-canary%40fixture.invalid",
            "wss://user:fixture-canary@fixture.invalid/socket?sid=fixture-canary",
            "blob:https://fixture.invalid/fixture-canary",
            "data:text/plain,fixture-canary",
            "javascript:fixture-canary",
            "file:///tmp/fixture-canary",
            "mailto:fixture-canary@fixture.invalid",
            "app-test:fixture-canary",
            "//user:fixture-canary@fixture.invalid/path",
        ] {
            let projected = sanitize_url(input);
            assert!(!projected.contains("fixture-canary"), "{projected}");
            assert!(!page_address(input).contains("fixture-canary"));
            assert_eq!(projected, sanitize_url(&projected));
        }
        assert_eq!(
            page_address("https://fixture.invalid/app?custom=private#fragment"),
            "https://fixture.invalid/app"
        );
        assert_eq!(
            page_address("http://localhost:5173/路径"),
            "http://localhost:5173/%E8%B7%AF%E5%BE%84"
        );
        assert_eq!(page_address("about:blank"), "about:blank");
        assert_eq!(
            sanitize_url("https://fixture.invalid/?q=plain&page=2&jwt=opaque"),
            "https://fixture.invalid/?q=plain&page=2&jwt=REDACTED"
        );
        assert_eq!(sanitize_url(&"x".repeat(70_000)), OMITTED_URL);
    }

    #[test]
    fn private_addresses_in_titles_console_stacks_and_network_errors_are_omitted() {
        let address =
            "https://user:fixture-canary@fixture.invalid/path?token=fixture-canary#fixture-canary";
        let payload = json!({
            "available":true,
            "pageTitle":format!("Fixture • {address}"),
            "pageUrl":address,
            "entries":[
              {"level":"error","source":address,"text":format!("Error {address}"),"stack":format!("Trace\n at request ({address}:24)")},
              {"kind":"fetch","method":"GET","url":address,"status":0,"error":format!("Failed to load {address}")},
            ]
        });
        let console = parse_console_diagnostics(
            &payload,
            "tab",
            &ConsoleQuery::new(None, None, None).expect("query"),
        );
        let network = parse_network_diagnostics(
            &payload,
            "tab",
            &NetworkQuery::new(None, None, None, None, None).expect("query"),
        );
        assert!(console.title.starts_with("Fixture"));
        assert_eq!(console.entries.len(), 1);
        assert_eq!(network.entries.len(), 1);
        assert!(console.entries[0]
            .stack
            .as_deref()
            .is_some_and(|value| value.starts_with("Trace")));
        assert!(network.entries[0]
            .error
            .as_deref()
            .is_some_and(|value| value.starts_with("Failed")));
        for data in [
            serde_json::to_string(&network).expect("network"),
            serde_json::to_string(&console).expect("console"),
        ] {
            assert!(!data.contains("fixture-canary"));
            assert!(data.contains("token=REDACTED"));
        }
    }

    #[test]
    fn sanitize_text_escapes_controls_caps_and_normalizes_newlines() {
        let text = sanitize_text("a\u{0}b\u{1b}[31m\r\nc\rd\te", MAX_CONSOLE_TEXT_CHARS);
        assert_eq!(text, "a\\u0000b\\u001b[31m\nc\nd\te");
        assert!(!text.contains('\u{0}'));
        assert!(!text.contains('\u{1b}'));
        let line = sanitize_text("x\u{2028}y\u{2029}z\u{7f}", 100);
        assert!(line.contains("\\u2028") && line.contains("\\u2029") && line.contains("\\u007f"));
        let capped = sanitize_text(&"y".repeat(5000), 100);
        assert_eq!(capped.chars().count(), 100);
        assert!(capped.ends_with('…'));
        assert_eq!(sanitize_text("", 100), "");
        // A multi-byte character at the boundary does not panic or split.
        let unicode = sanitize_text(&"é".repeat(50), 10);
        assert_eq!(unicode.chars().count(), 10);
        assert!(unicode.ends_with('…'));
    }

    #[test]
    fn console_payload_parses_entries_and_drops_malformed_ones() {
        let payload = json!({
            "available": true,
            "pageUrl": "https://user:pw@example.com/app?token=secret#frag",
            "pageTitle": "Fixture",
            "total": 5,
            "matched": 5,
            "errors": 2,
            "dropped": 3,
            "entries": [
                {"id": "c1", "seq": 1, "level": "log", "text": "hello", "timestamp": 1700000000000u64},
                {"id": "c2", "seq": 2, "level": "error", "text": "bad\u{0000}thing", "timestamp": 1700000000001u64, "stack": "Error: bad\n at x", "source": "https://example.com/app.js", "line": 10, "column": 4},
                {"id": "c3", "seq": 3, "level": "exception", "text": "Uncaught Error: boom", "timestamp": 1700000000002u64, "source": "https://u:p@example.com/app.js?token=zzz", "line": 12},
                {"id": "c4", "seq": 4, "level": "verbose", "text": "unknown level"},
                {"id": "c5", "seq": 5, "level": "error"},
                "not an object",
                {"level": "info", "text": "no id"}
            ]
        });
        let result = parse_console_diagnostics(&payload, "tab_1", &console_query(None, None));
        assert!(result.instrumented);
        assert_eq!(result.tab_id, "tab_1");
        assert_eq!(result.url, "https://example.com/app?token=REDACTED");
        assert_eq!(result.title, "Fixture");
        assert_eq!(result.total, 5);
        assert_eq!(result.matched, 5);
        assert_eq!(result.returned, 5);
        // The reported errors count (2) is raised to the real parsed count (3:
        // an error, an exception, and an error entry without text).
        assert_eq!(result.errors, 3);
        assert_eq!(result.dropped, 3);
        assert!(!result.truncated);
        assert_eq!(result.entries.len(), 5);
        assert_eq!(result.entries[0].level, "log");
        assert_eq!(result.entries[0].text, "hello");
        assert_eq!(result.entries[1].level, "error");
        assert_eq!(result.entries[1].text, "bad\\u0000thing");
        assert!(result.entries[1]
            .stack
            .as_deref()
            .is_some_and(|s| s.contains("Error: bad")));
        assert_eq!(
            result.entries[1].source.as_deref(),
            Some("https://example.com/app.js")
        );
        assert_eq!(result.entries[1].line, Some(10));
        assert_eq!(result.entries[1].column, Some(4));
        assert_eq!(result.entries[2].level, "exception");
        assert_eq!(
            result.entries[2].source.as_deref(),
            Some("https://example.com/app.js?token=REDACTED")
        );
        // Entry with no text/id: empty text, generated id from its position.
        assert_eq!(result.entries[3].id, "c5");
        assert_eq!(result.entries[3].text, "");
        assert!(result.entries[3].source.is_none());
        assert!(result.entries[3].stack.is_none());
        // Missing id gets a safe generated one.
        assert_eq!(result.entries[4].id, "c7");
        assert_eq!(result.entries[4].level, "info");
    }

    #[test]
    fn console_payload_enforces_limit_level_filter_and_bounds() {
        let entries: Vec<Value> = (0..10)
            .map(|index| {
                json!({
                    "id": format!("c{index}"),
                    "seq": index,
                    "level": if index % 3 == 0 { "error" } else { "log" },
                    "text": format!("entry {index}"),
                    "timestamp": 1_700_000_000_000u64 + index,
                })
            })
            .collect();
        let payload = json!({
            "available": true,
            "total": 10,
            "matched": 10,
            "errors": 4,
            "dropped": 0,
            "entries": entries,
        });
        let limited = parse_console_diagnostics(&payload, "tab_1", &console_query(Some(3), None));
        assert_eq!(limited.returned, 3);
        assert_eq!(limited.matched, 10);
        assert!(limited.truncated);
        assert_eq!(
            limited
                .entries
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            vec!["entry 7", "entry 8", "entry 9"]
        );
        let errors =
            parse_console_diagnostics(&payload, "tab_1", &console_query(Some(400), Some("error")));
        assert_eq!(errors.returned, 4);
        assert_eq!(errors.matched, 10);
        assert!(errors.entries.iter().all(|e| e.level == "error"));
        assert_eq!(errors.errors, 4);
        // Host re-applies the level filter even when the page ignored it.
        let tampered =
            parse_console_diagnostics(&payload, "tab_1", &console_query(Some(2), Some("error")));
        assert_eq!(tampered.returned, 2);
        assert_eq!(
            tampered
                .entries
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            vec!["entry 6", "entry 9"]
        );
        assert!(tampered.truncated);
    }

    #[test]
    fn console_payload_is_bounded_against_hostile_values() {
        let payload = json!({
            "available": true,
            "total": 999_999,
            "matched": 999_999,
            "errors": 999_999,
            "dropped": 999_999_999u64,
            "entries": [{
                "id": "bad id <>\"'",
                "seq": -5,
                "level": "error",
                "text": "x".repeat(100_000),
                "timestamp": u64::MAX,
                "stack": "s".repeat(100_000),
                "source": format!("https://example.com/{}?token=abc", "a".repeat(10_000)),
                "line": 999_999_999_999u64,
                "column": 0,
            }]
        });
        let result = parse_console_diagnostics(&payload, "tab_1", &console_query(Some(400), None));
        assert_eq!(result.total, MAX_CONSOLE_ENTRIES);
        assert_eq!(result.matched, MAX_CONSOLE_ENTRIES);
        assert_eq!(result.errors, MAX_CONSOLE_ENTRIES);
        assert_eq!(result.dropped, MAX_DROPPED_REPORTED);
        let entry = &result.entries[0];
        assert_eq!(entry.text.chars().count(), MAX_CONSOLE_TEXT_CHARS);
        assert_eq!(
            entry.stack.as_deref().map(|s| s.chars().count()),
            Some(MAX_STACK_CHARS)
        );
        assert!(entry
            .source
            .as_deref()
            .is_some_and(|s| s.chars().count() <= MAX_SOURCE_CHARS && !s.contains("abc")));
        assert_eq!(entry.timestamp, MAX_TIMESTAMP_MS);
        assert_eq!(entry.line, Some(u32::MAX));
        assert_eq!(entry.column, None);
        assert_eq!(entry.id, "badid");
    }

    #[test]
    fn malformed_console_payloads_yield_clean_empty_results() {
        for payload in [
            json!(null),
            json!("nope"),
            json!([1, 2, 3]),
            json!({"available": false}),
        ] {
            let result = parse_console_diagnostics(&payload, "tab_1", &console_query(None, None));
            assert!(result.entries.is_empty());
            assert_eq!(result.total, 0);
            assert_eq!(result.returned, 0);
            assert!(!result.truncated);
        }
        let unavailable = parse_console_diagnostics(
            &json!({"available": false}),
            "tab_1",
            &console_query(None, None),
        );
        assert!(!unavailable.instrumented);
        let corrupt = parse_console_diagnostics(
            &json!({"entries": "not-an-array"}),
            "tab_1",
            &console_query(None, None),
        );
        assert!(corrupt.entries.is_empty());
        assert!(corrupt.instrumented);
    }

    #[test]
    fn console_clear_payload_reports_removed_count_and_empty_state() {
        let payload = json!({
            "available": true,
            "cleared": 7,
            "total": 0,
            "entries": [],
            "pageUrl": "https://example.com/",
            "pageTitle": "Example"
        });
        let query = ConsoleQuery {
            clear: true,
            limit: 100,
            level: None,
        };
        let result = parse_console_diagnostics(&payload, "tab_1", &query);
        assert_eq!(result.cleared, Some(7));
        assert_eq!(result.total, 0);
        assert!(result.entries.is_empty());
        assert_eq!(result.url, "https://example.com/");
        // A hostile cleared count is clamped to the ring capacity.
        let huge = parse_console_diagnostics(
            &json!({"available": true, "cleared": 10_000_000}),
            "tab_1",
            &query,
        );
        assert_eq!(huge.cleared, Some(MAX_CONSOLE_ENTRIES));
    }

    #[test]
    fn network_payload_parses_filters_and_recomputes_ok() {
        let payload = json!({
            "available": true,
            "pageUrl": "http://127.0.0.1:3000/",
            "pageTitle": "Fixture",
            "total": 6,
            "matched": 6,
            "errors": 3,
            "dropped": 1,
            "entries": [
                {"id": "n1", "seq": 1, "kind": "fetch", "method": "get", "url": "http://127.0.0.1:3000/api?token=abc", "status": 200, "ok": false, "durationMs": 12, "sizeBytes": 34, "startedAt": 1700000000000u64, "pending": false},
                {"id": "n2", "seq": 2, "kind": "xhr", "method": "POST", "url": "http://127.0.0.1:3000/missing", "status": 404, "ok": true, "durationMs": 5, "sizeBytes": 12, "startedAt": 1700000000001u64, "pending": false},
                {"id": "n3", "seq": 3, "kind": "fetch", "method": "GET", "url": "http://127.0.0.1:3000/reset", "status": 0, "ok": false, "durationMs": 3, "sizeBytes": 0, "startedAt": 1700000000002u64, "pending": false, "error": "TypeError: Failed to fetch"},
                {"id": "n4", "seq": 4, "kind": "fetch", "method": "GET", "url": "http://127.0.0.1:3000/slow", "status": 0, "ok": false, "durationMs": 0, "sizeBytes": 0, "startedAt": 1700000000003u64, "pending": true},
                {"id": "n5", "seq": 5, "kind": "resource", "method": "GET", "url": "http://127.0.0.1:3000/missing.png", "status": 0, "ok": false, "durationMs": 0, "sizeBytes": 0, "startedAt": 1700000000004u64, "pending": false, "error": "Resource failed to load (image)", "resourceType": "image"},
                {"id": "n6", "seq": 6, "kind": "websocket", "method": "GET", "url": "ws://127.0.0.1:3000/", "status": 101},
                {"id": "n7", "seq": 7, "kind": "fetch", "method": "GET", "url": ""}
            ]
        });
        let result = parse_network_diagnostics(&payload, "tab_1", &network_query(None, false));
        assert!(result.instrumented);
        assert_eq!(result.url, "http://127.0.0.1:3000/");
        assert_eq!(result.total, 6);
        assert_eq!(result.matched, 6);
        assert_eq!(result.returned, 5);
        assert_eq!(result.errors, 3);
        assert_eq!(result.dropped, 1);
        assert_eq!(result.entries.len(), 5);
        let ok = &result.entries[0];
        assert_eq!(ok.kind, "fetch");
        assert_eq!(ok.method, "GET");
        assert_eq!(ok.url, "http://127.0.0.1:3000/api?token=REDACTED");
        assert_eq!(ok.status, 200);
        assert!(ok.ok, "host recomputes ok from the status");
        assert_eq!(ok.duration_ms, 12);
        assert_eq!(ok.size_bytes, 34);
        assert_eq!(ok.started_at, 1_700_000_000_000);
        assert!(!ok.pending);
        assert!(ok.error.is_none());
        let not_found = &result.entries[1];
        assert_eq!(not_found.status, 404);
        assert!(!not_found.ok, "host never trusts a page-claimed ok");
        assert_eq!(not_found.kind, "xhr");
        let failed = &result.entries[2];
        assert_eq!(failed.status, 0);
        assert_eq!(failed.error.as_deref(), Some("TypeError: Failed to fetch"));
        let pending = &result.entries[3];
        assert!(pending.pending);
        assert!(!pending.ok);
        let resource = &result.entries[4];
        assert_eq!(resource.kind, "resource");
        assert_eq!(resource.resource_type.as_deref(), Some("image"));
        assert!(resource
            .error
            .as_deref()
            .is_some_and(|e| e.contains("Resource failed")));

        let failed_only = parse_network_diagnostics(&payload, "tab_1", &network_query(None, true));
        assert_eq!(failed_only.returned, 3);
        assert_eq!(failed_only.matched, 6);
        assert!(failed_only.truncated);
        assert!(failed_only
            .entries
            .iter()
            .all(|entry| !entry.pending && !entry.ok));
        assert!(failed_only
            .entries
            .iter()
            .any(|entry| entry.kind == "resource"));
        assert!(!failed_only.entries.iter().any(|entry| entry.pending));

        let limited = parse_network_diagnostics(&payload, "tab_1", &network_query(Some(2), false));
        assert_eq!(limited.returned, 2);
        assert_eq!(limited.entries[0].id, "n4");
        assert_eq!(limited.entries[1].id, "n5");
        assert!(limited.truncated);
    }

    #[test]
    fn network_payload_is_bounded_against_hostile_values() {
        let payload = json!({
            "available": true,
            "total": 9_999,
            "matched": 9_999,
            "errors": 9_999,
            "dropped": 9_999_999u64,
            "entries": [{
                "id": "n<script>",
                "seq": 1,
                "kind": "FETCH",
                "method": "G\u{0000}ET<script>",
                "url": format!("https://u:p@example.com/{}?api_key=secret#x", "a".repeat(10_000)),
                "status": 5000,
                "ok": true,
                "durationMs": 9_999_999_999u64,
                "sizeBytes": 9_999_999_999u64,
                "startedAt": u64::MAX,
                "pending": false,
                "sizeCapped": true,
                "resourceType": "IMAGE<script>",
                "error": "e".repeat(5000),
            }]
        });
        let result = parse_network_diagnostics(&payload, "tab_1", &network_query(None, false));
        assert_eq!(result.total, MAX_NETWORK_ENTRIES);
        assert_eq!(result.matched, MAX_NETWORK_ENTRIES);
        assert_eq!(result.errors, MAX_NETWORK_ENTRIES);
        assert_eq!(result.dropped, MAX_DROPPED_REPORTED);
        let entry = &result.entries[0];
        assert_eq!(entry.kind, "fetch");
        assert_eq!(entry.method, "GETSCRIPT");
        assert_eq!(entry.status, 999);
        assert!(!entry.ok);
        assert_eq!(entry.duration_ms, MAX_DURATION_MS);
        assert_eq!(entry.size_bytes, MAX_SIZE_BYTES);
        assert_eq!(entry.started_at, MAX_TIMESTAMP_MS);
        assert_eq!(entry.id, "nscript");
        assert!(entry.url.chars().count() <= MAX_URL_CHARS);
        assert!(!entry.url.contains("secret"), "{}", entry.url);
        assert_eq!(
            entry.error.as_deref().map(|e| e.chars().count()),
            Some(MAX_ERROR_CHARS)
        );
        assert_eq!(entry.resource_type.as_deref(), Some("imagescript"));
        assert!(entry.size_capped);
    }

    #[test]
    fn malformed_network_payloads_yield_clean_empty_results() {
        for payload in [
            json!(null),
            json!(42),
            json!({"entries": 5}),
            json!({"available": false}),
        ] {
            let result = parse_network_diagnostics(&payload, "tab_1", &network_query(None, false));
            assert!(result.entries.is_empty());
            assert_eq!(result.total, 0);
            assert_eq!(result.returned, 0);
            assert!(!result.truncated);
        }
        let unavailable = parse_network_diagnostics(
            &json!({"available": false}),
            "tab_1",
            &network_query(None, false),
        );
        assert!(!unavailable.instrumented);
    }

    #[test]
    fn redact_body_snippet_redacts_json_keys_tokens_assignments_and_controls() {
        // Valid JSON: sensitive keys at any depth become `REDACTED`, ordinary
        // keys stay, and token-shaped strings are scrubbed too.
        let raw_json = json!({
            "token": "SEKRET-TOKEN",
            "ok": true,
            "nested": {
                "password": "hunter2",
                "api_key": "my-api-key",
                "cookie": "sid=abc123",
                "note": "Bearer abcdefghijklmnop",
                "safe": "visible",
            },
            "jwt": "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnop",
            "list": ["keep", {"client_secret": "shhh", "session_id": "sess-1"}],
        })
        .to_string();
        let (redacted, _) = redact_body_snippet(&raw_json, MAX_BODY_CHARS);
        for secret in [
            "SEKRET-TOKEN",
            "hunter2",
            "my-api-key",
            "sid=abc123",
            "abcdefghijklmnop",
            "shhh",
            "sess-1",
            "eyJhbGci",
        ] {
            assert!(!redacted.contains(secret), "{secret} leaked: {redacted}");
        }
        assert!(redacted.contains("\"ok\":true"), "{redacted}");
        assert!(redacted.contains("\"safe\":\"visible\""), "{redacted}");
        let parsed: Value = serde_json::from_str(&redacted).expect("redacted JSON stays valid");
        assert_eq!(parsed["token"], "REDACTED");
        assert_eq!(parsed["nested"]["password"], "REDACTED");
        assert_eq!(parsed["nested"]["api_key"], "REDACTED");
        assert_eq!(parsed["nested"]["cookie"], "REDACTED");
        assert_eq!(parsed["nested"]["note"], "Bearer REDACTED");
        assert_eq!(parsed["jwt"], "REDACTED");
        assert_eq!(parsed["list"][1]["client_secret"], "REDACTED");
        assert_eq!(parsed["list"][1]["session_id"], "REDACTED");

        // Truncated JSON (not parseable): key/value + token scanners still redact.
        let truncated_json = r#"{"token":"SEKRET","ok":true,"note":"ghp_abcdefghijklmnopqrstuvwxyz0123456789","list":[1,2"#;
        let (redacted, _) = redact_body_snippet(truncated_json, MAX_BODY_CHARS);
        assert!(!redacted.contains("SEKRET"), "{redacted}");
        assert!(!redacted.contains("ghp_"), "{redacted}");
        assert!(redacted.contains("REDACTED"), "{redacted}");
        assert!(redacted.contains("\"ok\":true"), "{redacted}");

        // Plain text: assignments, headers, Bearer/Basic and key prefixes.
        let text = "authorization: Bearer abcdefghijklmnop\n\
                    x-api-key: sk-abcdefghijklmnop1234\n\
                    token=SEKRET&ok=1\npassword: hunter2\n\
                    AWS AKIAABCDEFGHIJKLMNOP and eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijklmnop";
        let (redacted, _) = redact_body_snippet(text, MAX_BODY_CHARS);
        for secret in [
            "abc",
            "sk-abcdef",
            "SEKRET",
            "hunter2",
            "AKIAABCDEFGHIJKLMNOP",
            "eyJhbGci",
        ] {
            assert!(!redacted.contains(secret), "{secret} leaked: {redacted}");
        }
        assert!(redacted.contains("authorization: REDACTED"), "{redacted}");
        assert!(redacted.contains("x-api-key: REDACTED"), "{redacted}");
        assert!(redacted.contains("token=REDACTED&ok=1"), "{redacted}");
        assert!(redacted.contains("password: REDACTED"), "{redacted}");

        // ANSI escapes are stripped; remaining controls are escaped; CRLF normalized.
        let (redacted, _) = redact_body_snippet("a\u{0}b\u{1b}[31mred\r\nnext\rline\u{7f}", 200);
        assert!(!redacted.contains('\u{0}'));
        assert!(!redacted.contains('\u{1b}'));
        assert!(!redacted.contains('\u{7f}'));
        assert_eq!(redacted, "a\\u0000bred\nnext\nline\\u007f");

        // PEM private-key blocks are replaced wholesale.
        let pem = "before -----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAtopsecret\n-----END RSA PRIVATE KEY----- after";
        let (redacted, _) = redact_body_snippet(pem, 500);
        assert!(!redacted.contains("topsecret"), "{redacted}");
        assert!(redacted.contains("[REDACTED PRIVATE KEY]"), "{redacted}");
        assert!(
            redacted.starts_with("before ") && redacted.ends_with(" after"),
            "{redacted}"
        );

        // The page-side JSON walk is mirrored: non-string sensitive values too.
        let (redacted, _) = redact_body_snippet(r#"{"token":12345,"secret":true,"safe":0}"#, 500);
        assert!(!redacted.contains("12345"), "{redacted}");
        assert!(!redacted.contains("true"), "{redacted}");
        assert!(redacted.contains("\"safe\":0"), "{redacted}");
    }

    #[test]
    fn redact_body_snippet_caps_chars_and_bytes_with_truncation() {
        let long = "x".repeat(5000);
        let (snippet, truncated) = redact_body_snippet(&long, MAX_BODY_CHARS);
        assert_eq!(snippet.chars().count(), MAX_BODY_CHARS);
        // 1,999 ASCII chars + a 3-byte ellipsis stays within the 2 KiB cap.
        assert_eq!(snippet.len(), MAX_BODY_CHARS - 1 + '…'.len_utf8());
        assert!(snippet.len() <= MAX_BODY_BYTES);
        assert!(snippet.ends_with('…'));
        assert!(truncated);

        // 2,000 two-byte chars would be 4,000 bytes: the 2 KiB cap wins.
        let unicode = "é".repeat(2000);
        let (snippet, truncated) = redact_body_snippet(&unicode, MAX_BODY_CHARS);
        assert!(snippet.len() <= MAX_BODY_BYTES, "{} bytes", snippet.len());
        assert!(snippet.chars().count() <= MAX_BODY_CHARS);
        assert!(snippet.ends_with('…'));
        assert!(truncated);
        assert!(snippet.chars().all(|ch| ch == 'é' || ch == '…'));

        // A small `max_body_chars` cap clips and marks truncation.
        let (snippet, truncated) = redact_body_snippet(&"y".repeat(500), 50);
        assert_eq!(snippet.chars().count(), 50);
        assert!(snippet.ends_with('…'));
        assert!(truncated);

        let (small, truncated) = redact_body_snippet("hello", MAX_BODY_CHARS);
        assert_eq!(small, "hello");
        assert!(!truncated);
        assert_eq!(
            redact_body_snippet("", MAX_BODY_CHARS),
            (String::new(), false)
        );
        assert_eq!(
            redact_body_snippet("\u{1b}[31m\u{1b}[0m", MAX_BODY_CHARS),
            (String::new(), false)
        );

        // Hostile oversized input is clipped before any expensive work and the
        // output is always re-capped/bounded.
        let hostile = format!(
            "{{\"token\":\"SEKRET\",\"pad\":\"{}\"}}",
            "z".repeat(100_000)
        );
        let (snippet, truncated) = redact_body_snippet(&hostile, MAX_BODY_CHARS);
        assert!(snippet.chars().count() <= MAX_BODY_CHARS);
        assert!(snippet.len() <= MAX_BODY_BYTES);
        assert!(truncated);
        assert!(!snippet.contains("SEKRET"), "{snippet}");
    }

    #[test]
    fn content_type_validation_accepts_only_text_like_essences() {
        assert_eq!(
            sanitize_content_type("Application/JSON; charset=utf-8").as_deref(),
            Some("application/json")
        );
        assert_eq!(
            sanitize_content_type("  text/plain ;charset=UTF-8").as_deref(),
            Some("text/plain")
        );
        assert_eq!(
            sanitize_content_type("application/problem+json").as_deref(),
            Some("application/problem+json")
        );
        assert_eq!(
            sanitize_content_type("image/png").as_deref(),
            Some("image/png")
        );
        for bad in [
            "",
            "   ",
            "json",
            "application/",
            "/json",
            "application/json<script>",
            "a/b/c",
        ] {
            assert!(
                sanitize_content_type(bad).is_none(),
                "{bad:?} -> {:?}",
                sanitize_content_type(bad)
            );
        }
        // The multiple-parameter header is split at the first ';' only.
        assert_eq!(
            sanitize_content_type("text/plain; charset=utf-8; extra").as_deref(),
            Some("text/plain")
        );
        let long = format!("text/{}", "a".repeat(200));
        assert!(sanitize_content_type(&long).is_none());

        for text_like in [
            "text/plain",
            "text/html",
            "text/csv",
            "application/json",
            "application/ld+json",
            "application/problem+json",
            "application/xml",
            "application/atom+xml",
            "application/javascript",
            "application/x-www-form-urlencoded",
        ] {
            assert!(is_text_like_content_type(text_like), "{text_like}");
        }
        for not_text in [
            "",
            "image/png",
            "video/mp4",
            "application/octet-stream",
            "application/pdf",
            "application/jsonp",
            "text/event-stream",
            "application/x-ndjson",
            "font/woff2",
        ] {
            assert!(!is_text_like_content_type(not_text), "{not_text}");
        }
        assert_eq!(
            sanitize_skip_reason(" TOO-LARGE ").as_deref(),
            Some("too-large")
        );
        assert_eq!(
            sanitize_skip_reason("not-text").as_deref(),
            Some("not-text")
        );
        assert_eq!(sanitize_skip_reason("because-i-said-so"), None);
        assert_eq!(sanitize_skip_reason(""), None);
    }

    #[test]
    fn network_payload_bodies_are_opt_in_revalidated_and_redacted() {
        let payload = json!({
            "available": true,
            "pageUrl": "http://127.0.0.1:3000/fixture",
            "pageTitle": "Fixture",
            "total": 7,
            "matched": 7,
            "errors": 1,
            "dropped": 0,
            "entries": [
                {
                    "id": "n1", "seq": 1, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/api/json", "status": 200, "ok": true,
                    "durationMs": 12, "sizeBytes": 42, "startedAt": 1700000000000u64,
                    "pending": false, "contentType": "Application/JSON; charset=utf-8",
                    "bodySnippet": "{\"token\":\"SEKRET\",\"ok\":true,\"note\":\"Bearer abcdefghijklmnop\"}",
                    "bodyTruncated": false, "bodyBytes": 62
                },
                {
                    "id": "n2", "seq": 2, "kind": "xhr", "method": "POST",
                    "url": "http://127.0.0.1:3000/api/text", "status": 200, "ok": true,
                    "durationMs": 8, "sizeBytes": 11, "startedAt": 1700000000010u64,
                    "pending": false, "contentType": "text/plain",
                    "bodySnippet": "hello world", "bodyTruncated": false, "bodyBytes": 11
                },
                {
                    "id": "n3", "seq": 3, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/pixel.png", "status": 200, "ok": true,
                    "durationMs": 2, "sizeBytes": 68, "startedAt": 1700000000020u64,
                    "pending": false, "contentType": "image/png",
                    "bodySnippet": "SMUGGLED-BINARY-SECRET", "bodyTruncated": false,
                    "bodyBytes": 68, "bodySkipped": "not-text"
                },
                {
                    "id": "n4", "seq": 4, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/huge.json", "status": 200, "ok": true,
                    "durationMs": 20, "sizeBytes": 900000, "startedAt": 1700000000030u64,
                    "pending": false, "contentType": "application/json",
                    "bodySkipped": "too-large"
                },
                {
                    "id": "n5", "seq": 5, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/no-content-type", "status": 200, "ok": true,
                    "durationMs": 3, "sizeBytes": 5, "startedAt": 1700000000040u64,
                    "pending": false, "bodySnippet": "NO-TYPE-SECRET"
                },
                {
                    "id": "n6", "seq": 6, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/stream", "status": 200, "ok": true,
                    "durationMs": 1, "sizeBytes": 0, "startedAt": 1700000000050u64,
                    "pending": false, "contentType": "text/event-stream",
                    "bodySkipped": "streaming"
                },
                {
                    "id": "n7", "seq": 7, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/failed", "status": 0, "ok": false,
                    "durationMs": 3, "sizeBytes": 0, "startedAt": 1700000000060u64,
                    "pending": false, "error": "TypeError: Failed to fetch",
                    "contentType": "text/plain",
                    "bodySkipped": "hacked-skip-reason", "bodyBytes": 18446744073709551615u64
                }
            ]
        });

        // Default (T76-compatible): body fields are NOT present at all.
        let plain = parse_network_diagnostics(&payload, "tab_1", &network_query(None, false));
        assert_eq!(plain.returned, 7);
        for entry in &plain.entries {
            assert!(entry.content_type.is_none(), "{entry:?}");
            assert!(entry.body_snippet.is_none(), "{entry:?}");
            assert!(!entry.body_truncated, "{entry:?}");
            assert_eq!(entry.body_bytes, 0, "{entry:?}");
            assert!(entry.body_skipped.is_none(), "{entry:?}");
        }
        let plain_json = serde_json::to_value(&plain).expect("serialize");
        for entry in plain_json["entries"].as_array().expect("entries") {
            for key in [
                "contentType",
                "bodySnippet",
                "bodyTruncated",
                "bodyBytes",
                "bodySkipped",
            ] {
                assert!(
                    entry.get(key).is_none(),
                    "default payload leaked {key}: {entry}"
                );
            }
        }

        // Opt-in: text-like snippets kept (redacted/re-bounded), binary and
        // type-less snippets dropped even when the page smuggles them.
        let with_bodies =
            parse_network_diagnostics(&payload, "tab_1", &network_body_query(None, None));
        assert_eq!(with_bodies.returned, 7);
        let json_entry = &with_bodies.entries[0];
        assert_eq!(json_entry.content_type.as_deref(), Some("application/json"));
        let snippet = json_entry.body_snippet.as_deref().expect("json snippet");
        assert!(!snippet.contains("SEKRET"), "{snippet}");
        assert!(!snippet.contains("abcdefghijklmnop"), "{snippet}");
        assert!(snippet.contains("\"token\":\"REDACTED\""), "{snippet}");
        assert!(snippet.contains("\"ok\":true"), "{snippet}");
        assert!(snippet.contains("Bearer REDACTED"), "{snippet}");
        assert!(!json_entry.body_truncated);
        assert_eq!(json_entry.body_bytes, 62);
        assert!(json_entry.body_skipped.is_none());

        let text_entry = &with_bodies.entries[1];
        assert_eq!(text_entry.body_snippet.as_deref(), Some("hello world"));
        assert_eq!(text_entry.body_bytes, 11);
        assert_eq!(text_entry.content_type.as_deref(), Some("text/plain"));

        let binary = &with_bodies.entries[2];
        assert!(
            binary.body_snippet.is_none(),
            "binary snippet smuggled through"
        );
        assert_eq!(binary.body_skipped.as_deref(), Some("not-text"));
        assert_eq!(binary.content_type.as_deref(), Some("image/png"));

        let huge = &with_bodies.entries[3];
        assert!(huge.body_snippet.is_none());
        assert_eq!(huge.body_skipped.as_deref(), Some("too-large"));

        let no_type = &with_bodies.entries[4];
        assert!(
            no_type.body_snippet.is_none(),
            "missing content-type kept a snippet"
        );
        assert_eq!(no_type.body_skipped.as_deref(), Some("not-text"));

        let stream = &with_bodies.entries[5];
        assert!(stream.body_snippet.is_none());
        assert_eq!(stream.body_skipped.as_deref(), Some("streaming"));

        // Unknown skip reasons are dropped; hostile bodyBytes is never echoed.
        let failed = &with_bodies.entries[6];
        assert!(failed.body_snippet.is_none());
        assert_eq!(failed.body_skipped, None);
        assert_eq!(failed.body_bytes, 0);

        // Per-call max_body_chars cap: host truncates + marks bodyTruncated.
        let capped =
            parse_network_diagnostics(&payload, "tab_1", &network_body_query(None, Some(20)));
        let capped_snippet = capped.entries[0]
            .body_snippet
            .as_deref()
            .expect("capped snippet");
        assert_eq!(capped_snippet.chars().count(), 20);
        assert!(capped_snippet.ends_with('…'), "{capped_snippet}");
        assert!(capped.entries[0].body_truncated);

        // Page-claimed `bodyTruncated: true` survives; camelCase contract keys.
        let truncated_payload = json!({
            "available": true,
            "entries": [{
                "id": "n1", "seq": 1, "kind": "fetch", "method": "GET",
                "url": "http://127.0.0.1:3000/", "status": 200, "ok": true,
                "startedAt": 1u64, "pending": false, "contentType": "text/plain",
                "bodySnippet": "hello", "bodyTruncated": true, "bodyBytes": 2
            }]
        });
        let flagged =
            parse_network_diagnostics(&truncated_payload, "tab_1", &network_body_query(None, None));
        let value = serde_json::to_value(&flagged).expect("serialize");
        let entry = &value["entries"][0];
        assert_eq!(entry["bodySnippet"], "hello");
        assert_eq!(entry["bodyTruncated"], true);
        assert_eq!(entry["bodyBytes"], 2);
        assert_eq!(entry["contentType"], "text/plain");
        assert!(entry.get("bodySkipped").is_none());
    }

    #[test]
    fn result_json_uses_camel_case_contract_fields() {
        let entries = vec![
            json!({"id": "c1", "seq": 1, "level": "warn", "text": "careful", "timestamp": 1700000000000u64}),
        ];
        let payload = json!({"available": true, "total": 1, "matched": 1, "errors": 0, "dropped": 0, "entries": entries, "pageUrl": "https://example.com/", "pageTitle": "T"});
        let result = parse_console_diagnostics(&payload, "tab_abc", &console_query(None, None));
        let value = serde_json::to_value(&result).expect("serialize");
        let obj = value.as_object().expect("object");
        for key in [
            "kind",
            "tabId",
            "url",
            "title",
            "instrumented",
            "entries",
            "total",
            "matched",
            "returned",
            "errors",
            "dropped",
            "truncated",
        ] {
            assert!(obj.contains_key(key), "missing {key}: {value}");
        }
        assert!(
            !obj.contains_key("cleared"),
            "cleared is omitted unless set"
        );
        let entry = &obj["entries"][0];
        for key in ["id", "seq", "level", "text", "timestamp"] {
            assert!(entry.get(key).is_some(), "missing entry.{key}");
        }
        assert!(entry.get("stack").is_none());
    }

    fn ws_entry(id: &str, state: &str, status: u16) -> Value {
        json!({
            "id": id,
            "seq": 1,
            "kind": "websocket",
            "method": "POST",
            "url": "ws://user:pass@127.0.0.1:3000/socket?token=abc&room=1#frag",
            "status": status,
            "ok": false,
            "durationMs": 1200,
            "sizeBytes": 999,
            "startedAt": 1700000000000u64,
            "pending": true,
            "ws": {
                "state": state,
                "protocol": "chat",
                "sentMessages": 2,
                "receivedMessages": 3,
                "sentBytes": 17,
                "receivedBytes": 42,
                "closeCode": 1000,
                "closeReason": "bye"
            }
        })
    }

    #[test]
    fn websocket_entries_parse_state_counts_close_and_recompute_ok() {
        let mut open = ws_entry("w1", "open", 200);
        open["ok"] = json!(false);
        open["pending"] = json!(true);
        open["ws"]["closeCode"] = json!(0);
        open["ws"]["closeReason"] = json!("");
        let mut clean_closed = ws_entry("w2", "closed", 101);
        clean_closed["ok"] = json!(false);
        clean_closed["ws"]["closeCode"] = json!(1000);
        let mut errored = ws_entry("w3", "error", 101);
        errored["ok"] = json!(true);
        errored["error"] = json!("raw top-level secret must be ignored");
        errored["ws"]["error"] = json!("WebSocket error");
        errored["ws"]["closeCode"] = json!(1006);
        let mut failed = ws_entry("w4", "failed", 101);
        failed["ok"] = json!(true);
        failed["error"] = json!("TypeError: SECRET_WS_PAYLOAD");
        failed["ws"]["error"] = json!("WebSocket construction failed");
        failed["ws"]["closeCode"] = json!(0);
        let mut closing = ws_entry("w5", "closing", 101);
        closing["ws"]["closeCode"] = json!(0);
        let mut connecting = ws_entry("w6", "connecting", 101);
        connecting["ws"]["closeCode"] = json!(0);
        let missing_ws = json!({
            "id": "w7", "seq": 7, "kind": "websocket", "url": "ws://127.0.0.1:3000/x",
            "status": 101, "ok": false, "durationMs": 0, "sizeBytes": 0,
            "startedAt": 1700000000000u64, "pending": false
        });
        let bad_state = json!({
            "id": "w8", "seq": 8, "kind": "websocket", "url": "ws://127.0.0.1:3000/y",
            "status": 101, "ok": false, "durationMs": 0, "sizeBytes": 0,
            "startedAt": 1700000000000u64, "pending": false,
            "ws": { "state": "hijacked", "protocol": "", "sentMessages": 0,
                    "receivedMessages": 0, "sentBytes": 0, "receivedBytes": 0,
                    "closeCode": 0, "closeReason": "" }
        });
        let payload = json!({
            "available": true,
            "pageUrl": "http://127.0.0.1:3000/",
            "pageTitle": "WS fixture",
            "total": 8,
            "matched": 8,
            "errors": 0,
            "dropped": 0,
            "entries": [open, clean_closed, errored, failed, closing, connecting, missing_ws, bad_state]
        });
        let result = parse_network_diagnostics(&payload, "tab_1", &network_query(None, false));
        assert!(result.instrumented);
        assert_eq!(
            result.entries.len(),
            6,
            "missing/invalid ws metadata drops the entry"
        );
        assert_eq!(result.total, 8);
        assert_eq!(
            result.errors, 2,
            "only error/failed WS entries count as failed"
        );

        let open = &result.entries[0];
        assert_eq!(open.kind, "websocket");
        assert_eq!(open.method, "WS", "host normalizes WS method");
        assert_eq!(
            open.url, "ws://127.0.0.1:3000/socket?token=REDACTED&room=1",
            "WS URL uses the same T76 redaction"
        );
        assert_eq!(open.status, 101, "host forces 101 for an open WS");
        assert!(open.ok, "host recomputes ok from state/status");
        assert!(!open.pending);
        assert_eq!(
            open.size_bytes, 0,
            "WS payload bytes live in ws, not sizeBytes"
        );
        assert_eq!(open.duration_ms, 1200);
        let ws = open.ws.as_ref().expect("ws metadata");
        assert_eq!(ws.state, "open");
        assert_eq!(ws.protocol, "chat");
        assert_eq!(ws.sent_messages, 2);
        assert_eq!(ws.received_messages, 3);
        assert_eq!(ws.sent_bytes, 17);
        assert_eq!(ws.received_bytes, 42);
        assert_eq!(ws.close_code, 0);
        assert_eq!(ws.close_reason, "");
        assert!(ws.error.is_none());
        assert!(open.error.is_none());

        let closed = &result.entries[1];
        assert_eq!(closed.status, 101);
        assert!(closed.ok);
        assert!(!closed.pending);
        assert_eq!(
            closed.ws.as_ref().map(|ws| ws.state.as_str()),
            Some("closed")
        );
        assert_eq!(closed.ws.as_ref().map(|ws| ws.close_code), Some(1000));
        assert_eq!(
            closed.ws.as_ref().map(|ws| ws.close_reason.as_str()),
            Some("bye")
        );

        let error = &result.entries[2];
        assert_eq!(
            error.status, 101,
            "an error after open keeps the 101 handshake"
        );
        assert!(!error.ok);
        assert!(!error.pending);
        assert_eq!(error.error.as_deref(), Some("WebSocket error"));
        assert_eq!(
            error.ws.as_ref().and_then(|ws| ws.error.as_deref()),
            Some("WebSocket error")
        );
        assert_eq!(error.ws.as_ref().map(|ws| ws.close_code), Some(1006));
        assert!(!serde_json::to_string(error)
            .expect("json")
            .contains("raw top-level secret"));

        let failed = &result.entries[3];
        assert_eq!(failed.status, 0);
        assert!(!failed.ok);
        assert_eq!(
            failed.error.as_deref(),
            Some("WebSocket construction failed")
        );
        let failed_json = serde_json::to_string(failed).expect("json");
        assert!(!failed_json.contains("SECRET_WS_PAYLOAD"));

        let closing = &result.entries[4];
        assert_eq!(closing.status, 101);
        assert!(closing.pending, "closing is still in flight");
        assert!(!closing.ok);
        let connecting = &result.entries[5];
        assert_eq!(connecting.status, 0);
        assert!(connecting.pending);
        assert!(!connecting.ok);

        // failed_only: error + failed only; connecting/closing/open/clean-closed excluded.
        let failed_only = parse_network_diagnostics(&payload, "tab_1", &network_query(None, true));
        assert_eq!(
            failed_only
                .entries
                .iter()
                .map(|entry| entry.id.as_str())
                .collect::<Vec<_>>(),
            vec!["w3", "w4"]
        );

        // JSON shape: ws is camelCase; non-WS entries never carry a ws key.
        let ws_json = serde_json::to_value(open).expect("json");
        for key in [
            "state",
            "protocol",
            "sentMessages",
            "receivedMessages",
            "sentBytes",
            "receivedBytes",
            "closeCode",
            "closeReason",
        ] {
            assert!(ws_json["ws"].get(key).is_some(), "missing ws.{key}");
        }
        assert!(ws_json.get("ws").is_some());
        let fetch_payload = json!({
            "available": true,
            "entries": [
                {"id": "n1", "seq": 1, "kind": "fetch", "method": "GET", "url": "http://127.0.0.1:3000/",
                 "status": 200, "ok": true, "durationMs": 1, "sizeBytes": 2,
                 "startedAt": 1700000000000u64, "pending": false}
            ]
        });
        let fetch = parse_network_diagnostics(&fetch_payload, "tab_1", &network_query(None, false));
        let fetch_json = serde_json::to_value(&fetch.entries[0]).expect("json");
        assert!(fetch_json.get("ws").is_none(), "non-WS entries omit ws");
    }

    #[test]
    fn websocket_values_are_bounded_sanitized_and_reject_smuggled_fields() {
        let long_reason = format!("control\u{0007}\n{}tail", "r".repeat(500));
        let long_protocol = format!("{}\n<b>", "p".repeat(100));
        let payload = json!({
            "available": true,
            "entries": [
                {
                    "id": "w1", "seq": 1, "kind": "websocket", "method": "POST",
                    "url": "ws://user:pass@127.0.0.1:3000/s?token=abc&x=1#frag",
                    "status": 999, "ok": true, "durationMs": u64::MAX,
                    "sizeBytes": u64::MAX, "startedAt": u64::MAX, "pending": false,
                    "error": "ignored raw error",
                    "resourceType": "image", "sizeCapped": true,
                    "contentType": "text/plain", "bodySnippet": "SECRET_WS_PAYLOAD",
                    "bodyTruncated": true, "bodyBytes": 18, "bodySkipped": "error",
                    "ws": {
                        "state": "closed",
                        "protocol": long_protocol,
                        "sentMessages": u64::MAX,
                        "receivedMessages": u64::MAX,
                        "sentBytes": u64::MAX,
                        "receivedBytes": u64::MAX,
                        "closeCode": u64::MAX,
                        "closeReason": long_reason,
                        "error": "raw error text that is not a generic label"
                    }
                },
                {
                    "id": "w2", "seq": 2, "kind": "websocket", "method": "WS",
                    "url": "ws://[",
                    "status": 200, "ok": true, "durationMs": 5, "sizeBytes": 0,
                    "startedAt": 1700000000000u64, "pending": false,
                    "ws": {
                        "state": "error", "protocol": 7, "sentMessages": "9",
                        "receivedMessages": -1, "sentBytes": 1.5, "receivedBytes": null,
                        "closeCode": -3, "closeReason": 9, "error": "SECRET_WS_PAYLOAD"
                    }
                },
                {
                    "id": "w3", "seq": 3, "kind": "websocket", "method": "WS",
                    "url": "ws://127.0.0.1:3000/x",
                    "status": 101, "ok": false, "durationMs": 5, "sizeBytes": 0,
                    "startedAt": 1700000000000u64, "pending": false,
                    "ws": "not-an-object"
                },
                {
                    "id": "w4", "seq": 4, "kind": "websocket", "method": "WS",
                    "url": "ws://127.0.0.1:3000/y",
                    "status": 0, "ok": false, "durationMs": 0, "sizeBytes": 0,
                    "startedAt": 1700000000000u64, "pending": false,
                    "ws": { "state": "failed" }
                }
            ]
        });
        let result = parse_network_diagnostics(&payload, "tab_1", &network_body_query(None, None));
        assert_eq!(result.entries.len(), 3, "non-object ws metadata is dropped");
        let bounded = &result.entries[0];
        assert_eq!(bounded.url, "ws://127.0.0.1:3000/s?token=REDACTED&x=1");
        assert_eq!(bounded.status, 101, "closed forces 101");
        assert!(bounded.ok);
        assert_eq!(bounded.duration_ms, MAX_DURATION_MS);
        assert_eq!(bounded.size_bytes, 0, "sizeBytes is forced to 0 for WS");
        assert!(bounded.resource_type.is_none());
        assert!(!bounded.size_capped);
        assert_eq!(bounded.started_at, MAX_TIMESTAMP_MS);
        assert!(
            bounded.error.is_none(),
            "non-generic ws.error and raw top-level error are dropped"
        );
        // include_bodies never applies to WS entries: no body/content-type fields.
        assert!(bounded.content_type.is_none());
        assert!(bounded.body_snippet.is_none());
        assert!(!bounded.body_truncated);
        assert_eq!(bounded.body_bytes, 0);
        assert!(bounded.body_skipped.is_none());
        let ws = bounded.ws.as_ref().expect("ws");
        assert_eq!(ws.protocol.len(), MAX_WS_PROTOCOL_CHARS);
        assert!(!ws.protocol.contains('\n'));
        assert!(!ws.protocol.contains('<'));
        assert_eq!(ws.sent_messages, MAX_WS_MESSAGES);
        assert_eq!(ws.received_messages, MAX_WS_MESSAGES);
        assert_eq!(ws.sent_bytes, MAX_SIZE_BYTES);
        assert_eq!(ws.received_bytes, MAX_SIZE_BYTES);
        assert_eq!(ws.close_code, MAX_WS_CLOSE_CODE);
        assert!(ws.close_reason.chars().count() <= MAX_WS_REASON_CHARS);
        assert!(ws.close_reason.ends_with('…'));
        assert!(!ws.close_reason.contains('\n'));
        assert!(ws.close_reason.contains("\\u0007"));
        assert!(ws.error.is_none());
        let serialized = serde_json::to_string(&result).expect("json");
        assert!(!serialized.contains("SECRET_WS_PAYLOAD"));

        // Malformed field types fall back to safe defaults (no panic).
        let fallback = &result.entries[1];
        assert_eq!(
            fallback.status, 0,
            "error with non-101 raw status normalizes to 0"
        );
        assert!(!fallback.ok);
        let ws = fallback.ws.as_ref().expect("ws");
        assert_eq!(ws.protocol, "");
        assert_eq!(ws.sent_messages, 0);
        assert_eq!(ws.received_messages, 0);
        assert_eq!(ws.sent_bytes, 0);
        assert_eq!(ws.received_bytes, 0);
        assert_eq!(ws.close_code, 0);
        assert_eq!(ws.close_reason, "");
        assert!(ws.error.is_none());
        assert!(fallback.error.is_none());

        // Minimal ws object: missing optional fields default safely.
        let minimal = &result.entries[2];
        assert_eq!(
            minimal.ws.as_ref().map(|ws| ws.state.as_str()),
            Some("failed")
        );
        assert_eq!(minimal.ws.as_ref().map(|ws| ws.sent_messages), Some(0));
    }
}
