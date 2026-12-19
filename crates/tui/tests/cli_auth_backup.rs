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
