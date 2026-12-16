//! OpenCode MCP config import glue for the desktop host (T29).
//!
//! The pure JSONC parser and the explicit-path reader live in
//! [`opencode_integrations::config`] (`opencode_import` module). This module
//! turns a parsed [`ImportOutcome`] into the **secret-free** review DTO the
//! webview receives and into validated [`McpServerInput`] rows for the
//! existing global-config write path.
//!
//! Security invariants:
//! * preview rows copy only env/header **key names** — values never leave the
//!   backend, and remote URLs are display-sanitized (userinfo/query/fragment
//!   stripped);
//! * only an explicit user-selected path is read (never auto-discovered): the
//!   runtime has no `opencode.json` discovery code, and these helpers only run
//!   from the `preview_opencode_mcp_import` / `apply_opencode_mcp_import`
//!   commands;
//! * selection is validated against the freshly parsed file and is atomic: an
//!   unknown or non-importable selected name rejects the whole apply.

use std::collections::BTreeSet;

use opencode_integrations::config::{
    summarize_imported_server, ImportOutcome, ImportedMcpServer, LoadedOpenCodeImport,
};
use opencode_integrations::mcp::McpTransport;

use crate::dto::{McpImportPreview, McpImportServerPreview};
use crate::settings::{McpKeyValueInput, McpServerInput};

/// Build the secret-free review DTO from a parsed import plus the existing
/// global server names (for the `replaces_existing` warning).
pub fn build_mcp_import_preview(
    loaded: &LoadedOpenCodeImport,
    existing: &BTreeSet<String>,
) -> McpImportPreview {
    let file_name = loaded
        .path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "opencode.json".to_owned());
    let servers = loaded
        .outcome
        .servers
        .iter()
        .map(|server| {
            let (kind, env_keys, header_keys) = match server.config.transport {
                McpTransport::Stdio => (
                    "local",
                    server.config.env.keys().cloned().collect::<Vec<_>>(),
                    Vec::new(),
                ),
                McpTransport::StreamableHttp => (
                    "remote",
                    Vec::new(),
                    server.config.headers.keys().cloned().collect::<Vec<_>>(),
                ),
            };
            McpImportServerPreview {
                name: server.name.clone(),
                kind: kind.to_owned(),
                summary: summarize_imported_server(server),
                env_keys,
                header_keys,
                enabled: server.config.enabled,
                importable: server.importable,
                replaces_existing: existing.contains(&server.name),
                notices: server.notices.clone(),
            }
        })
        .collect();
    McpImportPreview {
        path: loaded.path.display().to_string(),
        file_name,
        servers,
        notices: loaded.outcome.notices.clone(),
    }
}

/// Validate the names selected in the review modal against the freshly parsed
/// file. Any empty, duplicate, unknown or non-importable selection is a clean
/// error (so `apply` never writes a partial import).
pub fn select_import_servers<'a>(
    outcome: &'a ImportOutcome,
    names: &[String],
) -> Result<Vec<&'a ImportedMcpServer>, String> {
    if names.is_empty() {
        return Err("Select at least one MCP server to import.".to_owned());
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut selected: Vec<&ImportedMcpServer> = Vec::new();
    for raw in names {
        let name = raw.trim();
        if name.is_empty() {
            return Err("Select at least one MCP server to import.".to_owned());
        }
        if !seen.insert(name) {
            return Err(format!(
                "MCP server `{name}` is selected more than once; preview the file again."
            ));
        }
        let Some(server) = outcome.servers.iter().find(|server| server.name == name) else {
            return Err(format!(
                "MCP server `{name}` is not in this file any more; preview it again."
            ));
        };
        if !server.importable {
            let reason = server
                .notices
                .first()
                .map(String::as_str)
                .unwrap_or("the entry is not a valid TruongCode MCP server");
            return Err(format!("MCP server `{name}` can't be imported: {reason}"));
        }
        selected.push(server);
    }
    Ok(selected)
}

