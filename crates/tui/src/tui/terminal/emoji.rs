//! An explicit startup or Settings measurement. Ask
//! Crossterm for real cursor travel, independent of the terminal's name.
//! Never run a second input reader alongside the workbench.

use super::TuiTerminal;
use crate::tui::{
    display::Setting,
    state::{AppState, Overlay},
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::{
    cursor, execute,
    style::{Print, ResetColor},
};
use ratatui::layout::Size;
use std::io;

/// Only a deliberate key on an already visible setting may temporarily
/// lend the foreground cursor to the probe.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct SettingFrame {
    size: Size,
    wide: bool,
    filtered: bool,
}

impl SettingFrame {
    pub(in crate::tui) fn capture(state: &AppState, size: Size) -> Option<Self> {
        if !state.prompt_available()
            || state.directory_blurred
            || state.busy
            || state.selection.active()
            || state.terminals.visible()
        {
            return None;
        }
        let filtered = match &state.overlay {
            Overlay::Settings(menu)
                if menu.visible
                    && menu.review.is_none()
                    && menu.choice() == Some(Setting::EmojiWidth) =>
            {
                true
            }
            Overlay::Transcript { selected }
                if Setting::ALL.get(*selected) == Some(&Setting::EmojiWidth)
                    && size.width >= 48
                    && size.height >= 10 =>
            {
                false
            }
            _ => return None,
        };
        Some(Self {
            size,
            filtered,
            wide: state.view.wide_emoji,
        })
    }

    pub(in crate::tui) fn requested(event: &Event) -> bool {
        matches!(event, Event::Key(key)
            if key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('g' | 'G')))
    }
}

const START: (u16, u16) = (5, 2);
const SAMPLE: &str = "👍🏽";

fn width(before: (u16, u16), after: (u16, u16), end: (u16, u16)) -> Option<bool> {
    if before != after || before.0 < START.0 + 6 || before.1 < START.1 + 2 || end.1 != START.1 {
        return None;
    }
    match end.0.checked_sub(START.0)? {
        2 => Some(false),
        4 => Some(true),
        _ => None,
    }
}

pub(crate) fn measure(terminal: &mut TuiTerminal) -> io::Result<Option<bool>> {
    let before = crossterm::terminal::size()?;
    if before.0 < START.0 + 6 || before.1 < START.1 + 2 {
        return Ok(None);
    }
    execute!(
        terminal.backend_mut(),
        cursor::Hide,
        ResetColor,
        cursor::MoveTo(START.0, START.1),
        Print(SAMPLE)
    )?;
    // The Unix reader retains ordinary events while waiting for a cursor
    // response. On Windows this reads the console position directly.
    let reply = cursor::position().ok();
    let after = crossterm::terminal::size()?;
    // A fullscreen resize clears the sample and invalidates the back buffer.
    // Terminal::clear would first issue a second cursor-position query.
    terminal.resize(terminal.size()?.into())?;
    Ok(reply.and_then(|end| width(before, after, end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_key_requires_a_current_idle_setting_and_one_plain_control_press() {
        use crossterm::event::KeyEvent;
        let mut state = AppState::new("test");
        let size = Size::new(90, 26);
        let selected = Setting::ALL
            .iter()
            .position(|row| *row == Setting::EmojiWidth)
            .unwrap();
        assert!(SettingFrame::capture(&state, size).is_none());
        state.overlay = Overlay::Transcript { selected };
        let visible = SettingFrame::capture(&state, size).unwrap();
        assert!(SettingFrame::capture(&state, Size::new(32, 5)).is_none());
        assert!(SettingFrame::capture(&state, Size::new(80, 26)) != Some(visible));
        state.directory_blurred = true;
        assert!(SettingFrame::capture(&state, size).is_none());
        state.directory_blurred = false;
        state.busy = true;
        assert!(SettingFrame::capture(&state, size).is_none());
        state.busy = false;
        state.view.wide_emoji = !state.view.wide_emoji;
        assert!(SettingFrame::capture(&state, size) != Some(visible));
        let mut key = KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        assert!(SettingFrame::requested(&Event::Key(key)));
        key.kind = KeyEventKind::Repeat;
        assert!(!SettingFrame::requested(&Event::Key(key)));
        key.kind = KeyEventKind::Release;
        assert!(!SettingFrame::requested(&Event::Key(key)));
        key.kind = KeyEventKind::Press;
        key.modifiers |= KeyModifiers::ALT;
        assert!(!SettingFrame::requested(&Event::Key(key)));
        assert!(!SettingFrame::requested(&Event::Paste("\x07".into())));
    }

    #[test]
    fn only_two_or_four_columns_on_the_same_stationary_row_select_a_width() {
        let size = (80, 24);
        assert_eq!(width(size, size, (7, 2)), Some(false));
        assert_eq!(width(size, size, (9, 2)), Some(true));
        for pos in [(4, 2), (5, 2), (6, 2), (8, 2), (10, 2), (7, 1), (9, 3)] {
            assert_eq!(width(size, size, pos), None);
        }
        for other in [(79, 24), (80, 25), (10, 3)] {
            assert_eq!(width(size, other, (9, 2)), None);
        }
        assert_eq!(width((10, 24), (10, 24), (9, 2)), None);
        assert_eq!(width((80, 3), (80, 3), (7, 2)), None);
    }
}
