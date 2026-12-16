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
//! Safe defaults for privacy: no request headers, cookies, auth tokens,
//! request bodies or response bodies are ever stored. A network entry keeps
//! only method, sanitized URL, status, timing, byte size (`Content-Length` or
//! a capped read of a cloned text/JSON response body that is discarded) and a
//! failure reason. URL userinfo is stripped, sensitive query values are
//! replaced with `REDACTED`, the fragment is dropped and `data:` URLs are
//! omitted. Console/exception text has control characters escaped and is
//! capped (2,000 chars; stack 1,500 chars).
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
pub const NETWORK_KINDS: [&str; 3] = ["fetch", "xhr", "resource"];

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

/// One fetch/XHR/resource-failure entry. No headers, cookies, request bodies
/// or response bodies are stored.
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
}

impl NetworkQuery {
    /// Validate tool/command arguments. `limit` must be `1..=MAX_NETWORK_ENTRIES`
    /// (default [`DEFAULT_NETWORK_LIMIT`]).
    pub fn new(
        clear: Option<bool>,
        limit: Option<i64>,
        failed_only: Option<bool>,
    ) -> Result<Self, String> {
        let clear = clear.unwrap_or(false);
        let limit = parse_limit(limit, DEFAULT_NETWORK_LIMIT, MAX_NETWORK_ENTRIES)?;
        Ok(Self {
            clear,
            limit,
            failed_only: failed_only.unwrap_or(false),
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
    matches!(lower.as_str(), "auth" | "key" | "code" | "sig")
}

fn strip_userinfo(base: &str) -> String {
    let Some((scheme, rest)) = base.split_once("://") else {
        return base.to_owned();
    };
    let (authority, tail) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, ""),
    };
    let authority = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };
    format!("{scheme}://{authority}{tail}")
}

fn redact_loose_url(raw: &str) -> String {
    let before_hash = raw.split('#').next().unwrap_or(raw);
    let (base, query) = match before_hash.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (before_hash, None),
    };
    let mut out = strip_userinfo(base);
    if let Some(query) = query {
        out.push('?');
        for (index, pair) in query.split('&').enumerate() {
            if index > 0 {
                out.push('&');
            }
            match pair.split_once('=') {
                Some((name, _value)) if is_sensitive_query_name(name) => {
                    out.push_str(name);
                    out.push_str("=REDACTED");
                }
                _ => out.push_str(pair),
            }
        }
    }
    out
}

/// Sanitize a page-supplied URL for display/storage: strip embedded
/// credentials, redact token-like query parameter values, drop the fragment,
/// omit `data:` URLs, and cap at [`MAX_URL_CHARS`]. Never executes or fetches
/// the URL; it is only ever rendered/printed as plain text.
pub fn sanitize_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed
        .get(..5)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("data:"))
    {
        return "data:[omitted]".to_owned();
    }
    let sanitized = match Url::parse(trimmed) {
        Ok(mut parsed) => {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            let pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(name, value)| {
                    if is_sensitive_query_name(&name) {
                        (name.into_owned(), "REDACTED".to_owned())
                    } else {
                        (name.into_owned(), value.into_owned())
                    }
                })
                .collect();
            if !pairs.is_empty() {
                parsed.query_pairs_mut().clear().extend_pairs(pairs);
            }
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => redact_loose_url(trimmed),
    };
    clip_chars(&sanitized, MAX_URL_CHARS)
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
    let text = sanitize_text(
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
        .map(|stack| sanitize_text(stack, MAX_STACK_CHARS))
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

fn parse_network_entry(value: &Value, index: usize) -> Option<NetworkEntry> {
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
    let method = sanitize_method(obj.get("method").and_then(Value::as_str).unwrap_or("GET"));
    let pending = obj.get("pending").and_then(Value::as_bool).unwrap_or(false);
    let status = obj
        .get("status")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(999) as u16;
    // Never trust the page's `ok`: recompute from the bounded status.
    let ok = !pending && (200..=299).contains(&status);
    let duration_ms = obj
        .get("durationMs")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(MAX_DURATION_MS);
    let size_bytes = obj
        .get("sizeBytes")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(MAX_SIZE_BYTES);
    let started_at = clamp_timestamp(obj.get("startedAt"));
    let seq = obj
        .get("seq")
        .and_then(Value::as_u64)
        .unwrap_or((index as u64).saturating_add(1));
    let id = sanitize_id(
        obj.get("id").and_then(Value::as_str).unwrap_or(""),
        format!("n{}", index.saturating_add(1)),
    );
    let error = obj
        .get("error")
        .and_then(Value::as_str)
        .map(|error| sanitize_text(error, MAX_ERROR_CHARS))
        .filter(|error| !error.is_empty());
    let resource_type = obj
        .get("resourceType")
        .and_then(Value::as_str)
        .and_then(sanitize_label);
    let size_capped = obj
        .get("sizeCapped")
        .and_then(Value::as_bool)
        .unwrap_or(false);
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
/// `limit` are re-applied here; `ok` is recomputed from the status.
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
                .filter_map(|(index, entry)| parse_network_entry(entry, index))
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
        .map(|title| sanitize_text(title, MAX_TITLE_CHARS))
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
        NetworkQuery::new(Some(false), limit, Some(failed_only)).expect("valid network query")
    }

    #[test]
    fn instrumentation_script_is_bounded_and_covers_console_network_and_resources() {
        // The script is embedded at compile time; keep it self-contained and
        // well under a size that would bloat every webview initialization.
        assert!(DIAGNOSTICS_INIT_SCRIPT.len() > 8_000);
        assert!(DIAGNOSTICS_INIT_SCRIPT.len() < 64_000);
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
        });
        assert!(network.contains("\"kind\":\"network\""));
        assert!(network.contains("\"failedOnly\":true"));
        assert!(network.contains("\"limit\":250"));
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
            NetworkQuery::new(None, None, None).expect("defaults"),
            NetworkQuery {
                clear: false,
                limit: DEFAULT_NETWORK_LIMIT,
                failed_only: false,
            }
        );
        assert_eq!(
            NetworkQuery::new(Some(false), Some(250), Some(true)).expect("valid"),
            NetworkQuery {
                clear: false,
                limit: 250,
                failed_only: true,
            }
        );
        for bad in [Some(0_i64), Some(-5), Some(251)] {
            let error = NetworkQuery::new(None, bad, None).expect_err("bad limit");
            assert!(error.contains("between 1 and 250"), "{error}");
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
}
