use super::*;

#[test]
fn worker_mention_picks_only_from_a_painted_list_and_erases_atomically_in_both_layouts() {
    for mode in ["tui", "mini"] {
        let root = tempfile::tempdir().unwrap();
        let cmd = Pty::fixture_command(
            root.path(),
            "http://127.0.0.1:1",
            &[mode],
            None,
            None,
            None,
            None,
        );
        let project = root.path().join("project");
        fs::write(project.join("main.rs"), "PRIVATE_WORKER_FILE").unwrap();
        let agents = project.join(".opencode/agents");
        fs::create_dir_all(&agents).unwrap();
        fs::write(agents.join("signed-off.md"),
            "---\ndescription: PRIVATE_WORKER_DESCRIPTION\nmode: subagent\n---\nPRIVATE_WORKER_BODY").unwrap();
        fs::write(project.join("signed-off"), "PRIVATE_WORKER_FILE").unwrap();
        let mut term = Pty::attach(cmd, false);
        let mut screen = WorkbenchScreen::new();
        screen.wait(&mut term, &["RECENT_REPLY"]);
        term.send(b"ask @gen");
        // "gen" also fuzzy-matches this fixture's greeting.txt.
        // Existing path priority must survive the new worker section.
        screen.wait(&mut term, &["▸ file    greeting.txt", "worker  @general"]);
        term.send(b"\x1b[B");
        screen.check(
            &mut term,
            &["ask @gen", "▸ worker  @general", "insert worker name"],
            &["Searching workspace"],
        );
        term.send(b"\t");
        screen.check(
            &mut term,
            &["ask @general"],
            &["▸ worker", "insert worker name"],
        );
        term.send(b"and @main");
        screen.check(
            &mut term,
            &["ask @general and @main", "▸ main.rs"],
            &["Searching workspace"],
        );
        term.send(b"\r");
        screen.check(&mut term, &["ask @general and main.rs"], &["▸ main.rs"]);
        term.send(b"\x7f\x7f");
        screen.check(&mut term, &["ask @general and "], &["main.rs"]);
        term.send(b"@signed");
        screen.check(
            &mut term,
            &["▸ file    signed-off", "worker  @signed-off"],
            &[],
        );
        term.send(b"\x1b[B");
        screen.wait(&mut term, &["▸ worker  @signed-off", "insert worker name"]);
        term.send(b"\r");
        screen.check(&mut term, &["ask @general and @signed-off"], &["▸ worker"]);
        term.send(b"\x7f\x7f");
        screen.check(&mut term, &["ask @general and "], &["signed-off"]);
        term.send(b"\x7f\x7f\x7f\x7f\x7f\x7f");
        screen.check(&mut term, &["ask "], &["@general", "signed-off"]);
        term.shutdown();
        assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_WORKER_"));
        let public = Pty::primary(&term.bytes);
        for private in ["ask @gen", "main.rs", "signed-off"] {
            assert!(!public.contains(private), "published {private}");
        }
    }
}
