//! T29 — OpenCode MCP config import parser tests.
//!
//! Pure JSON/JSONC → `ImportOutcome` mapping plus explicit-path reading,
//! size/UTF-8/symlink guards, preview-safe summaries and the no-secret-leak
//! property of notices. No runtime, no network and no spawned processes.

use std::collections::BTreeMap;

use opencode_integrations::config::{
    load_opencode_mcp_import, load_opencode_mcp_import_with_digest, parse_opencode_mcp_import,
    sanitize_url_for_display, strip_jsonc, summarize_imported_server, LoadedOpenCodeImport,
    OpenCodeImportError, OPENCODE_MCP_IMPORT_MAX_BYTES,
};
use opencode_integrations::mcp::{McpOAuthConfig, McpOAuthSetting, McpServerConfig, McpTransport};
use serde_json::json;

#[test]
fn mcp_import_digest_covers_the_exact_bounded_read_before_jsonc_normalization() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("opencode.jsonc");
    let path = path.to_str().unwrap();
    let original = r#"{"mcp":{"one":{"type":"local","command":["one"]}}}"#;
    std::fs::write(path, original).unwrap();
    let (loaded, first) = load_opencode_mcp_import_with_digest(path).unwrap();
    assert_eq!(loaded, load_opencode_mcp_import(path).unwrap());
    assert_eq!(first, load_opencode_mcp_import_with_digest(path).unwrap().1);
    for prefix in [" ", "\u{feff}", "/*comment*/\n"] {
        std::fs::write(path, format!("{prefix}{original}")).unwrap();
        let (same, changed) = load_opencode_mcp_import_with_digest(path).unwrap();
        assert_eq!(same, loaded);
        assert_ne!(first, changed);
    }
}

fn config_of(
    outcome: &opencode_integrations::config::ImportOutcome,
    name: &str,
) -> McpServerConfig {
    outcome
        .servers
        .iter()
        .find(|server| server.name == name)
        .unwrap_or_else(|| panic!("missing imported server `{name}`"))
        .config
        .clone()
}

fn row_of<'a>(
    outcome: &'a opencode_integrations::config::ImportOutcome,
    name: &str,
) -> &'a opencode_integrations::config::ImportedMcpServer {
    outcome
        .servers
        .iter()
        .find(|server| server.name == name)
        .unwrap_or_else(|| panic!("missing imported server `{name}`"))
}

#[test]
fn current_local_and_remote_entries_map_to_truongcode_config() {
    let source = r#"
{
  "mcp": {
    "servers": {
      "linear": {
        "type": "local",
        "command": ["npx", "-y", "@linear/mcp-server", "--stdio"],
        "cwd": "/work/project",
        "environment": { "LINEAR_API_KEY": "lin-secret-value", "MODE": "read" },
        "timeout": 6000,
        "codemode": false
      },
      "docs": {
        "type": "remote",
        "url": "https://mcp.example.test/mcp",
        "headers": { "Authorization": "Bearer docs-secret-value" },
        "oauth": { "client_id": "client-123" },
        "pool": true,
        "protocol": "auto"
      }
    }
  }
}
"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse current config");
    assert_eq!(outcome.servers.len(), 2);
    assert!(
        outcome.notices.is_empty(),
        "no file-level notices: {:?}",
        outcome.notices
    );

    let linear = config_of(&outcome, "linear");
    assert_eq!(linear.name, "linear");
    assert_eq!(linear.transport, McpTransport::Stdio);
    assert_eq!(linear.command.as_deref(), Some("npx"));
    assert_eq!(linear.args, vec!["-y", "@linear/mcp-server", "--stdio"]);
    assert_eq!(linear.cwd.as_deref(), Some("/work/project"));
    let mut expected_env = BTreeMap::new();
    expected_env.insert("LINEAR_API_KEY".to_owned(), "lin-secret-value".to_owned());
    expected_env.insert("MODE".to_owned(), "read".to_owned());
    assert_eq!(linear.env, expected_env);
    assert!(linear.enabled, "default enabled");
    assert!(linear.url.is_none());
    assert!(linear.headers.is_empty());

    let docs = config_of(&outcome, "docs");
    assert_eq!(docs.transport, McpTransport::StreamableHttp);
    assert_eq!(docs.url.as_deref(), Some("https://mcp.example.test/mcp"));
    assert_eq!(
        docs.headers.get("Authorization").map(String::as_str),
        Some("Bearer docs-secret-value")
    );
    assert!(docs.command.is_none());
    assert!(docs.args.is_empty());
    assert!(docs.enabled, "default enabled");

    // Review notices cover imported limits and unsupported fields.
    let linear_notices = &row_of(&outcome, "linear").notices;
    assert!(
        linear_notices.iter().any(|n| n.contains("`timeout`")),
        "{linear_notices:?}"
    );
    assert!(
        linear_notices.iter().any(|n| n.contains("`codemode`")),
        "{linear_notices:?}"
    );
    // T67: remote `oauth` now maps to the TruongCode OAuth settings instead of
    // being dropped with a notice (the client id is not a secret).
    match docs.oauth.as_ref() {
        Some(McpOAuthSetting::Config(oauth)) => {
            assert_eq!(oauth.client_id.as_deref(), Some("client-123"));
            assert!(oauth.client_secret.is_none());
        }
        other => panic!("expected mapped oauth config, got {other:?}"),
    }
    let docs_notices = &row_of(&outcome, "docs").notices;
    assert_eq!(
        docs.protocol,
        Some(opencode_integrations::mcp::McpProtocol::Auto)
    );
    assert!(
        !docs_notices.iter().any(|n| n.contains("OAuth")),
        "oauth is supported now: {docs_notices:?}"
    );
    assert!(
        docs_notices.iter().any(|n| n.contains("`pool`")),
        "{docs_notices:?}"
    );
    assert!(
        docs_notices.iter().any(|n| n.contains("`protocol`")),
        "{docs_notices:?}"
    );
    assert!(row_of(&outcome, "linear").importable);
    assert!(row_of(&outcome, "docs").importable);
}

