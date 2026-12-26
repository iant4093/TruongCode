use super::{Action, Keymap, Stroke};
use crate::tui::{display::TranscriptDisplay, state::AppState};

impl Keymap {
    pub(super) fn active(&self, action: Action) -> Vec<Stroke> {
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

    pub(super) fn label_for(&self, action: Action, leader: &str) -> String {
        let mut keys = self.active(action);
        if leader == "Unbound" {
            keys.retain(|key| !key.leader);
        }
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
            "Ctrl+X { / }" => &[HistoryBack, HistoryForward],
            "Alt+Shift+↑ / ↓" => &[UnreadPrevious, UnreadNext],
            "Ctrl+X ↓ / ↑" => &[Child, Parent],
            "Ctrl+X ← / →" => &[PreviousSibling, NextSibling],
            "PgUp / PgDn" => &[PageUp, PageDown],
            "Alt+PgUp / PgDn" => &[PreviousMessage, NextMessage],
            "Ctrl+Home / End" => &[First, Latest],
            "Ctrl+F / Super+F" => &[Find],
            "F2 / Shift+F2" => &[Recent, RecentReverse],
            "Ctrl+X . or Ctrl+F2" => &[Favorite],
            "Ctrl+X , or Ctrl+Shift+F2" => &[FavoriteReverse],
            "Shift+Tab / F4" => &[Agent, PreviousAgent],
            "Ctrl+← / → or Alt+B / F" => {
                &[PreviousWord, NextWord, SelectPreviousWord, SelectNextWord]
            }
            "Ctrl+A / E" => &[LineStart, LineEnd, SelectLineStart, SelectLineEnd],
            "Alt+A / E" => &[VisualStart, VisualEnd, SelectVisualStart, SelectVisualEnd],
            "Shift+arrows" => &[SelectLeft, SelectRight, SelectUp, SelectDown],
            "Shift+Home / End" => &[SelectBufferStart, SelectBufferEnd],
            "Alt+U / K" => &[DropToEnd, DropToStart],
            "Ctrl+Shift+D" => &[DropLine],
            "Ctrl+- / Ctrl+." => &[Undo, Redo],
            "Shift+Enter / Alt+Enter" => &[Newline],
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
        Stroke::parse(chord.as_deref().unwrap_or(shortcut))
            .is_none_or(|k| self.bound(k).is_none() && !self.replaced(k))
    }

    pub(in crate::tui) fn help_group<'a>(
        &self,
        key: &'a str,
        action: &'static str,
    ) -> (&'a str, &'static str) {
        if !self.0.is_empty() {
            match key {
                "F9 / Shift+F9 / F10" if self.changed(Action::StashList) => {
                    return ("F9 / Shift+F9", "Stash or restore a draft")
                }
                "Ctrl+X P / W / R"
                    if self.changed(Action::Open) || self.changed(Action::Worktrees) =>
                {
                    return ("Ctrl+X R", "Reload workspace")
                }
                "Ctrl+L / Ctrl+R"
                    if [
                        Action::Pin1,
                        Action::Pin2,
                        Action::Pin3,
                        Action::Pin4,
                        Action::Pin5,
                        Action::Pin6,
                        Action::Pin7,
                        Action::Pin8,
                        Action::Pin9,
                    ]
                    .into_iter()
                    .any(|a| self.changed(a)) =>
                {
                    return (key, "Sessions · Ctrl+F pin")
                }
                _ => {}
            }
        }
        (key, action)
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
                // Preserve the remaining half of an abbreviated pair
                // when its shared help row no longer describes both keys.
                self.changed(*action)
                    || crate::tui::input::EDIT_BINDINGS
                        .iter()
                        .chain(crate::tui::input::KEY_BINDINGS)
                        .any(|(key, _)| {
                            Self::paired(key).contains(action) && !self.retain_help(key)
                        })
            })
            .map(|a| (self.label_for(a, &prefix), a.label()))
            .collect()
    }

    pub(in crate::tui) fn prefix(&self, view: TranscriptDisplay) -> String {
        if self.get(Action::Leader).is_some() {
            return self.label_for(Action::Leader, "");
        }
        if self.0.is_empty() {
            return view.leader_label().to_owned();
        }
        let main = !self.active(Action::Leader).is_empty();
        let f11 = view.f11_leader
            && self
                .bound(Stroke::pressed(
                    crossterm::event::KeyEvent::from(crossterm::event::KeyCode::F(11)),
                    false,
                ))
                .is_none();
        match (main, f11) {
            (true, true) => "Ctrl+X/F11",
            (true, false) => "Ctrl+X",
            (false, true) => "F11",
            (false, false) => "Unbound",
        }
        .to_owned()
    }
}
impl AppState {
    pub(in crate::tui) fn leader_label(&self) -> String {
        self.keymap.prefix(self.view)
    }

    pub(in crate::tui) fn key_hint(
        &self,
        id: &str,
        original: &'static str,
    ) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        if self.keymap.0.is_empty() && !self.view.f11_leader {
            return Cow::Borrowed(original);
        }
        let prefix = self.leader_label();
        if let Some(action) = Action::from_id(id) {
            if self.keymap.changed(action) {
                let key = self.keymap.label_for(action, &prefix);
                return Cow::Owned(if key == "Unbound" { String::new() } else { key });
            }
        }
        if original.starts_with("Ctrl+X ") {
            if prefix == "Unbound" || !self.keymap.retain_help(original) {
                return Cow::Borrowed("");
            }
            return Cow::Owned(original.replacen("Ctrl+X", &prefix, 1));
        }
        if self.keymap.retain_help(original) {
            Cow::Borrowed(original)
        } else {
            Cow::Borrowed("")
        }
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
