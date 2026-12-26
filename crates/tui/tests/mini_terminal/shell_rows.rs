use super::*;

fn check_shell_rows(args: &[&str], rows: u16, cols: u16, prompt: &str, command_line: &str) {
    let root = tempfile::tempdir().unwrap();
    let (mut command, _) = Pty::session_fixture(
        root.path(),
        "http://127.0.0.1:1",
        args,
        None,
        None,
        None,
        None,
    );
    command
        .env("TERM", "xterm-kitty")
        .env("TERM_PROGRAM", "kitty");

    // Seed the emulator, never the child's stdin. Its primary grid and
    // cursor must survive the complete startup and shutdown stream.
    let preface = format!("$ ls\r\nalpha  beta  gamma\r\n$ {command_line}\r\n");
    let mut screen = WorkbenchScreen {
        parser: vt100::Parser::new(rows.try_into().unwrap(), cols.try_into().unwrap(), 0),
        parsed: 0,
    };
    screen.parser.process(preface.as_bytes());
    let primary = screen.parser.screen().contents();
    let cursor = screen.parser.screen().cursor_position();
    assert_eq!(cursor, (3, 0));
    assert_eq!(
        primary
            .lines()
            .take(3)
            .map(str::trim_end)
            .collect::<Vec<_>>(),
        ["$ ls", "alpha  beta  gamma", &format!("$ {command_line}")]
    );
    let mut term = Pty::attach_with_size(command, false, geometry(rows, cols));
    screen.check(
        &mut term,
        &[prompt, "● ready"],
        &["RECENT_REPLY", "alpha  beta  gamma"],
    );
    assert!(screen.parser.screen().alternate_screen());
    term.shutdown();
    screen.parser.process(&term.bytes[screen.parsed..]);
    assert!(!screen.parser.screen().alternate_screen());
    assert_eq!(screen.parser.screen().contents(), primary);
    assert_eq!(screen.parser.screen().cursor_position(), cursor);

    // vt100 ignores kitty text sizing. Check raw bytes as well so an
    // unsupported probe that would overwrite real shell text cannot hide.
    for probe in [b"\x1b]66;".as_slice(), b"\x9d66;", b"\x1b[>q", b"\x1b[>0q"] {
        assert!(
            !term.bytes.windows(probe.len()).any(|bytes| bytes == probe),
            "{probe:?}"
        );
    }
    let outside = Pty::primary(&term.bytes);
    for hidden in [prompt, "● ready", "RECENT_REPLY", "private_title"] {
        assert!(!outside.contains(hidden), "{outside:?}");
    }
}

#[test]
fn shell_rows_survive_full_startup_and_exit_on_a_text_sizing_terminal() {
    check_shell_rows(&[], 30, 100, "Ask opencode-rs", "opencode");
}

#[test]
fn shell_rows_survive_mini_startup_and_exit_on_a_text_sizing_terminal() {
    check_shell_rows(&["mini"], 16, 60, "Ask or type /", "opencode mini");
}
