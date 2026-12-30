//! Picker shortcuts only move a list. They cannot send a prompt, accept
//! an item, edit a filter, or route an event out of a modal.
use super::{Action, Keymap, Scope, Stroke};
use crate::tui::{
    sessions::SessionAction,
    state::{AppState, Overlay},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mods};

impl Action {
    fn picker_motion(self) -> Option<KeyCode> {
        Some(match self {
            Self::PickerPrevious => KeyCode::Up,
            Self::PickerNext => KeyCode::Down,
            Self::PickerPageUp => KeyCode::PageUp,
            Self::PickerPageDown => KeyCode::PageDown,
            Self::PickerHome => KeyCode::Home,
            Self::PickerEnd => KeyCode::End,
            _ => return None,
        })
    }
}

impl Keymap {
    /// In Agents only an explicit preference replaces the existing
    /// new-chat shortcut. An empty profile keeps that action available.
    pub(in crate::tui) fn agent_ctrl_n_moves(&self) -> bool {
        let key = KeyEvent::new(KeyCode::Char('n'), Mods::CONTROL);
        self.bound_in(Stroke::pressed(key, false), Scope::Picker) == Some(Action::PickerNext)
    }

    fn picker_event(&self, key: KeyEvent) -> Option<KeyEvent> {
        let stroke = Stroke::pressed(key, false);
        let code = if let Some(action) = self.bound_in(stroke, Scope::Picker) {
            action.picker_motion()?
        } else {
            if self.0.iter().any(|b| {
                b.action.scope() == Scope::Picker
                    && b.previous.iter().any(|old| old.matches(stroke))
            }) {
                return None;
            }
            if key.modifiers != Mods::CONTROL {
                return Some(key);
            }
            match key.code {
                KeyCode::Char('p' | 'P') => KeyCode::Up,
                KeyCode::Char('n' | 'N') => KeyCode::Down,
                _ => return Some(key),
            }
        };
        Some(KeyEvent {
            code,
            modifiers: Mods::NONE,
            ..key
        })
    }
}

impl AppState {
    pub(in crate::tui) fn picker_navigation(&self, key: KeyEvent) -> Option<KeyEvent> {
        if key.modifiers == Mods::CONTROL && matches!(key.code, KeyCode::Char('n' | 'N')) {
            // In Worktrees this is the sole route to the checkout form
            // without a draft. Preserve it just like empty Sessions.
            match &self.overlay {
                Overlay::Agent { .. } if !self.keymap.agent_ctrl_n_moves() => return Some(key),
                // Ctrl+N also starts a checkout. While a new page is
                // pending, a buffered create must not change the highlight
                // in Projects or Chats, even if Ctrl+N is explicitly bound.
                Overlay::Workspaces(_) if self.paging_chats => return None,
                Overlay::Workspaces(menu)
                    if menu.list == crate::tui::workspace::WorkspaceList::Worktrees =>
                {
                    // Other projects are read-only here. A queued create
                    // shortcut must not become a step to another checkout.
                    return menu.projects.is_none().then_some(key);
                }
                _ => {}
            }
        }
        let browse = match &self.overlay {
            Overlay::Agent { .. } => true,
            Overlay::Model { .. } => self.model_menu.effort.is_none(),
            Overlay::Tabs { .. } => self.tabs.rename.is_none(),
            Overlay::Sessions {
                action: SessionAction::Browse,
                sessions,
                ..
            } => {
                // Ctrl+N is the existing "create a session" action when no
                // sessions exist. A filter with no matches is still a list.
                !sessions.is_empty() && self.saved_search.is_none()
            }
            Overlay::Workspaces(menu) => {
                menu.can_page()
                    && Some(menu.session) == self.session_id
                    && self.worker_parent.is_none()
                    && !self.busy
            }
            _ => false,
        };
        if !browse
            || !self.prompt_available()
            || self.directory_blurred
            || self.draft_picker_blurred()
        {
            return Some(key);
        }
        self.keymap.picker_event(key)
    }
}
