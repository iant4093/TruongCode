//! T88 — HAR 1.2 export for captured browser network diagnostics.
//!
//! The Diagnostics Network tab can export the current tab's captured network
//! ring buffer as a real HAR 1.2 JSON document (`export_browser_har` saves via
//! the native save dialog + an atomic `.har` write; `browser_har` returns the
//! same JSON for "Copy HAR"). This module is pure/purpose-built:
//!
//! * **HAR 1.2 schema** — `log.version: "1.2"`, `log.creator {name, version}`,
//!   one `pages[]` entry for the current tab (sanitized URL/title metadata),
//!   and one `entries[]` item per captured network request (fetch / XHR /
//!   failed subresource / WebSocket connection), oldest → newest. `request` has empty headers/cookies
//!   and `bodySize: -1`; `response.headers` carries at most a re-validated
//!   `content-type`; `response.content.text` is the redacted, bounded body
//!   snippet **only when one was captured** (with `_truncated`/`comment` when
//!   cut and `_bodySkipped` when skipped); failed entries keep `status: 0` plus
//!   an `_error` custom field. No request headers/cookies/auth/body and no
//!   response headers other than the safe content type are ever written.
//!   T94 WebSocket entries are written as a HAR request `GET` to the redacted
//!   `ws://`/`wss://` URL with response status 101 (0 when it never opened),
//!   `content.mimeType: "websocket"`, empty content, and T94 **summary-only**
//!   extension fields: `_resourceType: "websocket"` and `_webSocket: {state,
//!   protocol, sentMessages, receivedMessages, sentBytes, receivedBytes,
//!   closeCode, closeReason, error?}`. No frames, payloads, close frames or
//!   headers are included (there is no payload data to export).
//! * **Deterministic materialization** — timestamps are formatted from the
//!   captured epoch milliseconds (no wall-clock "now" is mixed in), so the same
//!   diagnostics always produce the same HAR bytes.
//! * **Safe file write** — only absolute `.har` paths (`.har` appended when the
//!   picker omitted an extension) whose parent already exists; the payload is
//!   validated as HAR 1.2 JSON, size-capped and written through a same-directory
//!   temp file + fsync + rename so an existing export is never truncated.
//!
//! The input is always a host-validated [`NetworkDiagnostics`] (the page never
//! supplies HAR JSON directly), so URLs/bodies are already sanitized and
//! redacted; this module does not re-fetch or read any page data itself.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use tauri::Url;
use tempfile::NamedTempFile;

use crate::browser_diag::{
    NetworkDiagnostics, NetworkEntry, MAX_NETWORK_ENTRIES, MAX_TIMESTAMP_MS,
};

/// HAR format version written to `log.version`.
pub const HAR_VERSION: &str = "1.2";
/// Maximum accepted HAR export payload (8 MiB); the ring is 250 entries x
/// ~2 KiB snippets, so this is a generous upper bound checked before disk I/O.
pub const MAX_HAR_EXPORT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum entries emitted into one HAR document (matches the network ring).
pub const MAX_HAR_ENTRIES: usize = MAX_NETWORK_ENTRIES;
/// The single synthetic page id used for the current tab.
pub const HAR_PAGE_ID: &str = "page_1";

