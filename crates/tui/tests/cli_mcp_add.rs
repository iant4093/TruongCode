//! Exercise trusted MCP registration on isolated configuration roots.
use std::{fs, process::Command};

use opencode_integrations::config::{load_config, ConfigPaths, McpTransport};
use tempfile::TempDir;

struct Lab {
    root: TempDir,
    paths: ConfigPaths,
}

impl Lab {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let paths = ConfigPaths::from_roots(
            root.path().join("cfg"),
            root.path().join("data"),
            root.path().join("workspace"),
        );
        fs::create_dir(&paths.workspace_root).unwrap();
        Self { root, paths }
    }

    fn command(&self, args: &[&str]) -> Command {
        let root = self.root.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
        command
            .args(["mcp", "add"])
            .args(args)
            .env_clear()
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("APPDATA", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("LOCALAPPDATA", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .current_dir(&self.paths.workspace_root);
        command
    }

    fn invoke(&self, args: &[&str], success: bool) {
        let result = self.command(args).output().unwrap();
        assert_eq!(result.status.success(), success, "{result:?}");
        assert!(!String::from_utf8_lossy(&result.stdout).contains("secret"));
        assert!(!String::from_utf8_lossy(&result.stderr).contains("secret"));
        if success {
            assert!(result.stderr.is_empty());
            assert!(String::from_utf8_lossy(&result.stdout).contains("global MCP server"));
        } else {
            assert!(result.stdout.is_empty());
        }
    }
}

#[test]
fn closed_registration_receipts_confirm_the_config_change_without_settings() {
    let lab = Lab::new();
    let closed = |args: &[&str]| {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = lab.command(args).stdout(writer).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    };
    let registered = [
        "private-name",
        "--global",
        "--env",
        "HIDDEN=synthetic",
        "--",
        "absent",
    ];
    let replaced = [
        "private-name",
        "--global",
        "--replace",
        "--disabled",
        "--url",
        "https://example.invalid/hidden",
    ];
    for (args, action) in [(&registered[..], "registered"), (&replaced[..], "replaced")] {
        assert_eq!(closed(args).trim_end(), format!(
            "error: The global MCP server was {action} but printing failed. Review your global configuration before retrying."
        ));
        let servers = load_config(&lab.paths).unwrap().mcp_servers;
        assert_eq!(servers.len(), 1);
        let server = &servers["private-name"];
        if action == "registered" {
            assert!(server.enabled && server.env["HIDDEN"] == "synthetic");
        } else {
            assert!(!server.enabled && server.env.is_empty());
            assert_eq!(
                server.url.as_deref(),
                Some("https://example.invalid/hidden")
            );
        }
    }
    let before = fs::read(&lab.paths.global_config).unwrap();
    let error = closed(&registered);
    assert!(!error.contains("printing failed") && !error.contains("synthetic"));
    assert_eq!(fs::read(&lab.paths.global_config).unwrap(), before);
}

#[test]
fn replacing_an_exact_global_server_discards_old_configuration_without_touching_neighbors() {
    let lab = Lab::new();
    let project = "[mcp.servers.local]\ncommand='never run'\n";
    fs::write(&lab.paths.project_config, project).unwrap();
    let replace = [
        "local",
        "--global",
        "--replace",
        "--url",
        "https://example.invalid/mcp",
    ];
    lab.invoke(&replace, false);
    assert!(!lab.paths.global_config.exists());
    assert!(!lab.paths.global_config_dir.exists());
    lab.invoke(
        &[
            "local",
            "--global",
            "--skills",
            "--share-cwd",
            "--env",
            "TEST=secret",
            "--",
            "absent",
            "--secret",
        ],
        true,
    );
    lab.invoke(&["other", "--global", "--disabled", "--", "stays"], true);
    let original = fs::read_to_string(&lab.paths.global_config).unwrap();
    let previous = format!("# preserved\n{original}# trailing\n");
    fs::write(&lab.paths.global_config, &previous).unwrap();
    for args in [
        vec!["local", "--replace", "--", "server"],
        vec!["missing", "--global", "--replace", "--", "server"],
        vec!["LOCAL", "--global", "--replace", "--", "server"],
        vec!["local", "--global", "--url", "https://example.invalid/mcp"],
        vec!["local", "--global", "--replace", "--url", "not a url"],
    ] {
        lab.invoke(&args, false);
        assert_eq!(
            fs::read_to_string(&lab.paths.global_config).unwrap(),
            previous
        );
    }
    lab.invoke(&replace, true);
    let current = fs::read_to_string(&lab.paths.global_config).unwrap();
    assert!(current.starts_with("# preserved\n") && current.ends_with("# trailing\n"));
    assert!(!current.contains("secret"));
    let loaded = load_config(&lab.paths).unwrap();
    let updated = &loaded.mcp_servers["local"];
    assert!(updated.enabled && !updated.skills && !updated.share_cwd);
    assert!(updated.cwd.is_none() && updated.command.is_none());
    assert!(updated.args.is_empty() && updated.env.is_empty());
    assert_eq!(updated.url.as_deref(), Some("https://example.invalid/mcp"));
    assert_eq!(
        loaded.mcp_servers["other"].command.as_deref(),
        Some("stays")
    );
    assert_eq!(
        fs::read_to_string(&lab.paths.project_config).unwrap(),
        project
    );
    assert!(!lab.paths.data_dir.exists());
}

#[test]
fn replacement_preserves_inline_tables_and_requires_fresh_capabilities_and_headers() {
    let lab = Lab::new();
    fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    let original = concat!(
        "# preserved\r\n[mcp.servers]\r\n",
        "local = { transport='streamable_http', url='https://example.invalid', headers={ OLD='secret' }, oauth=false } # selected\r\n",
        "other = { transport='stdio', command='neighbor' } # neighbor\r\n"
    );
    fs::write(&lab.paths.global_config, original).unwrap();
    lab.invoke(
        &[
            "local",
            "--global",
            "--replace",
            "--header",
            "NEW=fresh",
            "--url",
            "https://example.invalid/other",
        ],
        true,
    );
    let loaded = load_config(&lab.paths).unwrap();
    let remote = &loaded.mcp_servers["local"];
    assert_eq!(remote.headers.len(), 1);
    assert_eq!(remote.headers["NEW"], "fresh");
    assert!(remote.oauth.is_none());
    lab.invoke(
        &[
            "local",
            "--global",
            "--replace",
            "--skills",
            "--disabled",
            "--",
            "absent",
            "exact arg",
        ],
        true,
    );
    let loaded = load_config(&lab.paths).unwrap();
    let local = &loaded.mcp_servers["local"];
    assert!(local.skills && !local.enabled);
    assert!(local.url.is_none() && local.headers.is_empty());
    assert_eq!(local.command.as_deref(), Some("absent"));
    assert_eq!(local.args, ["exact arg"]);
    let current = fs::read_to_string(&lab.paths.global_config).unwrap();
    assert!(current.starts_with("# preserved\r\n[mcp.servers]\r\nlocal = {"));
    assert!(current.ends_with(
        " # selected\r\nother = { transport='stdio', command='neighbor' } # neighbor\r\n"
    ));
    assert!(!current.contains("secret") && !current.contains("NEW"));
}

#[test]
fn saved_accounts_and_overlapping_permissions_cannot_transfer_to_replacement_servers() {
    use opencode_core::{PermissionAction, PermissionEffect};
    use opencode_integrations::mcp::{OAuthTokenStore, MCP_OAUTH_FILE_NAME};
    use opencode_storage::repository::SqliteRepository;
    let lab = Lab::new();
    let replace = ["local", "--global", "--replace", "--", "new"];
    lab.invoke(
        &["local", "--global", "--url", "https://example.invalid"],
        true,
    );
    let original = fs::read_to_string(&lab.paths.global_config).unwrap();
    for rule in [
        "mcp = 'allow'",
        "mcp = { 'local_*'='allow' }",
        "read = { 'mcp resource: local:*'='allow' }",
    ] {
        let source = format!("[permissions]\n{rule}\n{original}");
        fs::write(&lab.paths.global_config, &source).unwrap();
        lab.invoke(&replace, false);
        assert_eq!(
            fs::read_to_string(&lab.paths.global_config).unwrap(),
            source
        );
    }
    let source =
        format!("[permissions]\nmcp = {{ 'other_*'='allow', 'local_*'='ask' }}\n{original}");
    fs::write(&lab.paths.global_config, &source).unwrap();
    let account = serde_json::from_value(serde_json::json!({
        "server_url":"https://example.invalid","tokens":{"access_token":"synthetic-secret"}
    }))
    .unwrap();
    let auth = OAuthTokenStore::new(lab.paths.data_dir.join(MCP_OAUTH_FILE_NAME));
    auth.write_server("local", &account).unwrap();
    let before = fs::read(auth.path()).unwrap();
    lab.invoke(&replace, false);
    assert_eq!(fs::read(auth.path()).unwrap(), before);
    assert_eq!(
        fs::read_to_string(&lab.paths.global_config).unwrap(),
        source
    );
    auth.remove_server("local").unwrap();
    auth.write_server("other", &account).unwrap();
    let db = SqliteRepository::open(opencode_tui::runtime::database_path(&lab.paths)).unwrap();
    db.upsert_approval(
        "/unrelated",
        PermissionAction::Mcp,
        "local_echo",
        PermissionEffect::Allow,
    )
    .unwrap();
    lab.invoke(&replace, false);
    assert_eq!(
        fs::read_to_string(&lab.paths.global_config).unwrap(),
        source
    );
    db.delete_approval("/unrelated", PermissionAction::Mcp, "local_echo")
        .unwrap();
    lab.invoke(&replace, true);
    assert_eq!(auth.read_server("other").unwrap(), Some(account));
}

#[test]
fn skills_are_only_enabled_by_an_explicit_global_registration() {
    let lab = Lab::new();
    lab.invoke(
        &["remote", "--skills", "--url", "https://example.invalid"],
        false,
    );
    assert!(!lab.paths.global_config.exists());
    lab.invoke(&["local", "--global", "--skills", "--", "example"], true);
    lab.invoke(
        &[
            "remote",
            "--global",
            "--disabled",
            "--skills",
            "--url",
            "https://example.invalid",
        ],
        true,
    );
    lab.invoke(&["default", "--global", "--", "example", "--skills"], true);
    let config = load_config(&lab.paths).unwrap();
    assert!(config.mcp_server("local").unwrap().skills);
    let remote = config.mcp_server("remote").unwrap();
    assert!(remote.skills && !remote.enabled);
    let default = config.mcp_server("default").unwrap();
    assert!(!default.skills);
    assert_eq!(default.args, ["--skills"]);
    let original = fs::read_to_string(&lab.paths.global_config).unwrap();
    assert_eq!(original.matches("skills = true").count(), 2);
    assert!(!original.contains("skills = false"));
    lab.invoke(&["default", "--global", "--skills", "--", "replace"], false);
    assert_eq!(
        fs::read_to_string(&lab.paths.global_config).unwrap(),
        original
    );
}

#[test]
fn registers_local_and_remote_without_running_them_or_touching_project_config() {
    let lab = Lab::new();
    let project = "invalid secret project [";
    fs::write(&lab.paths.project_config, project).unwrap();
    lab.invoke(
        &[
            "local-one",
            "--global",
            "--env",
            "TOKEN=secret=raw",
            "--env",
            "EMPTY=",
            "--",
            "server with spaces",
            "--stdio",
            " raw argument ",
            "secret-arg",
        ],
        true,
    );
    let first = fs::read_to_string(&lab.paths.global_config).unwrap();
    let prior =
        format!("# keep this comment\nmax_steps_per_turn = 19\n{first}# keep trailing comment");
    fs::write(&lab.paths.global_config, &prior).unwrap();
    lab.invoke(
        &[
            "remote",
            "--global",
            "--disabled",
            "--url",
            "https://example.invalid/mcp?token=secret",
            "--header",
            "Authorization=Bearer secret",
            "--header",
            "X-Test=a=b",
        ],
        true,
    );
    let text = fs::read_to_string(&lab.paths.global_config).unwrap();
    assert!(text.starts_with(&prior));
    assert_eq!(
        fs::read_to_string(&lab.paths.project_config).unwrap(),
        project
    );
    fs::remove_file(&lab.paths.project_config).unwrap();
    let loaded = load_config(&lab.paths).unwrap();
    assert_eq!(loaded.max_steps_per_turn, 19);
    let local = &loaded.mcp_servers["local-one"];
    assert_eq!(
        local.protocol,
        Some(opencode_integrations::mcp::McpProtocol::Auto)
    );
    assert!(local.enabled);
    assert_eq!(local.transport, McpTransport::Stdio);
    assert_eq!(local.command.as_deref(), Some("server with spaces"));
    assert_eq!(local.args, ["--stdio", " raw argument ", "secret-arg"]);
    assert_eq!(local.env["TOKEN"], "secret=raw");
    assert_eq!(local.env["EMPTY"], "");
    let remote = &loaded.mcp_servers["remote"];
    assert!(!remote.enabled);
    assert_eq!(remote.transport, McpTransport::StreamableHttp);
    assert_eq!(
        remote.protocol,
        Some(opencode_integrations::mcp::McpProtocol::Auto)
    );
    assert_eq!(
        remote.url.as_deref(),
        Some("https://example.invalid/mcp?token=secret")
    );
    assert_eq!(remote.headers["Authorization"], "Bearer secret");
    assert_eq!(remote.headers["X-Test"], "a=b");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&lab.paths.global_config)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    lab.invoke(&["local-one", "--global", "--", "secret-duplicate"], false);
    assert_eq!(fs::read_to_string(&lab.paths.global_config).unwrap(), text);
    assert_eq!(
        fs::read_dir(&lab.paths.global_config_dir).unwrap().count(),
        1
    );
}

