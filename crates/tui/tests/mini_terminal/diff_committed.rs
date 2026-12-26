//! Physical source and base selection on the actual 80-column private screen.
use super::*;

fn launch(root: &Path, mini: bool) -> (Pty, WorkbenchScreen) {
    let args: &[&str] = if mini {
        &["mini", "--scrollback", "--no-replay"]
    } else {
        &["tui"]
    };
    let cmd = Pty::fixture_command(root, "http://127.0.0.1:1", args, None, None, None, None);
    let mut term = Pty::attach_at_width(cmd, false, 80);
    term.wait(if mini {
        "Scrollback on"
    } else {
        "RECENT_REPLY"
    });
    let screen = WorkbenchScreen {
        parser: vt100::Parser::new(30.try_into().unwrap(), 80.try_into().unwrap(), 0),
        parsed: 0,
    };
    (term, screen)
}

fn git(project: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(project)
        .env_clear()
        .env("HOME", project.parent().unwrap())
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn committed_source_uses_a_painted_manual_base_and_never_publishes_local_edits() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (mut term, mut screen) = launch(root.path(), mini);
        let project = review_repository(root.path());
        git(&project, &["checkout", "-qb", "feature"]);
        let output = project.join("greeting.txt");
        fs::write(&output, "COMMITTED_PREVIEW\n").unwrap();
        git(&project, &["commit", "-qam", "stored"]);
        fs::write(&output, "UNSTAGED_PREVIEW\n").unwrap();
        term.send(b"/diff committed\r");
        screen.check(
            &mut term,
            &[
                "Git committed changes",
                "Automatic",
                "main",
                "COMMITTED_PREVIEW",
            ],
            &["UNSTAGED_PREVIEW"],
        );
        term.send(b"d");
        screen.wait(&mut term, &["Change diff source", "› Committed"]);
        term.send(b"k");
        screen.wait(&mut term, &["› Branch"]);
        term.send(b"\r");
        screen.wait(&mut term, &["Git branch changes", "UNSTAGED_PREVIEW"]);
        screen.wait(&mut term, &["Automatic · main"]);
        term.send(b"d");
        screen.wait(&mut term, &["Change diff source", "Automatic · main"]);
        term.send(b"B");
        screen.wait(&mut term, &["Compare base", "Local · main · automatic"]);
        term.send(b"\x1b");
        screen.wait(&mut term, &["Change diff source", "Automatic · main"]);
        term.send(b"\x1b");
        screen.wait(&mut term, &["Git branch changes", "UNSTAGED_PREVIEW"]);
        term.send(b"q");
        screen.check(&mut term, &[], &["Git branch changes"]);
        git(&project, &["branch", "-m", "main", "release"]);
        term.send(b"/diff committed\r");
        screen.check(
            &mut term,
            &[
                "Could not load diff",
                "Committed comparison unavailable",
                "B Choose base",
                "Esc Close",
            ],
            &["COMMITTED_PREVIEW", "UNSTAGED_PREVIEW"],
        );
        term.send(b"B");
        screen.wait(&mut term, &["Compare base", "Committed", "Local · release"]);
        term.send(b"release");
        screen.wait(&mut term, &["› Local · release"]);
        term.send(b"\r");
        screen.check(
            &mut term,
            &[
                "Git committed changes",
                "Base · Local · release",
                "COMMITTED_PREVIEW",
            ],
            &["UNSTAGED_PREVIEW"],
        );
        term.send(b"\x1b");
        screen.check(&mut term, &[], &["Git committed changes"]);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [
            "Git committed changes",
            "COMMITTED_PREVIEW",
            "UNSTAGED_PREVIEW",
            "Could not load diff",
            "Committed comparison unavailable",
            "Local · release",
            "Automatic · main",
            "Local · main · automatic",
        ] {
            assert!(!public.contains(private), "{private}");
        }
        assert_eq!(fs::read_to_string(output).unwrap(), "UNSTAGED_PREVIEW\n");
    }
}

#[test]
fn saved_diff_source_applies_to_direct_enter_and_resets_after_review_in_both_layouts() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (mut term, mut screen) = launch(root.path(), mini);
        let project = review_repository(root.path());
        git(&project, &["checkout", "-qb", "feature"]);
        let output = project.join("greeting.txt");
        fs::write(&output, "HISTORICAL_ONLY\n").unwrap();
        git(&project, &["commit", "-qam", "saved"]);
        fs::write(&output, "WORKTREE_ONLY\n").unwrap();
        let path = ConfigPaths::from_roots(
            root.path().join("config"),
            root.path().join("data"),
            project,
        )
        .data_dir
        .join("tui-view.json");
        let saved =
            || serde_json::from_slice::<serde_json::Value>(&fs::read(&path).unwrap()).unwrap();
        term.send(b"/settings default diff source\r");
        screen.wait(&mut term, &["› Default diff source", "Default · Session"]);
        term.send(b"\x1b[D");
        screen.wait(
            &mut term,
            &[
                "› Default diff source",
                "Committed",
                "Type /diff for commits",
            ],
        );
        assert_eq!(saved()["diff_source"], "committed");
        term.send(b"\x1bOR");
        screen.check(&mut term, &[], &["Default diff source"]);
        term.send(b"/diff\r");
        screen.check(
            &mut term,
            &["Git committed changes", "HISTORICAL_ONLY"],
            &["WORKTREE_ONLY"],
        );
        term.send(b"q");
        screen.check(&mut term, &[], &["Git committed changes"]);
        term.send(b"/diff session\r");
        screen.check(
            &mut term,
            &["file changes"],
            &["HISTORICAL_ONLY", "WORKTREE_ONLY"],
        );
        term.send(b"q");
        screen.check(&mut term, &[], &["file changes"]);
        term.send(b"/settings default diff source\r");
        screen.wait(&mut term, &["› Default diff source", "Committed"]);
        term.send(b"\x12");
        screen.wait(
            &mut term,
            &["Default · Session", "Enter Reset this setting"],
        );
        term.send(b"\r");
        screen.check(
            &mut term,
            &["› Default diff source", "Default · Session"],
            &["Committed", "Enter Reset this setting"],
        );
        assert!(saved().get("diff_source").is_none());
        term.send(b"\x1bOR");
        screen.check(&mut term, &[], &["Default diff source"]);
        term.send(b"/diff\r");
        screen.check(
            &mut term,
            &["file changes"],
            &["HISTORICAL_ONLY", "WORKTREE_ONLY"],
        );
        term.send(b"q");
        screen.check(&mut term, &[], &["file changes"]);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for private in [
            "Default diff source",
            "HISTORICAL_ONLY",
            "WORKTREE_ONLY",
            "Git committed changes",
        ] {
            assert!(!public.contains(private), "{private}");
        }
    }
}

#[test]
fn failed_git_review_dismisses_to_the_untouched_input_at_eighty_columns() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (mut term, mut screen) = launch(root.path(), mini);
        term.send(b"/review worktree\r");
        screen.check(
            &mut term,
            &["Could not load diff", "Esc Close"],
            &["/review worktree", "fatal:"],
        );
        term.send(b"\x1b");
        screen.check(
            &mut term,
            &["/review worktree"],
            &["Could not load diff", "Git worktree changes"],
        );
        term.send(b" INSPECT");
        screen.wait(&mut term, &["/review worktree INSPECT"]);
        term.send(&[0x7f; "/review worktree INSPECT".len()]);
        screen.check(&mut term, &[], &["INSPECT", "/review", "Nothing to undo"]);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        assert!(!public.contains("Could not load diff") && !public.contains("INSPECT"));
    }
}
