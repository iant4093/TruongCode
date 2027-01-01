//! Picker movement is handled by the reducer. The host checks the submit
//! shortcut separately, before it verifies the focused row and its owner.
use super::{Action, Keymap, Scope, Stroke};
use crate::tui::{
    sessions::SessionAction,
    state::{AppState, Overlay},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers as Mods};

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
    pub(in crate::tui) fn custom_picker_submit(&self) -> bool {
        self.get(Action::PickerSubmit).is_some()
    }

    /// In Agents only an explicit preference replaces the existing
    /// new-chat shortcut. An empty profile keeps that action available.
    pub(in crate::tui) fn agent_ctrl_n_moves(&self) -> bool {
        let key = KeyEvent::new(KeyCode::Char('n'), Mods::CONTROL);
        self.bound_in(Stroke::pressed(key, false), Scope::Picker) == Some(Action::PickerNext)
    }

    fn picker_event(&self, key: KeyEvent) -> Option<KeyEvent> {
        // Already handled by the host. A displaced Enter must not swallow
        // a normalized selection or a required physical confirmation.
        if key.code == KeyCode::Enter {
            return Some(key);
        }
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
    // Only browsing a list. Review, rename, effort prompts and mentioned
    // chat links each keep their own deliberate physical confirmation.
    fn picker_submit_row(&self) -> bool {
        match &self.overlay {
            Overlay::Agent { .. } => true,
            Overlay::Model { .. } => {
                self.model_menu.gateway.is_none()
                    && self.model_menu.effort.is_none()
                    && self.model_menu.requested_effort().is_none()
                    && !self.model_menu.pointer.reviewing()
            }
            Overlay::Tabs { .. } => self.tabs.rename.is_none() && self.tab_link.is_none(),
            Overlay::Sessions {
                action: SessionAction::Browse,
                sessions,
                ..
            } => !sessions.is_empty() && self.saved_search.is_none(),
            Overlay::Workspaces(menu) => {
                menu.can_page() && menu.list != crate::tui::workspace::WorkspaceList::Move
            }
            _ => false,
        }
    }

    pub(in crate::tui) fn picker_submit_hint(&self) -> Option<String> {
        if self.picker_submit_row() {
            self.keymap.modal_hint(Action::PickerSubmit)
        } else {
            Some("Enter".to_owned())
        }
    }

    pub(in crate::tui) fn picker_submit_key(
        &self,
        key: KeyEvent,
        blocked: bool,
    ) -> Option<KeyEvent> {
        let Some(binding) = self.keymap.get(Action::PickerSubmit) else {
            return Some(key);
        };
        if key.kind == KeyEventKind::Release
            || !self.prompt_available()
            || !self.picker_submit_row()
        {
            return Some(key);
        }
        let stroke = Stroke::pressed(key, false);
        let enter = key.code == KeyCode::Enter && key.modifiers.is_empty();
        if !binding.keys.iter().any(|bound| bound.matches(stroke)) {
            return (!enter).then_some(key);
        }
        if enter {
            return Some(key);
        }
        let visible = match &self.overlay {
            Overlay::Model { .. } => self.model_menu.visible,
            Overlay::Sessions { .. } => self.painted_session_choice.is_some_and(|id| {
                self.selected_session_record()
                    .is_some_and(|row| row.id == id)
            }),
            Overlay::Tabs {
                painted,
                selected,
                matches,
                ..
            } => painted.is_some() && painted.as_ref() == matches.get(*selected),
            // Agent and project lists check the exact presented profile,
            // chat or path again in the normal Enter handlers.
            Overlay::Agent { .. } | Overlay::Workspaces(_) => true,
            _ => false,
        };
        if !visible
            || blocked
            || self.leader_pending()
            || self.directory_blurred
            || self.draft_picker_blurred()
            || key.kind != KeyEventKind::Press
        {
            return None;
        }
        Some(KeyEvent {
            code: KeyCode::Enter,
            modifiers: Mods::NONE,
            ..key
        })
    }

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
            Overlay::Model { .. } => {
                self.model_menu.effort.is_none() && self.model_menu.gateway.is_none()
            }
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
