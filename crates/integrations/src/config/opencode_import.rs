//! OpenCode `opencode.json` / `.jsonc` MCP config import parser (T29).
//!
//! This is the **explicit, reviewed** bridge from an OpenCode config file to
//! TruongCode's `[mcp.servers.<name>]` TOML config. Nothing in this module is
//! auto-discovered: callers hand it one user-selected file path (or source
//! text), and only that file is read. A project-local `opencode.json` is never
//! scanned or loaded by the runtime.
//!
//! # Accepted OpenCode shapes
//!
//! * Current — `mcp.servers.<name>` entries (`type: "local" | "remote"`,
//!   `command: string[]`, `cwd`, `environment`, `disabled`, `url`, `headers`,
//!   `oauth`, `timeout`, `codemode`, `pool`, `identity`).
//! * Legacy V1 — server entries directly under `mcp.<name>` (same shape with
//!   `enabled` instead of `disabled` and a bare-number `timeout`); `mcp.timeout`
//!   and `mcp.servers` are only treated as entries when they carry a raw
//!   `type` discriminator, mirroring OpenCode's normalizer.
//! * Both at once — legacy entries are merged first and the native
//!   `mcp.servers` entry wins for a duplicate name (a notice records the
//!   ignored legacy entry).
//! * JSONC — `//` line comments, `/* … */` block comments and trailing commas
//!   are accepted. The stripper is string- and escape-aware, so `http://…`
//!   inside a string is preserved, and newlines are kept so parse errors still
//!   report useful line numbers.
//!
//! # Mapping
//!
//! | OpenCode | TruongCode `[mcp.servers.<name>]` |
//! | :--- | :--- |
//! | `type: "local"`, `command: ["npx", "-y", "pkg"]` | `transport = "stdio"`, `command = "npx"`, `args = ["-y", "pkg"]` |
//! | `cwd` | `cwd` |
//! | `environment` | `env` |
//! | `type: "remote"`, `url` | `transport = "streamable_http"`, `url` |
//! | `headers` | `headers` |
//! | remote `oauth: false` / `oauth: true` / `oauth: {…}` | `oauth = false` / `oauth = true` / `[oauth]` (T67: `client_id`, `client_secret`, `scope`, `redirect_uri`, `auth_server_metadata_url`) |
//! | `disabled: true` / legacy `enabled: false` | `enabled = false` (default `true`) |
//! | `timeout` integer or phase map | server `timeout` in milliseconds, inheriting individual phases from `mcp.timeout` and legacy `experimental.mcp_timeout` |
//!
//! Unsupported OpenCode fields (`codemode`, `pool`,
//! `identity`, remote `oauth.callback_port`, and any unknown extra field) do
//! **not** block the import: they are ignored with a per-server notice so
//! nothing is dropped silently. Entries that cannot be mapped validly (invalid
//! config-key name, missing command/URL, malformed env/header/args, malformed
//! `oauth` or `timeout`, unsupported type) are kept in the outcome with `importable: false`
//! and the blocking reasons in `notices`; the UI shows them disabled and the
//! Tauri apply command refuses them.
//!
//! # Secrets
//!
//! [`ImportedMcpServer::config`] carries the raw `env`/`headers` values needed
//! server-side for the write. They are **never** copied into the preview DTO
//! (`apps/desktop/src-tauri/src/mcp_import.rs` only reads the key names) and
//! this module never logs them. [`sanitize_url_for_display`] strips userinfo,
//! query and fragment from a remote URL before it is shown to the user.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::mcp::{
    McpOAuthConfig, McpOAuthSetting, McpServerConfig, McpTimeout, McpTimeouts, McpTransport,
};

/// Largest OpenCode config file accepted for import (2 MiB).
pub const OPENCODE_MCP_IMPORT_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Largest accepted MCP server name / config key (matches the desktop form).
pub const IMPORT_NAME_MAX_CHARS: usize = 64;
/// Largest accepted number of args, env entries or header entries per server.
pub const IMPORT_LIST_MAX_ENTRIES: usize = 64;
/// Largest accepted stdio command length.
pub const IMPORT_COMMAND_MAX_CHARS: usize = 1024;
/// Largest accepted single argument length.
pub const IMPORT_ARG_MAX_CHARS: usize = 2048;
/// Largest accepted HTTP URL length.
pub const IMPORT_URL_MAX_CHARS: usize = 2048;
/// Largest accepted env/header key length.
pub const IMPORT_KEY_MAX_CHARS: usize = 128;
/// Largest accepted env/header value length.
pub const IMPORT_VALUE_MAX_CHARS: usize = 16_384;
/// Largest accepted working-directory length.
pub const IMPORT_CWD_MAX_CHARS: usize = 2048;

