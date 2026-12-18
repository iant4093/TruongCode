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

    fn invoke(&self, args: &[&str], success: bool) {
        let root = self.root.path();
        let result = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .args(["mcp", "add"])
            .args(args)
            .env("XDG_CONFIG_HOME", root.join("cfg"))
            .env("APPDATA", root.join("cfg"))
            .env("XDG_DATA_HOME", root.join("data"))
            .env("LOCALAPPDATA", root.join("data"))
            .env("XDG_STATE_HOME", root.join("state"))
            .env("HOME", root)
            .env("USERPROFILE", root)
            .current_dir(&self.paths.workspace_root)
            .output()
            .unwrap();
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
