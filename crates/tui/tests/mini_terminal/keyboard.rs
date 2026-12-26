use super::*;

const PUSH: &str = "\x1b[>5u";
const POP: &str = "\x1b[<1u";

fn kitty(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Pty::fixture_command(
        root,
        "http://127.0.0.1:1",
        args,
        None,
        None,
        Some("true"),
        None,
    );
    cmd.env("TERM", "xterm-kitty").env("TERM_PROGRAM", "kitty");
    cmd
}

/// Assert balance on *every* screen boundary. A matched pair on
/// different screens would still leave a mode enabled in the shell.
fn levels(term: &Pty) -> (usize, usize) {
    let output = String::from_utf8_lossy(&term.bytes);
    assert!(!output.contains("\x1b[?u") && !output.contains("\x1b[6n"));
    let (mut alternate, mut active) = (false, false);
    let (mut full, mut primary) = (0, 0);
    for seq in output.split('\x1b').skip(1) {
        if seq.starts_with(&ENTER[1..]) || seq.starts_with(&LEAVE[1..]) {
            assert!(!active, "keyboard flags leaked across {seq:?}");
            alternate = seq.starts_with(&ENTER[1..]);
        } else if seq.starts_with(&PUSH[1..]) {
            assert!(!active, "keyboard flags were pushed twice");
            active = true;
            if alternate {
                full += 1
            } else {
                primary += 1
            }
        } else if seq.starts_with(&POP[1..]) {
            assert!(active, "keyboard pop without a matching push");
            active = false;
        }
    }
    assert!(!active && !alternate);
    (full, primary)
}

#[test]
fn enhanced_keyboard_resets_for_resize_editor_handoff_and_exit() {
    let root = tempfile::tempdir().unwrap();
    let mut term = Pty::attach(kitty(root.path(), &["tui"]), false);
    term.wait(ENTER);
    term.wait(PUSH);
    term.wait_for_draft_frame("RECENT_REPLY");
    term.resize(33, 124);
    term.wait_for_draft_frame("RECENT_REPLY");
    term.send(b"\x1b[120;5u");
    term.wait_for_draft_frame("guide");
    term.send(b"e");
    term.wait(POP);
    term.wait(LEAVE);
    term.wait(ENTER);
    term.wait(PUSH);
    term.wait_for_draft_frame("RECENT_REPLY");
    term.shutdown();
    assert_eq!(levels(&term), (2, 0));
}

#[test]
fn enhanced_keyboard_follows_live_mono_and_mini_screen_transitions() {
    let root = tempfile::tempdir().unwrap();
    let mut term = Pty::attach(
        kitty(
            root.path(),
            &["mini", "--scrollback", "--replay-limit", "1"],
        ),
        false,
    );
    term.wait("Scrollback on");
    term.wait(PUSH);
    term.send(b"\x1bOR\x1b[F");
    term.wait(POP);
    term.wait(ENTER);
    term.wait(PUSH);
    term.wait("Terminal colors");
    term.send(b"\x1b[C");
    term.wait(POP);
    term.wait("Monochrome");
    term.send(b"\x1b[D");
    term.wait(PUSH);
    term.wait("Auto follows");
    term.send(b"\x1b[27u");
    term.wait(POP);
    term.wait(LEAVE);
    term.wait("Scrollback on");
    term.wait(PUSH);
    term.shutdown();
    assert_eq!(levels(&term), (2, 2));
    let public = Pty::primary(&term.bytes);
    assert_eq!(public.matches("RECENT_REPLY").count(), 1);
    assert!(!public.contains("Terminal colors"));
}

#[test]
fn enhanced_keyboard_stays_off_for_mono_unknown_and_multiplexed_terminals() {
    for case in ["--mono", "tmux", "screen", "unknown"] {
        let root = tempfile::tempdir().unwrap();
        let mut args = vec!["tui"];
        if case == "--mono" {
            args.push(case);
        }
        let mut cmd = kitty(root.path(), &args);
        match case {
            "tmux" => {
                cmd.env("TMUX", "synthetic");
            }
            "screen" => {
                cmd.env("STY", "synthetic");
            }
            "unknown" => {
                cmd.env("TERM", "xterm-256color").env_remove("TERM_PROGRAM");
            }
            _ => {}
        }
        let mut term = Pty::attach(cmd, false);
        term.wait(ENTER);
        term.wait_for_draft_frame("RECENT_REPLY");
        term.shutdown();
        assert_eq!(levels(&term), (0, 0), "{case}");
    }
}

#[test]
fn enhanced_keyboard_pops_before_leaving_on_termination() {
    let root = tempfile::tempdir().unwrap();
    let mut cmd = kitty(root.path(), &["tui"]);
    let paths = ConfigPaths::from_roots(
        root.path().join("config"),
        root.path().join("data"),
        root.path().join("project"),
    );
    fs::write(
        paths.data_dir.join("tui-view.json"),
        r#"{"terminal_title":true,"cursor_shape":"bar","cursor_blink":true}"#,
    )
    .unwrap();
    // SAFETY: signal is async-signal-safe and this callback sets the
    // disposition only in our private child before exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::signal(libc::SIGTERM, libc::SIG_DFL) == libc::SIG_ERR {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut term = Pty::attach(cmd, false);
    term.wait(ENTER);
    term.wait(PUSH);
    term.wait_for_draft_frame("RECENT_REPLY");
    finish_signal_terminal(&mut term, libc::SIGTERM);
    assert_eq!(levels(&term), (1, 0));
}