/// Clean, user-facing failures for the OpenCode MCP import.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpenCodeImportError {
    /// The path passed by the caller was empty.
    #[error("Choose an OpenCode config file to import.")]
    EmptyPath,
    /// The path was not absolute.
    #[error("Choose an absolute path to the OpenCode config file.")]
    RelativePath,
    /// The path contained a NUL byte or otherwise cannot name a file.
    #[error("The selected OpenCode config path is invalid.")]
    InvalidPath,
    /// The selected file does not exist (anymore).
    #[error("The selected OpenCode config file no longer exists.")]
    NotFound,
    /// The selected path is not a regular file (directory, device, FIFO, …).
    #[error("The selected OpenCode config path is not a regular file.")]
    NotAFile,
    /// The selected file could not be read (for example permission denied).
    #[error("Could not read the selected OpenCode config file.")]
    ReadFailed,
    /// The selected file is larger than [`OPENCODE_MCP_IMPORT_MAX_BYTES`].
    #[error("The selected OpenCode config file is too large to import (maximum 2 MB).")]
    TooLarge,
    /// The selected file is not valid UTF-8.
    #[error("The selected OpenCode config file is not valid UTF-8.")]
    InvalidUtf8,
    /// The (comment-stripped) JSON could not be parsed, or a comment was unterminated.
    #[error("Could not parse the OpenCode config: {0}")]
    InvalidJson(String),
    /// The document root is not a JSON object.
    #[error("The OpenCode config must be a JSON object.")]
    NotAnObject,
    /// `mcp` is present but is not a JSON object.
    #[error("`mcp` in the OpenCode config is not an object.")]
    McpNotObject,
    /// No usable MCP server entries exist under `mcp`.
    #[error("No MCP servers found in this file.")]
    NoServers,
}

/// One MCP server mapped from an OpenCode config entry.
///
/// `config` holds the raw mapped values (including env/header secrets) for the
/// server-side write and must never be serialized to the frontend as-is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedMcpServer {
    /// Exact server key from the OpenCode file (the target `[mcp.servers.<name>]`).
    pub name: String,
    /// Mapped TruongCode config (secret values included; backend-only).
    pub config: McpServerConfig,
    /// `true` when the entry maps to a valid TruongCode MCP server.
    pub importable: bool,
    /// Blocking reasons first, then advisory notices (unsupported fields).
    pub notices: Vec<String>,
}

/// Result of parsing one OpenCode config file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImportOutcome {
    /// Server entries sorted by name (merge order: legacy, then native wins).
    pub servers: Vec<ImportedMcpServer>,
    /// File-level notices (skipped keys, legacy/native conflicts, …).
    pub notices: Vec<String>,
}

/// A validated file read + parse result. `path` is the canonical regular file
/// that was actually read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedOpenCodeImport {
    /// Canonical path of the regular file that was read.
    pub path: PathBuf,
    /// Parsed MCP servers and notices.
    pub outcome: ImportOutcome,
}

/// Strip `//` line comments, `/* … */` block comments and trailing commas from
/// JSONC, preserving newlines so parse errors still carry useful line numbers.
///
/// String contents are copied verbatim (escape-aware), so a URL such as
/// `"https://example.test/mcp"` or `"a\" // still a string"` is untouched.
/// An unterminated block comment is a clean [`OpenCodeImportError::InvalidJson`].
pub fn strip_jsonc(source: &str) -> Result<String, OpenCodeImportError> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut without_comments = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    let mut line_comment = false;
    let mut block_comment = false;
    let mut unterminated_block = false;

    while let Some(ch) = chars.next() {
        if line_comment {
            match ch {
                '\n' | '\r' => {
                    line_comment = false;
                    without_comments.push(ch);
                }
                _ => {}
            }
            continue;
        }
        if block_comment {
            if ch == '*' && chars.peek() == Some(&'/') {
                chars.next();
                block_comment = false;
                without_comments.push(' ');
            } else if ch == '\n' || ch == '\r' {
                without_comments.push(ch);
            }
            continue;
        }
        if in_string {
            without_comments.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_string = true;
                without_comments.push(ch);
            }
            '/' => match chars.peek() {
                Some('/') => {
                    chars.next();
                    line_comment = true;
                }
                Some('*') => {
                    chars.next();
                    block_comment = true;
                }
                _ => without_comments.push(ch),
            },
            _ => without_comments.push(ch),
        }
    }
    if block_comment {
        unterminated_block = true;
    }
    if unterminated_block {
        return Err(OpenCodeImportError::InvalidJson(
            "unterminated block comment".to_owned(),
        ));
    }
    Ok(strip_trailing_commas(&without_comments))
}

