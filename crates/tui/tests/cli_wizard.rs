//! Wizard preflight must preserve help and machine output, without opening a
//! project or consuming any bytes of a piped prompt.
use std::process::{Command, Stdio};

fn cli(root: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
    cmd.current_dir(root)
        .env("HOME", root)
        .env("USERPROFILE", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env_remove("OPENCODE_RS_MODELS")
        .stdin(Stdio::null());
    cmd
}

#[test]
fn command_wizard_does_not_capture_pipes_or_create_project_state() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["--wizard", "run", "--json"][..],
        &["session", "delete", "--wizard"],
        &["auth", "--wizard"],
        &["mcp", "add", "--header=private-marker", "--wizard"],
    ] {
        let out = cli(dir.path()).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains("interactive stdin and stderr"));
        assert!(!error.contains("private-marker"));
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn help_and_completions_advertise_wizard_and_exit_without_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["--help"][..],
        &["--wizard", "run", "--help"],
        &["--wizard", "help", "run"],
        &["session", "--wizard", "help", "delete"],
        &["--wizard", "--completions=sh"],
        &["session", "delete", "--help"],
        &["--completions", "sh"],
    ] {
        let out = cli(dir.path()).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?} {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(String::from_utf8(out.stdout).unwrap().contains("--wizard"));
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
