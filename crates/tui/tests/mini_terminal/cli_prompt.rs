use super::*;
use opencode_tui::cli::prompt::{keyboard, Kind, Output};

const CHILD: &str = "TRUONGCODE_TEST_PROMPT_PTY";

fn exercise(case: &str) -> Pty {
    let mut run = Command::new(std::env::current_exe().unwrap());
    run.args([
        "--exact",
        "cli_prompt::prompt_pty_client",
        "--nocapture",
        "--test-threads=1",
    ])
    .env(CHILD, case)
    .env("TERM", "xterm-256color")
    .env_remove("NO_COLOR");
    Pty::attach_at_width(run, true, 60)
}

// Run the library on a real private terminal using this test executable.
// No test-only command is added to the distributed CLI.
#[test]
fn prompt_pty_client() {
    let Ok(case) = std::env::var(CHILD) else {
        return;
    };
    let status = keyboard(|keys| {
        let mut out = Output::new(std::io::stderr(), 60);
        match case.as_str() {
            "edit" => {
                let name = out.text(keys, "Your name", |s| (s.len() < 2).then_some("Too short"))?;
                assert_eq!(name, "Ada");
                let hidden = out.password(keys, "Private value")?;
                assert_eq!(hidden.as_str(), "masked-answer");
                out.message(Kind::End, "Accepted")
            }
            "resize" => {
                let name = out.text(keys, "Label", |_| None)?;
                assert_eq!(name, "a-very-long-test-value!");
                out.message(Kind::End, "Recorded")
            }
            "cancel" => {
                let _ = out.text(keys, "Your name", |_| None)?;
                panic!("a cancelled edit was accepted")
            }
            "progress" => {
                out.tick("Waiting")?;
                keys.wait_for_cancel()?;
                out.message(Kind::Cancelled, "Canceled")
            }
            "choices" => {
                let rows = ["A", "B", "C"];
                assert_eq!(out.select(keys, "Pick a letter", &rows)?, 2);
                assert_eq!(out.autocomplete(keys, "Search", &rows)?, None);
                assert_eq!(out.multiselect(keys, "Set", &rows, &[2])?, vec![1]);
                assert!(out.boolean(keys, "Preference", false)?);
                out.message(Kind::End, "Done")
            }
            "notices" => {
                for (kind, name) in [
                    (Kind::Start, "Introduction"),
                    (Kind::Step, "Check"),
                    (Kind::Info, "Status"),
                    (Kind::Warning, "Warning"),
                    (Kind::Error, "Error"),
                    (Kind::Success, "Ready"),
                ] {
                    out.message(kind, name)?;
                }
                out.note("Longer title", "Body")?;
                out.note("Note", "A second longer message")?;
                out.tick("Working")?;
                out.message(Kind::Success, "Complete")?;
                out.tick("Second task")?;
                out.message(Kind::Cancelled, "Canceled")?;
                out.message(Kind::End, "Done")
            }
            _ => panic!("unknown prompt case"),
        }
    });
    if case == "cancel" {
        assert_eq!(status.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        std::process::exit(130);
    }
    status.unwrap();
}

#[test]
fn terminal_data_prompt_edits_retries_and_keeps_a_private_answer_invisible() {
    let mut term = exercise("edit");
    term.wait("Your name");
    term.send(b"x\r");
    term.wait("Too short");
    term.wait("Your name");
    term.send(b"Ad\x7fda\r");
    term.wait("Private value");
    term.send(b"\r");
    term.wait("required");
    term.wait("Private value");
    term.send(b"masked-answer\r");
    term.wait("Accepted");
    let output = finish_export(&mut term, 0);
    for bytes in [&term.bytes, &output] {
        assert!(!String::from_utf8_lossy(bytes).contains("masked-answer"));
    }
}

#[test]
fn terminal_text_interrupt_restores_the_keyboard_before_returning_130() {
    let mut term = exercise("cancel");
    term.wait("Your name");
    term.send(b"abc");
    term.wait("abc");
    term.send(b"\x03");
    term.wait("Cancelled");
    finish_export(&mut term, 130);
}

#[test]
fn terminal_status_can_be_dismissed_without_turning_it_into_an_error() {
    let mut term = exercise("progress");
    term.wait("Waiting .");
    term.send(b"\x03");
    term.wait("Canceled");
    finish_export(&mut term, 0);
    assert!(String::from_utf8_lossy(&term.bytes).contains("\r           \r"));
}

#[test]
fn terminal_notices_and_two_complete_activities_use_one_writer() {
    let mut term = exercise("notices");
    for line in [
        "Introduction",
        "Check",
        "Status",
        "Warning",
        "Error",
        "Ready",
        "Longer title",
        "Body",
        "Note",
        "A second longer message",
        "Working .",
        "Complete",
        "Second task .",
        "Canceled",
        "Done",
    ] {
        term.wait(line);
    }
    finish_export(&mut term, 0);
    assert!(String::from_utf8_lossy(&term.bytes).contains("\x1b[38;2;"));
}

#[test]
fn terminal_autocomplete_enter_with_no_matches_cannot_submit_a_hidden_row() {
    let mut term = exercise("choices");
    term.wait("Pick a letter");
    term.wait("1/3 A");
    term.send(b"jj");
    term.wait("3/3 C");
    term.send(b"\r");
    term.wait("Search");
    term.send(b"zzz");
    term.wait("No matches");
    term.send(b"\r");
    term.wait("Set");
    term.send(b"aa\r");
    term.wait("Please select");
    term.send(b"j \r");
    term.wait("Preference");
    term.send(b"y");
    term.wait("Done");
    finish_export(&mut term, 0);
}

#[test]
fn raw_prompt_notices_notes_and_status_finals_share_the_left_margin() {
    let mut term = exercise("notices");
    term.wait("Done");
    finish_export(&mut term, 0);
    let mut vt = vt100::Parser::new(40.try_into().unwrap(), 60.try_into().unwrap(), 0);
    vt.process(&term.bytes);
    let screen = vt.screen().contents();
    for row in [
        "◇ Check",
        "i Status",
        "! Warning",
        "× Error",
        "✓ Ready",
        "│ Longer title │",
        "│ Body         │",
        "✓ Complete",
        "■ Canceled",
        "└ Done",
    ] {
        assert!(
            screen.lines().any(|line| line == row),
            "missing {row:?} in {screen:?}"
        );
    }
    assert!(
        !screen.contains("Second task") && !screen.contains("Working"),
        "{screen}"
    );
}

#[test]
fn terminal_text_resize_repaints_an_unsent_value_and_preserves_the_edit() {
    let mut term = exercise("resize");
    term.wait("Label");
    term.send(b"a-very-long-test-value");
    term.wait("› a-very-long-test-value│");
    term.resize(15, 14);
    term.wait("› test-value│");
    term.send(b"!");
    term.wait("› est-value!│");
    term.resize(15, 60);
    term.wait("› a-very-long-test-value!│");
    term.send(b"\r");
    term.wait("Recorded");
    finish_export(&mut term, 0);
}