/// Drop commas that are followed only by whitespace and then `}` or `]`.
/// String- and escape-aware so commas inside strings are never touched.
fn strip_trailing_commas(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in chars.iter().copied().enumerate() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        if ch == ',' {
            let mut lookahead = index + 1;
            while lookahead < chars.len() && chars[lookahead].is_whitespace() {
                lookahead += 1;
            }
            if lookahead < chars.len() && matches!(chars[lookahead], '}' | ']') {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

/// Parse OpenCode config source text (JSON or JSONC) into mapped MCP servers.
///
/// Accepts current `mcp.servers.<name>` entries and legacy V1 entries directly
/// under `mcp`. No filesystem access happens here; use
/// [`load_opencode_mcp_import`] for an explicit path.
pub fn parse_opencode_mcp_import(source: &str) -> Result<ImportOutcome, OpenCodeImportError> {
    let stripped = strip_jsonc(source)?;
    let root: Value = serde_json::from_str(&stripped)
        .map_err(|error| OpenCodeImportError::InvalidJson(error.to_string()))?;
    let Some(root) = root.as_object() else {
        return Err(OpenCodeImportError::NotAnObject);
    };
    let Some(mcp_value) = root.get("mcp") else {
        return Err(OpenCodeImportError::NoServers);
    };
    let Some(mcp) = mcp_value.as_object() else {
        return Err(OpenCodeImportError::McpNotObject);
    };

    let mut notices: Vec<String> = Vec::new();
    let mut legacy: BTreeMap<String, Value> = BTreeMap::new();
    let mut native: BTreeMap<String, Value> = BTreeMap::new();
    // Materialize defaults on reviewed rows only. Importing one server must
    // never modify global settings for other servers in the destination.
    let mut defaults = McpTimeouts::default();
    if let Some(value) = root.get("experimental").and_then(|v| v.get("mcp_timeout")) {
        // V1 applied this to catalog and execution, never to connecting.
        if let Some(limit) = timeout_ms(value) {
            defaults.catalog = Some(limit);
            defaults.execution = Some(limit);
            notices.push(
                "Legacy `experimental.mcp_timeout` supplies catalog and execution defaults.".into(),
            );
        } else {
            notices.push("Ignored invalid `experimental.mcp_timeout`.".into());
        }
    }

    for (key, value) in mcp {
        if key == "servers" && !is_direct_server(value) {
            match value.as_object() {
                Some(servers) => {
                    for (name, entry) in servers {
                        native.insert(name.clone(), entry.clone());
                    }
                }
                None => notices.push(
                    "`mcp.servers` is not an object; no servers were read from it.".to_owned(),
                ),
            }
            continue;
        }
        if key == "timeout" && !is_direct_server(value) {
            let (limits, valid) = parse_timeouts(value);
            defaults = limits.with_defaults(defaults);
            if !valid {
                notices.push("Ignored invalid top-level `mcp.timeout` values.".into());
            }
            if !limits.is_empty() {
                notices.push(
                    "The top-level `mcp.timeout` defaults apply only to selected servers.".into(),
                );
            }
            continue;
        }
        if !value.is_object() {
            notices.push(format!("Skipped `mcp.{key}`: not a server object."));
            continue;
        }
        legacy.insert(key.clone(), value.clone());
    }

    // Legacy V1 entries merge first; a native `mcp.servers` entry wins for the
    // same name (like OpenCode's normalizer), with a notice for the ignored one.
    let mut merged = legacy;
    for (name, value) in native {
        // A disabled-only override may reuse a definition in this one
        // reviewed source. Never consult registrations on the destination.
        if value.as_object().is_some_and(|fields| {
            fields.len() == 1 && fields.get("disabled") == Some(&Value::Bool(true))
        }) {
            if let Some(Value::Object(prior)) = merged.get_mut(&name) {
                prior.insert("disabled".into(), Value::Bool(true));
                notices.push(format!(
                    "Kept the definition of `mcp.{name}` disabled by `mcp.servers.{name}`."
                ));
            } else {
                notices.push(format!(
                    "Skipped disabled `mcp.servers.{name}` without a definition in this file."
                ));
            }
            continue;
        }
        if merged.insert(name.clone(), value).is_some() {
            notices.push(format!(
                "Ignored legacy `mcp.{name}` because `mcp.servers.{name}` also defines it."
            ));
        }
    }

    let mut servers: Vec<ImportedMcpServer> = Vec::new();
    for (name, value) in merged {
        match parse_server_entry(&name, &value, defaults) {
            Ok(server) => servers.push(server),
            Err(notice) => notices.push(notice),
        }
    }
    if servers.is_empty() {
        return Err(OpenCodeImportError::NoServers);
    }
    Ok(ImportOutcome { servers, notices })
}

/// True when a value carries an OpenCode server `type` discriminator, which
/// means keys like `mcp.servers` / `mcp.timeout` are actual legacy server names.
fn is_direct_server(value: &Value) -> bool {
    value
        .as_object()
        .and_then(|entry| entry.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind == "local" || kind == "remote")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportKind {
    Local,
    Remote,
}

fn timeout_ms(value: &Value) -> Option<McpTimeout> {
    value.as_u64().and_then(McpTimeout::from_millis)
}

/// Global defaults are recovered phase by phase, as in OpenCode's normalizer.
/// An invalid per-server setting instead blocks that row. Never echo unknown
/// keys, values or a deserializer error into a review notice.
fn parse_timeouts(value: &Value) -> (McpTimeouts, bool) {
    if let Some(ms) = timeout_ms(value) {
        return (
            McpTimeouts {
                startup: Some(ms),
                catalog: Some(ms),
                execution: Some(ms),
            },
            true,
        );
    }
    let mut limits = McpTimeouts::default();
    let Some(phases) = value.as_object() else {
        return (limits, false);
    };
    let mut valid = true;
    for (key, value) in phases {
        match (key.as_str(), timeout_ms(value)) {
            ("startup", Some(ms)) => limits.startup = Some(ms),
            ("catalog", Some(ms)) => limits.catalog = Some(ms),
            ("execution", Some(ms)) => limits.execution = Some(ms),
            _ => valid = false,
        }
    }
    (limits, valid)
}

fn parse_server_entry(
    name: &str,
    value: &Value,
    defaults: McpTimeouts,
) -> Result<ImportedMcpServer, String> {
    let Some(entry) = value.as_object() else {
        return Err(format!(
            "Skipped MCP server `{name}`: entry is not an object."
        ));
    };
    let kind = match entry.get("type") {
        Some(Value::String(text)) if text == "local" => ImportKind::Local,
        Some(Value::String(text)) if text == "remote" => ImportKind::Remote,
        Some(Value::String(text)) => {
            return Err(format!(
                "Skipped MCP server `{name}`: unsupported type `{text}` (expected `local` or `remote`)."
            ));
        }
        Some(_) => {
            return Err(format!(
                "Skipped MCP server `{name}`: `type` must be `local` or `remote`."
            ));
        }
        None => {
            if entry.get("command").is_some_and(|item| !item.is_null()) {
                ImportKind::Local
            } else if entry.get("url").is_some_and(|item| !item.is_null()) {
                ImportKind::Remote
            } else if entry.len() == 1
                && entry
                    .get("enabled")
                    .is_some_and(serde_json::Value::is_boolean)
            {
                return Err(format!(
                    "Skipped `mcp.{name}`: enabled-only entries have no server config."
                ));
            } else {
                return Err(format!(
                    "Skipped MCP server `{name}`: missing `type` (expected `local` or `remote`)."
                ));
            }
        }
    };

    // Blocking mapping issues first, then advisory notices. Both end up in
    // `notices`; only blocking issues make the entry non-importable.
    let mut issues: Vec<String> = Vec::new();
    let mut notices: Vec<String> = Vec::new();

    if let Err(message) = validate_import_name(name) {
        issues.push(message);
    }
    let enabled = read_enabled(entry, &mut issues);
    let transport = match kind {
        ImportKind::Local => McpTransport::Stdio,
        ImportKind::Remote => McpTransport::StreamableHttp,
    };
    let mut config = McpServerConfig {
        timeout: match entry.get("timeout") {
            None => defaults,
            Some(value) => {
                let (limits, valid) = parse_timeouts(value);
                if valid {
                    notices
                        .push("Server `timeout` settings override file defaults by phase.".into());
                    limits.with_defaults(defaults)
                } else {
                    issues.push(format!(
                        "Invalid `timeout`. Use 1 to {} whole milliseconds for all phases or for startup, catalog and execution individually.",
                        McpTimeout::MAX_MS
                    ));
                    McpTimeouts::default()
                }
            }
        },
        name: name.to_owned(),
        transport,
        protocol: match entry.get("protocol") {
            None => None,
            Some(value) => match serde_json::from_value(value.clone()) {
                Ok(protocol) => Some(protocol),
                Err(_) => {
                    issues.push("Invalid `protocol`. Choose auto, legacy or 2026-07-28.".into());
                    None
                }
            },
        },
        command: None,
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
        // Importing a command never opts into sharing a directory.
        share_cwd: false,
        // Imported registrations cannot opt the user into remote instructions.
        skills: false,
        url: None,
        headers: BTreeMap::new(),
        enabled,
        oauth: None,
    };

    collect_unsupported_notices(entry, kind, &mut notices);

    match kind {
        ImportKind::Local => map_local(entry, &mut config, &mut issues),
        ImportKind::Remote => {
            map_remote(entry, &mut config, &mut issues);
            map_remote_oauth(entry, &mut config, &mut issues, &mut notices);
        }
    }

    let importable = issues.is_empty();
    issues.extend(notices);
    Ok(ImportedMcpServer {
        name: name.to_owned(),
        config,
        importable,
        notices: issues,
    })
}

fn read_enabled(entry: &serde_json::Map<String, Value>, issues: &mut Vec<String>) -> bool {
    let mut enabled = true;
    for (name, off) in [("disabled", true), ("enabled", false)] {
        if let Some(value) = entry.get(name) {
            match value.as_bool() {
                Some(flag) => enabled &= flag != off,
                None => {
                    enabled = false;
                    issues.push(format!("`{name}` must be `true` or `false`."));
                }
            }
        }
    }
    enabled
}

/// Notice every field we do not map (so nothing is dropped silently). Known
/// but unsupported OpenCode fields get a specific message; unknown fields are
/// ignored with a generic notice.
fn collect_unsupported_notices(
    entry: &serde_json::Map<String, Value>,
    kind: ImportKind,
    notices: &mut Vec<String>,
) {
    for key in entry.keys() {
        let known = match kind {
            ImportKind::Local => matches!(
                key.as_str(),
                "type" | "command" | "cwd" | "environment" | "disabled" | "enabled"
            ),
            ImportKind::Remote => matches!(
                key.as_str(),
                "type" | "url" | "headers" | "disabled" | "enabled" | "oauth"
            ),
        };
        if known {
            continue;
        }
        match key.as_str() {
            "timeout" => {}
            "codemode" => notices.push("`codemode` isn't supported.".to_owned()),
            "protocol" => {
                notices.push("The imported `protocol` controls MCP negotiation.".to_owned())
            }
            "pool" => notices.push("`pool` isn't supported.".to_owned()),
            "identity" => notices.push("`identity` isn't supported.".to_owned()),
            "oauth" => {
                // Remote `oauth` is mapped by `map_remote_oauth`; only local
                // entries reach this arm (OAuth applies to HTTP servers).
                notices.push("Ignored unsupported field `oauth`.".to_owned());
            }
            other => notices.push(format!("Ignored unsupported field `{other}`.")),
        }
    }
}

/// Map OpenCode's remote `oauth` field (`false` | `true` | object) into the
/// TruongCode `oauth` setting (T67). OpenCode's `callback_port` is not
/// supported (use `redirect_uri` with a fixed loopback port instead) and is
/// reported as a notice; unknown extra keys are noticed too.
fn map_remote_oauth(
    entry: &serde_json::Map<String, Value>,
    config: &mut McpServerConfig,
    issues: &mut Vec<String>,
    notices: &mut Vec<String>,
) {
    let Some(value) = entry.get("oauth") else {
        return;
    };
    match value {
        Value::Bool(enabled) => {
            config.oauth = Some(McpOAuthSetting::Enabled(*enabled));
        }
        Value::Object(map) => {
            let mut oauth = McpOAuthConfig::default();
            for (key, value) in map {
                match key.as_str() {
                    "client_id" | "client_secret" | "scope" | "redirect_uri"
                    | "auth_server_metadata_url" => match value.as_str() {
                        Some(text) => {
                            let slot = match key.as_str() {
                                "client_id" => &mut oauth.client_id,
                                "client_secret" => &mut oauth.client_secret,
                                "scope" => &mut oauth.scope,
                                "redirect_uri" => &mut oauth.redirect_uri,
                                _ => &mut oauth.auth_server_metadata_url,
                            };
                            *slot = Some(text.to_owned());
                        }
                        None => issues.push(format!(
                            "`oauth.{key}` must be a string; the server was not imported."
                        )),
                    },
                    "callback_port" => notices.push(
                        "`oauth.callback_port` isn't supported; set `oauth.redirect_uri` to a fixed loopback callback instead."
                            .to_owned(),
                    ),
                    other => notices.push(format!(
                        "Ignored unsupported field `oauth.{other}`."
                    )),
                }
            }
            config.oauth = Some(McpOAuthSetting::Config(oauth));
        }
        _ => issues.push("`oauth` must be `true`, `false` or an object.".to_owned()),
    }
}

fn map_local(
    entry: &serde_json::Map<String, Value>,
    config: &mut McpServerConfig,
    issues: &mut Vec<String>,
) {
    match entry.get("command") {
        None | Some(Value::Null) => issues.push("Missing `command`.".to_owned()),
        Some(Value::String(text)) => match validate_import_command(text) {
            Ok(command) => config.command = Some(command),
            Err(message) => issues.push(message),
        },
        Some(Value::Array(items)) => {
            let mut parts: Vec<String> = Vec::new();
            let mut all_strings = true;
            for item in items {
                match item.as_str() {
                    Some(text) => parts.push(text.to_owned()),
                    None => all_strings = false,
                }
            }
            if !all_strings {
                issues.push("`command` must be an array of strings.".to_owned());
            }
            if parts.is_empty() {
                if all_strings {
                    issues.push("Missing `command`.".to_owned());
                }
            } else {
                let raw_command = parts.remove(0);
                match validate_import_command(&raw_command) {
                    Ok(command) => config.command = Some(command),
                    Err(message) => issues.push(message),
                }
                if parts.len() > IMPORT_LIST_MAX_ENTRIES {
                    issues.push(format!(
                        "Add at most {IMPORT_LIST_MAX_ENTRIES} arguments per server."
                    ));
                }
                let mut args: Vec<String> = Vec::new();
                for part in parts {
                    let arg = part.trim();
                    if arg.is_empty() {
                        issues.push("Arguments cannot be empty.".to_owned());
                        continue;
                    }
                    if arg.chars().count() > IMPORT_ARG_MAX_CHARS {
                        issues.push(format!(
                            "Each argument must be {IMPORT_ARG_MAX_CHARS} characters or fewer."
                        ));
                        continue;
                    }
                    if arg.chars().any(char::is_control) {
                        issues.push("Arguments cannot contain control characters.".to_owned());
                        continue;
                    }
                    args.push(arg.to_owned());
                }
                if args.len() > IMPORT_LIST_MAX_ENTRIES {
                    args.truncate(IMPORT_LIST_MAX_ENTRIES);
                }
                config.args = args;
            }
        }
        Some(_) => issues.push("`command` must be an array of strings.".to_owned()),
    }

    if let Some(value) = entry.get("cwd") {
        if !value.is_null() {
            match value.as_str() {
                Some(text) => match validate_import_cwd(text) {
                    Ok(Some(cwd)) => config.cwd = Some(cwd),
                    Ok(None) => {}
                    Err(message) => issues.push(message),
                },
                None => issues.push("`cwd` must be a string.".to_owned()),
            }
        }
    }
    if let Some(value) = entry.get("environment") {
        if !value.is_null() {
            config.env = read_string_map(
                "environment",
                "environment variable",
                value,
                env_key_error,
                issues,
            );
        }
    }
}

fn map_remote(
    entry: &serde_json::Map<String, Value>,
    config: &mut McpServerConfig,
    issues: &mut Vec<String>,
) {
    match entry.get("url") {
        None | Some(Value::Null) => issues.push("Missing `url`.".to_owned()),
        Some(Value::String(text)) => match validate_import_url(text) {
            Ok(url) => config.url = Some(url),
            Err(message) => issues.push(message),
        },
        Some(_) => issues.push("`url` must be a string.".to_owned()),
    }
    if let Some(value) = entry.get("headers") {
        if !value.is_null() {
            config.headers = read_string_map("headers", "header", value, header_key_error, issues);
        }
    }
}

/// Map an OpenCode `environment` / `headers` object to a name → value map.
/// Invalid entries become blocking issues and are left out; empty string
/// values are accepted (unlike the edit form's "blank keeps the stored secret").
fn read_string_map(
    field: &str,
    kind: &str,
    value: &Value,
    key_error: fn(&str) -> Option<String>,
    issues: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let Some(map) = value.as_object() else {
        issues.push(format!("`{field}` must be an object of string values."));
        return BTreeMap::new();
    };
    if map.len() > IMPORT_LIST_MAX_ENTRIES {
        issues.push(format!(
            "Add at most {IMPORT_LIST_MAX_ENTRIES} {kind}s per server."
        ));
    }
    let mut out = BTreeMap::new();
    for (key, raw) in map {
        if key.chars().count() > IMPORT_KEY_MAX_CHARS {
            issues.push(format!(
                "The {kind} name must be {IMPORT_KEY_MAX_CHARS} characters or fewer."
            ));
            continue;
        }
        if let Some(message) = key_error(key) {
            issues.push(message);
            continue;
        }
        let Some(text) = raw.as_str() else {
            issues.push(format!("The value for {kind} `{key}` must be a string."));
            continue;
        };
        if text.chars().count() > IMPORT_VALUE_MAX_CHARS {
            issues.push(format!(
                "The value for {kind} `{key}` must be {IMPORT_VALUE_MAX_CHARS} characters or fewer."
            ));
            continue;
        }
        if text.chars().any(char::is_control) {
            issues.push(format!(
                "The value for {kind} `{key}` cannot contain control characters or line breaks."
            ));
            continue;
        }
        out.insert(key.clone(), text.to_owned());
    }
    out
}

fn validate_import_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Server name is empty.".to_owned());
    }
    if name.chars().count() > IMPORT_NAME_MAX_CHARS {
        return Err(format!(
            "Server name must be {IMPORT_NAME_MAX_CHARS} characters or fewer."
        ));
    }
    let mut chars = name.chars();
    let first_ok = chars
        .next()
        .map(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        .unwrap_or(false);
    let rest_ok =
        chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_');
    if !first_ok || !rest_ok {
        return Err(
            "Use lowercase letters, numbers, `-` or `_` for the server name (start with a letter or number)."
                .to_owned(),
        );
    }
    Ok(())
}

fn validate_import_command(raw: &str) -> Result<String, String> {
    let command = raw.trim();
    if command.is_empty() {
        return Err("Command is empty.".to_owned());
    }
    if command.chars().count() > IMPORT_COMMAND_MAX_CHARS {
        return Err(format!(
            "The command must be {IMPORT_COMMAND_MAX_CHARS} characters or fewer."
        ));
    }
    if command.chars().any(char::is_control) {
        return Err("The command cannot contain control characters.".to_owned());
    }
    Ok(command.to_owned())
}

fn validate_import_cwd(raw: &str) -> Result<Option<String>, String> {
    let cwd = raw.trim();
    if cwd.is_empty() {
        return Ok(None);
    }
    if cwd.chars().count() > IMPORT_CWD_MAX_CHARS {
        return Err(format!(
            "The working directory must be {IMPORT_CWD_MAX_CHARS} characters or fewer."
        ));
    }
    if cwd.chars().any(char::is_control) {
        return Err("The working directory cannot contain control characters.".to_owned());
    }
    Ok(Some(cwd.to_owned()))
}

/// Mirror of the host's MCP URL validation (http/https, host, no spaces).
fn validate_import_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "Enter the server URL, for example `http://localhost:3000/mcp` or `https://mcp.example.com/mcp`."
                .to_owned(),
        );
    }
    if trimmed.chars().count() > IMPORT_URL_MAX_CHARS {
        return Err(format!(
            "The server URL must be {IMPORT_URL_MAX_CHARS} characters or fewer."
        ));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err("The server URL cannot contain spaces or control characters.".to_owned());
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| "The server URL must start with `http://` or `https://`.".to_owned())?;
    if trimmed.matches("://").count() != 1 {
        return Err("Enter a valid server URL such as `https://mcp.example.com/mcp`.".to_owned());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };
    let host_only = host.split(':').next().unwrap_or("");
    if host_only.is_empty()
        || (!host_only.contains('.') && host_only != "localhost" && !host_only.starts_with('['))
    {
        return Err(
            "Enter a full server URL with a host, for example `http://localhost:3000/mcp` or `https://mcp.example.com/mcp`."
                .to_owned(),
        );
    }
    Ok(trimmed.to_owned())
}