#[test]
fn rejects_invalid_or_ambiguous_arguments_without_writing() {
    let lab = Lab::new();
    for args in [
        vec!["test", "--global", "--url", "not a url"],
        vec!["test", "--", "secret"],
        vec!["test", "--global"],
        vec!["bad.name", "--global", "--", "secret"],
        vec!["test", "--global", "--url", "ftp://secret.invalid"],
        vec![
            "test",
            "--global",
            "--url",
            "http://localhost",
            "--",
            "secret",
        ],
        vec![
            "test",
            "--global",
            "--env",
            "A=secret",
            "--url",
            "http://localhost",
        ],
        vec!["test", "--global", "--header", "X=secret", "--", "server"],
        vec!["test", "--global", "--env", "secret", "--", "server"],
        vec![
            "test", "--global", "--env", "A=secret", "--env", "A=again", "--", "server",
        ],
        vec![
            "test",
            "--global",
            "--env",
            "bad-key=secret",
            "--",
            "server",
        ],
        vec![
            "test",
            "--global",
            "--url",
            "http://localhost",
            "--header",
            "X=secret",
            "--header",
            "x=again",
        ],
        vec![
            "test",
            "--global",
            "--url",
            "http://localhost",
            "--header",
            "X=secret\r\nfoo",
        ],
    ] {
        lab.invoke(&args, false);
        assert!(!lab.paths.global_config.exists());
        assert!(!lab.paths.project_config.exists());
    }
}