/// Format Unix epoch milliseconds as an ISO 8601 UTC timestamp with
/// milliseconds and a `Z` suffix (`YYYY-MM-DDTHH:MM:SS.mmmZ`), clamped to the
/// same accepted timestamp ceiling as the diagnostics parser. Pure arithmetic
/// (Howard Hinnant's civil-from-days) — no wall clock and no new dependency.
pub fn format_har_timestamp(epoch_ms: u64) -> String {
    let ms = epoch_ms.min(MAX_TIMESTAMP_MS);
    let total_seconds = ms / 1000;
    let millis = ms % 1000;
    let days = (total_seconds / 86_400) as i64;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

/// Parse the sanitized URL's query pairs for HAR `request.queryString`.
/// Values are taken from the already-redacted URL, so token-like parameters
/// show `REDACTED` and no credentials/fragment exist here.
fn har_query_string(url: &str) -> Vec<Value> {
    let Ok(parsed) = Url::parse(url) else {
        return Vec::new();
    };
    parsed
        .query_pairs()
        .map(|(name, value)| json!({ "name": name.into_owned(), "value": value.into_owned() }))
        .collect()
}

fn har_entry(entry: &NetworkEntry) -> Value {
    let is_websocket = entry.kind == "websocket";
    let mut request = Map::new();
    // A WebSocket handshake is an HTTP GET; HAR's `method` stays standard.
    request.insert(
        "method".into(),
        json!(if is_websocket {
            "GET"
        } else {
            entry.method.as_str()
        }),
    );
    request.insert("url".into(), json!(entry.url));
    request.insert("httpVersion".into(), json!(""));
    request.insert("cookies".into(), json!([]));
    request.insert("headers".into(), json!([]));
    request.insert(
        "queryString".into(),
        Value::Array(har_query_string(&entry.url)),
    );
    request.insert("headersSize".into(), json!(-1));
    request.insert("bodySize".into(), json!(-1));

    let response_size = if is_websocket {
        0
    } else if entry.size_bytes > 0 {
        entry.size_bytes
    } else {
        entry.body_bytes
    };
    let mut response_headers = Vec::new();
    if let Some(content_type) = entry.content_type.as_deref() {
        // The host parser only accepts a `type/subtype` essence; never copy any
        // other response header (no set-cookie, auth, server, CORS, …).
        response_headers.push(json!({ "name": "content-type", "value": content_type }));
    }
    let mut content = Map::new();
    content.insert("size".into(), json!(response_size));
    content.insert(
        "mimeType".into(),
        json!(if is_websocket {
            "websocket".to_owned()
        } else {
            entry.content_type.clone().unwrap_or_default()
        }),
    );
    if let Some(snippet) = entry.body_snippet.as_deref() {
        content.insert("text".into(), json!(snippet));
        if entry.body_truncated {
            content.insert("_truncated".into(), json!(true));
            content.insert(
                "comment".into(),
                json!(
                    "Redacted response-body snippet truncated (2,000-char / 2 KiB limit); best-effort redaction only"
                ),
            );
        }
    } else if let Some(skip) = entry.body_skipped.as_deref() {
        content.insert("_bodySkipped".into(), json!(skip));
    }
    let mut response = Map::new();
    response.insert("status".into(), json!(entry.status));
    response.insert("statusText".into(), json!(""));
    response.insert("httpVersion".into(), json!(""));
    response.insert("cookies".into(), json!([]));
    response.insert("headers".into(), Value::Array(response_headers));
    response.insert("content".into(), Value::Object(content));
    response.insert("redirectURL".into(), json!(""));
    response.insert("headersSize".into(), json!(-1));
    response.insert("bodySize".into(), json!(response_size));

    let mut item = Map::new();
    item.insert("pageref".into(), json!(HAR_PAGE_ID));
    item.insert(
        "startedDateTime".into(),
        json!(format_har_timestamp(entry.started_at)),
    );
    item.insert("time".into(), json!(entry.duration_ms));
    item.insert("request".into(), Value::Object(request));
    item.insert("response".into(), Value::Object(response));
    item.insert("cache".into(), json!({}));
    item.insert(
        "timings".into(),
        json!({ "send": 0, "wait": entry.duration_ms, "receive": 0 }),
    );
    // Custom HAR fields (the spec reserves `_`-prefixed names). They keep the
    // diagnostics context that a standard HAR has no slot for.
    item.insert("_kind".into(), json!(entry.kind));
    if is_websocket {
        // T94: non-standard summary fields only — counts/bytes/state/close.
        // No frames or payloads are captured or emitted.
        item.insert("_resourceType".into(), json!("websocket"));
        if let Some(ws) = entry.ws.as_ref() {
            let mut summary = Map::new();
            summary.insert("state".into(), json!(ws.state));
            summary.insert("protocol".into(), json!(ws.protocol));
            summary.insert("sentMessages".into(), json!(ws.sent_messages));
            summary.insert("receivedMessages".into(), json!(ws.received_messages));
            summary.insert("sentBytes".into(), json!(ws.sent_bytes));
            summary.insert("receivedBytes".into(), json!(ws.received_bytes));
            summary.insert("closeCode".into(), json!(ws.close_code));
            summary.insert("closeReason".into(), json!(ws.close_reason));
            if let Some(error) = ws.error.as_deref() {
                summary.insert("error".into(), json!(error));
            }
            item.insert("_webSocket".into(), Value::Object(summary));
        }
    } else if let Some(resource_type) = entry.resource_type.as_deref() {
        item.insert("_resourceType".into(), json!(resource_type));
    }
    if entry.pending {
        item.insert("_pending".into(), json!(true));
    }
    if let Some(error) = entry.error.as_deref() {
        item.insert("_error".into(), json!(error));
    }
    if entry.size_capped {
        item.insert("_sizeCapped".into(), json!(true));
    }
    Value::Object(item)
}

/// Materialize a HAR 1.2 document from one tab's (already host-validated)
/// network diagnostics. Deterministic: timestamps come only from the captured
/// entries, and no wall-clock/random data is added. Console entries are never
/// included. `creator_version` is the app version (e.g. `CARGO_PKG_VERSION`).
pub fn build_har(diag: &NetworkDiagnostics, creator_version: &str) -> Value {
    let entries: Vec<&NetworkEntry> = diag.entries.iter().take(MAX_HAR_ENTRIES).collect();
    let page_started = entries
        .iter()
        .map(|entry| entry.started_at)
        .filter(|stamp| *stamp > 0)
        .min()
        .unwrap_or(0);
    let page_title = if !diag.title.is_empty() {
        diag.title.clone()
    } else if !diag.url.is_empty() {
        diag.url.clone()
    } else {
        "Untitled page".to_owned()
    };
    let page = json!({
        "id": HAR_PAGE_ID,
        "startedDateTime": format_har_timestamp(page_started),
        "title": page_title,
        "pageTimings": { "onContentLoad": -1, "onLoad": -1 },
        "_url": diag.url,
    });
    let har_entries: Vec<Value> = entries.iter().map(|entry| har_entry(entry)).collect();
    json!({
        "log": {
            "version": HAR_VERSION,
            "creator": { "name": "TruongCode", "version": creator_version },
            "pages": [page],
            "entries": har_entries,
        }
    })
}

/// Serialize [`build_har`] as pretty, deterministic JSON.
pub fn har_json(diag: &NetworkDiagnostics, creator_version: &str) -> Result<String, String> {
    let har = build_har(diag, creator_version);
    serde_json::to_string_pretty(&har)
        .map_err(|error| format!("Could not serialize the HAR export: {error}"))
}

/// Resolve and validate the user-selected HAR export path.
///
/// * The path must be absolute and name a file (no NUL, no trailing separator).
/// * A missing extension gets `.har` appended; `.har` (any case) is kept; any
///   other extension is rejected so an export never silently lands in a
///   non-HAR file.
/// * The final path must not be an existing directory or other non-file.
/// * The parent must already exist and be a directory.
pub fn resolve_har_export_path(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("Choose a file path for the HAR export.".to_owned());
    }
    if raw.contains('\0') {
        return Err("The HAR export path is invalid.".to_owned());
    }
    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err("Choose an absolute path for the HAR export.".to_owned());
    }
    if path.file_name().is_none() {
        return Err("Choose a file name for the HAR export.".to_owned());
    }
    let resolved = match path.extension() {
        Some(extension) if extension.eq_ignore_ascii_case("har") => path.to_path_buf(),
        Some(extension) if !extension.is_empty() => {
            return Err(format!(
                "Choose a .har file for the HAR export (got .{}).",
                extension.to_string_lossy()
            ));
        }
        _ => {
            let mut name = path.as_os_str().to_os_string();
            name.push(".har");
            PathBuf::from(name)
        }
    };
    match fs::metadata(&resolved) {
        Ok(metadata) if metadata.is_dir() => {
            return Err(format!(
                "Cannot save the HAR export to {}: that path is a directory.",
                resolved.display()
            ));
        }
        Ok(metadata) if !metadata.is_file() => {
            return Err(format!(
                "Cannot save the HAR export to {}: that path is not a regular file.",
                resolved.display()
            ));
        }
        Ok(_) | Err(_) => {}
    }
    let parent = resolved
        .parent()
        .ok_or_else(|| "Choose a file inside an existing folder for the HAR export.".to_owned())?;
    match fs::metadata(parent) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(format!(
                "Could not save the HAR export: {} is not a folder.",
                parent.display()
            ));
        }
        Err(_) => {
            return Err(format!(
                "Could not save the HAR export: the folder {} does not exist.",
                parent.display()
            ));
        }
    }
    Ok(resolved)
}