#[test]
fn command_string_is_accepted_with_no_args() {
    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{"solo":{"type":"local","command":"my-mcp-server"}}}}"#,
    )
    .expect("parse");
    let solo = config_of(&outcome, "solo");
    assert_eq!(solo.command.as_deref(), Some("my-mcp-server"));
    assert!(solo.args.is_empty());
    assert!(row_of(&outcome, "solo").importable);
}

#[test]
fn legacy_v1_entries_directly_under_mcp_use_enabled() {
    let source = r#"{
      "mcp": {
        "legacy_off": {
          "type": "local",
          "command": ["node", "old-server.js"],
          "environment": { "OLD": "1" },
          "enabled": false
        },
        "legacy_on": { "type": "remote", "url": "https://legacy.example.test/mcp", "enabled": true },
        "legacy_timeout": { "type": "remote", "url": "https://timeout.example.test/mcp", "timeout": 5000 }
      }
    }"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse legacy");
    let names: Vec<&str> = outcome.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["legacy_off", "legacy_on", "legacy_timeout"]);
    assert!(
        !config_of(&outcome, "legacy_off").enabled,
        "enabled:false → disabled"
    );
    assert_eq!(
        config_of(&outcome, "legacy_off").command.as_deref(),
        Some("node")
    );
    assert!(config_of(&outcome, "legacy_on").enabled);
    let timeout_row = row_of(&outcome, "legacy_timeout");
    assert!(timeout_row.importable);
    assert!(
        timeout_row.notices.iter().any(|n| n.contains("`timeout`")),
        "legacy server timeout still gets a notice: {:?}",
        timeout_row.notices
    );
}

#[test]
fn a_bare_disable_inherits_only_the_same_named_source_and_never_enables_a_peer() {
    let source = r#"{"mcp":{
        "docs":{"type":"local","command":["docs-tool","--stdio"]},
        "other":{"type":"local","command":["other-tool"]},
        "servers":{"docs":{"disabled":true},"absent":{"disabled":true},
            "unrelated":{"disabled":false},"another":{"type":"local","command":["tool"],"disabled":"yes"},
            "bad":{"type":"remote","url":"https://example.test/mcp","enabled":0}}
    }}"#;
    let out = parse_opencode_mcp_import(source).unwrap();
    let off = config_of(&out, "docs");
    assert_eq!(off.command.as_deref(), Some("docs-tool"));
    assert_eq!(off.args, ["--stdio"]);
    assert!(!off.enabled && row_of(&out, "docs").importable);
    assert!(config_of(&out, "other").enabled);
    assert!(!out
        .servers
        .iter()
        .any(|s| matches!(s.name.as_str(), "absent" | "unrelated")));
    for name in ["bad", "another"] {
        let row = row_of(&out, name);
        assert!(!row.importable && !row.config.enabled);
        assert!(row
            .notices
            .iter()
            .any(|notice| notice.contains("true") && notice.contains("false")));
    }
    assert!(!out.notices.iter().any(|s| s.contains("docs-tool")));
}

#[test]
fn disabled_true_disables_and_wins_over_legacy_enabled() {
    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{
          "off":{"type":"local","command":["a"],"disabled":true},
          "on":{"type":"local","command":["a"],"disabled":false},
          "legacy_off":{"type":"local","command":["a"],"disabled":true,"enabled":true}
        }}}"#,
    )
    .expect("parse");
    assert!(!config_of(&outcome, "off").enabled);
    assert!(config_of(&outcome, "on").enabled);
    assert!(
        !config_of(&outcome, "legacy_off").enabled,
        "current `disabled` wins over legacy `enabled`"
    );
}

#[test]
fn legacy_and_native_entries_merge_with_native_taking_the_same_name() {
    let source = r#"{
      "mcp": {
        "shared": { "type": "local", "command": ["legacy-command"], "enabled": false },
        "legacy_only": { "type": "local", "command": ["legacy-only"] },
        "servers": {
          "shared": { "type": "local", "command": ["native-command", "--new"] },
          "native_only": { "type": "remote", "url": "https://native.example.test/mcp" }
        }
      }
    }"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse mixed");
    let names: Vec<&str> = outcome.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["legacy_only", "native_only", "shared"]);
    let shared = config_of(&outcome, "shared");
    assert_eq!(shared.command.as_deref(), Some("native-command"));
    assert_eq!(shared.args, vec!["--new"]);
    assert!(
        shared.enabled,
        "native entry's default enabled wins over legacy enabled:false"
    );
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("Ignored legacy `mcp.shared`")),
        "{:?}",
        outcome.notices
    );
}

