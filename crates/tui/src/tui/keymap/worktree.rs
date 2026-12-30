//! Bindings in the current project's worktree list stop at the existing
//! command boundary. Confirmation, first-message editing, and project
//! selection do not see remapped keys.
use super::{Action, Keymap, Scope, Stroke};
use crossterm::event::{KeyCode as Code, KeyEvent, KeyModifiers as Mods};

impl Keymap {
    pub(in crate::tui) fn worktree_key(&self, key: KeyEvent) -> Option<KeyEvent> {
        use Action::*;
        let single = Stroke::pressed(key, false);
        let action = match self.bound_in(single, Scope::Worktree) {
            Some(action) => action,
            None => {
                let default = match (key.code, key.modifiers) {
                    (Code::Char('a' | 'A'), Mods::CONTROL) => WorktreeNew,
                    (Code::Char('d' | 'D'), Mods::CONTROL) => WorktreeDelete,
                    (Code::Char('m' | 'M'), Mods::CONTROL) => WorktreeMove,
                    (Code::Char('r' | 'R'), mods) if mods.contains(Mods::CONTROL) => {
                        WorktreeRefresh
                    }
                    (Code::F(5), _) => WorktreeRefresh,
                    _ => return Some(key),
                };
                return self.get(default).is_none().then_some(key);
            }
        };
        let (code, modifiers) = match action {
            WorktreeNew => (Code::Char('a'), Mods::CONTROL),
            WorktreeMove => (Code::Char('m'), Mods::CONTROL),
            WorktreeDelete => (Code::Char('d'), Mods::CONTROL),
            WorktreeRefresh => (Code::F(5), Mods::NONE),
            _ => return None,
        };
        Some(KeyEvent {
            code,
            modifiers,
            ..key
        })
    }
}