fn env_key_error(key: &str) -> Option<String> {
    let mut chars = key.chars();
    let first_ok = chars
        .next()
        .map(|ch| ch.is_ascii_alphabetic() || ch == '_')
        .unwrap_or(false);
    let rest_ok = chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
    if !first_ok || !rest_ok {
        return Some(format!(
            "Invalid environment variable name `{key}`: use letters, numbers and `_`, starting with a letter or `_`."
        ));
    }
    None
}

fn header_key_error(key: &str) -> Option<String> {
    let allowed = |ch: char| ch.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(ch);
    if key.is_empty() || !key.chars().all(allowed) {
        return Some(format!(
            "Invalid header name `{key}`: use letters, numbers and `-` (for example `Authorization`)."
        ));
    }
    None
}

impl OpenCodeImportError {
    /// Best-effort message for a read error (no path contents echoed).
    fn from_read_error(error: &std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::NotFound {
            Self::NotFound
        } else {
            Self::ReadFailed
        }
    }
}

/// Read and parse one **explicitly chosen** OpenCode config file.
///
/// * path must be absolute, point at an existing **regular file** (symlinks to
///   a regular file are followed; directories, FIFOs and devices are rejected
///   before opening);
/// * files larger than [`OPENCODE_MCP_IMPORT_MAX_BYTES`] are rejected before
///   reading, with a bounded read as a second guard if the file grows;
/// * bytes must be valid UTF-8, then parsed as JSON/JSONC.
///
/// The runtime never calls this on its own: only the Tauri preview/apply
/// commands and tests invoke it, so a project-local `opencode.json` is never
/// auto-read.
pub fn load_opencode_mcp_import(
    raw_path: &str,
) -> Result<LoadedOpenCodeImport, OpenCodeImportError> {
    load_opencode_mcp_import_with_digest(raw_path).map(|(loaded, _)| loaded)
}

