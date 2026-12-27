use super::*;

fn startup_screen() -> WorkbenchScreen {
    WorkbenchScreen {
        parser: vt100::Parser::new(30.try_into().unwrap(), 100.try_into().unwrap(), 0),
        parsed: 0,
    }
}

#[test]
fn fresh_home_keeps_the_local_badge_in_its_status_rail_while_typing() {
    for (args, prompt) in [
        (&[][..], "Ask opencode-rs"),
        (&["mini"][..], "Ask or type /"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (mut cmd, _) = Pty::session_fixture(
            temp.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        cmd.env("OPENCODE_CHANNEL", "local");
        let mut term = Pty::attach_at_width(cmd, false, 100);
        let mut screen = startup_screen();
        screen.wait(&mut term, &[prompt, "DEBUG UI", "ready"]);
        term.send(b"LOCAL_UNSENT_DRAFT");
        screen.wait(&mut term, &["DEBUG UI", "ready", "LOCAL_UNSENT_DRAFT"]);
        let frame = screen.parser.screen().contents();
        assert!(frame.lines().next().unwrap().contains("DEBUG UI"));
        assert_eq!(frame.matches("DEBUG").count(), 1);
        term.shutdown();
        let public = Pty::primary(&term.bytes);
        assert!(!public.contains("DEBUG") && !public.contains("LOCAL_UNSENT_DRAFT"));
    }
}

#[test]
fn only_exact_local_process_channel_enables_private_startup_diagnostics() {
    for mode in ["tui", "mini"] {
        for channel in [
            None,
            Some("PRIVATE_CHANNEL"),
            Some("Local"),
            Some("local "),
            Some("local"),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path();
            let mut cmd =
                Pty::fixture_command(root, "http://127.0.0.1:1", &[mode], None, None, None, None);
            fs::write(root.join("project/.env"), "OPENCODE_CHANNEL=local\n").unwrap();
            let paths = ConfigPaths::from_roots(
                root.join("config"),
                root.join("data"),
                root.join("project"),
            );
            let view = paths.data_dir.join("tui-view.json");
            let prefs = r#"{"animations":false,"scrollbar":true}"#;
            fs::write(&view, prefs).unwrap();
            if let Some(value) = channel {
                cmd.env("OPENCODE_CHANNEL", value);
            }
            let mut term = Pty::attach_at_width(cmd, false, 100);
            let mut screen = startup_screen();
            screen.wait(&mut term, &["RECENT_REPLY", "fixture", "ready"]);
            let frame = screen.parser.screen().contents();
            let header = frame.lines().next().unwrap();
            assert_eq!(
                header.contains("DEBUG"),
                channel == Some("local"),
                "mode={mode}, header={header}"
            );
            if channel == Some("local") {
                assert!(header.contains("DEBUG UI"));
                term.send(b"/debug panel\r");
                screen.check(
                    &mut term,
                    &["RECENT_REPLY", "fixture", "ready"],
                    &["DEBUG", "/debug"],
                );
                term.send(b"/debug panel\r");
                screen.wait(&mut term, &["DEBUG  100×30", "/debug panel to hide"]);
                term.send(b"/debug panel\r");
                screen.check(
                    &mut term,
                    &["RECENT_REPLY", "fixture", "ready"],
                    &["DEBUG", "/debug"],
                );
                let mark = term.mark;
                term.resize(35, 119);
                term.wait_for_draft_frame("RECENT_REPLY");
                assert!(!String::from_utf8_lossy(&term.bytes[mark..term.mark]).contains("DEBUG"));
            }
            term.shutdown();
            assert_eq!(fs::read_to_string(&view).unwrap(), prefs);
            assert!(!String::from_utf8_lossy(&term.bytes).contains("PRIVATE_CHANNEL"));
            let public = Pty::primary(&term.bytes);
            assert!(!public.contains("DEBUG") && !public.contains("RECENT_REPLY"));
        }
    }
}

#[test]
fn local_channel_at_narrow_width_keeps_ready_and_allows_the_first_manual_panel_request() {
    let temp = tempfile::tempdir().unwrap();
    let mut cmd = Pty::fixture_command(
        temp.path(),
        "http://127.0.0.1:1",
        &["tui"],
        None,
        None,
        None,
        None,
    );
    cmd.env("OPENCODE_CHANNEL", "local");
    let mut term = Pty::attach_at_width(cmd, false, 52);
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(30.try_into().unwrap(), 52.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.check(&mut term, &["RECENT_REPLY", "ready"], &["DEBUG"]);
    term.send(b"/debug panel\r");
    screen.wait(&mut term, &["DEBUG  52×30", "RECENT_REPLY"]);
    term.send(b"/debug panel\r");
    screen.check(&mut term, &["RECENT_REPLY", "ready"], &["DEBUG"]);
    term.shutdown();
    assert!(!Pty::primary(&term.bytes).contains("DEBUG"));
}

#[test]
fn local_channel_never_writes_diagnostics_into_mini_scrollback_or_json_commands() {
    let temp = tempfile::tempdir().unwrap();
    let mut cmd = Pty::fixture_command(
        temp.path(),
        "http://127.0.0.1:1",
        &["mini", "--scrollback", "--replay-limit", "1"],
        None,
        None,
        None,
        None,
    );
    cmd.env("OPENCODE_CHANNEL", "local");
    let mut term = Pty::attach(cmd, false);
    term.wait("Scrollback on");
    term.wait("Type to edit");
    term.send(F12);
    term.wait(ENTER);
    term.wait("DEBUG UI");
    term.wait("RECENT_REPLY");
    term.send(F12);
    term.wait(LEAVE);
    term.wait("Scrollback on");
    term.shutdown();
    assert!(!Pty::primary(&term.bytes).contains("DEBUG"));

    let temp = tempfile::tempdir().unwrap();
    let (mut cmd, _) = Pty::session_fixture(
        temp.path(),
        "http://127.0.0.1:1",
        &["session", "list", "--json"],
        None,
        None,
        None,
        None,
    );
    let regular = cmd.output().unwrap();
    let local = cmd.env("OPENCODE_CHANNEL", "local").output().unwrap();
    assert!(regular.status.success() && local.status.success());
    assert!(serde_json::from_slice::<serde_json::Value>(&local.stdout)
        .unwrap()
        .is_array());
    assert_eq!(regular.stdout, local.stdout);
    assert!(!String::from_utf8_lossy(&local.stderr).contains("DEBUG"));
}

#[test]
fn first_palette_wraps_discovers_updates_and_copies_only_the_painted_debug_overview() {
    for (args, home) in [
        (&[][..], "Ask opencode-rs"),
        (&["mini"][..], "Ask or type /"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let (mut cmd, _) = Pty::session_fixture(
            temp.path(),
            "http://127.0.0.1:1",
            args,
            None,
            None,
            None,
            None,
        );
        // Capture the summary inside this simulated remote terminal.
        cmd.env("SSH_CONNECTION", "fixture");
        let mut term = Pty::attach_at_width(cmd, false, 100);
        let mut frame = startup_screen();
        frame.wait(&mut term, &[home, "ready"]);
        term.send(b"PRIVATE_DRAFT");
        frame.wait(&mut term, &["PRIVATE_DRAFT"]);
        term.send(b"\x10");
        frame.wait(
            &mut term,
            &["Commands · 1/", "Search commands", "Switch session"],
        );
        let first = frame.parser.screen().contents();
        let count = first
            .split_once("Commands · 1/")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap()
            .trim_end_matches('+')
            .parse::<usize>()
            .unwrap();
        assert!(count > 10);
        term.send(b"\x1b[A");
        frame.wait(&mut term, &[&format!("Commands · {count}/{count}")]);
        term.send(b"\x1b[B");
        frame.wait(&mut term, &["Commands · 1/", "Switch session"]);
        term.send(b"update");
        frame.wait(&mut term, &["update", "Check for a signed CLI update"]);
        term.send(b"\x1b");
        frame.check(&mut term, &["PRIVATE_DRAFT"], &["Commands ·"]);
        term.send(b"\x10opencode.debug");
        frame.wait(&mut term, &["View debug info", "opencode.debug"]);
        term.send(b"\rc");
        frame.wait(
            &mut term,
            &[
                "Debug info",
                "Ctrl+Y copy summary (or c)",
                "Share this when reporting an issue",
            ],
        );
        assert!(!String::from_utf8_lossy(&term.bytes).contains("\x1b]52;"));
        term.send(b"c");
        frame.wait(
            &mut term,
            &["Copy sent to", "Requires OSC 52 clipboard support."],
        );
        term.send(b"\x03");
        frame.check(&mut term, &["PRIVATE_DRAFT"], &["Debug info"]);
        term.shutdown();
        let raw = String::from_utf8_lossy(&term.bytes);
        assert_eq!(raw.matches("\x1b]52;").count(), 1);
        let encoded = raw
            .split_once("\x1b]52;c;")
            .unwrap()
            .1
            .split_once('\x07')
            .unwrap()
            .0;
        let summary = String::from_utf8(opencode_core::decode_base64(encoded).unwrap()).unwrap();
        assert!(summary.starts_with("TruongCode diagnostics\n"));
        assert!(summary.contains("Terminal  100 × 30 cells"));
        let public = Pty::primary(&term.bytes);
        assert!(!public.contains("Debug info") && !public.contains("\x1b]52;"));
        for hidden in ["PRIVATE_DRAFT", "fixture", KEY] {
            assert!(!summary.contains(hidden) && !public.contains(hidden));
        }
    }
}
