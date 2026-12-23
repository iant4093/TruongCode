//! JSON-RPC 2.0 framing and LSP message conversion.
//!
//! LSP carries JSON-RPC messages over a byte stream using `Content-Length`
//! headers terminated by `\r\n\r\n`; the body is UTF-8 JSON of exactly that
//! byte length. [`FrameDecoder`] buffers arbitrary chunks (a frame may arrive
//! one byte at a time or several frames may be coalesced in one read).

use std::path::{Path, PathBuf};

use lsp_types::{
    DiagnosticSeverity as LspSeverity, InitializeResult, NumberOrString, PublishDiagnosticsParams,
    TextDocumentSyncCapability, TextDocumentSyncKind,
};
use opencode_core::lsp::{DiagnosticSeverity, LspDiagnostic};
use serde_json::{json, Value};

use super::uri::{canonical_key, file_uri_to_path, path_to_file_uri};

/// Maximum accepted `Content-Length`; a larger value is treated as a protocol
/// error instead of allocating unbounded memory.
const MAX_CONTENT_LENGTH: usize = 64 * 1024 * 1024;

const MAX_HEADER_LENGTH: usize = 16 * 1024;
const HEADER_TERMINATOR: &[u8] = b"\r\n\r\n";

/// A fatal problem with the `Content-Length` framing of a server stream.
#[derive(Debug, thiserror::Error)]
pub(crate) enum FramingError {
    #[error("invalid LSP header block")]
    InvalidHeader,
    #[error("LSP header block has no Content-Length header")]
    MissingContentLength,
    #[error("LSP Content-Length header is not a valid byte count")]
    InvalidContentLength,
    #[error("LSP message length {0} exceeds the maximum accepted size")]
    TooLarge(usize),
}

/// Incremental decoder for `Content-Length`-framed JSON-RPC messages.
pub(crate) struct FrameDecoder {
    buffer: Vec<u8>,
}

impl FrameDecoder {
    /// Create an empty decoder.
    pub(crate) fn new() -> Self {
        Self { buffer: Vec::new() }
    }

    /// Append bytes read from the server stream.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Return the next complete message body, `Ok(None)` when more bytes are
    /// needed, or an error when the framing is unrecoverable.
    pub(crate) fn next_frame(&mut self) -> Result<Option<Vec<u8>>, FramingError> {
        let Some(header_end) = self.buffer[..self
            .buffer
            .len()
            .min(MAX_HEADER_LENGTH + HEADER_TERMINATOR.len())]
            .windows(HEADER_TERMINATOR.len())
            .position(|window| window == HEADER_TERMINATOR)
        else {
            if self.buffer.len() >= MAX_HEADER_LENGTH + HEADER_TERMINATOR.len() {
                return Err(FramingError::InvalidHeader);
            }
            return Ok(None);
        };
        let header = std::str::from_utf8(&self.buffer[..header_end])
            .map_err(|_| FramingError::InvalidHeader)?;
        let mut content_length: Option<usize> = None;
        for line in header.split("\r\n") {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Some((name, value)) = line.split_once(':') else {
                return Err(FramingError::InvalidHeader);
            };
            if name.trim().eq_ignore_ascii_case("content-length") {
                let length = value
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| FramingError::InvalidContentLength)?;
                if content_length.replace(length).is_some() {
                    return Err(FramingError::InvalidHeader);
                }
            }
            // Other headers (`Content-Type`, ...) are tolerated and ignored.
        }
        let length = content_length.ok_or(FramingError::MissingContentLength)?;
        if length > MAX_CONTENT_LENGTH {
            return Err(FramingError::TooLarge(length));
        }
        let body_start = header_end + HEADER_TERMINATOR.len();
        let Some(frame_end) = body_start.checked_add(length) else {
            return Err(FramingError::TooLarge(length));
        };
        if self.buffer.len() < frame_end {
            return Ok(None);
        }
        let body = self.buffer[body_start..frame_end].to_vec();
        self.buffer.drain(..frame_end);
        Ok(Some(body))
    }
}

