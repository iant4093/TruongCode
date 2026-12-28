use std::process::{Command, Stdio};

use clap::Parser;
use opencode_tui::cli::Cli;

#[test]
fn profile_export_requires_an_explicit_scope_and_new_output_path() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            ["opencode-rs", "auth", "export"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    assert!(parse(&["provider", "--output", "backup"]).is_ok());
    assert!(parse(&["--all", "-o", "backup"]).is_ok());
    assert!(parse(&["--output", "backup"]).is_err());
    assert!(parse(&["--all", "provider", "-o", "backup"]).is_err());
    assert!(parse(&["--all"]).is_err());
    assert!(parse(&["--all", "-o", "backup", "--passphrase", "test"]).is_err());
    assert!(Cli::try_parse_from(["opencode-rs", "auth", "import", "backup"]).is_ok());
}

#[test]
fn profile_transfer_refuses_pipes_before_opening_any_account_or_backup_file() {
    let root = tempfile::tempdir().unwrap();
    for args in [
        &["export", "--all", "-o", "backup"][..],
        &["import", "backup"][..],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .arg("auth")
            .args(args)
            .current_dir(root.path())
            .env("HOME", root.path())
            .env("XDG_DATA_HOME", root.path())
            .env("XDG_CONFIG_HOME", root.path())
            .env("XDG_STATE_HOME", root.path())
            .env("LOCALAPPDATA", root.path())
            .env("APPDATA", root.path())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8_lossy(&result.stderr).contains("interactive terminal"));
        assert!(!root.path().join("backup").exists());
    }
}

#[test]
fn auth_import_stdin_help_requires_a_separate_private_terminal_and_forbids_secret_flags() {
    let parse = |args: &[&str]| {
        Cli::try_parse_from(
            ["opencode-rs", "auth", "import"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    assert!(parse(&[]).is_ok());
    assert!(parse(&["backup.bin"]).is_ok());
    assert!(parse(&["--dry-run"]).is_ok());
    assert!(parse(&["backup.bin", "--dry-run"]).is_ok());
    assert!(parse(&["--dry-run", "--passphrase", "unacceptable"]).is_err());
    assert!(parse(&["one", "two"]).is_err());
    assert!(parse(&["--passphrase", "unacceptable"]).is_err());
    let help = parse(&["--help"]).unwrap_err();
    assert_eq!(help.kind(), clap::error::ErrorKind::DisplayHelp);
    let text = help
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for expected in [
        "[FILE]",
        "auth import < profiles.bin",
        "--dry-run",
        "without saving",
        "encrypted backup",
        "1 MiB",
        "same terminal",
        "passphrase",
        "five seconds",
    ] {
        assert!(text.contains(expected), "import help missing {expected}");
    }
}

#[tokio::test]
async fn auth_import_without_a_keyboard_refuses_a_held_stdin_before_reading() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("config");
    let data = root.path().join("data");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
        .args(["auth", "import"])
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .env("USERPROFILE", root.path())
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_STATE_HOME", root.path().join("state"))
        .env("APPDATA", &config)
        .env("LOCALAPPDATA", &data)
        .env(
            "OPENCODE_RS_MODELS",
            root.path().join("synthetic-missing.toml"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let writer = child.stdin.take().unwrap();
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.wait_with_output())
        .await
        .expect("detached import must not wait for stdin")
        .unwrap();
    drop(writer);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("same interactive terminal"));
    assert!(!error.contains("synthetic-") && !error.contains("Backup passphrase:"));
    assert!(!config.exists() && !data.join("opencode-rs/auth.toml").exists());
}