#[test]
fn reserved_legacy_keys_are_servers_only_with_a_raw_type_discriminator() {
    let source = r#"{
      "mcp": {
        "servers": { "type": "local", "command": ["reserved-servers"] },
        "timeout": { "type": "remote", "url": "https://reserved.example.test/mcp" }
      }
    }"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse reserved names");
    let names: Vec<&str> = outcome.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["servers", "timeout"]);
    assert_eq!(
        config_of(&outcome, "servers").command.as_deref(),
        Some("reserved-servers")
    );
    assert_eq!(
        config_of(&outcome, "timeout").url.as_deref(),
        Some("https://reserved.example.test/mcp")
    );
}

#[test]
fn top_level_mcp_timeout_and_non_entry_keys_are_skipped_with_notices() {
    let source = r#"{
      "mcp": {
        "timeout": { "startup": 5000 },
        "enabled": true,
        "servers": {
          "ok": { "type": "local", "command": ["echo", "x"] }
        }
      }
    }"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse");
    let names: Vec<&str> = outcome.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["ok"]);
    assert_eq!(
        serde_json::to_value(config_of(&outcome, "ok").timeout).unwrap(),
        json!({"startup":5000})
    );
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("top-level `mcp.timeout`")),
        "{:?}",
        outcome.notices
    );
    assert!(
        outcome.notices.iter().any(|n| n.contains("`mcp.enabled`")),
        "{:?}",
        outcome.notices
    );
}

#[test]
fn timeout_defaults_inherit_per_phase_and_only_the_winning_server_overrides_them() {
    let outcome = parse_opencode_mcp_import(
        r#"{
          "experimental":{"mcp_timeout":300},
          "mcp":{
            "timeout":{"startup":1,"catalog":200},
            "old":{"type":"local","command":["old"],"timeout":150},
            "collision":{"type":"local","command":["discarded"],"timeout":75},
            "servers":{
              "timeout":{"type":"local","command":["native"],"timeout":43200000},
              "collision":{"type":"remote","url":"https://example.org","timeout":{"startup":500}},
              "defaulted":{"type":"local","command":["defaulted"],"timeout":{}},
              "partial":{"type":"local","command":["partial"],"timeout":{"catalog":700,"execution":900}}
            }
          }
        }"#,
    )
    .unwrap();
    for (name, startup, catalog, execution) in [
        ("old", 150, 150, 150),
        ("timeout", 43200000, 43200000, 43200000),
        ("collision", 500, 200, 300),
        ("defaulted", 1, 200, 300),
        ("partial", 1, 700, 900),
    ] {
        let row = row_of(&outcome, name);
        assert!(row.importable, "{name}: {:?}", row.notices);
        assert_eq!(
            serde_json::to_value(row.config.timeout).unwrap(),
            json!({"startup": startup, "catalog": catalog, "execution": execution}),
            "{name}"
        );
    }
}

#[test]
fn legacy_experimental_timeout_skips_startup_and_reserved_server_names_are_preserved() {
    let outcome = parse_opencode_mcp_import(
        r#"{"experimental":{"mcp_timeout":42},"mcp":{
           "timeout":{"type":"local","command":["legacy"]},
           "servers":{"type":"remote","url":"https://example.org","timeout":99}
        }}"#,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(config_of(&outcome, "timeout").timeout).unwrap(),
        json!({"catalog":42,"execution":42})
    );
    assert_eq!(
        serde_json::to_value(config_of(&outcome, "servers").timeout).unwrap(),
        json!({"startup":99,"catalog":99,"execution":99})
    );
    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"timeout":701,"one":{"type":"local","command":["legacy"],"timeout":{"startup":555}}}}"#,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(config_of(&outcome, "one").timeout).unwrap(),
        json!({"startup":555,"catalog":701,"execution":701})
    );
}

#[test]
fn invalid_file_timeout_fields_are_diagnosed_independently_without_echoing_input() {
    let outcome = parse_opencode_mcp_import(
        r#"{"experimental":{"mcp_timeout":9},"mcp":{
           "timeout":{"startup":17,"catalog":0,"execution":"secret-value","secret-key":11},
           "one":{"type":"local","command":["one"]}
        }}"#,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(config_of(&outcome, "one").timeout).unwrap(),
        json!({"startup":17,"catalog":9,"execution":9})
    );
    let notices = outcome.notices.join(" ");
    assert!(notices.contains("invalid top-level `mcp.timeout`"));
    assert!(!notices.contains("secret"));
    let outcome = parse_opencode_mcp_import(
        r#"{"experimental":{"mcp_timeout":"secret-value"},"mcp":{
           "timeout":43200001,"two":{"type":"local","command":["two"]}
        }}"#,
    )
    .unwrap();
    assert!(config_of(&outcome, "two").timeout.is_empty());
    let notices = outcome.notices.join(" ");
    assert!(notices.contains("invalid `experimental.mcp_timeout`"));
    assert!(notices.contains("invalid top-level `mcp.timeout`"));
    assert!(!notices.contains("secret"));
}

#[test]
fn invalid_server_timeouts_block_only_the_affected_row_without_leaking_input() {
    for invalid in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!(43200001),
        json!(true),
        json!(null),
        json!([1, 2, 3]),
        json!("secret-value"),
        json!({"startup":1,"catalog":0}),
        json!({"execution":null}),
        json!({"secret-key":500}),
        json!({"startup":1,"execution":"secret-value"}),
    ] {
        let source = json!({"mcp":{"timeout":25,"servers":{
            "valid":{"type":"local","command":["valid"]},
            "broken":{"type":"remote","url":"https://example.org","timeout":invalid}
        }}});
        let outcome = parse_opencode_mcp_import(&source.to_string()).unwrap();
        let row = row_of(&outcome, "broken");
        assert!(!row.importable, "{invalid}");
        assert!(row.config.timeout.is_empty());
        let notices = row.notices.join(" ");
        assert!(notices.contains("Invalid `timeout`"));
        assert!(!notices.contains("secret"));
        assert!(row_of(&outcome, "valid").importable);
    }
}