/// Encode one JSON-RPC message with a `Content-Length` header whose value is
/// the exact UTF-8 byte length of the serialized body.
pub(crate) fn encode_frame(value: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let body = serde_json::to_vec(value)?;
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let mut frame = Vec::with_capacity(header.len() + body.len());
    frame.extend_from_slice(header.as_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Build a JSON-RPC request; a `null` params value is omitted (LSP `void`).
pub(crate) fn request_message(id: i64, method: &str, params: Value) -> Value {
    if params.is_null() {
        json!({ "jsonrpc": "2.0", "id": id, "method": method })
    } else {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }
}

/// Build a JSON-RPC notification; a `null` params value is omitted (LSP `void`).
pub(crate) fn notification_message(method: &str, params: Value) -> Value {
    if params.is_null() {
        json!({ "jsonrpc": "2.0", "method": method })
    } else {
        json!({ "jsonrpc": "2.0", "method": method, "params": params })
    }
}

/// Build a successful JSON-RPC response to a server-initiated request.
pub(crate) fn response_message(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Build the `initialize` request params.
///
/// `rootUri` (and `workspaceFolders`) are derived from the configured root via
/// the same canonicalization + percent-encoding used for document URIs so the
/// two always agree. Client capabilities advertise publish-diagnostics support
/// and workspace folders, read-only navigation and no editing features.
pub(crate) fn initialize_params(root: Option<&Path>) -> Value {
    let root_key = root.map(canonical_key);
    let root_uri = root_key.as_deref().and_then(path_to_file_uri);
    let root_uri_value = match &root_uri {
        Some(uri) => Value::String(uri.as_str().to_owned()),
        None => Value::Null,
    };
    let root_path = match &root_key {
        Some(path) => Value::String(path.to_string_lossy().into_owned()),
        None => Value::Null,
    };
    let workspace_folders = match (&root_uri, &root_key) {
        (Some(uri), Some(path)) => json!([{
            "uri": uri.as_str(),
            "name": path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "workspace".to_owned()),
        }]),
        _ => Value::Null,
    };
    json!({
        "processId": std::process::id(),
        "clientInfo": {
            "name": "opencode-rs",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "rootUri": root_uri_value,
        "rootPath": root_path,
        "workspaceFolders": workspace_folders,
        "capabilities": {
            "workspace": {
                "workspaceFolders": true,
                "configuration": true,
                // A location with no range requires a separate resolve
                // request. Do not advertise support for deferred ranges.
                "symbol": {"dynamicRegistration":false,"symbolKind":{"valueSet": (1..=26).collect::<Vec<_>>() }},
            },
            "textDocument": {
                "synchronization": {
                    "dynamicRegistration": false,
                    "willSave": false,
                    "willSaveWaitUntil": false,
                    "didSave": false,
                },
                "callHierarchy": {"dynamicRegistration":false},
                "definition": {"dynamicRegistration":false,"linkSupport":true},
                "implementation": {"dynamicRegistration":false,"linkSupport":true},
                "references": {"dynamicRegistration":false},
                "hover": {"dynamicRegistration":false,"contentFormat":["plaintext"]},
                "documentSymbol": {
                    "dynamicRegistration": false,
                    "hierarchicalDocumentSymbolSupport": true,
                },
                "publishDiagnostics": {
                    "relatedInformation": false,
                    "versionSupport": true,
                },
            },
            "window": {
                "workDoneProgress": true,
            },
        },
    })
}

/// Derive the document sync mode from an `initialize` result.
///
/// Servers that omit `textDocumentSync` default to full-document sync here
/// (the conservative choice for this client, which always sends full-content
/// `didChange` replacements). `TextDocumentSyncKind::None` disables sync
/// entirely.
pub(crate) fn sync_kind_from_result(result: Option<&InitializeResult>) -> TextDocumentSyncKind {
    let Some(result) = result else {
        return TextDocumentSyncKind::FULL;
    };
    match result.capabilities.text_document_sync.as_ref() {
        None => TextDocumentSyncKind::FULL,
        Some(TextDocumentSyncCapability::Kind(kind)) => *kind,
        Some(TextDocumentSyncCapability::Options(options)) => {
            options.change.unwrap_or(TextDocumentSyncKind::FULL)
        }
    }
}

mod diagnostics;

/// Convert one LSP diagnostic to the normalized core type.
///
/// Positions are converted from 0-based LSP line/character to 1-based
/// [`LspDiagnostic::line`] / [`LspDiagnostic::column`] using the range start.
/// Severity `1`/`2`/`3` map to `Error`/`Warning`/`Information`; `4` (`Hint`),
/// unknown numeric severities and an omitted severity all map to `Hint`.
/// Numeric `code` values are stringified.
pub(crate) fn convert_diagnostic(path: &Path, diagnostic: &lsp_types::Diagnostic) -> LspDiagnostic {
    LspDiagnostic {
        path: path.to_path_buf(),
        line: diagnostic.range.start.line.saturating_add(1),
        column: diagnostic.range.start.character.saturating_add(1),
        severity: map_severity(diagnostic.severity),
        message: diagnostics::text(&diagnostic.message, diagnostics::MESSAGE_BYTES),
        source: diagnostic
            .source
            .as_deref()
            .map(|source| diagnostics::text(source, diagnostics::LABEL_BYTES)),
        code: diagnostic.code.as_ref().map(code_to_string),
    }
}

fn map_severity(severity: Option<LspSeverity>) -> DiagnosticSeverity {
    match severity {
        Some(severity) if severity == LspSeverity::ERROR => DiagnosticSeverity::Error,
        Some(severity) if severity == LspSeverity::WARNING => DiagnosticSeverity::Warning,
        Some(severity) if severity == LspSeverity::INFORMATION => DiagnosticSeverity::Information,
        // `Hint` (4), unknown numeric severities and an omitted severity.
        Some(_) | None => DiagnosticSeverity::Hint,
    }
}

fn code_to_string(code: &NumberOrString) -> String {
    match code {
        NumberOrString::Number(number) => number.to_string(),
        NumberOrString::String(text) => diagnostics::text(text, diagnostics::LABEL_BYTES),
    }
}

/// Normalize a `textDocument/publishDiagnostics` payload into the canonical
/// document key plus converted diagnostics.
///
/// Returns `None` when the URI does not denote a local file.
pub(crate) fn normalize_publish(
    params: &PublishDiagnosticsParams,
) -> Option<(PathBuf, Vec<LspDiagnostic>)> {
    let path = file_uri_to_path(&params.uri)?;
    let key = canonical_key(&path);
    let diagnostics = diagnostics::bounded(&key, &params.diagnostics);
    Some((key, diagnostics))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take_frame(decoder: &mut FrameDecoder) -> Option<Value> {
        decoder
            .next_frame()
            .expect("frame decodes")
            .map(|body| serde_json::from_slice(&body).expect("valid JSON body"))
    }

    #[test]
    fn rejects_unterminated_oversized_and_ambiguous_headers_but_allows_large_bodies() {
        for data in [
            vec![b'x'; MAX_HEADER_LENGTH + 4],
            format!(
                "X-Test: {}\r\nContent-Length: 1\r\n\r\n0",
                "x".repeat(MAX_HEADER_LENGTH)
            )
            .into_bytes(),
            b"Content-Length: 2\r\ncontent-length: 1\r\n\r\n{}".to_vec(),
        ] {
            let mut decoder = FrameDecoder::new();
            decoder.push(&data);
            assert!(matches!(
                decoder.next_frame(),
                Err(FramingError::InvalidHeader)
            ));
        }
        let large = json!({"text":"a".repeat(MAX_HEADER_LENGTH * 3)});
        let mut decoder = FrameDecoder::new();
        decoder.push(&encode_frame(&large).unwrap());
        assert_eq!(take_frame(&mut decoder), Some(large));
    }

    #[test]
    fn decodes_frames_split_at_every_byte_boundary() {
        let messages = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {"uri": "file:///tmp/a.rs", "diagnostics": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "message": "caf\u{e9} \u{2615}"}]}}),
        ];
        let mut wire = Vec::new();
        for message in &messages {
            wire.extend_from_slice(&encode_frame(message).expect("message encodes"));
        }
        let mut decoder = FrameDecoder::new();
        let mut decoded = Vec::new();
        for byte in &wire {
            decoder.push(std::slice::from_ref(byte));
            if let Some(value) = take_frame(&mut decoder) {
                decoded.push(value);
            }
        }
        assert_eq!(decoded, messages);
        assert!(decoder
            .next_frame()
            .expect("empty buffer is fine")
            .is_none());
    }

    #[test]
    fn decodes_coalesced_frames_and_tolerates_extra_headers() {
        let first = json!({"jsonrpc": "2.0", "id": 7, "result": null});
        let second = json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {"type": 3, "message": "hi"}});
        let body = serde_json::to_vec(&first).expect("body serializes");
        let mut wire = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        wire.extend_from_slice(&body);
        wire.extend_from_slice(&encode_frame(&second).expect("second frame encodes"));

        let mut decoder = FrameDecoder::new();
        decoder.push(&wire);
        assert_eq!(take_frame(&mut decoder), Some(first));
        assert_eq!(take_frame(&mut decoder), Some(second));
        assert!(take_frame(&mut decoder).is_none());
    }

    #[test]
    fn content_length_counts_utf8_bytes_not_characters() {
        let message =
            json!({"jsonrpc": "2.0", "id": 1, "result": {"text": "caf\u{e9} \u{2615} \u{1f600}"}});
        let frame = encode_frame(&message).expect("message encodes");
        let header_end = frame
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("header terminator present");
        let header = std::str::from_utf8(&frame[..header_end]).expect("ASCII header");
        let length: usize = header
            .strip_prefix("Content-Length: ")
            .expect("content length prefix")
            .parse()
            .expect("numeric content length");
        assert_eq!(length, frame.len() - (header_end + 4));
        assert!(
            length
                > serde_json::to_string(&message)
                    .expect("text serializes")
                    .chars()
                    .count()
        );

        let mut decoder = FrameDecoder::new();
        decoder.push(&frame);
        assert_eq!(take_frame(&mut decoder), Some(message));
    }

    #[test]
    fn reports_unrecoverable_framing_errors() {
        let mut decoder = FrameDecoder::new();
        decoder.push(b"Content-Type: application/json\r\n\r\n{}");
        assert!(matches!(
            decoder.next_frame(),
            Err(FramingError::MissingContentLength)
        ));

        let mut decoder = FrameDecoder::new();
        decoder.push(b"Content-Length: nope\r\n\r\n{}");
        assert!(matches!(
            decoder.next_frame(),
            Err(FramingError::InvalidContentLength)
        ));

        let mut decoder = FrameDecoder::new();
        decoder.push(b"not a header\r\n\r\n{}");
        assert!(matches!(
            decoder.next_frame(),
            Err(FramingError::InvalidHeader)
        ));

        let mut decoder = FrameDecoder::new();
        decoder.push(b"Content-Length: 999999999999\r\n\r\n{}");
        assert!(matches!(
            decoder.next_frame(),
            Err(FramingError::TooLarge(_))
        ));
    }

    #[test]
    fn maps_severity_code_and_positions() {
        let raw = json!({
            "uri": "file:///tmp/project/src/main.rs",
            "diagnostics": [
                {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "severity": 1, "code": 42, "source": "rustc", "message": "error"},
                {"range": {"start": {"line": 4, "character": 3}, "end": {"line": 4, "character": 9}}, "severity": 2, "code": "unused", "message": "warning"},
                {"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}}, "severity": 3, "message": "info"},
                {"range": {"start": {"line": 2, "character": 1}, "end": {"line": 2, "character": 2}}, "severity": 4, "message": "hint"},
                {"range": {"start": {"line": 3, "character": 2}, "end": {"line": 3, "character": 3}}, "message": "default"},
                {"range": {"start": {"line": 5, "character": 0}, "end": {"line": 5, "character": 1}}, "severity": 99, "message": "unknown severity"}
            ]
        });
        let publish: PublishDiagnosticsParams =
            serde_json::from_value(raw).expect("payload parses");
        let (key, diagnostics) = normalize_publish(&publish).expect("file URI normalizes");
        assert_eq!(key, canonical_key(Path::new("/tmp/project/src/main.rs")));
        assert_eq!(diagnostics.len(), 6);

        assert_eq!(diagnostics[0].line, 1);
        assert_eq!(diagnostics[0].column, 1);
        assert_eq!(diagnostics[0].severity, DiagnosticSeverity::Error);
        assert_eq!(diagnostics[0].source.as_deref(), Some("rustc"));
        assert_eq!(diagnostics[0].code.as_deref(), Some("42"));

        assert_eq!(diagnostics[1].line, 5);
        assert_eq!(diagnostics[1].column, 4);
        assert_eq!(diagnostics[1].severity, DiagnosticSeverity::Warning);
        assert_eq!(diagnostics[1].code.as_deref(), Some("unused"));
        assert_eq!(diagnostics[1].source, None);

        assert_eq!(diagnostics[2].severity, DiagnosticSeverity::Information);
        assert_eq!(diagnostics[3].severity, DiagnosticSeverity::Hint);
        assert_eq!(diagnostics[4].severity, DiagnosticSeverity::Hint);
        assert_eq!(diagnostics[5].severity, DiagnosticSeverity::Hint);
        for diagnostic in &diagnostics {
            assert_eq!(diagnostic.path, key);
        }
    }

    #[test]
    fn ignores_non_file_publish_uris() {
        let raw = json!({"uri": "untitled:Untitled-1", "diagnostics": []});
        let publish: PublishDiagnosticsParams =
            serde_json::from_value(raw).expect("payload parses");
        assert!(normalize_publish(&publish).is_none());
    }

    #[test]
    fn derives_sync_kind_from_capabilities() {
        let full: InitializeResult =
            serde_json::from_value(json!({"capabilities": {}})).expect("default capability parses");
        assert_eq!(
            sync_kind_from_result(Some(&full)),
            TextDocumentSyncKind::FULL
        );

        let kind: InitializeResult = serde_json::from_value(json!({
            "capabilities": {"textDocumentSync": 2}
        }))
        .expect("numeric sync kind parses");
        assert_eq!(
            sync_kind_from_result(Some(&kind)),
            TextDocumentSyncKind::INCREMENTAL
        );

        let options: InitializeResult = serde_json::from_value(json!({
            "capabilities": {"textDocumentSync": {"openClose": true, "change": 0}}
        }))
        .expect("options sync kind parses");
        assert_eq!(
            sync_kind_from_result(Some(&options)),
            TextDocumentSyncKind::NONE
        );

        let options_default: InitializeResult = serde_json::from_value(json!({
            "capabilities": {"textDocumentSync": {"openClose": true}}
        }))
        .expect("options without change parse");
        assert_eq!(
            sync_kind_from_result(Some(&options_default)),
            TextDocumentSyncKind::FULL
        );

        assert_eq!(sync_kind_from_result(None), TextDocumentSyncKind::FULL);
    }

    #[test]
    fn initialize_params_include_root_uri_and_capabilities() {
        let root = std::env::temp_dir().join("opencode-lsp-root");
        let params = initialize_params(Some(&root));
        let expected_root = path_to_file_uri(&root).expect("root encodes");
        assert_eq!(params["rootUri"], json!(expected_root.as_str()));
        assert!(params["capabilities"]["textDocument"].is_object());
        assert_eq!(
            params["capabilities"]["textDocument"]["synchronization"]["dynamicRegistration"],
            json!(false)
        );
        assert!(params["workspaceFolders"].is_array());
        assert!(params["processId"].is_u64());
        assert_eq!(params["clientInfo"]["name"], json!("opencode-rs"));

        let no_root = initialize_params(None);
        assert_eq!(no_root["rootUri"], Value::Null);
        assert_eq!(no_root["rootPath"], Value::Null);
        assert_eq!(no_root["workspaceFolders"], Value::Null);
    }

    #[test]
    fn message_builders_shape_requests_notifications_and_responses() {
        assert_eq!(
            request_message(1, "initialize", json!({"a": 1})),
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"a": 1}})
        );
        assert_eq!(
            request_message(2, "shutdown", Value::Null),
            json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"})
        );
        assert_eq!(
            notification_message("initialized", json!({})),
            json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})
        );
        assert_eq!(
            notification_message("exit", Value::Null),
            json!({"jsonrpc": "2.0", "method": "exit"})
        );
        assert_eq!(
            response_message(&json!("server-1"), json!([Value::Null])),
            json!({"jsonrpc": "2.0", "id": "server-1", "result": [null]})
        );
    }
}
