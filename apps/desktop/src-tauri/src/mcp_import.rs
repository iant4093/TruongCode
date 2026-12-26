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
use opencode_integrations::mcp::{McpOAuthSetting, McpTransport};

use crate::dto::{McpImportPreview, McpImportServerPreview};
use crate::settings::{McpKeyValueInput, McpOAuthInput, McpServerInput};

/// Build the secret-free review DTO from a parsed import plus the existing
/// global server names (for the `replaces_existing` warning).
pub fn build_mcp_import_preview(
    review_id: uuid::Uuid,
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
                protocol: server.config.protocol,
                timeout: server.config.timeout,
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
        review_id,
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
        if name != raw {
            return Err("Select the exact names from the MCP review.".to_owned());
        }
        if !seen.insert(name) {
            return Err("An MCP server is selected more than once. Review the file again.".into());
        }
        let Some(server) = outcome.servers.iter().find(|server| server.name == name) else {
            return Err("A selected MCP server is not in this file. Review the file again.".into());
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
    // T67: OpenCode remote `oauth` settings are carried server-side through
    // `config.oauth` into the global-config write (never into the preview DTO).
    let oauth = match &server.config.oauth {
        None => None,
        Some(McpOAuthSetting::Enabled(false)) => Some(McpOAuthInput {
            disabled: true,
            ..McpOAuthInput::default()
        }),
        Some(McpOAuthSetting::Enabled(true)) => Some(McpOAuthInput {
            auto: true,
            ..McpOAuthInput::default()
        }),
        Some(McpOAuthSetting::Config(config)) => Some(McpOAuthInput {
            client_id: config.client_id.clone(),
            client_secret: config.client_secret.clone(),
            scope: config.scope.clone(),
            redirect_uri: config.redirect_uri.clone(),
            auth_server_metadata_url: config.auth_server_metadata_url.clone(),
            ..McpOAuthInput::default()
        }),
    };
    McpServerInput {
        name: server.name.clone(),
        protocol: server.config.protocol,
        timeout: Some(server.config.timeout),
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
        share_cwd: None,
        oauth,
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
    fn reviewed_timeouts_are_private_on_error_and_written_only_to_selected_servers() {
        let loaded = LoadedOpenCodeImport {
            path: std::path::PathBuf::from("opencode.json"),
            outcome: parse_opencode_mcp_import(
                r#"{"experimental":{"mcp_timeout":30},"mcp":{
                    "timeout":{"startup":10,"catalog":20,"secret-key":"secret-value"},
                    "servers":{
                        "bad":{"type":"local","command":["bad"],"timeout":{"startup":"secret-entry"}},
                        "keep":{"type":"local","command":["skip"],"timeout":100},
                        "pick":{"type":"local","command":["selected"],"timeout":{"catalog":21},"disabled":true}
                    }
                }}"#,
            )
            .unwrap(),
        };
        let preview = build_mcp_import_preview(uuid::Uuid::new_v4(), &loaded, &existing(&["keep"]));
        let wire = serde_json::to_value(&preview).unwrap();
        assert!(!wire.to_string().contains("secret"));
        let selected = &wire["servers"][2];
        assert_eq!(selected["name"], "pick");
        assert_eq!(
            selected["timeout"],
            serde_json::json!({"startup":10,"catalog":21,"execution":30})
        );
        assert_eq!(wire["servers"][0]["importable"], false);
        let error =
            select_import_servers(&loaded.outcome, &["pick".into(), "bad".into()]).unwrap_err();
        assert!(error.contains("Invalid `timeout`"));
        assert!(!error.contains("secret"));

        let mut settings: toml::Table =
            "[mcp.timeout]\nstartup = 45\n[mcp.servers.keep]\ncommand = 'existing'\n"
                .parse()
                .unwrap();
        let before = settings.clone();
        let rows = select_import_servers(&loaded.outcome, &["pick".into()]).unwrap();
        assert_eq!(rows.len(), 1);
        let input = imported_server_to_input(rows[0]);
        assert!(!crate::settings::apply_imported_mcp_server(&mut settings, &input).unwrap());
        let mcp = &settings["mcp"];
        assert_eq!(mcp["timeout"], before["mcp"]["timeout"]);
        assert_eq!(mcp["servers"]["keep"], before["mcp"]["servers"]["keep"]);
        assert_eq!(mcp["servers"].as_table().unwrap().len(), 2);
        let picked = &mcp["servers"]["pick"];
        assert_eq!(picked["enabled"].as_bool(), Some(false));
        assert_eq!(
            serde_json::to_value(&picked["timeout"]).unwrap(),
            selected["timeout"]
        );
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
        let preview = build_mcp_import_preview(
            uuid::Uuid::new_v4(),
            &loaded,
            &existing(&["local", "other"]),
        );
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
        // T67: OAuth is mapped (not a notice); the remote entry stays importable
        // and the client id/secret never reach the preview DTO.
        assert!(remote.importable);
        assert!(
            !remote.notices.iter().any(|n| n.contains("OAuth")),
            "{:?}",
            remote.notices
        );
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
        assert!(select_import_servers(&outcome, &[" ok ".to_owned()]).is_err());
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
    #[test]
    fn imported_oauth_settings_are_carried_into_the_write_input() {
        let outcome = parse_opencode_mcp_import(
            r#"{"mcp":{"servers":{
              "remote":{"type":"remote","url":"https://mcp.example.test/mcp","oauth":{"client_id":"cid","client_secret":"sec","scope":"mcp:tools","redirect_uri":"http://127.0.0.1:43210/callback"}},
              "off":{"type":"remote","url":"https://off.example.test/mcp","oauth":false},
              "auto":{"type":"remote","url":"https://auto.example.test/mcp","oauth":true},
              "plain":{"type":"remote","url":"https://plain.example.test/mcp"}
            }}}"#,
        )
        .expect("parse");
        let input_for = |name: &str| {
            imported_server_to_input(
                outcome
                    .servers
                    .iter()
                    .find(|server| server.name == name)
                    .unwrap_or_else(|| panic!("missing `{name}`")),
            )
        };
        let remote = input_for("remote").oauth.expect("oauth carried");
        assert_eq!(remote.client_id.as_deref(), Some("cid"));
        assert_eq!(remote.client_secret.as_deref(), Some("sec"));
        assert_eq!(remote.scope.as_deref(), Some("mcp:tools"));
        assert_eq!(
            remote.redirect_uri.as_deref(),
            Some("http://127.0.0.1:43210/callback")
        );
        assert!(!remote.disabled && !remote.auto);
        let off = input_for("off").oauth.expect("oauth=false carried");
        assert!(off.disabled);
        let auto = input_for("auto").oauth.expect("oauth=true carried");
        assert!(auto.auto && !auto.disabled);
        assert!(input_for("plain").oauth.is_none());
    }
}
