//! Review-only physical keys never participate in prompt or leader routing.
use super::{Action, Keymap, Stroke};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mods};
use std::sync::OnceLock;

impl Action {
    pub(super) fn review(self) -> bool {
        self != Self::Diff && self.id().starts_with("diff.")
    }
}

impl Stroke {
    pub(super) fn review(mut key: KeyEvent) -> Self {
        // Legacy terminals can report uppercase as a capital without Shift.
        if (key.modifiers - Mods::SHIFT).is_empty() {
            if let KeyCode::Char(ch) = key.code {
                if ch == '?' {
                    key.modifiers = Mods::NONE;
                } else if ch.is_ascii_uppercase() {
                    key.modifiers = Mods::SHIFT;
                }
            }
        }
        Self::pressed(key, false)
    }
}

impl Keymap {
    pub(in crate::tui) fn review_key(&self, key: KeyEvent) -> Option<Action> {
        static DEFAULTS: OnceLock<Vec<(Stroke, Action)>> = OnceLock::new();
        let stroke = Stroke::review(key);
        if let Some(action) = self.bound_in(stroke, super::Scope::Diff) {
            return Some(action);
        }
        let defaults = DEFAULTS.get_or_init(|| {
            Action::ALL
                .iter()
                .copied()
                .filter(|a| a.review())
                .flat_map(|action| {
                    action
                        .parse(action.defaults())
                        .unwrap_or_default()
                        .into_iter()
                        .map(move |key| (key, action))
                })
                .collect()
        });
        defaults.iter().find_map(|(key, action)| {
            (key.matches(stroke) && self.get(*action).is_none()).then_some(*action)
        })
    }

    pub(in crate::tui) fn custom_review_keys(&self) -> bool {
        self.0.iter().any(|b| b.action.review())
    }

    pub(in crate::tui) fn review_rows(&self) -> Vec<(&'static str, String)> {
        Action::ALL
            .iter()
            .copied()
            .filter(|a| a.review())
            .map(|action| {
                let mut key = self.label_for(action, "");
                let extra = match action {
                    Action::DiffClose => Some("Esc"),
                    Action::DiffFirst => Some("gg"),
                    Action::DiffHelp => Some("F1"),
                    _ => None,
                };
                if let Some(extra) = extra {
                    key = if key == "Unbound" {
                        extra.into()
                    } else {
                        format!("{extra} / {key}")
                    };
                }
                (action.label().trim_start_matches("Diff · "), key)
            })
            .collect()
    }
}
