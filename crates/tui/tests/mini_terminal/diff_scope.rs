//! Exercise the actual host dispatch, including the reserved interrupt.
use super::*;

fn location(screen: &WorkbenchScreen) -> String {
    screen
        .parser
        .screen()
        .contents()
        .lines()
        .find(|row| row.contains("0 reviewed"))
        .and_then(|row| row.split(" · ").find(|part| part.contains('/')))
        .map(str::to_owned)
        .expect("review row and position")
}

#[test]
fn physical_diff_hunk_wheel_mark_and_interrupt_return_to_the_same_prompt() {
    for mini in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let url = "http://127.0.0.1:1";
        let mut term = if mini {
            Pty::launch(root.path(), url, &["--no-replay"])
        } else {
            Pty::launch_mode(root.path(), url, &["tui"], None, None)
        };
        let ready = if mini {
            "Scrollback on"
        } else {
            "RECENT_REPLY"
        };
        term.wait(ready);
        let target = root.path().join("project/greeting.txt");
        let source = (0..64)
            .map(|i| format!("number {i:02}\n"))
            .collect::<String>();
        fs::write(&target, &source).unwrap();
        review_repository(root.path());
        let updated = source
            .replace("number 03", "FIRST_PRIVATE_ROW")
            .replace("number 43", "SECOND_PRIVATE_ROW");
        fs::write(&target, &updated).unwrap();
        term.send(b"/diff worktree\r");
        let mut screen = WorkbenchScreen::new();
        let title = "Git worktree changes";
        screen.wait(
            &mut term,
            &[
                title,
                "FIRST_PRIVATE_ROW",
                "SECOND_PRIVATE_ROW",
                "0 reviewed",
                "[ ] greeting.txt",
                "Hunk",
            ],
        );
        let first = location(&screen);
        assert!(first.starts_with("1/"), "{first}");
        term.send(b"]");
        screen.check(
            &mut term,
            &["0 reviewed", "SECOND_PRIVATE_ROW"],
            &[&format!(" · {first} · ")],
        );
        let second = location(&screen);
        assert_ne!(first, second);
        term.send(b"\x1b[<65;75;10M");
        screen.check(
            &mut term,
            &["0 reviewed", title],
            &[&format!(" · {second} · ")],
        );
        assert_ne!(second, location(&screen));
        // First visible file in the tree, not the diff body.
        term.send(b"\x1b[<2;4;5M\x1b[<2;4;5m");
        screen.wait(&mut term, &["Mark reviewed", "Enter Apply", "greeting.txt"]);
        term.send(b"\r");
        screen.wait(&mut term, &["1 reviewed", "[x] greeting.txt"]);
        term.send(b"\x03");
        term.wait(ready);
        assert!(term.child.try_wait().unwrap().is_none());
        term.send(b"/diff turn\r");
        term.wait("Last turn changes");
        term.wait("No edits this turn");
        term.send(b"q");
        term.wait(ready);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        for hidden in [
            title,
            "greeting.txt",
            "FIRST_PRIVATE_ROW",
            "SECOND_PRIVATE_ROW",
            "Last turn changes",
        ] {
            assert!(!public.contains(hidden), "{hidden}");
        }
        assert_eq!(fs::read_to_string(&target).unwrap(), updated);
    }
}
