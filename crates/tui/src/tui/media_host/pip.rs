//! Keep a docked clip tied to one foreground chat and one checked
//! repository revision. No check admits new pixels or requests a decode.
use super::{Host, KeyCode, KeyEvent, KeyEventKind, Overlay};
use crate::tui::media::pip::{Action, Pointer, CHECK};
use crossterm::event::{Event, KeyModifiers};
use std::time::Instant;

impl Host {
    fn pip_owner(&self) -> bool {
        self.active_clipboard.is_none()
            && self.active_preview.is_none()
            && self.live_tabs.is_empty()
            && self.image_owner(self.session_id)
            && self.active_agent == self.state.active_agent
            && self.runner.mode() == self.state.mode
            && self.runner.config().model.id == self.state.displayed_model()
    }

    pub(in crate::tui::app) fn refresh_pip(&mut self, now: Instant, immediate: bool) -> bool {
        let Some(player) = &self.state.pip else {
            return false;
        };
        if !player
            .checkout
            .ptr_eq(&std::sync::Arc::downgrade(&self.checkout_owner))
            || !player.current(&self.state)
            || !self.pip_owner()
        {
            return self.state.close_pip();
        }
        if immediate || now >= player.check_at {
            if !self.workspace_identity_matches()
                || self.runtime.repository.saved_search_revision().ok() != Some(player.revision)
            {
                return self.state.close_pip();
            }
            if let Some(player) = &mut self.state.pip {
                player.check_at = now + CHECK;
            }
        }
        false
    }

    fn dock_reviewed_movie(&mut self, now: Instant) {
        let Overlay::Media(menu) = &self.state.overlay else {
            return;
        };
        if !menu.frame.is_some_and(|frame| frame.dock)
            || !self.state.playable()
            || !self.pip_owner()
        {
            return;
        }
        let Ok(revision) = self.runtime.repository.saved_search_revision() else {
            return;
        };
        if !self.recording_current(now, true)
            || !self.directory_owner()
            || self.runtime.repository.saved_search_revision().ok() != Some(revision)
        {
            return;
        }
        self.state.dock_movie(
            revision,
            now,
            std::sync::Arc::downgrade(&self.checkout_owner),
        );
    }

    pub(super) fn pip_key(&mut self, key: KeyEvent) -> bool {
        if matches!(key.code, KeyCode::Char('p' | 'P'))
            && (key.modifiers - KeyModifiers::SHIFT).is_empty()
            && matches!(&self.state.overlay, Overlay::Media(menu) if menu.video())
            && self.state.prompt_available()
        {
            if key.kind == KeyEventKind::Press {
                self.dock_reviewed_movie(Instant::now());
            }
            return true;
        }
        let Some(control) = self.state.pip_shortcut(key) else {
            return false;
        };
        let now = Instant::now();
        if key.kind == KeyEventKind::Release {
            return true;
        }
        if self.state.leader_pending()
            && !matches!(
                self.state.take_leader(key, now),
                crate::tui::leader::NextKey::Shortcut
            )
        {
            return true;
        }
        if key.kind == KeyEventKind::Press
            && self.state.prompt_shortcut_ready()
            && !self.refresh_pip(now, true)
        {
            self.state.pip_control(Action::Button(control), now, true);
        }
        true
    }

    pub(in crate::tui::app) fn pip_pointer(&mut self, event: &Event) -> Option<bool> {
        let player = self.state.pip.as_mut()?;
        match player.pointer(event, self.state.view.mouse_capture) {
            Pointer::Outside => None,
            Pointer::Consume => Some(false),
            Pointer::Activate(action) => {
                let now = Instant::now();
                if !self.refresh_pip(now, true) {
                    self.state.pip_control(action, now, false);
                }
                Some(true)
            }
        }
    }
}