#[test]
fn legacy_servers_and_timeout_can_be_native_maps_while_native_named_servers_stay_servers() {
    let source = r#"{
      "mcp": {
        "servers": {
          "timeout": { "type": "local", "command": ["native-timeout-name"] },
          "servers": { "type": "local", "command": ["native-servers-name"] }
        }
      }
    }"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse nested reserved names");
    let names: Vec<&str> = outcome.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["servers", "timeout"]);
    assert_eq!(
        config_of(&outcome, "timeout").command.as_deref(),
        Some("native-timeout-name")
    );
}

#[test]
fn jsonc_comments_trailing_commas_and_string_lookalikes_are_handled() {
    let source = "\u{feff}// leading comment\n{\n  /* block\n     comment */\n  \"mcp\": {\n    \"servers\": {\n      \"local\": {\n        \"type\": \"local\", // inline\n        \"command\": [\"npx\", \"-y\", \"pkg\"], /* trailing */\n        \"environment\": {\n          \"URL\": \"http://not-a-comment.example.test/a//b/*c*/\",\n          \"QUOTE\": \"a\\\" // still a string\",\n          \"SLASH\": \"/* not a comment */\",\n        },\n      },\n      \"remote\": {\n        \"type\": \"remote\",\n        \"url\": \"https://example.test/mcp?x=1//2\", // query stays\n        \"headers\": { \"X-Trace\": \"t//t\" },\n      },\n    },\n    \"ignored\": \"not a server\",\n  },\n}\n";
    let outcome = parse_opencode_mcp_import(source).expect("parse JSONC");
    let local = config_of(&outcome, "local");
    assert_eq!(local.command.as_deref(), Some("npx"));
    assert_eq!(local.args, vec!["-y", "pkg"]);
    assert_eq!(
        local.env.get("URL").map(String::as_str),
        Some("http://not-a-comment.example.test/a//b/*c*/")
    );
    assert_eq!(
        local.env.get("QUOTE").map(String::as_str),
        Some("a\" // still a string")
    );
    assert_eq!(
        local.env.get("SLASH").map(String::as_str),
        Some("/* not a comment */")
    );
    assert_eq!(
        config_of(&outcome, "remote")
            .headers
            .get("X-Trace")
            .map(String::as_str),
        Some("t//t")
    );
    assert!(
        outcome.notices.iter().any(|n| n.contains("`mcp.ignored`")),
        "{:?}",
        outcome.notices
    );
}

#[test]
fn strip_jsonc_preserves_newlines_and_rejects_unterminated_block_comments() {
    let stripped = strip_jsonc("{\n // c\n \"a\": [1, 2,],\n}").expect("strip");
    assert_eq!(
        stripped.matches('\n').count(),
        3,
        "newlines preserved: {stripped:?}"
    );
    let invalid = strip_jsonc("{\"a\": 1 /* never closed").expect_err("unterminated comment");
    assert!(
        invalid.to_string().contains("unterminated block comment"),
        "{invalid}"
    );
    // An unterminated string is not treated as a comment; serde reports it.
    let err = parse_opencode_mcp_import(
        "{\"mcp\": {\"servers\": {\"x\": {\"type\": \"local\", \"command\": [\"a\"] } }",
    )
    .expect_err("missing brace");
    assert!(
        err.to_string()
            .starts_with("Could not parse the OpenCode config:"),
        "{err}"
    );
}

#[test]
fn invalid_json_and_bad_roots_are_clean_errors() {
    let bad = parse_opencode_mcp_import("{\"mcp\": ").expect_err("invalid json");
    assert!(
        bad.to_string()
            .starts_with("Could not parse the OpenCode config:"),
        "{bad}"
    );
    let array = parse_opencode_mcp_import("[1, 2]").expect_err("array root");
    assert_eq!(array, OpenCodeImportError::NotAnObject);
    assert_eq!(
        parse_opencode_mcp_import("\"just a string\"").expect_err("string root"),
        OpenCodeImportError::NotAnObject
    );
    let mcp_array = parse_opencode_mcp_import("{\"mcp\": []}").expect_err("mcp array");
    assert_eq!(mcp_array, OpenCodeImportError::McpNotObject);
    assert_eq!(
        parse_opencode_mcp_import("{\"mcp\": \"nope\"}").expect_err("mcp string"),
        OpenCodeImportError::McpNotObject
    );
}

#[test]
fn missing_or_empty_mcp_is_a_clean_no_servers_error() {
    for source in [
        "{}",
        "{\"model\": \"something\"}",
        "{\"mcp\": {}}",
        "{\"mcp\": {\"servers\": {}}}",
        "{\"mcp\": {\"timeout\": 5000}}",
        "{\"mcp\": {\"servers\": {\"only\": {\"type\": \"sse\", \"url\": \"https://x.test\"}}}}",
    ] {
        let error = parse_opencode_mcp_import(source).expect_err(source);
        assert_eq!(
            error,
            OpenCodeImportError::NoServers,
            "expected NoServers for {source}"
        );
        assert_eq!(error.to_string(), "No MCP servers found in this file.");
    }
    let non_object_servers =
        parse_opencode_mcp_import("{\"mcp\": {\"servers\": []}}").expect_err("servers array");
    assert_eq!(non_object_servers, OpenCodeImportError::NoServers);
}

