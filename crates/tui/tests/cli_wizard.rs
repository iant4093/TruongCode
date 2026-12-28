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

#[tokio::test]
async fn redirected_diagnostic_wizards_cancel_with_the_pipe_open_and_leave_all_bytes_for_the_reader(
) {
    use std::io::{Read, Write};
    let dir = tempfile::tempdir().unwrap();
    for (args, keys) in [
        (&["debug", "--wizard"][..], &b""[..]),
        (&["debug", "paths", "--wizard"], b"y\x1b[B\r"),
        (&["debug", "--wizard", "config"], b"\r\x03"),
        (
            &["--wizard", "debug", "agents"],
            b"\x1b[200~private-input\x1b[201~",
        ),
        (&["--wizard", "doctor"], b"\xff\n"),
    ] {
        let (mut reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(keys).unwrap();
        let mut cmd = tokio::process::Command::from(cli(dir.path()));
        cmd.args(args)
            .kill_on_drop(true)
            .stdin(reader.try_clone().unwrap());
        let out = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
            .await
            .unwrap()
            .unwrap();
        drop(writer);
        let mut remaining = Vec::new();
        reader.read_to_end(&mut remaining).unwrap();
        assert_eq!(remaining, keys);
        assert_eq!(out.status.code(), Some(0));
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8(out.stderr).unwrap().trim(),
            "Wizard cancelled. Open a terminal to review this command."
        );
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn diagnostic_wizard_eof_does_not_accept_explicit_or_unknown_invocations() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["debug", "paths", "db", "--wizard"][..],
        &["--wizard", "debug", "paths", "--json"],
        &["--wizard", "debug", "config", "--format", "opencode"],
        &["--wizard", "debug", "private-input"],
        &["doctor", "--wizard", "--json"],
        &["debug", "--wizard", "--log-level", "debug"],
        &["--wizard"],
        &["--wizard", "upgrade"],
    ] {
        let out = cli(dir.path()).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(error.contains("interactive stdin and stderr"));
        assert!(!error.contains("private-input"));
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
