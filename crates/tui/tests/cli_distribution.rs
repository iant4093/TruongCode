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
        .env_clear()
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

#[test]
fn offline_upgrade_method_is_rejected_by_clap_before_release_or_runtime_setup() {
    let args = ["upgrade", "--method", "apt"];
    // If the parser ever accepts a method, stop here. Never allow the
    // executable probe to enter the signed update path.
    let error = Cli::try_parse_from(std::iter::once("opencode-rs").chain(args)).unwrap_err();
    assert_eq!(error.kind(), clap::error::ErrorKind::UnknownArgument);
    let out = local(&args);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let diagnostic = String::from_utf8(out.stderr).unwrap();
    assert!(diagnostic.contains("unexpected argument '--method'"));
    // Clap uses the executable filename (including .exe) in usage help.
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_opencode-rs"))
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    assert!(diagnostic.contains(&format!("Usage: {binary} upgrade")));
    assert!(!diagnostic.contains("missing.toml") && !diagnostic.contains("https://"));
}

#[test]
fn offline_uninstall_previews_agree_and_leave_installed_state_byte_identical() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let fixtures = [
        ("config/opencode-rs/config.toml", "malformed control ["),
        ("config/opencode-rs/auth.json", "SYNTHETIC_PRIVATE_CONFIG"),
        ("data/opencode-rs/opencode.db", "SYNTHETIC_PRIVATE_SESSION"),
        ("state/opencode-rs/debug.log", "SYNTHETIC_PRIVATE_LOG"),
        ("desktop/workbench", "desktop marker"),
        ("opencode.toml", "malformed project ["),
    ];
    for (file, body) in fixtures {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_opencode-rs"));
    let before = std::fs::metadata(binary).unwrap();
    let preview = |args: &[&str]| {
        let parsed =
            Cli::try_parse_from(std::iter::once("opencode-rs").chain(args.iter().copied()))
                .unwrap();
        assert!(
            matches!(parsed.command, Some(Action::Uninstall(args)) if args.dry_run && !args.force)
        );
        let out = Command::new(binary)
            .current_dir(dir)
            .env_clear()
            .env("HOME", dir)
            .env("USERPROFILE", dir)
            .env("APPDATA", dir.join("config"))
            .env("LOCALAPPDATA", dir.join("data"))
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .env("XDG_STATE_HOME", dir.join("state"))
            .env("OPENCODE_RS_MODELS", dir.join("missing.toml"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success() && out.stderr.is_empty());
        for (file, body) in fixtures {
            assert_eq!(std::fs::read(dir.join(file)).unwrap(), body.as_bytes());
        }
        for (folder, files) in [
            ("", 5),
            ("config/opencode-rs", 2),
            ("data/opencode-rs", 1),
            ("state/opencode-rs", 1),
            ("desktop", 1),
        ] {
            assert_eq!(std::fs::read_dir(dir.join(folder)).unwrap().count(), files);
        }
        let after = std::fs::metadata(binary).unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 1);
        assert!(!stdout.contains("SYNTHETIC_PRIVATE"));
        stdout
    };
    let human = preview(&["uninstall", "--dry-run"]);
    let json = preview(&["uninstall", "--dry-run", "--json"]);
    let row: Value = serde_json::from_str(&json).unwrap();
    let path = row["executable"].as_str().unwrap();
    assert_eq!(
        std::path::Path::new(path).canonicalize().unwrap(),
        binary.canonicalize().unwrap()
    );
    assert_eq!(
        row,
        serde_json::json!({"status":"would_remove","current":CLI_VERSION,"executable":path})
    );
    let notice = "Sessions, settings and the desktop app will stay in place.";
    assert_eq!(human, format!("Would remove only {path}. {notice}\n"));
}