#[test]
fn missing_command_or_url_marks_entries_non_importable_with_reasons() {
    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{
          "no_cmd":{"type":"local"},
          "empty_cmd":{"type":"local","command":[]},
          "blank_cmd":{"type":"local","command":["   "]},
          "bad_cmd_type":{"type":"local","command":42},
          "bad_arg":{"type":"local","command":["node",""]},
          "no_url":{"type":"remote"},
          "blank_url":{"type":"remote","url":"  "},
          "bad_url":{"type":"remote","url":"ftp://mcp.example.test/mcp"},
          "bad_url_type":{"type":"remote","url":7},
          "unknown_type":{"type":"sse","url":"https://example.test/sse"},
          "missing_type":{"foo":1}
        }}}"#,
    )
    .expect("parse");
    let expected = [
        "bad_arg",
        "bad_cmd_type",
        "bad_url",
        "bad_url_type",
        "blank_cmd",
        "blank_url",
        "empty_cmd",
        "no_cmd",
        "no_url",
    ];
    let names: Vec<&str> = outcome.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, expected);
    for name in expected {
        let row = row_of(&outcome, name);
        assert!(!row.importable, "`{name}` must not be importable");
        assert!(!row.notices.is_empty(), "`{name}` needs a blocking notice");
    }
    assert!(row_of(&outcome, "no_cmd")
        .notices
        .iter()
        .any(|n| n.contains("Missing `command`")));
    assert!(row_of(&outcome, "empty_cmd")
        .notices
        .iter()
        .any(|n| n.contains("Missing `command`")));
    assert!(row_of(&outcome, "no_url")
        .notices
        .iter()
        .any(|n| n.contains("Missing `url`")));
    assert!(row_of(&outcome, "bad_url")
        .notices
        .iter()
        .any(|n| n.contains("http://")));
    // Unknown type and entries with no discriminator are skipped at file level.
    assert!(
        outcome
            .notices
            .iter()
            .any(|n| n.contains("unsupported type `sse`")),
        "{:?}",
        outcome.notices
    );
    assert!(
        outcome.notices.iter().any(|n| n.contains("missing `type`")),
        "{:?}",
        outcome.notices
    );
    // Notice-only unsupported fields do not make an entry non-importable.
    assert!(row_of(&outcome, "no_cmd")
        .notices
        .iter()
        .all(|n| !n.contains("timeout")));
}

#[test]
fn invalid_names_are_not_importable_and_legacy_enabled_only_entries_are_skipped() {
    let source = r#"{
      "mcp": {
        "Bad Name": { "type": "local", "command": ["a"] },
        "UPPER": { "type": "local", "command": ["a"] },
        "dot.name": { "type": "local", "command": ["a"] },
        "ok-name_1": { "type": "local", "command": ["a"] },
        "enabled_only": { "enabled": false }
      }
    }"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse");
    let names: Vec<&str> = outcome.servers.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["Bad Name", "UPPER", "dot.name", "ok-name_1"]);
    for name in ["Bad Name", "UPPER", "dot.name"] {
        let row = row_of(&outcome, name);
        assert!(!row.importable, "invalid config key `{name}`");
        assert!(
            row.notices.iter().any(|n| n.contains("lowercase letters")),
            "{name}: {:?}",
            row.notices
        );
    }
    assert!(row_of(&outcome, "ok-name_1").importable);
    assert!(
        outcome.notices.iter().any(|n| n.contains("enabled-only")),
        "{:?}",
        outcome.notices
    );

    let too_long = format!(
        "{{\"mcp\":{{\"servers\":{{\"{}\":{{\"type\":\"local\",\"command\":[\"a\"]}}}}}}}}",
        "a".repeat(65)
    );
    let outcome = parse_opencode_mcp_import(&too_long).expect("parse long name");
    assert!(!outcome.servers[0].importable);
    assert!(outcome.servers[0]
        .notices
        .iter()
        .any(|n| n.contains("64 characters")));
}

