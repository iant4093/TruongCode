//! A launch-only measurement, explicitly requested by the user. Ask
//! Crossterm for real cursor travel, independent of the terminal's name.
//! Never run a second input reader alongside the workbench.

use super::TuiTerminal;
use crossterm::{
    cursor, execute,
    style::{Print, ResetColor},
};
use std::io;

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