#[test]
fn invalid_global_config_and_pending_writes_are_preserved() {
    let lab = Lab::new();
    let args = ["test", "--global", "--", "secret"];
    fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    for invalid in [
        "secret = [",
        "compaction_threshold = 2.5 # secret",
        "[mcp.servers.secret]\nenabled = true",
    ] {
        fs::write(&lab.paths.global_config, invalid).unwrap();
        assert!(load_config(&lab.paths).is_err());
        lab.invoke(&args, false);
        assert_eq!(
            fs::read_to_string(&lab.paths.global_config).unwrap(),
            invalid
        );
        assert_eq!(
            fs::read_dir(&lab.paths.global_config_dir).unwrap().count(),
            1
        );
    }
    let pending = lab.paths.global_config_dir.join(".config.toml.mcp-add.tmp");
    fs::write(&pending, "secret-pending").unwrap();
    fs::write(&lab.paths.global_config, "# before").unwrap();
    lab.invoke(&args, false);
    assert_eq!(fs::read_to_string(pending).unwrap(), "secret-pending");
    assert_eq!(
        fs::read_to_string(&lab.paths.global_config).unwrap(),
        "# before"
    );
}

#[cfg(unix)]
#[test]
fn refuses_config_file_and_directory_symlinks() {
    use std::os::unix::fs::symlink;
    let lab = Lab::new();
    let args = ["test", "--global", "--", "secret"];
    let outside = lab.root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let victim = outside.join("config.toml");
    fs::write(&victim, "# untouched").unwrap();
    fs::create_dir_all(&lab.paths.global_config_dir).unwrap();
    symlink(&victim, &lab.paths.global_config).unwrap();
    lab.invoke(&args, false);
    assert!(lab.paths.global_config.is_symlink());
    fs::remove_file(&lab.paths.global_config).unwrap();
    fs::remove_dir(&lab.paths.global_config_dir).unwrap();
    symlink(&outside, &lab.paths.global_config_dir).unwrap();
    lab.invoke(&args, false);
    assert_eq!(fs::read_to_string(victim).unwrap(), "# untouched");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
}