#[test]
fn env_and_header_entries_map_but_invalid_ones_are_blocking_and_never_echo_values() {
    let source = r#"{"mcp":{"servers":{
      "local":{"type":"local","command":["node","server.js"],
        "environment":{"GOOD":"good-value","BAD-KEY":"super-secret-bad-key-value","EMPTY":"","NUM":5,"LONG":"x","CTRL":"line\nbreak"},
        "headers":{"X-IGNORED":"header-on-local-secret"}},
      "remote":{"type":"remote","url":"https://mcp.example.test/mcp",
        "headers":{"Authorization":"Bearer super-secret-token","Bad Header":"bad-header-secret-value","EMPTY":""},
        "environment":{"IGNORED":"env-on-remote-secret"}}
    }}}"#;
    let outcome = parse_opencode_mcp_import(source).expect("parse");
    let local = row_of(&outcome, "local");
    assert!(!local.importable);
    // Valid keys are still mapped; the empty value is allowed for imports.
    assert_eq!(
        local.config.env.get("GOOD").map(String::as_str),
        Some("good-value")
    );
    assert_eq!(local.config.env.get("EMPTY").map(String::as_str), Some(""));
    assert!(!local.config.env.contains_key("BAD-KEY"));
    assert!(!local.config.env.contains_key("NUM"));
    // Notices may name the key but must never contain any env/header value.
    let notices = local.notices.join("\n");
    assert!(notices.contains("BAD-KEY"), "{notices}");
    assert!(notices.contains("must be a string"), "{notices}");
    assert!(notices.contains("control characters"), "{notices}");
    assert!(
        notices.contains("Ignored unsupported field `headers`"),
        "{notices}"
    );

    let remote = row_of(&outcome, "remote");
    assert!(!remote.importable);
    assert_eq!(
        remote
            .config
            .headers
            .get("Authorization")
            .map(String::as_str),
        Some("Bearer super-secret-token")
    );
    assert!(remote.config.headers.contains_key("EMPTY"));
    let remote_notices = remote.notices.join("\n");
    assert!(
        remote_notices.contains("Invalid header name `Bad Header`"),
        "{remote_notices}"
    );
    assert!(
        remote_notices.contains("Ignored unsupported field `environment`"),
        "{remote_notices}"
    );

    for secret in [
        "super-secret-bad-key-value",
        "bad-header-secret-value",
        "header-on-local-secret",
        "env-on-remote-secret",
        "line\nbreak",
    ] {
        assert!(
            !outcome.notices.join("\n").contains(secret),
            "file-level notices leaked `{secret}`"
        );
        for server in &outcome.servers {
            assert!(
                !server.notices.join("\n").contains(secret),
                "server `{}` notices leaked secret material",
                server.name
            );
        }
    }
}

#[test]
fn oauth_bool_and_object_settings_import_without_notices() {
    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{
          "plain":{"type":"remote","url":"https://a.example.test/mcp","oauth":false},
          "object":{"type":"remote","url":"https://b.example.test/mcp","oauth":{"client_id":"c","client_secret":"oauth-secret-value","scope":"mcp:tools","redirect_uri":"http://127.0.0.1:43210/callback","auth_server_metadata_url":"https://as.example.test/.well-known/oauth-authorization-server"}},
          "truthy":{"type":"remote","url":"https://c.example.test/mcp","oauth":true},
          "with_headers":{"type":"remote","url":"https://d.example.test/mcp","oauth":{"scope":"x"},"headers":{"Authorization":"Bearer t"}},
          "local":{"type":"local","command":["a"],"oauth":{"client_id":"ignored"}}
        }}}"#,
    )
    .expect("parse");
    assert_eq!(
        config_of(&outcome, "plain").oauth,
        Some(McpOAuthSetting::Enabled(false))
    );
    assert_eq!(
        config_of(&outcome, "truthy").oauth,
        Some(McpOAuthSetting::Enabled(true))
    );
    let object = row_of(&outcome, "object");
    assert!(
        object.importable,
        "oauth object imports: {:?}",
        object.notices
    );
    assert!(
        object.notices.is_empty(),
        "no oauth notices: {:?}",
        object.notices
    );
    assert_eq!(
        config_of(&outcome, "object").oauth,
        Some(McpOAuthSetting::Config(McpOAuthConfig {
            client_id: Some("c".to_owned()),
            client_secret: Some("oauth-secret-value".to_owned()),
            scope: Some("mcp:tools".to_owned()),
            redirect_uri: Some("http://127.0.0.1:43210/callback".to_owned()),
            auth_server_metadata_url: Some(
                "https://as.example.test/.well-known/oauth-authorization-server".to_owned()
            ),
        }))
    );
    let with_headers = row_of(&outcome, "with_headers");
    assert!(with_headers.importable);
    assert!(
        with_headers.notices.is_empty(),
        "{:?}",
        with_headers.notices
    );
    assert_eq!(
        config_of(&outcome, "with_headers")
            .headers
            .get("Authorization")
            .map(String::as_str),
        Some("Bearer t"),
        "headers still import alongside OAuth"
    );
    assert_eq!(
        config_of(&outcome, "with_headers").oauth,
        Some(McpOAuthSetting::Config(McpOAuthConfig {
            scope: Some("x".to_owned()),
            ..McpOAuthConfig::default()
        }))
    );
    // OAuth only applies to remote servers: a local entry keeps its notice.
    let local = row_of(&outcome, "local");
    assert!(
        local
            .notices
            .iter()
            .any(|n| n.contains("Ignored unsupported field `oauth`")),
        "{:?}",
        local.notices
    );
    assert!(config_of(&outcome, "local").oauth.is_none());

    // Preview-level secret scanning: DTOs never carry the source config, so the
    // parsed `client_secret` stays server-side; assert no notice leaks it.
    assert!(!outcome
        .servers
        .iter()
        .flat_map(|server| server.notices.iter())
        .any(|notice| notice.contains("oauth-secret-value")));
}

