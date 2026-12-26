use super::*;

#[test]
fn location_choice_survives_format_change_and_saves_to_the_shown_temporary_folder() {
    for mini in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let flags: &[&str] = if mini {
            &["mini", "--scrollback", "--replay-limit", "1"]
        } else {
            &["tui"]
        };
        let mut cmd =
            Pty::fixture_command(root, "http://127.0.0.1:1", flags, None, None, None, None);
        let scratch = canonicalize_workspace(root).unwrap().join("temp");
        fs::create_dir(&scratch).unwrap();
        cmd.env("TMPDIR", &scratch);
        let mut term = Pty::attach(cmd, false);
        term.wait("RECENT_REPLY");
        if mini {
            term.wait("Scrollback on");
        }
        let mut screen = WorkbenchScreen::new();
        term.send(b"\x18x");
        screen.wait(
            &mut term,
            &["Export transcript", "Location  TruongCode", "Enter review"],
        );
        term.send(b"my_summary");
        screen.wait(&mut term, &["my_summary.md"]);
        term.send(b"\x1b[B");
        screen.wait(&mut term, &["‹ TruongCode ›", "Space or"]);
        term.send(b" ");
        screen.wait(
            &mut term,
            &[
                "‹ Temporary ›",
                "truongcode-export-",
                "remove temporary files",
            ],
        );
        term.send(b"\x1b[A\x1b[C");
        screen.wait(
            &mut term,
            &["Location  Temporary", "‹ Plain text ›", "my_summary.txt"],
        );
        let dirs = || {
            fs::read_dir(&scratch)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| {
                    p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("truongcode-export-")
                })
                .collect::<Vec<_>>()
        };
        assert!(dirs().is_empty());
        term.send(b"\r");
        screen.wait(
            &mut term,
            &[
                "Save this transcript?",
                "Ctrl+Y save",
                "my_summary.txt",
                "remove temporary files",
            ],
        );
        assert!(dirs().is_empty());
        term.send(b"\x19");
        screen.wait(
            &mut term,
            &["Transcript saved", "my_summary.txt", "Saved to"],
        );
        let paths = dirs();
        assert_eq!(paths.len(), 1);
        let body = fs::read_to_string(paths[0].join("my_summary.txt")).unwrap();
        assert!(body.contains("RECENT_REPLY"));
        assert!(!root.join("project/exports").exists());
        term.send(b"\r");
        if mini {
            term.wait("Scrollback on");
        } else {
            term.wait("\x1b[?25h");
        }
        term.shutdown();
        assert!(!Pty::primary(&term.bytes).contains("truongcode-export-"));
    }
}
