use super::*;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

fn paths(root: &Path) -> ConfigPaths {
    ConfigPaths::from_roots(root.join("config"), root.join("data"), root.join("project"))
}

#[test]
fn external_editor_has_the_terminal_returns_two_private_lines_and_never_submits() {
    for (mode, slash) in [("tui", false), ("mini", false), ("mini", true)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // A local editor outside the workspace, with no terminal output.
        // A successful edit requires three real tty descriptors and an
        // ordinary draft file inside the private working directory.
        let editor = root.join("fake editor.sh");
        fs::write(
            &editor,
            r#"#!/bin/sh
set -eu
test "$#" = 1
test -t 0
test -t 1
test -t 2
test -z "${PTY_TEST_KEY+x}"
test -f "$1"
test ! -L "$1"
test "$1" = "$(pwd -P)/prompt.md"
printf '%s' "$1" > "$HOME/editor-path"
seed=$(cat "$1")
printf 'edited <%s>\nsecond line' "$seed" > "$1"
"#,
        )
        .unwrap();
        fs::set_permissions(&editor, fs::Permissions::from_mode(0o700)).unwrap();
        let mut cmd =
            Pty::fixture_command(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
        cmd.env("VISUAL", "").env("EDITOR", &editor);
        let db = SqliteRepository::open(database_path(&paths(root))).unwrap();
        let chats = db.list_sessions().unwrap();
        let before = db.load_messages(chats[0].id).unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        let (draft, action, expected) = if slash {
            (
                "/editor from slash",
                b"\r".as_slice(),
                "edited <from slash>",
            )
        } else {
            ("hello", b"\x18e".as_slice(), "edited <hello>")
        };
        term.send(draft.as_bytes());
        screen.wait(&mut term, &[draft]);
        term.send(action);
        term.wait(LEAVE);
        term.wait(ENTER);
        screen.check(
            &mut term,
            &[expected, "second line", "RECENT_REPLY"],
            &["/editor from slash"],
        );
        let previous = PathBuf::from(fs::read_to_string(root.join("editor-path")).unwrap());
        assert!(previous.starts_with(fs::canonicalize(root).unwrap()));
        assert!(!previous.starts_with(fs::canonicalize(root.join("project")).unwrap()));
        assert!(!previous.exists() && !previous.parent().unwrap().exists());
        term.send(b"_RESTORED");
        screen.wait(&mut term, &[expected, "second line_RESTORED"]);
        term.shutdown();
        let primary = Pty::primary(&term.bytes);
        for hidden in [draft, expected, "second line", "prompt.md", "RECENT_REPLY"] {
            assert!(!primary.contains(hidden), "{mode} released {hidden}");
        }
        assert_eq!(db.list_sessions().unwrap(), chats);
        assert_eq!(db.load_messages(chats[0].id).unwrap(), before);
    }
}

#[test]
fn session_leader_accepts_an_early_suffix_and_types_a_late_suffix_in_both_windows() {
    for (configured, early, late) in [(false, 1000, 2600), (true, 200, 1600)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cmd =
            Pty::fixture_command(root, "http://127.0.0.1:1", &["tui"], None, None, None, None);
        let cfg = paths(root);
        // Use the reference's suffix through the trusted user profile.
        // The native default for Ctrl+X L is Diagnostics.
        let keys = cfg.data_dir.join("tui-keys.json");
        let profile = r#"{"diagnostics.list":"none","session.list":"<leader>l"}"#;
        fs::write(&keys, profile).unwrap();
        if configured {
            fs::write(cfg.data_dir.join("tui-view.json"), r#"{"leader_ms":1000}"#).unwrap();
        }
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"KEEP_DRAFT");
        screen.wait(&mut term, &["KEEP_DRAFT"]);
        for delay in [early, late] {
            term.send(b"\x18");
            screen.wait(&mut term, &["guide", "cancel", "KEEP_DRAFT"]);
            // Start from the leader acknowledgement, never process launch.
            // Continue draining paints until the reference's input delay.
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(delay) {
                term.pump();
            }
            term.send(b"l");
            if delay == early {
                screen.check(
                    &mut term,
                    &["sessions ·", "private_title"],
                    &["KEEP_DRAFTl"],
                );
                term.send(b"\x1b");
                screen.check(
                    &mut term,
                    &["KEEP_DRAFT"],
                    &["sessions ·", "guide", "KEEP_DRAFTl"],
                );
            } else {
                screen.check(&mut term, &["KEEP_DRAFTl"], &["sessions ·", "guide"]);
            }
        }
        term.shutdown();
        assert_eq!(fs::read_to_string(keys).unwrap(), profile);
        let primary = Pty::primary(&term.bytes);
        assert!(!primary.contains("KEEP_DRAFT") && !primary.contains("private_title"));
    }
}