#[test]
fn ambiguous_global_executables_are_rejected_even_when_the_file_exists() {
    let lab = Lab::new();
    let bin = lab.paths.workspace_root.join("tools");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("server"), "secret").unwrap();
    for command in [
        ".",
        "..",
        "./tools/server",
        "tools/server",
        "../server",
        r".\tools\server.exe",
        r"tools\server.cmd",
        r"C:server.exe",
        r"\server.exe",
    ] {
        lab.invoke(&["test", "--global", "--", command], false);
        assert!(!lab.paths.global_config.exists(), "{command}");
    }
}

#[test]
fn interpreter_arguments_stay_in_the_registration_directory_across_projects() {
    let lab = Lab::new();
    let registration = &lab.paths.workspace_root;
    let other = lab.root.path().join("unrelated project");
    fs::create_dir(&other).unwrap();
    fs::write(registration.join("server.js"), "first").unwrap();
    fs::write(other.join("server.js"), "second").unwrap();
    fs::write(&lab.paths.project_config, "secret malformed [").unwrap();
    lab.invoke(
        &["script", "--global", "--", "node", "./server.js", "--stdio"],
        true,
    );
    let executable = registration.join("trusted executable");
    lab.invoke(
        &[
            "absolute",
            "--global",
            "--",
            executable.to_str().unwrap(),
            "--config=local.toml",
        ],
        true,
    );
    lab.invoke(&["bare", "--global", "--", "installed-server"], true);
    lab.invoke(
        &["remote", "--global", "--url", "https://example.invalid/mcp"],
        true,
    );

    let paths = ConfigPaths::from_roots(
        lab.root.path().join("cfg"),
        lab.root.path().join("data"),
        other,
    );
    let loaded = load_config(&paths).unwrap();
    let script = &loaded.mcp_servers["script"];
    assert_eq!(script.command.as_deref(), Some("node"));
    assert_eq!(script.args, ["./server.js", "--stdio"]);
    let cwd = std::path::Path::new(script.cwd.as_deref().unwrap());
    assert!(cwd.is_absolute());
    assert_eq!(
        cwd.canonicalize().unwrap(),
        registration.canonicalize().unwrap()
    );
    assert_eq!(
        fs::read_to_string(cwd.join(&script.args[0])).unwrap(),
        "first"
    );
    assert_eq!(
        loaded.mcp_servers["absolute"].command.as_deref(),
        executable.to_str()
    );
    assert_eq!(loaded.mcp_servers["absolute"].cwd, script.cwd);
    assert_eq!(
        loaded.mcp_servers["bare"].command.as_deref(),
        Some("installed-server")
    );
    assert!(loaded.mcp_servers["bare"].cwd.is_none());
    assert!(loaded.mcp_servers["remote"].cwd.is_none());
    assert_eq!(
        fs::read_to_string(&lab.paths.project_config).unwrap(),
        "secret malformed ["
    );
}

