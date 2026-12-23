//! The UI checker must work when the current directory has no profile or keys.
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::TempDir;

fn cli(work: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_opencode-rs"));
    cmd.current_dir(work.path())
        .env("HOME", work.path())
        .env("XDG_STATE_HOME", work.path())
        .env("XDG_CONFIG_HOME", work.path())
        .env("XDG_DATA_HOME", work.path());
    cmd
}

#[test]
fn validate_from_stdin_offline_reports_line_numbers_without_terminal_input() {
    let work = TempDir::new().unwrap();
    let mut child = cli(&work)
        .args(["--check-ui", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input
        .write_all(
            b"Answer\n~~~ui\nbox Status\n  togle {on} Private\n  title \x1b[31mprivate\n~~~\n",
        )
        .unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let report = String::from_utf8(output.stdout).unwrap();
    assert!(report.contains("line 4:") && report.contains("toggle"));
    assert!(report.contains("line 5:"));
    assert!(!report.contains('\x1b') && !report.to_lowercase().contains("private"));
    assert!(output.stderr.is_empty());
    assert_eq!(work.path().read_dir().unwrap().count(), 0);
}

#[test]
fn guide_and_explicit_file_work_without_project_or_logging() {
    let work = TempDir::new().unwrap();
    let guide = cli(&work).arg("--ui-skill").output().unwrap();
    assert!(guide.status.success(), "{guide:?}");
    let all = String::from_utf8(guide.stdout).unwrap();
    assert_eq!(all.matches("~~~ui").count(), 18);
    let part = cli(&work).args(["--ui-skill", "phone"]).output().unwrap();
    assert!(part.status.success());
    let text = String::from_utf8(part.stdout).unwrap();
    assert!(text.contains("## phone") && !text.contains("## toggle"));
    assert_eq!(
        cli(&work)
            .args(["--ui-skill", "unknown"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    let file = work.path().join("user interface.txt");
    std::fs::write(&file, all).unwrap();
    let result = cli(&work).arg("--check-ui").arg(&file).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(result.stdout.is_empty() && result.stderr.is_empty());
    assert_eq!(work.path().read_dir().unwrap().count(), 1);
    let conflict = cli(&work)
        .args(["--check-ui", "-", "--ui-skill"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2));
}