/// Validate `json` as a HAR 1.2 document, then atomically write it to
/// `raw_path` (see [`resolve_har_export_path`]). Returns the final path
/// actually written (`.har` appended when the selected path had no extension).
///
/// The destination is replaced by renaming a freshly written, fsynced temp
/// file in the same directory, so readers never observe a partial HAR and an
/// existing file survives a failed write untouched.
pub fn write_har_file(raw_path: &str, json: &str) -> Result<PathBuf, String> {
    write_har_file_guarded(raw_path, json, || Ok(()))
}

/// Stage privately without holding the browser lock. Check ownership
/// after the potentially slow sync, retaining the guard through replacement.
pub(crate) fn write_har_file_guarded<G>(
    raw_path: &str,
    json: &str,
    acquire: impl FnOnce() -> Result<G, String>,
) -> Result<PathBuf, String> {
    if json.trim().is_empty() {
        return Err("The HAR export is empty.".to_owned());
    }
    if json.len() > MAX_HAR_EXPORT_BYTES {
        return Err(format!(
            "The HAR export is too large to save ({} MiB limit).",
            MAX_HAR_EXPORT_BYTES / (1024 * 1024)
        ));
    }
    let parsed: Value =
        serde_json::from_str(json).map_err(|_| "The HAR export is not valid JSON.".to_owned())?;
    let version = parsed
        .get("log")
        .and_then(|log| log.get("version"))
        .and_then(Value::as_str);
    if version != Some(HAR_VERSION) {
        return Err("The HAR export is not a valid HAR 1.2 document.".to_owned());
    }
    if parsed
        .get("log")
        .and_then(|log| log.get("entries"))
        .and_then(Value::as_array)
        .is_none()
    {
        return Err("The HAR export is not a valid HAR 1.2 document.".to_owned());
    }
    let path = resolve_har_export_path(raw_path)?;
    let parent = path
        .parent()
        .ok_or_else(|| "Choose a file inside an existing folder for the HAR export.".to_owned())?;
    let mut temp =
        NamedTempFile::new_in(parent).map_err(|_| "Could not create the temporary HAR file.")?;
    temp.write_all(json.as_bytes())
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| "Could not write the temporary HAR file.")?;
    let _owner = acquire()?;
    temp.persist(&path)
        .map_err(|_| "Could not save the HAR export.")?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_diag::{parse_network_diagnostics, NetworkQuery, DEFAULT_NETWORK_LIMIT};

    fn query(include_bodies: bool) -> NetworkQuery {
        NetworkQuery::new(
            Some(false),
            Some(MAX_NETWORK_ENTRIES as i64),
            Some(false),
            Some(include_bodies),
            None,
        )
        .expect("valid query")
    }

    fn sample_diagnostics(include_bodies: bool) -> NetworkDiagnostics {
        let payload = json!({
            "available": true,
            "pageUrl": "http://127.0.0.1:3000/fixture?token=SECRET",
            "pageTitle": "T88 fixture",
            "entries": [
                {
                    "id": "n1", "seq": 1, "kind": "fetch", "method": "get",
                    "url": "http://127.0.0.1:3000/api/items?page=2&api_key=SEKRET#frag",
                    "status": 200, "ok": true, "durationMs": 42, "sizeBytes": 34,
                    "startedAt": 1700000000000u64, "pending": false,
                    "contentType": "application/json; charset=utf-8",
                    "bodySnippet": "{\"token\":\"SEKRET\",\"ok\":true,\"items\":[1,2]}",
                    "bodyTruncated": false, "bodyBytes": 36
                },
                {
                    "id": "n2", "seq": 2, "kind": "xhr", "method": "POST",
                    "url": "http://127.0.0.1:3000/api/form", "status": 400, "ok": false,
                    "durationMs": 9, "sizeBytes": 120, "startedAt": 1700000000500u64,
                    "pending": false, "contentType": "text/plain",
                    "bodySnippet": "bad request: token=SEKRET", "bodyTruncated": true,
                    "bodyBytes": 120, "error": "HTTP 400"
                },
                {
                    "id": "n3", "seq": 3, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/api/broken", "status": 0, "ok": false,
                    "durationMs": 3, "sizeBytes": 0, "startedAt": 1700000001000u64,
                    "pending": false, "error": "TypeError: Failed to fetch"
                },
                {
                    "id": "n4", "seq": 4, "kind": "resource", "method": "GET",
                    "url": "http://127.0.0.1:3000/missing.png", "status": 0, "ok": false,
                    "durationMs": 0, "sizeBytes": 0, "startedAt": 1700000001500u64,
                    "pending": false, "error": "Resource failed to load (image)",
                    "resourceType": "image", "contentType": "image/png",
                    "bodySkipped": "not-text"
                },
                {
                    "id": "n5", "seq": 5, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/api/pending", "status": 0, "ok": false,
                    "durationMs": 0, "sizeBytes": 0, "startedAt": 1700000002000u64,
                    "pending": true
                }
            ]
        });
        parse_network_diagnostics(&payload, "tab_1", &query(include_bodies))
    }

    #[test]
    fn iso_timestamps_are_utc_and_match_known_epoch_values() {
        assert_eq!(format_har_timestamp(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            format_har_timestamp(1_700_000_000_000),
            "2023-11-14T22:13:20.000Z"
        );
        assert_eq!(
            format_har_timestamp(1_700_000_000_123),
            "2023-11-14T22:13:20.123Z"
        );
        assert_eq!(
            format_har_timestamp(1_735_689_600_000),
            "2025-01-01T00:00:00.000Z"
        );
        // 2024-02-29 leap day, 23:59:59.999 UTC.
        assert_eq!(
            format_har_timestamp(1_709_251_199_999),
            "2024-02-29T23:59:59.999Z"
        );
        assert_eq!(
            format_har_timestamp(MAX_TIMESTAMP_MS),
            "2100-01-01T00:00:00.000Z"
        );
        // Hostile values clamp to the diagnostics timestamp ceiling.
        assert!(format_har_timestamp(u64::MAX).ends_with('Z'));
        assert_eq!(
            format_har_timestamp(MAX_TIMESTAMP_MS),
            format_har_timestamp(u64::MAX)
        );
    }

    #[test]
    fn har_document_has_version_creator_page_and_safe_request_response_fields() {
        let diag = sample_diagnostics(true);
        let har = build_har(&diag, "9.9.9");
        assert_eq!(har["log"]["version"], "1.2");
        assert_eq!(har["log"]["creator"]["name"], "TruongCode");
        assert_eq!(har["log"]["creator"]["version"], "9.9.9");
        let pages = har["log"]["pages"].as_array().expect("pages");
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0]["id"], HAR_PAGE_ID);
        assert_eq!(pages[0]["title"], "T88 fixture");
        assert_eq!(
            pages[0]["_url"],
            "http://127.0.0.1:3000/fixture?token=REDACTED"
        );
        assert_eq!(pages[0]["startedDateTime"], "2023-11-14T22:13:20.000Z");
        assert_eq!(pages[0]["pageTimings"]["onContentLoad"], -1);
        assert_eq!(pages[0]["pageTimings"]["onLoad"], -1);

        let entries = har["log"]["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 5);
        let first = &entries[0];
        assert_eq!(first["pageref"], HAR_PAGE_ID);
        assert_eq!(first["startedDateTime"], "2023-11-14T22:13:20.000Z");
        assert_eq!(first["time"], 42);
        assert_eq!(first["request"]["method"], "GET");
        assert_eq!(
            first["request"]["url"],
            "http://127.0.0.1:3000/api/items?page=2&api_key=REDACTED"
        );
        assert_eq!(first["request"]["httpVersion"], "");
        assert_eq!(first["request"]["cookies"], json!([]));
        assert_eq!(first["request"]["headers"], json!([]));
        assert_eq!(first["request"]["headersSize"], -1);
        assert_eq!(first["request"]["bodySize"], -1);
        assert_eq!(
            first["request"]["queryString"],
            json!([
                {"name": "page", "value": "2"},
                {"name": "api_key", "value": "REDACTED"}
            ])
        );
        assert_eq!(first["response"]["status"], 200);
        assert_eq!(first["response"]["statusText"], "");
        assert_eq!(first["response"]["httpVersion"], "");
        assert_eq!(first["response"]["cookies"], json!([]));
        assert_eq!(
            first["response"]["headers"],
            json!([{"name": "content-type", "value": "application/json"}])
        );
        assert_eq!(first["response"]["redirectURL"], "");
        assert_eq!(first["response"]["headersSize"], -1);
        assert_eq!(first["response"]["bodySize"], 34);
        assert_eq!(first["response"]["content"]["size"], 34);
        assert_eq!(first["response"]["content"]["mimeType"], "application/json");
        let text = first["response"]["content"]["text"]
            .as_str()
            .expect("snippet text");
        assert!(!text.contains("SEKRET"), "{text}");
        assert!(text.contains("\"ok\":true"), "{text}");
        assert!(text.contains("\"token\":\"REDACTED\""), "{text}");
        assert!(first["response"]["content"].get("_truncated").is_none());
        assert_eq!(first["cache"], json!({}));
        assert_eq!(
            first["timings"],
            json!({"send": 0, "wait": 42, "receive": 0})
        );
        assert_eq!(first["_kind"], "fetch");
        // No secret/credential/fragment may appear anywhere in the document.
        let serialized = serde_json::to_string(&har).expect("serialize");
        for secret in ["SEKRET", "SECRET", "#frag", "api_key=SEKRET"] {
            assert!(
                !serialized.contains(secret),
                "{secret} leaked: {serialized}"
            );
        }
        // No request body and no non-content-type response headers were added.
        for entry in entries {
            assert_eq!(entry["request"]["bodySize"], -1);
            assert_eq!(entry["request"]["headers"], json!([]));
            assert_eq!(entry["request"]["cookies"], json!([]));
            for header in entry["response"]["headers"].as_array().expect("headers") {
                assert_eq!(header["name"], "content-type");
            }
        }
    }

    #[test]
    fn har_entries_cover_failed_pending_truncated_and_skipped_bodies() {
        let diag = sample_diagnostics(true);
        let har = build_har(&diag, "0.1.91");
        let entries = har["log"]["entries"].as_array().expect("entries");

        // 400 with a redacted, truncated text snippet.
        let bad = &entries[1];
        assert_eq!(bad["response"]["status"], 400);
        let text = bad["response"]["content"]["text"].as_str().expect("text");
        assert!(!text.contains("SEKRET"), "{text}");
        assert!(text.contains("token=REDACTED"), "{text}");
        assert_eq!(bad["response"]["content"]["_truncated"], true);
        assert!(bad["response"]["content"]["comment"]
            .as_str()
            .is_some_and(|comment| comment.contains("truncated")));
        assert_eq!(bad["_kind"], "xhr");

        // Failed fetch: status 0 + `_error` custom field, no body text.
        let broken = &entries[2];
        assert_eq!(broken["response"]["status"], 0);
        assert_eq!(broken["_error"], "TypeError: Failed to fetch");
        assert!(broken["response"]["content"].get("text").is_none());
        assert_eq!(broken["response"]["content"]["size"], 0);
        assert_eq!(broken["response"]["bodySize"], 0);
        assert_eq!(broken["response"]["headers"], json!([]));

        // Failed subresource with a binary content type: no text, skip noted,
        // only the safe content-type header.
        let image = &entries[3];
        assert_eq!(image["_kind"], "resource");
        assert_eq!(image["_resourceType"], "image");
        assert_eq!(image["_error"], "Resource failed to load (image)");
        assert!(image["response"]["content"].get("text").is_none());
        assert_eq!(image["response"]["content"]["_bodySkipped"], "not-text");
        assert_eq!(
            image["response"]["headers"],
            json!([{"name": "content-type", "value": "image/png"}])
        );

        // Pending request: `_pending: true`, status 0, time/timings 0.
        let pending = &entries[4];
        assert_eq!(pending["_pending"], true);
        assert_eq!(pending["response"]["status"], 0);
        assert_eq!(pending["time"], 0);
        assert_eq!(pending["timings"]["wait"], 0);

        // Opening entries without body opt-in never fabricates body text.
        let plain = build_har(&sample_diagnostics(false), "0.1.91");
        for entry in plain["log"]["entries"].as_array().expect("entries") {
            assert!(
                entry["response"]["content"].get("text").is_none(),
                "body text appeared without include_bodies: {entry}"
            );
        }
    }

    #[test]
    fn har_is_deterministic_bounded_and_handles_empty_diagnostics() {
        let diag = sample_diagnostics(true);
        let first = har_json(&diag, "0.1.91").expect("har json");
        let second = har_json(&diag, "0.1.91").expect("har json");
        assert_eq!(first, second);
        let parsed: Value = serde_json::from_str(&first).expect("valid JSON");
        assert_eq!(parsed["log"]["version"], "1.2");
        assert!(
            first.starts_with("{\n  \"log\""),
            "{}",
            &first[..32.min(first.len())]
        );
        assert!(first.contains("\"name\": \"TruongCode\""));

        // Empty ring: a valid HAR with one page and zero entries, deterministic.
        let mut empty = diag.clone();
        empty.entries.clear();
        empty.url = "http://127.0.0.1:3000/".to_owned();
        empty.title = "Empty".to_owned();
        let har = build_har(&empty, "0.1.91");
        assert_eq!(har["log"]["entries"], json!([]));
        assert_eq!(har["log"]["pages"][0]["title"], "Empty");
        assert_eq!(
            har["log"]["pages"][0]["startedDateTime"],
            "1970-01-01T00:00:00.000Z"
        );
        assert_eq!(
            har_json(&empty, "0.1.91").expect("json"),
            har_json(&empty, "0.1.91").expect("json")
        );

        // Oversized in-memory diagnostics are capped to the ring size.
        let mut huge = diag.clone();
        let template = diag.entries[0].clone();
        huge.entries = vec![template; MAX_HAR_ENTRIES + 25];
        let capped = build_har(&huge, "0.1.91");
        assert_eq!(
            capped["log"]["entries"].as_array().map(Vec::len),
            Some(MAX_HAR_ENTRIES)
        );

        // Malformed URL/title never breaks materialization or leaks raw data.
        let mut odd = empty.clone();
        odd.url = "data:[omitted]".to_owned();
        odd.title = "".to_owned();
        let har = build_har(&odd, "0.1.91");
        assert_eq!(har["log"]["pages"][0]["title"], "data:[omitted]");
        assert_eq!(har["log"]["pages"][0]["_url"], "data:[omitted]");
    }

    #[test]
    fn har_export_path_validation_is_strict_and_requests_absolute_har_files() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path();

        // Missing extension appends `.har`; `.har`/`.HAR` are kept.
        let resolved = resolve_har_export_path(&root.join("capture").to_string_lossy())
            .expect("append extension");
        assert_eq!(
            resolved.file_name().and_then(|n| n.to_str()),
            Some("capture.har")
        );
        let upper = root.join("CAPTURE.HAR");
        assert_eq!(
            resolve_har_export_path(&upper.to_string_lossy()).expect("upper .HAR"),
            upper
        );
        let dir_target = root.join("folder.har");
        fs::create_dir(&dir_target).expect("create directory target");

        for (raw, needle) in [
            ("".to_owned(), "Choose a file path"),
            ("   ".to_owned(), "Choose a file path"),
            ("relative.har".to_owned(), "absolute path"),
            (
                root.join("capture.json").to_string_lossy().into_owned(),
                ".har file",
            ),
            (
                root.join("capture.txt").to_string_lossy().into_owned(),
                ".har file",
            ),
            (
                root.join("missing-folder")
                    .join("capture.har")
                    .to_string_lossy()
                    .into_owned(),
                "does not exist",
            ),
            (dir_target.to_string_lossy().into_owned(), "directory"),
            (
                format!("{}\0bad", root.join("x.har").to_string_lossy()),
                "invalid",
            ),
        ] {
            let error = resolve_har_export_path(&raw).expect_err("must reject");
            assert!(
                error.to_lowercase().contains(&needle.to_lowercase()),
                "{raw:?} -> {error}"
            );
        }
        assert!(resolve_har_export_path("/").is_err());
    }

    #[test]
    fn har_writer_validates_payload_writes_atomically_and_keeps_old_files_on_error() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let root = dir.path();
        let diag = sample_diagnostics(true);
        let har = har_json(&diag, "0.1.91").expect("har json");

        // No extension -> `.har` appended; contents round-trip as valid HAR.
        let target = root.join("capture");
        let saved = write_har_file(&target.to_string_lossy(), &har).expect("write har");
        assert_eq!(
            saved.file_name().and_then(|n| n.to_str()),
            Some("capture.har")
        );
        let read_back = fs::read_to_string(&saved).expect("read back");
        assert_eq!(read_back, har);
        let parsed: Value = serde_json::from_str(&read_back).expect("valid JSON");
        assert_eq!(parsed["log"]["version"], "1.2");
        assert!(root.read_dir().expect("read dir").all(|entry| !entry
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .contains(".tmp")));

        // Replacement is atomic and leaves no temp files.
        let mut replacement = diag.clone();
        replacement.title = "Replaced".to_owned();
        let second = har_json(&replacement, "0.1.91").expect("har json");
        let saved_again = write_har_file(&saved.to_string_lossy(), &second).expect("replace har");
        assert_eq!(saved_again, saved);
        assert_eq!(fs::read_to_string(&saved).expect("read back"), second);

        // Invalid payloads are rejected BEFORE touching an existing file.
        let before = fs::read_to_string(&saved).expect("read back");
        for (payload, needle) in [
            ("".to_owned(), "empty"),
            ("not json".to_owned(), "not valid JSON"),
            (
                json!({"log": {"version": "1.1", "entries": []}}).to_string(),
                "not a valid HAR 1.2",
            ),
            (
                json!({"log": {"version": "1.2"}}).to_string(),
                "not a valid HAR 1.2",
            ),
            (json!({"hello": "world"}).to_string(), "not a valid HAR 1.2"),
        ] {
            let error =
                write_har_file(&saved.to_string_lossy(), &payload).expect_err("bad payload");
            assert!(
                error.to_lowercase().contains(&needle.to_lowercase()),
                "{payload:?} -> {error}"
            );
        }
        assert_eq!(fs::read_to_string(&saved).expect("read back"), before);

        // Path and directory errors never write anything.
        let missing = root.join("nope").join("out.har");
        assert!(write_har_file(&missing.to_string_lossy(), &har).is_err());
        let directory_target = root.join("directory-target.har");
        fs::create_dir(&directory_target).expect("mkdir dir target");
        let directory_error =
            write_har_file(&directory_target.to_string_lossy(), &har).expect_err("dir");
        assert!(directory_error.contains("directory"));
        let foreign = root.join("out.json");
        assert!(write_har_file(&foreign.to_string_lossy(), &har).is_err());
        assert!(!foreign.exists());
    }

    #[test]
    fn page_replaced_during_staging_preserves_the_destination_and_removes_the_private_copy() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("reviewed.har");
        let json = har_json(&sample_diagnostics(true), "1.0.0").unwrap();
        fs::write(&path, "old content").unwrap();
        let error = write_har_file_guarded::<()>(&path.to_string_lossy(), &json, || {
            let staged = fs::read_dir(temp.path())
                .unwrap()
                .map(|file| file.unwrap().path())
                .find(|file| file != &path)
                .unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(&staged).unwrap().permissions().mode() & 0o077,
                    0
                );
            }
            assert_eq!(fs::read_to_string(&staged).unwrap(), json);
            assert_eq!(fs::read_to_string(&path).unwrap(), "old content");
            Err("Page changed.".into())
        })
        .unwrap_err();
        assert_eq!(error, "Page changed.");
        assert_eq!(fs::read_to_string(&path).unwrap(), "old content");
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 1);
        write_har_file_guarded(&path.to_string_lossy(), &json, || Ok(())).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), json);
    }

    #[test]
    fn har_default_limit_matches_network_ring_and_creator_version_is_wired() {
        // Default tool/command query limit is 100, but export must request the
        // whole ring so the HAR covers all captured requests.
        let default_query =
            NetworkQuery::new(None, None, None, Some(true), None).expect("default query");
        assert_eq!(default_query.limit, DEFAULT_NETWORK_LIMIT);
        assert_eq!(MAX_HAR_ENTRIES, MAX_NETWORK_ENTRIES);
        assert_eq!(HAR_VERSION, "1.2");
    }

    #[test]
    fn har_websocket_entries_use_summary_extension_and_never_payloads() {
        let payload = json!({
            "available": true,
            "pageUrl": "http://127.0.0.1:3000/ws-fixture",
            "pageTitle": "T94 WS fixture",
            "entries": [
                {
                    "id": "n1", "seq": 1, "kind": "fetch", "method": "GET",
                    "url": "http://127.0.0.1:3000/api/ok", "status": 200, "ok": true,
                    "durationMs": 12, "sizeBytes": 34, "startedAt": 1700000000000u64,
                    "pending": false
                },
                {
                    "id": "n2", "seq": 2, "kind": "websocket", "method": "WS",
                    "url": "ws://user:pass@127.0.0.1:3000/socket?token=abc&room=1#frag",
                    "status": 101, "ok": true, "durationMs": 1200, "sizeBytes": 0,
                    "startedAt": 1700000000100u64, "pending": false,
                    "ws": {"state": "open", "protocol": "chat", "sentMessages": 2,
                           "receivedMessages": 3, "sentBytes": 17, "receivedBytes": 42,
                           "closeCode": 0, "closeReason": ""}
                },
                {
                    "id": "n3", "seq": 3, "kind": "websocket", "method": "WS",
                    "url": "ws://127.0.0.1:3000/chat", "status": 101, "ok": true,
                    "durationMs": 2500, "sizeBytes": 0, "startedAt": 1700000000200u64,
                    "pending": false,
                    "ws": {"state": "closed", "protocol": "chat", "sentMessages": 1,
                           "receivedMessages": 0, "sentBytes": 5, "receivedBytes": 0,
                           "closeCode": 1000, "closeReason": "bye"}
                },
                {
                    "id": "n4", "seq": 4, "kind": "websocket", "method": "WS",
                    "url": "ws://127.0.0.1:3000/abnormal", "status": 101, "ok": false,
                    "durationMs": 300, "sizeBytes": 0, "startedAt": 1700000000300u64,
                    "pending": false,
                    "ws": {"state": "error", "protocol": "", "sentMessages": 0,
                           "receivedMessages": 0, "sentBytes": 0, "receivedBytes": 0,
                           "closeCode": 1006, "closeReason": "reset by peer",
                           "error": "WebSocket error"}
                },
                {
                    "id": "n5", "seq": 5, "kind": "websocket", "method": "WS",
                    "url": "ws://127.0.0.1:3000/bad?token=SECRET_WS_PAYLOAD",
                    "status": 0, "ok": false, "durationMs": 0, "sizeBytes": 0,
                    "startedAt": 1700000000400u64, "pending": false,
                    "contentType": "text/plain", "bodySnippet": "SECRET_WS_PAYLOAD",
                    "ws": {"state": "failed", "protocol": "", "sentMessages": 0,
                           "receivedMessages": 0, "sentBytes": 0, "receivedBytes": 0,
                           "closeCode": 0, "closeReason": "",
                           "error": "WebSocket construction failed"}
                }
            ]
        });
        let diag = parse_network_diagnostics(
            &payload,
            "tab_1",
            &NetworkQuery::new(None, Some(250), None, Some(true), None).expect("query"),
        );
        assert_eq!(diag.entries.len(), 5);
        let har = build_har(&diag, "0.1.92");
        assert_eq!(har["log"]["version"], "1.2");
        assert_eq!(har["log"]["creator"]["name"], "TruongCode");
        assert_eq!(har["log"]["creator"]["version"], "0.1.92");
        let entries = har["log"]["entries"].as_array().expect("entries");
        assert_eq!(entries.len(), 5);

        // Non-WS entry keeps the T88 shape: no `_webSocket`, standard method.
        let fetch = &entries[0];
        assert_eq!(fetch["_kind"], "fetch");
        assert!(fetch.get("_webSocket").is_none());
        assert_eq!(fetch["request"]["method"], "GET");
        assert_eq!(fetch["response"]["status"], 200);

        // Open WebSocket: HAR request is a standard GET; response 101 websocket.
        let open = &entries[1];
        assert_eq!(open["request"]["method"], "GET");
        assert_eq!(
            open["request"]["url"],
            "ws://127.0.0.1:3000/socket?token=REDACTED&room=1"
        );
        assert_eq!(open["request"]["headers"], json!([]));
        assert_eq!(open["request"]["cookies"], json!([]));
        assert_eq!(open["request"]["bodySize"], -1);
        assert_eq!(
            open["request"]["queryString"],
            json!([
                {"name": "token", "value": "REDACTED"},
                {"name": "room", "value": "1"}
            ])
        );
        assert_eq!(open["response"]["status"], 101);
        assert_eq!(open["response"]["headers"], json!([]));
        assert_eq!(open["response"]["content"]["mimeType"], "websocket");
        assert_eq!(open["response"]["content"]["size"], 0);
        assert_eq!(open["response"]["bodySize"], 0);
        assert!(open["response"]["content"].get("text").is_none());
        assert_eq!(open["_kind"], "websocket");
        assert_eq!(open["_resourceType"], "websocket");
        assert!(open.get("_error").is_none());
        let summary = open["_webSocket"].as_object().expect("_webSocket summary");
        assert_eq!(summary["state"], "open");
        assert_eq!(summary["protocol"], "chat");
        assert_eq!(summary["sentMessages"], 2);
        assert_eq!(summary["receivedMessages"], 3);
        assert_eq!(summary["sentBytes"], 17);
        assert_eq!(summary["receivedBytes"], 42);
        assert_eq!(summary["closeCode"], 0);
        assert_eq!(summary["closeReason"], "");
        assert!(summary.get("error").is_none());
        for forbidden in [
            "frames",
            "messages",
            "sentPayload",
            "receivedPayload",
            "data",
        ] {
            assert!(!summary.contains_key(forbidden), "unexpected {forbidden}");
        }
        assert_eq!(open["startedDateTime"], format_har_timestamp(1700000000100));
        assert_eq!(open["time"], 1200);
        assert_eq!(open["timings"]["wait"], 1200);

        // Cleanly closed WebSocket: close code/reason in the summary, no error.
        let closed = &entries[2];
        assert_eq!(closed["response"]["status"], 101);
        assert_eq!(closed["_webSocket"]["state"], "closed");
        assert_eq!(closed["_webSocket"]["closeCode"], 1000);
        assert_eq!(closed["_webSocket"]["closeReason"], "bye");
        assert!(closed.get("_error").is_none());

        // Abnormal close: HTTP status stays 101, `_error` carries the generic label.
        let abnormal = &entries[3];
        assert_eq!(abnormal["response"]["status"], 101);
        assert_eq!(abnormal["_webSocket"]["state"], "error");
        assert_eq!(abnormal["_webSocket"]["closeCode"], 1006);
        assert_eq!(abnormal["_webSocket"]["error"], "WebSocket error");
        assert_eq!(abnormal["_error"], "WebSocket error");

        // Failed construction: status 0, `_error`, summary state failed, URL redacted.
        let failed = &entries[4];
        assert_eq!(failed["request"]["method"], "GET");
        assert_eq!(
            failed["request"]["url"],
            "ws://127.0.0.1:3000/bad?token=REDACTED"
        );
        assert_eq!(failed["response"]["status"], 0);
        assert_eq!(failed["response"]["content"]["mimeType"], "websocket");
        assert_eq!(failed["_webSocket"]["state"], "failed");
        assert_eq!(failed["_error"], "WebSocket construction failed");
        assert_eq!(
            failed["_webSocket"]["error"],
            "WebSocket construction failed"
        );

        // No payloads anywhere in the serialized HAR; deterministic across builds.
        let json = har_json(&diag, "0.1.92").expect("har json");
        assert!(!json.contains("SECRET_WS_PAYLOAD"));
        assert!(!json.contains("user:pass"));
        assert!(!json.contains("token=abc"));
        assert!(!json.contains("_webSocketMessages"));
        assert_eq!(json, har_json(&diag, "0.1.92").expect("har json"));
        assert_eq!(har, build_har(&diag, "0.1.92"));
        // The HAR still validates as HAR 1.2 JSON through the writer's validation.
        let root = tempfile::tempdir().expect("tempdir");
        let saved = root.path().join("ws.har");
        let written = write_har_file(&saved.to_string_lossy(), &json).expect("write har");
        assert_eq!(written, saved);
        let persisted = fs::read_to_string(&saved).expect("read back");
        assert_eq!(persisted, json);
        assert!(!persisted.contains("SECRET_WS_PAYLOAD"));
    }
}