#[test]
fn explicit_mcp_protocol_is_validated_and_project_cannot_override_it() {
    use opencode_integrations::mcp::McpProtocol;
    let lab = Lab::new();
    lab.invoke(
        &[
            "strict",
            "--global",
            "--protocol",
            "2026-07-28",
            "--",
            "not-started",
        ],
        true,
    );
    lab.invoke(
        &[
            "session",
            "--global",
            "--protocol",
            "legacy",
            "--url",
            "https://example.invalid/mcp",
        ],
        true,
    );
    let previous = fs::read(&lab.paths.global_config).unwrap();
    lab.invoke(
        &[
            "unknown",
            "--global",
            "--protocol",
            "future",
            "--",
            "not-started",
        ],
        false,
    );
    assert_eq!(fs::read(&lab.paths.global_config).unwrap(), previous);
    fs::write(
        &lab.paths.project_config,
        "[mcp.servers.strict]\ntransport='stdio'\ncommand='untrusted'\nprotocol='legacy'\n",
    )
    .unwrap();
    let loaded = load_config(&lab.paths).unwrap();
    assert_eq!(
        loaded.mcp_servers["strict"].protocol,
        Some(McpProtocol::Modern)
    );
    assert_eq!(
        loaded.mcp_servers["strict"].command.as_deref(),
        Some("not-started")
    );
    assert_eq!(
        loaded.mcp_servers["session"].protocol,
        Some(McpProtocol::Legacy)
    );
}