#[test]
fn malformed_or_unknown_oauth_fields_are_reported_cleanly() {
    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{
          "bad_type":{"type":"remote","url":"https://a.example.test/mcp","oauth":"yes"},
          "bad_shape":{"type":"remote","url":"https://b.example.test/mcp","oauth":{"client_id":42}},
          "extras":{"type":"remote","url":"https://c.example.test/mcp","oauth":{"client_id":"c","callback_port":9999,"unknown_extra":true}}
        }}}"#,
    )
    .expect("parse");
    assert!(!row_of(&outcome, "bad_type").importable);
    assert!(row_of(&outcome, "bad_type")
        .notices
        .iter()
        .any(|n| n.contains("`oauth` must be `true`, `false` or an object")));
    assert!(!row_of(&outcome, "bad_shape").importable);
    assert!(row_of(&outcome, "bad_shape")
        .notices
        .iter()
        .any(|n| n.contains("`oauth.client_id` must be a string")));
    let extras = row_of(&outcome, "extras");
    assert!(extras.importable);
    assert!(
        extras
            .notices
            .iter()
            .any(|n| n.contains("`oauth.callback_port`")),
        "{:?}",
        extras.notices
    );
    assert!(
        extras
            .notices
            .iter()
            .any(|n| n.contains("`oauth.unknown_extra`")),
        "{:?}",
        extras.notices
    );
    assert_eq!(
        config_of(&outcome, "extras").oauth,
        Some(McpOAuthSetting::Config(McpOAuthConfig {
            client_id: Some("c".to_owned()),
            ..McpOAuthConfig::default()
        }))
    );
}

#[test]
fn unknown_fields_are_ignored_with_notices_and_all_unsupported_fields_are_reported() {
    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{
          "local":{"type":"local","command":["a"],"timeout":5,"codemode":true,"protocol":"legacy","pool":false,"identity":"x","extra_field":1},
          "remote":{"type":"remote","url":"https://x.example.test/mcp","timeout":{"startup":1},"codemode":false,"protocol":"auto","pool":true,"identity":"work","other":true}
        }}}"#,
    )
    .expect("parse");
    let local = row_of(&outcome, "local");
    let local_text = local.notices.join("\n");
    for needle in [
        "`timeout`",
        "`codemode`",
        "`protocol`",
        "`pool`",
        "`identity`",
        "`extra_field`",
    ] {
        assert!(
            local_text.contains(needle),
            "local miss {needle}: {local_text}"
        );
    }
    assert!(local.importable);
    let remote_text = row_of(&outcome, "remote").notices.join("\n");
    for needle in [
        "`timeout`",
        "`codemode`",
        "`protocol`",
        "`pool`",
        "`identity`",
        "`other`",
    ] {
        assert!(
            remote_text.contains(needle),
            "remote miss {needle}: {remote_text}"
        );
    }
    assert!(row_of(&outcome, "remote").importable);
}

#[test]
fn summaries_use_sanitized_urls_and_never_include_secret_values() {
    assert_eq!(
        sanitize_url_for_display("https://user:pass@mcp.example.test:8443/mcp?token=sekret#frag"),
        "https://mcp.example.test:8443/mcp"
    );
    assert_eq!(
        sanitize_url_for_display("https://mcp.example.test/mcp?key=abc"),
        "https://mcp.example.test/mcp"
    );
    assert_eq!(
        sanitize_url_for_display("https://mcp.example.test#frag"),
        "https://mcp.example.test"
    );
    assert_eq!(
        sanitize_url_for_display("http://localhost:3000/mcp"),
        "http://localhost:3000/mcp"
    );
    assert_eq!(sanitize_url_for_display("not a url?x=1"), "not a url");
    assert_eq!(sanitize_url_for_display(""), "");

    let outcome = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{
          "local":{"type":"local","command":["npx","-y","pkg","--flag"],"environment":{"SECRET_ENV":"env-secret-123"}},
          "remote":{"type":"remote","url":"https://user:urlpass@mcp.example.test/mcp?token=url-secret-456#frag","headers":{"Authorization":"Bearer header-secret-789"}}
        }}}"#,
    )
    .expect("parse");
    let local_summary = summarize_imported_server(row_of(&outcome, "local"));
    assert_eq!(local_summary, "npx -y pkg --flag");
    let remote_summary = summarize_imported_server(row_of(&outcome, "remote"));
    assert_eq!(remote_summary, "https://mcp.example.test/mcp");
    for secret in [
        "env-secret-123",
        "url-secret-456",
        "header-secret-789",
        "urlpass",
    ] {
        assert!(!local_summary.contains(secret) && !remote_summary.contains(secret));
    }

    let no_url = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{"remote":{"type":"remote","headers":{"X":"secret"}}}}}"#,
    )
    .expect("parse missing url");
    assert_eq!(
        summarize_imported_server(row_of(&no_url, "remote")),
        "(no URL)"
    );
    let no_command = parse_opencode_mcp_import(r#"{"mcp":{"servers":{"local":{"type":"local"}}}}"#)
        .expect("parse missing command");
    assert_eq!(
        summarize_imported_server(row_of(&no_command, "local")),
        "(no command)"
    );
}

#[test]
fn argument_and_entry_count_limits_are_enforced() {
    let many_args: Vec<String> = (0..65).map(|index| format!("\"a{index}\"")).collect();
    let source = format!(
        "{{\"mcp\":{{\"servers\":{{\"many\":{{\"type\":\"local\",\"command\":[\"node\",{}]}}}}}}}}",
        many_args.join(",")
    );
    let outcome = parse_opencode_mcp_import(&source).expect("parse many args");
    let row = row_of(&outcome, "many");
    assert!(!row.importable);
    assert!(
        row.notices
            .iter()
            .any(|n| n.contains("at most 64 arguments")),
        "{:?}",
        row.notices
    );
    assert_eq!(row.config.args.len(), 64, "args are bounded");

    let long_arg = "x".repeat(2049);
    let source = format!(
        "{{\"mcp\":{{\"servers\":{{\"long\":{{\"type\":\"local\",\"command\":[\"node\",\"{long_arg}\"]}}}}}}}}"
    );
    let outcome = parse_opencode_mcp_import(&source).expect("parse long arg");
    let row = row_of(&outcome, "long");
    assert!(!row.importable);
    assert!(
        row.notices.iter().any(|n| n.contains("2048 characters")),
        "{:?}",
        row.notices
    );
}

