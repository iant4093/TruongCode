use super::{Action, Keymap, Stroke};
use crate::tui::{display::TranscriptDisplay, state::AppState};

impl Keymap {
    fn active(&self, action: Action) -> Vec<Stroke> {
        if let Some(binding) = self.get(action) {
            return binding
                .keys
                .iter()
                .copied()
                .filter(|s| self.bound(*s) == Some(action))
                .collect();
        }
        action
            .parse(action.defaults())
            .unwrap_or_default()
            .into_iter()
            .filter(|key| self.bound(*key).is_none())
            .collect()
    }

    fn label_for(&self, action: Action, leader: &str) -> String {
        let keys = self.active(action);
        if keys.is_empty() {
            return "Unbound".to_owned();
        }
        keys.into_iter()
            .map(|key| key.label(leader))
            .collect::<Vec<_>>()
            .join(" / ")
    }

    /// Some help lines pair opposite commands and abbreviate their shared
    /// modifiers. Replace the whole pair if either half was reassigned.
    fn paired(key: &str) -> &'static [Action] {
        use Action::*;
        match key {
            "Ctrl+Tab / Ctrl+Shift+Tab" | "Ctrl+X [ / ]" => &[NextTab, PreviousTab],
            "Ctrl+X D / U" => &[CloseTab, ReopenTab],
            "Shift+Tab / F4" => &[Agent, PreviousAgent],
            "Ctrl+← / → or Alt+B / F" => &[PreviousWord, NextWord],
            "Ctrl+A / E" => &[LineStart, LineEnd],
            "Ctrl+N" => &[New],
            "Ctrl+L / Ctrl+R" => &[Sessions],
            "Ctrl+T" => &[Variant],
            "Ctrl+W / Alt+Backspace" => &[DropWord],
            "Ctrl+Delete / Alt+D" => &[DeleteWord],
            "F3 or /view" => &[Settings],
            "F6" => &[Thinking],
            "F7" => &[Tools],
            "Tab" => &[Mode],
            _ => &[],
        }
    }

    fn changed(&self, action: Action) -> bool {
        self.get(action).is_some()
            || action
                .parse(action.defaults())
                .is_some_and(|keys| keys.iter().any(|s| self.bound(*s).is_some()))
    }

    pub(in crate::tui) fn retain_help(&self, key: &str) -> bool {
        if self.0.is_empty() {
            return true;
        }
        if Self::paired(key).iter().any(|a| self.changed(*a)) {
            return false;
        }
        // Suppress an original single-action hint (for example F5 or
        // Ctrl+X M) if the user now assigns that key to a different action.
        let shortcut = key.split(" or ").next().unwrap_or(key);
        let chord = shortcut
            .strip_prefix("Ctrl+X ")
            .map(|s| format!("<leader>{s}"));
        Stroke::parse(chord.as_deref().unwrap_or(shortcut)).is_none_or(|k| self.bound(k).is_none())
    }

    pub(in crate::tui) fn rows(
        &self,
        view: TranscriptDisplay,
        leader_only: bool,
    ) -> Vec<(String, &'static str)> {
        if self.0.is_empty() {
            return Vec::new();
        }
        let prefix = self.prefix(view);
        Action::ALL
            .iter()
            .copied()
            .filter(|action| {
                if leader_only && !self.active(*action).iter().any(|s| s.leader) {
                    return false;
                }
                let pair = match action {
                    Action::NextTab | Action::PreviousTab => Some("Ctrl+X [ / ]"),
                    Action::CloseTab | Action::ReopenTab => Some("Ctrl+X D / U"),
                    Action::Agent | Action::PreviousAgent => Some("Shift+Tab / F4"),
                    Action::NextWord | Action::PreviousWord => Some("Ctrl+← / → or Alt+B / F"),
                    Action::LineStart | Action::LineEnd => Some("Ctrl+A / E"),
                    _ => None,
                };
                self.changed(*action) || pair.is_some_and(|p| !self.retain_help(p))
            })
            .map(|a| (self.label_for(a, &prefix), a.label()))
            .collect()
    }

    pub(in crate::tui) fn prefix(&self, view: TranscriptDisplay) -> String {
        if self.get(Action::Leader).is_some() {
            self.label_for(Action::Leader, "")
        } else if self.0.is_empty()
            || self
                .bound(Stroke::pressed(
                    crossterm::event::KeyEvent::from(crossterm::event::KeyCode::F(11)),
                    false,
                ))
                .is_none()
        {
            view.leader_label().to_owned()
        } else {
            "Ctrl+X".to_owned()
        }
    }
}
impl AppState {
    pub(in crate::tui) fn leader_label(&self) -> String {
        self.keymap.prefix(self.view)
    }

    pub(in crate::tui) fn shortcut_text(&self, text: &str) -> String {
        if self.keymap.0.is_empty() {
            return text.to_owned();
        }
        let prefix = self.leader_label();
        let tabs = if self.keymap.changed(Action::Tabs) {
            self.keymap.label_for(Action::Tabs, &prefix)
        } else {
            format!("{prefix} T")
        };
        text.replace("Ctrl+X T", &tabs)
            .replace("Ctrl+X ", &format!("{prefix} "))
    }
}
