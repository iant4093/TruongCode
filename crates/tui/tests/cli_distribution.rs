//! Offline entry-point tests for standalone CLI maintenance.
//! None of these commands downloads or changes the test binary.

use std::process::{Command, Output, Stdio};

use clap::Parser;
use opencode_tui::cli::{Cli, Command as Action, CLI_VERSION};
use serde_json::Value;

fn local(args: &[&str]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_opencode-rs"))
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("USERPROFILE", dir.path())
        .env("APPDATA", dir.path())
        .env("LOCALAPPDATA", dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("XDG_DATA_HOME", dir.path())
        .env("OPENCODE_RS_MODELS", dir.path().join("missing.toml"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
    output
}

#[test]
fn upgrade_parses_signed_release_targets_and_blocks_ambiguous_options() {
    let parsed = Cli::try_parse_from(["opencode-rs", "upgrade", "v0.1.120", "--dry-run"]).unwrap();
    assert!(
        matches!(parsed.command, Some(Action::Upgrade(a)) if a.target.as_deref() == Some("0.1.120") && a.check)
    );
    for invalid in [
        &["upgrade", "latest.zip"][..],
        &["upgrade", "--allow-downgrade"],
        &["upgrade", "https://example.invalid/cli.zip"],
        &["uninstall", "--dry-run", "--force"],
        &["uninstall", "../other"],
    ] {
        assert!(
            Cli::try_parse_from(std::iter::once("opencode-rs").chain(invalid.iter().copied()))
                .is_err()
        );
    }
}

#[test]
fn uninstall_dry_run_shows_only_the_running_executable_and_keeps_user_state() {
    let output = local(&["uninstall", "--dry-run", "--json"]);
    assert!(output.status.success(), "{:?}", output.stderr);
    let row: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(row["status"], "would_remove");
    assert_eq!(row["current"], CLI_VERSION);
    let declared = std::path::Path::new(row["executable"].as_str().unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(
        declared,
        std::path::Path::new(env!("CARGO_BIN_EXE_opencode-rs"))
            .canonicalize()
            .unwrap()
    );
    let refused = local(&["uninstall", "--json"]);
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
    assert!(declared.is_file());
}

#[test]
fn checking_the_installed_version_and_refusing_a_downgrade_are_offline() {
    // Always pin this probe, even on an unsupported host. If new platforms
    // ship before this assertion is updated, no branch may fetch the feed.
    let same = local(&["upgrade", CLI_VERSION, "--check", "--json"]);
    if !matches!(
        (std::env::consts::OS, std::env::consts::ARCH),
        ("macos", "aarch64") | ("windows", "x86_64" | "aarch64")
    ) {
        assert!(!same.status.success());
        assert!(same.stdout.is_empty());
        assert!(String::from_utf8_lossy(&same.stderr).contains("Apple silicon"));
        return;
    }
    assert!(same.status.success(), "{:?}", same.stderr);
    let row: Value = serde_json::from_slice(&same.stdout).unwrap();
    assert_eq!(row["status"], "current");
    assert_eq!(row["target"], CLI_VERSION);
    assert_eq!(row["current"], CLI_VERSION);
    let older = local(&["upgrade", "0.0.0", "--check"]);
    assert!(!older.status.success());
    assert!(older.stdout.is_empty());
    assert!(String::from_utf8_lossy(&older.stderr).contains("--allow-downgrade"));
}