#[test]
fn load_reads_an_explicit_regular_file_and_symlinks_to_regular_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("opencode.jsonc");
    std::fs::write(
        &file,
        "// config\n{\"mcp\":{\"servers\":{\"echo\":{\"type\":\"local\",\"command\":[\"echo\",\"x\"]},}},}\n",
    )
    .expect("write fixture");
    let loaded = load_opencode_mcp_import(file.to_str().expect("utf8 path")).expect("load");
    let LoadedOpenCodeImport { path, outcome } = loaded;
    assert_eq!(path, std::fs::canonicalize(&file).expect("canonical"));
    assert_eq!(outcome.servers.len(), 1);
    assert_eq!(outcome.servers[0].name, "echo");

    #[cfg(unix)]
    {
        let link = dir.path().join("link.json");
        std::os::unix::fs::symlink(&file, &link).expect("symlink");
        let loaded =
            load_opencode_mcp_import(link.to_str().expect("utf8 path")).expect("load symlink");
        assert_eq!(
            loaded.path,
            std::fs::canonicalize(&file).expect("canonical")
        );
        assert_eq!(loaded.outcome.servers.len(), 1);
    }
}

#[test]
fn load_rejects_bad_paths_non_files_oversized_and_invalid_utf8() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("opencode.json");
    std::fs::write(
        &file,
        "{\"mcp\":{\"servers\":{\"echo\":{\"type\":\"local\",\"command\":[\"echo\"]}}}}",
    )
    .expect("write fixture");

    assert_eq!(
        load_opencode_mcp_import("").expect_err("empty"),
        OpenCodeImportError::EmptyPath
    );
    assert_eq!(
        load_opencode_mcp_import("  ").expect_err("blank"),
        OpenCodeImportError::EmptyPath
    );
    assert_eq!(
        load_opencode_mcp_import("relative/opencode.json").expect_err("relative"),
        OpenCodeImportError::RelativePath
    );
    let missing = dir.path().join("missing.json");
    assert_eq!(
        load_opencode_mcp_import(missing.to_str().expect("utf8 path")).expect_err("missing"),
        OpenCodeImportError::NotFound
    );
    assert_eq!(
        load_opencode_mcp_import(dir.path().to_str().expect("utf8 path")).expect_err("directory"),
        OpenCodeImportError::NotAFile
    );

    // Invalid UTF-8 is a clean error, not a lossy parse.
    let invalid = dir.path().join("invalid.json");
    std::fs::write(&invalid, [0xff, 0xfe, 0xfd]).expect("write invalid utf8");
    assert_eq!(
        load_opencode_mcp_import(invalid.to_str().expect("utf8 path")).expect_err("utf8"),
        OpenCodeImportError::InvalidUtf8
    );

    // Exactly at the cap parses; one byte over is rejected before reading.
    let at_cap = dir.path().join("at-cap.json");
    let prefix = "{\"mcp\":{\"servers\":{\"echo\":{\"type\":\"local\",\"command\":[\"echo\"]}}}}";
    let mut padded = prefix.to_owned();
    padded.push_str(&" ".repeat(OPENCODE_MCP_IMPORT_MAX_BYTES - prefix.len()));
    assert_eq!(padded.len(), OPENCODE_MCP_IMPORT_MAX_BYTES);
    std::fs::write(&at_cap, &padded).expect("write at-cap file");
    assert!(
        load_opencode_mcp_import(at_cap.to_str().expect("utf8 path")).is_ok(),
        "file at the 2 MiB cap is accepted"
    );

    let over = dir.path().join("over.json");
    padded.push(' ');
    std::fs::write(&over, &padded).expect("write over-cap file");
    let error = load_opencode_mcp_import(over.to_str().expect("utf8 path")).expect_err("too large");
    assert_eq!(error, OpenCodeImportError::TooLarge);
    assert_eq!(
        error.to_string(),
        "The selected OpenCode config file is too large to import (maximum 2 MB)."
    );

    // Empty file / invalid JSON / no mcp: clean typed errors.
    let empty = dir.path().join("empty.json");
    std::fs::write(&empty, "").expect("write empty");
    assert!(matches!(
        load_opencode_mcp_import(empty.to_str().expect("utf8 path")),
        Err(OpenCodeImportError::InvalidJson(_))
    ));
    let no_mcp = dir.path().join("other.json");
    std::fs::write(&no_mcp, "{\"model\": \"x\"}").expect("write no mcp");
    assert_eq!(
        load_opencode_mcp_import(no_mcp.to_str().expect("utf8 path")).expect_err("no mcp"),
        OpenCodeImportError::NoServers
    );
}

#[test]
fn imported_working_directories_never_grant_roots() {
    let result = parse_opencode_mcp_import(
        r#"{"mcp":{"servers":{
      "local":{"command":["example"],"cwd":"/trusted","share_cwd":true,"shareCwd":true},
      "remote":{"url":"https://example.invalid","share_cwd":true}
    }}}"#,
    )
    .unwrap();
    assert_eq!(config_of(&result, "local").cwd.as_deref(), Some("/trusted"));
    assert!(!config_of(&result, "local").share_cwd);
    assert!(!config_of(&result, "remote").share_cwd);
}
