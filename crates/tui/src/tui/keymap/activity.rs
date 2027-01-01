//! Shared navigation for the two activity panels. Resolve a profile
//! stroke only after its panel has focus and before its usual guards.
use super::{Action, Keymap, Stroke};
use crossterm::event::{KeyCode as Code, KeyEvent, KeyModifiers as Mods};

#[derive(Clone, Copy)]
pub(in crate::tui) enum Activity {
    Workers,
    Jobs,
}

pub(in crate::tui) struct ActivityHints {
    pub(in crate::tui) movement: String,
    pub(in crate::tui) select: Option<String>,
    pub(in crate::tui) stop: Option<String>,
    pub(in crate::tui) switch_workers: Option<String>,
}

impl Activity {
    fn actions(self) -> [Action; 4] {
        use Action::*;
        match self {
            Self::Workers => [WorkerUp, WorkerDown, WorkerSelect, WorkerStop],
            Self::Jobs => [JobUp, JobDown, JobSelect, JobStop],
        }
    }

    pub(in crate::tui) fn hints(self, map: &Keymap) -> ActivityHints {
        let [up, down, select, stop] = self.actions();
        let first = |action| map.active(action).first().map(|s| s.label(""));
        let movement = match (first(up), first(down)) {
            (Some(a), Some(b)) if a == "Up" && b == "Down" => "↑↓".into(),
            (Some(a), Some(b)) => format!("{a}/{b}"),
            (Some(a), None) => format!("{a} ↑"),
            (None, Some(b)) => format!("{b} ↓"),
            (None, None) => "PgUp/PgDn".into(),
        };
        ActivityHints {
            movement,
            select: first(select),
            stop: first(stop),
            switch_workers: match self {
                Self::Workers => first(Action::WorkerActivity),
                Self::Jobs => None,
            },
        }
    }

    /// Convert an explicit choice to an existing key. Nothing can emit a
    /// confirmation. The host retains the original event kind, including
    /// repeats. Details use the stop shortcut but keep their scroll keys.
    pub(in crate::tui) fn event(self, map: &Keymap, key: KeyEvent, list: bool) -> Option<KeyEvent> {
        let [up, down, select, stop] = self.actions();
        let stroke = Stroke::pressed(key, false);
        let default = match (key.code, key.modifiers) {
            (Code::Up, Mods::NONE) if list => Some(up),
            (Code::Down, Mods::NONE) if list => Some(down),
            (Code::Enter, Mods::NONE) if list => Some(select),
            (Code::Char('d' | 'D'), Mods::CONTROL) => Some(stop),
            _ => None,
        };
        let Some(action) = map.bound_in(stroke, stop.scope()) else {
            return default.is_none_or(|a| map.get(a).is_none()).then_some(key);
        };
        if !list && action != stop {
            return Some(key);
        }
        let (code, modifiers) = match action {
            Action::WorkerUp | Action::JobUp => (Code::Up, Mods::NONE),
            Action::WorkerDown | Action::JobDown => (Code::Down, Mods::NONE),
            Action::WorkerSelect | Action::JobSelect => (Code::Enter, Mods::NONE),
            Action::WorkerStop | Action::JobStop => (Code::Char('d'), Mods::CONTROL),
            // Keep physical Ctrl+A available even when this extra key is cleared.
            Action::WorkerActivity if list && matches!(self, Self::Workers) => {
                (Code::Char('a'), Mods::CONTROL)
            }
            _ => return None,
        };
        Some(KeyEvent {
            code,
            modifiers,
            ..key
        })
    }
}
