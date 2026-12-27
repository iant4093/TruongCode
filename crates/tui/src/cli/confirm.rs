//! Explicit account confirmation on a fully interactive terminal.

use crate::tui::terminal::Prompt;
use crossterm::{
    event::{
        self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
        KeyModifiers,
    },
    execute,
    style::Print,
};
use std::{io, ops::ControlFlow, time::Duration};

/// Both callers check all three terminals before requesting confirmation.
/// Enter raw mode before displaying the question, then restore it before
/// the caller rechecks the reviewed identity or performs any operation.
pub(super) fn ask(question: &str) -> io::Result<bool> {
    Prompt::run(
        || execute!(io::stderr(), DisableBracketedPaste, Print("\r\n")),
        |input| {
            execute!(io::stderr(), EnableBracketedPaste)?;
            // A selection and answer sent to the previous picker together
            // do not constitute a separate confirmation of this question.
            if pending(input)? {
                return Ok(false);
            }
            let mut answer = Answer::Pick(false);
            execute!(
                io::stderr(),
                Print(question),
                Print(" [y/N]\r\nLeft No · Right Yes · Enter confirm · Esc cancel\r\n"),
                Print(answer.label())
            )?;
            loop {
                let before = answer.label();
                if let ControlFlow::Break(yes) = answer.handle(input.read()?) {
                    return Ok(yes && !pending(input)?);
                }
                if answer.label() != before {
                    execute!(io::stderr(), Print("\r"), Print(answer.label()))?;
                }
            }
        },
    )
}

// Ignore key-up notifications from the previous Enter on terminals that
// supply them. Fail closed on any other typeahead or an excessive backlog.
fn pending(input: &Prompt) -> io::Result<bool> {
    for _ in 0..8 {
        // As with the TUI typeahead guard, use a positive timeout. The
        // level-triggered Unix reader skips its parser on a zero timeout.
        if !event::poll(Duration::from_millis(1))? {
            return Ok(false);
        }
        if !matches!(input.read()?, Event::Key(key) if key.kind == KeyEventKind::Release) {
            return Ok(true);
        }
    }
    Ok(true)
}

/// Only retain a recognized prefix. Arbitrary input, including a bracketed
/// paste, is never copied into the displayed answer.
#[derive(Clone, Copy)]
enum Answer {
    Pick(bool),
    Word(&'static str),
}

impl Answer {
    fn yes(self) -> bool {
        matches!(self, Self::Pick(true) | Self::Word("y" | "yes"))
    }

    fn label(self) -> &'static str {
        if self.yes() {
            "Choice: Yes"
        } else if matches!(self, Self::Word("ye")) {
            "Choice: ..."
        } else {
            "Choice: No "
        }
    }

    fn handle(&mut self, event: Event) -> ControlFlow<bool> {
        let Event::Key(key) = event else {
            return ControlFlow::Break(false);
        };
        match key.kind {
            KeyEventKind::Release => return ControlFlow::Continue(()),
            KeyEventKind::Repeat => return ControlFlow::Break(false),
            KeyEventKind::Press => {}
        }
        let plain = key.modifiers.is_empty();
        *self = match key.code {
            KeyCode::Enter if plain => return ControlFlow::Break(self.yes()),
            KeyCode::Left | KeyCode::Right if plain && matches!(self, Self::Pick(_)) => {
                Self::Pick(key.code == KeyCode::Right)
            }
            KeyCode::Backspace if plain => Self::Pick(false),
            KeyCode::Char(c) if plain || key.modifiers == KeyModifiers::SHIFT => {
                Self::Word(match (*self, c.to_ascii_lowercase()) {
                    (Self::Pick(_), 'y') => "y",
                    (Self::Pick(_), 'n') => "n",
                    (Self::Word("y"), 'e') => "ye",
                    (Self::Word("ye"), 's') => "yes",
                    (Self::Word("n"), 'o') => "no",
                    _ => return ControlFlow::Break(false),
                })
            }
            // Escape, Ctrl+C, Ctrl+D, or any unsupported sequence cancels.
            _ => return ControlFlow::Break(false),
        };
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    fn press(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn only_exact_answers_or_an_explicit_choice_can_confirm_on_enter() {
        for (word, expected) in [
            ("", false),
            ("y", true),
            ("YEs", true),
            ("ye", false),
            ("n", false),
            ("No", false),
        ] {
            let mut answer = Answer::Pick(false);
            for c in word.chars() {
                let modifiers = if c.is_ascii_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                let event = KeyEvent::new(KeyCode::Char(c), modifiers);
                assert_eq!(answer.handle(Event::Key(event)), ControlFlow::Continue(()));
            }
            assert_eq!(
                answer.handle(press(KeyCode::Enter)),
                ControlFlow::Break(expected)
            );
        }
        let mut answer = Answer::Pick(false);
        for (code, chosen) in [
            (KeyCode::Right, true),
            (KeyCode::Left, false),
            (KeyCode::Right, true),
            (KeyCode::Backspace, false),
        ] {
            assert_eq!(answer.handle(press(code)), ControlFlow::Continue(()));
            assert_eq!(answer.yes(), chosen);
        }
    }

    #[test]
    fn unsupported_repeated_and_pasted_input_never_submits_an_affirmative_prefix() {
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        for event in [
            press(KeyCode::Esc),
            press(KeyCode::Char('y')),
            press(KeyCode::Char('é')),
            press(KeyCode::Char(' ')),
            press(KeyCode::Right),
            Event::Paste("y\r".into()),
            Event::Resize(80, 20),
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT)),
            Event::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            Event::Key(KeyEvent {
                kind: KeyEventKind::Repeat,
                ..enter
            }),
        ] {
            let mut answer = Answer::Word("y");
            assert_eq!(answer.handle(event), ControlFlow::Break(false));
        }
        let mut answer = Answer::Pick(true);
        let release = KeyEvent {
            kind: KeyEventKind::Release,
            ..enter
        };
        assert_eq!(
            answer.handle(Event::Key(release)),
            ControlFlow::Continue(())
        );
        assert_eq!(answer.handle(Event::Key(enter)), ControlFlow::Break(true));
    }
}