/// Read a reviewable import and fingerprint the exact bytes parsed by that
/// read, including comments and any BOM. Keep the digest private to the
/// native review state. It is never a client-visible review identifier.
pub fn load_opencode_mcp_import_with_digest(
    raw_path: &str,
) -> Result<(LoadedOpenCodeImport, [u8; 32]), OpenCodeImportError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(OpenCodeImportError::EmptyPath);
    }
    if trimmed.contains('\0') {
        return Err(OpenCodeImportError::InvalidPath);
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err(OpenCodeImportError::RelativePath);
    }
    let metadata =
        std::fs::metadata(path).map_err(|error| OpenCodeImportError::from_read_error(&error))?;
    if !metadata.is_file() {
        return Err(OpenCodeImportError::NotAFile);
    }
    if metadata.len() > OPENCODE_MCP_IMPORT_MAX_BYTES as u64 {
        return Err(OpenCodeImportError::TooLarge);
    }
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| OpenCodeImportError::from_read_error(&error))?;
    let metadata = std::fs::metadata(&canonical)
        .map_err(|error| OpenCodeImportError::from_read_error(&error))?;
    if !metadata.is_file() {
        return Err(OpenCodeImportError::NotAFile);
    }
    if metadata.len() > OPENCODE_MCP_IMPORT_MAX_BYTES as u64 {
        return Err(OpenCodeImportError::TooLarge);
    }
    let file =
        File::open(&canonical).map_err(|error| OpenCodeImportError::from_read_error(&error))?;
    let opened = file
        .metadata()
        .map_err(|error| OpenCodeImportError::from_read_error(&error))?;
    if !opened.is_file() {
        return Err(OpenCodeImportError::NotAFile);
    }
    if opened.len() > OPENCODE_MCP_IMPORT_MAX_BYTES as u64 {
        return Err(OpenCodeImportError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take((OPENCODE_MCP_IMPORT_MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| OpenCodeImportError::from_read_error(&error))?;
    if bytes.len() > OPENCODE_MCP_IMPORT_MAX_BYTES {
        return Err(OpenCodeImportError::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| OpenCodeImportError::InvalidUtf8)?;
    let outcome = parse_opencode_mcp_import(&text)?;
    Ok((
        LoadedOpenCodeImport {
            path: canonical,
            outcome,
        },
        Sha256::digest(text.as_bytes()).into(),
    ))
}

/// Non-secret display summary for one imported server: `command args…` for
/// local servers, or the sanitized URL for remote ones.
pub fn summarize_imported_server(server: &ImportedMcpServer) -> String {
    match server.config.transport {
        McpTransport::Stdio => match server.config.command.as_deref() {
            Some(command) if !command.is_empty() => {
                if server.config.args.is_empty() {
                    command.to_owned()
                } else {
                    format!("{command} {}", server.config.args.join(" "))
                }
            }
            _ => "(no command)".to_owned(),
        },
        McpTransport::StreamableHttp => match server.config.url.as_deref() {
            Some(url) if !url.is_empty() => sanitize_url_for_display(url),
            _ => "(no URL)".to_owned(),
        },
    }
}

/// Strip userinfo, query string and fragment from a URL before display.
///
/// The server URL is stored and used verbatim server-side; the preview DTO and
/// the review modal only ever see this sanitized form, so query-string tokens
/// (`?key=…`) or `user:pass@` credentials never reach the webview.
pub fn sanitize_url_for_display(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_fragment = trimmed.split('#').next().unwrap_or("");
    let without_query = without_fragment.split('?').next().unwrap_or("");
    let Some((scheme, rest)) = without_query.split_once("://") else {
        return without_query.to_owned();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];
    let host = match authority.rsplit_once('@') {
        Some((_, host)) => host,
        None => authority,
    };
    format!("{scheme}://{host}{tail}")
}
