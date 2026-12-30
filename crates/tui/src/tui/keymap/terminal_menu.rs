//! Physical shortcuts for one painted terminal menu. Never forward a
//! replacement keystroke to an open shell or a start/close confirmation.
use super::{Action, Keymap, Stroke};
use crossterm::event::{KeyCode, KeyEvent};

#[derive(PartialEq, Eq)]
pub(in crate::tui) struct TerminalMenuKeys {
    up: Vec<Stroke>,
    down: Vec<Stroke>,
    select: Vec<Stroke>,
}

impl Default for TerminalMenuKeys {
    fn default() -> Self {
        Self::from_map(&Keymap::default())
    }
}

impl TerminalMenuKeys {
    pub(in crate::tui) fn from_map(map: &Keymap) -> Self {
        Self {
            up: map.active(Action::TerminalUp),
            down: map.active(Action::TerminalDown),
            select: map.active(Action::TerminalSelect),
        }
    }

    pub(in crate::tui) fn code(&self, key: KeyEvent) -> Option<KeyCode> {
        let stroke = Stroke::pressed(key, false);
        for (bindings, code) in [
            (&self.up, KeyCode::Up),
            (&self.down, KeyCode::Down),
            (&self.select, KeyCode::Enter),
        ] {
            if bindings.iter().any(|b| b.matches(stroke)) {
                return Some(code);
            }
        }
        match key.code {
            KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Char('j' | 'k') => None,
            other => Some(other),
        }
    }

    pub(in crate::tui) fn hint(&self, empty: bool) -> String {
        let first = |keys: &[Stroke]| keys.first().map(|stroke| stroke.label(""));
        let select =
            first(&self.select).map_or_else(|| "Click".to_owned(), |key| format!("{key} / click"));
        if empty {
            return format!("{select}   n New   Esc Hide");
        }
        let motion = match (first(&self.up), first(&self.down)) {
            (Some(up), Some(down)) if up == "Up" && down == "Down" => "↑↓ Move   ".into(),
            (Some(up), Some(down)) => format!("{up}/{down} Move   "),
            (Some(up), None) => format!("{up} ↑   "),
            (None, Some(down)) => format!("{down} ↓   "),
            (None, None) => String::new(),
        };
        format!("{motion}{select}   1–4 Focus")
    }
}
