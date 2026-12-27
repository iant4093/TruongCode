//! Real Git checkout and headless session against a loopback provider.
mod support;

use serde_json::Value;
use std::{fs, path::Path, process::Command};
use support::MockCassetteServer;
use tempfile::TempDir;

fn git(dir: &Path, args: &[&str]) -> String {
    let result = Command::new("git")
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", dir.join("no-global-config"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_WORK_TREE")
        .args([
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "user.name=Test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

fn command(root: &Path) -> tokio::process::Command {
    base_command(root, &["run", "--json"])
}

fn base_command(root: &Path, args: &[&str]) -> tokio::process::Command {
    let mut run = tokio::process::Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
    run.current_dir(root.join("source"))
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", root.join("no-global-config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("LOCALAPPDATA", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("APPDATA", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("OPENCODE_RS_MODELS", root.join("catalog.toml"))
        .env("ANTHROPIC_API_KEY", "local-test")
        .args(args);
    run
}

#[tokio::test]
async fn worktree_lists_keep_profiles_absent_on_lookup_errors_success_and_closed_output() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    let list = |extra: &[&str]| {
        let mut cmd = base_command(root, &["worktree", "list"]);
        cmd.env_remove("ANTHROPIC_API_KEY")
            .env("OPENCODE_RS_LOG", "trace")
            .env("GIT_CEILING_DIRECTORIES", root)
            .args(extra);
        cmd
    };
    for extra in [&[][..], &["--json"]] {
        let failed = list(extra).output().await.unwrap();
        assert_eq!(failed.status.code(), Some(1));
        assert!(failed.stdout.is_empty());
        assert!(String::from_utf8_lossy(&failed.stderr).contains("Not a git repository."));
        assert!(!root.join("state").exists());
    }
    git(&source, &["init", "-q", "-b", "main"]);
    git(&source, &["commit", "-qm", "fixture", "--allow-empty"]);
    fs::write(source.join("opencode.toml"), "private_invalid = [").unwrap();
    let before = git(&source, &["rev-parse", "HEAD"]);
    let mut receipts = Vec::new();
    for extra in [&[][..], &["--json"]] {
        let out = list(extra).output().await.unwrap();
        assert!(out.status.success() && out.stderr.is_empty());
        if extra.is_empty() {
            let table = String::from_utf8_lossy(&out.stdout);
            let mut lines = table.lines();
            assert_eq!(
                lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
                ["STATE", "BRANCH", "DIRECTORY"]
            );
            assert!(lines.next().unwrap().starts_with("current, main  main"));
            assert!(lines.next().is_none());
        } else {
            let data: Value = serde_json::from_slice(&out.stdout).unwrap();
            let row = &data["worktrees"][0];
            assert_eq!(row["branch"], "main");
            assert_eq!(row["is_current"], true);
            assert_eq!(row["is_main"], true);
            assert_eq!(row["head"], before);
        }
        receipts.push((extra, out.stdout));
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let closed = list(extra)
            .stdout(std::process::Stdio::from(writer))
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
            .wait_with_output()
            .await
            .unwrap();
        assert!(closed.status.success() && closed.stderr.is_empty());
        assert!(!root.join("state").exists());
    }
    let log = root.join("state/opencode-rs/debug.log");
    for (extra, expected) in receipts {
        let logged = list(extra).arg("--log-level=debug").output().await.unwrap();
        assert!(logged.status.success() && logged.stderr.is_empty());
        assert_eq!(logged.stdout, expected);
    }
    let entries = fs::read(&log).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&entries)
            .matches("Local CLI diagnostics enabled")
            .count(),
        2
    );
    assert!(list(&[]).output().await.unwrap().status.success());
    assert_eq!(fs::read(&log).unwrap(), entries);
    assert!(!root.join("data").exists() && !root.join("config").exists());
    assert_eq!(git(&source, &["rev-parse", "HEAD"]), before);
}

#[tokio::test]
async fn worktree_turn_uses_committed_checkout_and_never_runs_project_startup() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q"]);
    fs::write(
        source.join("opencode.toml"),
        "default_model = \"test\"\n[worktree]\nstartup = \"echo unsafe > ran-startup\"\n",
    )
    .unwrap();
    fs::write(source.join("AGENTS.md"), "ONLY_IN_FRESH_CHECKOUT").unwrap();
    git(&source, &["add", "--", "AGENTS.md", "opencode.toml"]);
    git(&source, &["commit", "-qm", "temporary fixture"]);
    let original = git(&source, &["rev-parse", "HEAD"]);
    fs::write(source.join("AGENTS.md"), "UNCOMMITTED_IN_SOURCE").unwrap();
    fs::write(source.join("note.txt"), "USER_SELECTED_REFERENCE").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let hook = source.join(".git/hooks/post-checkout");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\ntouch ran-hook\n").unwrap();
        fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let replay = root.join("mock.jsonl");
    fs::write(
        &replay,
        include_str!("../../../tests/cassettes/anthropic/text_stream.jsonl").repeat(2),
    )
    .unwrap();
    let server = MockCassetteServer::start(&replay).await;
    let base = server.base_url().trim_end_matches('/');
    fs::write(
        root.join("catalog.toml"),
        format!(
            r#"
[[providers]]
id="anthropic"
kind="anthropic"
base_url="{base}"
api_key_env="ANTHROPIC_API_KEY"
[[models]]
id="test"
provider="anthropic"
context_window=200000
max_output=4096
supports_thinking=false
supports_caching=false
input_cost_per_mtok=1.0
output_cost_per_mtok=2.0
"#
        ),
    )
    .unwrap();
    for flag in ["--worktree=parser", "--worktree"] {
        let output = command(root)
            .args([flag, "Inspect", "--context-file", "note.txt"])
            .output()
            .await
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let data = String::from_utf8(output.stdout).unwrap();
        let events: Vec<Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events[0]["type"], "session_created");
        let directory = Path::new(events[0]["workspace_path"].as_str().unwrap());
        assert!(
            directory.starts_with(
                opencode_tui::runtime::canonicalize_workspace(&root.join("data")).unwrap()
            ),
            "{}",
            directory.display()
        );
        assert!(
            !directory.starts_with(opencode_tui::runtime::canonicalize_workspace(&source).unwrap())
        );
        assert!(stderr.contains("Created worktree"));
        assert!(directory.join(".git").is_file());
        assert!(!directory.join("ran-hook").exists());
        assert!(!directory.join("ran-startup").exists());
        assert!(!directory.join("note.txt").exists());
        assert_eq!(git(directory, &["rev-parse", "HEAD"]), original);
        let branch = git(directory, &["branch", "--show-current"]);
        if flag == "--worktree" {
            assert!(branch.starts_with("truongcode/run-"));
        } else {
            assert_eq!(branch, "truongcode/parser");
            let duplicate = command(root).args([flag, "again"]).output().await.unwrap();
            assert!(!duplicate.status.success());
            assert!(directory.join(".git").is_file());
        }
    }
    assert_eq!(
        fs::read_to_string(source.join("AGENTS.md")).unwrap(),
        "UNCOMMITTED_IN_SOURCE"
    );
    let list = base_command(root, &["worktree", "list", "--json"])
        .env_remove("ANTHROPIC_API_KEY")
        .env("OPENCODE_RS_MODELS", root.join("missing"))
        .output()
        .await
        .unwrap();
    assert!(
        list.status.success(),
        "{}",
        String::from_utf8_lossy(&list.stderr)
    );
    let inventory: Value = serde_json::from_slice(&list.stdout).unwrap();
    let rows = inventory["worktrees"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["is_current"], true);
    assert!(rows.iter().any(|row| row["branch"] == "truongcode/parser"));
    let listed = base_command(root, &["worktree", "list"])
        .output()
        .await
        .unwrap();
    assert!(listed.status.success());
    assert!(String::from_utf8(listed.stdout)
        .unwrap()
        .contains("truongcode/parser"));
    assert_eq!(server.request_count(), 2);
    assert_eq!(server.remaining_turns(), 0);
    for request in server.recorded_requests() {
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v1/messages");
        assert_eq!(request.header("x-api-key"), Some("local-test"));
        let payload = request.json();
        assert!(payload["system"]
            .to_string()
            .contains("ONLY_IN_FRESH_CHECKOUT"));
        assert!(!request.body.contains("UNCOMMITTED_IN_SOURCE"));
        assert!(request.body.contains("USER_SELECTED_REFERENCE"));
    }
    server.shutdown().await;
}

#[tokio::test]
async fn worktree_requires_a_safe_name_and_new_build_session_before_creation() {
    let root = TempDir::new().unwrap();
    let source = root.path().join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q"]);
    for flags in [
        vec!["--worktree=../escape"],
        vec!["--worktree=CON"],
        vec!["--worktree", "--continue"],
        vec![
            "--worktree",
            "--session",
            "bbf24ec3-53cb-4344-adef-149893575279",
        ],
        vec!["--worktree", "--fork", "--continue"],
        vec!["--worktree", "--mode", "plan"],
    ] {
        let result = command(root.path())
            .arg("hello")
            .args(&flags)
            .output()
            .await
            .unwrap();
        assert!(!result.status.success(), "{flags:?}");
        assert!(result.stdout.is_empty());
        assert!(!root.path().join("data/opencode-rs/worktrees").exists());
    }
}