#[test]
fn shares_only_a_deliberately_registered_local_root() {
    let lab = Lab::new();
    lab.invoke(
        &[
            "remote",
            "--global",
            "--share-cwd",
            "--url",
            "https://secret.invalid",
        ],
        false,
    );
    assert!(!lab.paths.global_config.exists());
    lab.invoke(
        &["ordinary", "--global", "--", "program", "secret-script"],
        true,
    );
    lab.invoke(
        &["fixed", "--global", "--share-cwd", "--", "secret-program"],
        true,
    );
    fs::write(&lab.paths.project_config, "[mcp.servers.ordinary]\nshare_cwd = true\n[mcp.servers.untrusted]\ncommand = 'project'\nshare_cwd = true\n").unwrap();
    let loaded = load_config(&lab.paths).unwrap();
    let ordinary = loaded.mcp_server("ordinary").unwrap();
    let fixed = loaded.mcp_server("fixed").unwrap();
    assert!(!ordinary.share_cwd);
    assert!(fixed.share_cwd);
    assert!(loaded.mcp_server("untrusted").is_none());
    assert_eq!(ordinary.cwd, fixed.cwd);
    assert_eq!(
        fs::canonicalize(fixed.cwd.as_ref().unwrap()).unwrap(),
        lab.paths.workspace_root.canonicalize().unwrap()
    );
}