/// Convert one validated imported server into the existing add/edit payload.
/// The values are filled in (an import is an explicit replacement, not a
/// blank-means-keep form edit); `cwd` is carried through for stdio servers.
pub fn imported_server_to_input(server: &ImportedMcpServer) -> McpServerInput {
    let transport = match server.config.transport {
        McpTransport::Stdio => "stdio",
        McpTransport::StreamableHttp => "http",
    };
    let env = server
        .config
        .env
        .iter()
        .map(|(key, value)| McpKeyValueInput {
            key: key.clone(),
            value: value.clone(),
        })
        .collect();
    let headers = server
        .config
        .headers
        .iter()
        .map(|(key, value)| McpKeyValueInput {
            key: key.clone(),
            value: value.clone(),
        })
        .collect();
    McpServerInput {
        name: server.name.clone(),
        original_name: None,
        transport: transport.to_owned(),
        command: server.config.command.clone().unwrap_or_default(),
        args: server.config.args.clone(),
        url: server.config.url.clone().unwrap_or_default(),
        env,
        headers,
        remove_env_keys: Vec::new(),
        remove_header_keys: Vec::new(),
        enabled: server.config.enabled,
        cwd: server.config.cwd.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_integrations::config::parse_opencode_mcp_import;

    fn existing(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn preview_dto_exposes_key_names_counts_sanitized_urls_and_never_values() {
        let outcome = parse_opencode_mcp_import(
            r#"{"mcp":{"servers":{
              "local":{"type":"local","command":["npx","-y","pkg"],"cwd":"/tmp","environment":{"SECRET_ENV":"env-secret-value"}},
              "remote":{"type":"remote","url":"https://user:pass@mcp.example.test/mcp?token=url-secret-value#frag","headers":{"Authorization":"Bearer header-secret-value"},"oauth":{"client_id":"oauth-secret-value"},"disabled":false},
              "off":{"type":"local","command":["echo","x"],"disabled":true},
              "bad":{"type":"local","command":[]}
            }}}"#,
        )
        .expect("parse");
        let loaded = LoadedOpenCodeImport {
            path: std::path::PathBuf::from("/tmp/opencode.json"),
            outcome,
        };
        let preview = build_mcp_import_preview(&loaded, &existing(&["local", "other"]));
        assert_eq!(preview.path, "/tmp/opencode.json");
        assert_eq!(preview.file_name, "opencode.json");
        let names: Vec<&str> = preview.servers.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["bad", "local", "off", "remote"]);
        let local = &preview.servers[1];
        assert_eq!(local.kind, "local");
        assert_eq!(local.summary, "npx -y pkg");
        assert_eq!(local.env_keys, vec!["SECRET_ENV"]);
        assert!(local.header_keys.is_empty());
        assert!(local.enabled);
        assert!(local.importable);
        assert!(local.replaces_existing);
        let remote = &preview.servers[3];
        assert_eq!(remote.kind, "remote");
        assert_eq!(remote.summary, "https://mcp.example.test/mcp");
        assert!(remote.env_keys.is_empty());
        assert_eq!(remote.header_keys, vec!["Authorization"]);
        // OAuth is an advisory notice only: the remote entry stays importable.
        assert!(remote.importable);
        assert!(remote.notices.iter().any(|n| n.contains("OAuth")));
        let off = &preview.servers[2];
        assert!(!off.enabled);
        let bad = &preview.servers[0];
        assert!(!bad.importable);
        assert!(bad.notices.iter().any(|n| n.contains("Missing `command`")));

        // No env/header/oauth secret value may appear anywhere in the DTO.
        let wire = serde_json::to_string(&preview).expect("serialize preview");
        for secret in [
            "env-secret-value",
            "url-secret-value",
            "header-secret-value",
            "oauth-secret-value",
            "user:pass",
        ] {
            assert!(!wire.contains(secret), "preview leaked `{secret}`: {wire}");
        }
    }

    #[test]
    fn selection_rejects_empty_unknown_duplicate_and_non_importable_names() {
        let outcome = parse_opencode_mcp_import(
            r#"{"mcp":{"servers":{
              "ok":{"type":"local","command":["echo","x"]},
              "bad":{"type":"local","command":[]}
            }}}"#,
        )
        .expect("parse");
        let none = select_import_servers(&outcome, &[]).expect_err("empty");
        assert!(none.contains("Select at least one MCP server"), "{none}");
        let blank = select_import_servers(&outcome, &["  ".to_owned()]).expect_err("blank");
        assert!(blank.contains("Select at least one MCP server"), "{blank}");
        let unknown = select_import_servers(&outcome, &["ghost".to_owned()]).expect_err("unknown");
        assert!(unknown.contains("not in this file"), "{unknown}");
        let duplicate =
            select_import_servers(&outcome, &["ok".to_owned(), "ok".to_owned()]).expect_err("dup");
        assert!(duplicate.contains("more than once"), "{duplicate}");
        let bad = select_import_servers(&outcome, &["bad".to_owned()]).expect_err("bad");
        assert!(bad.contains("can't be imported"), "{bad}");
        let ok = select_import_servers(&outcome, &["ok".to_owned()]).expect("ok");
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].name, "ok");
    }

    #[test]
    fn input_conversion_keeps_cwd_values_and_enabled_flag() {
        let outcome = parse_opencode_mcp_import(
            r#"{"mcp":{"servers":{
              "local":{"type":"local","command":["npx","-y","pkg"],"cwd":"/work","environment":{"EMPTY":"","TOKEN":"secret"},"disabled":true},
              "remote":{"type":"remote","url":"https://mcp.example.test/mcp?token=keep","headers":{"Authorization":"Bearer t"}}
            }}}"#,
        )
        .expect("parse");
        let local = imported_server_to_input(
            outcome
                .servers
                .iter()
                .find(|s| s.name == "local")
                .expect("local"),
        );
        assert_eq!(local.name, "local");
        assert_eq!(local.transport, "stdio");
        assert_eq!(local.command, "npx");
        assert_eq!(local.args, vec!["-y", "pkg"]);
        assert_eq!(local.cwd.as_deref(), Some("/work"));
        assert!(!local.enabled);
        assert_eq!(
            local.env,
            vec![
                McpKeyValueInput {
                    key: "EMPTY".to_owned(),
                    value: String::new()
                },
                McpKeyValueInput {
                    key: "TOKEN".to_owned(),
                    value: "secret".to_owned()
                },
            ]
        );
        let remote = imported_server_to_input(
            outcome
                .servers
                .iter()
                .find(|s| s.name == "remote")
                .expect("remote"),
        );
        assert_eq!(remote.transport, "http");
        assert_eq!(remote.url, "https://mcp.example.test/mcp?token=keep");
        assert_eq!(remote.headers.len(), 1);
        assert!(remote.cwd.is_none());
        assert!(remote.enabled);
    }
}
