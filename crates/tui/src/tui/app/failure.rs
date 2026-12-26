use super::{Event, Host, Instant, Uuid};
use crate::tui::{editor, fork_picker, render::failure::Banner, state::TabAction};
use crossterm::event::{
    MouseButton::Left,
    MouseEventKind::{Down, Drag, Up},
};
use ratatui::layout::Position;

impl Host {
    fn current_failure_origin(&self, id: Uuid, created: i64) -> bool {
        self.runtime
            .repository
            .unarchived_session_owners(&[id], false)
            .is_ok_and(|rows| {
                matches!(rows.as_slice(),[(owner,workspace,stamp)]
                if *owner==id && workspace==&self.runtime.workspace_key && *stamp==created)
            })
    }

    pub(super) fn record_failure(&mut self) {
        let Some(row) = self
            .prompt_owner(self.session_id)
            .filter(|r| self.foreground_owner_matches(r))
        else {
            return;
        };
        if !self.current_failure_origin(row.id, row.created_at) {
            return;
        }
        // Parked hosts do not own an open tab strip. Do not copy their
        // provider errors into the foreground chat, even temporarily.
        let detail = if self.state.tabs.find(row.id).is_some_and(|t| t.owns(&row)) {
            self.safe_failure_detail()
        } else {
            None
        };
        self.state.failure = Some(Box::new(Banner::new(row.id, row.created_at, detail)));
    }

    pub(super) fn safe_failure_detail(&self) -> Option<String> {
        let text = self.state.last_error.as_deref()?;
        if text.len() > 1024 || text.chars().any(fork_picker::unsafe_character) {
            return None;
        }
        let guard = self.fork_protected().ok()?;
        let label = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if label.is_empty()
            || editor::sensitive_line(&label)
            || guard.contains(text)
            || guard.contains(&label)
            || guard.output_redactor().redact(&label) != label
        {
            return None;
        }
        Some(label)
    }

    pub(super) async fn handle_failure(&mut self, event: &Event) -> bool {
        let Some(banner) = &mut self.state.failure else {
            return false;
        };
        let pressed = banner.pressed.take();
        if matches!(
            event,
            Event::Resize(..) | Event::FocusLost | Event::FocusGained
        ) {
            banner.painted = None;
            return false;
        }
        let Event::Mouse(mouse) = event else {
            return false;
        };
        let Some(target) = banner.painted else {
            return false;
        };
        let inside = target
            .button
            .contains(Position::new(mouse.column, mouse.row));
        let Some(banner) = self.state.failure.as_ref() else {
            return false;
        };
        if !inside || !matches!(mouse.kind, Down(_) | Up(_) | Drag(_)) {
            return pressed.is_some() && matches!(mouse.kind, Drag(_) | Up(_));
        }
        if !mouse.modifiers.is_empty()
            || !self.state.view.mouse_capture
            || self.state.directory_blurred
            || !banner.visible(&self.state)
            || banner.slot(&self.state) != Some(target.slot)
            || self.state.session_id == Some(banner.id)
            || self.state.clipboard_barrier
            || self.state.history_barrier
            || self.state.picker_barrier
            || self.state.tab_link.is_some()
        {
            return true;
        }
        let id = banner.id;
        if mouse.kind == Down(Left) {
            if let Some(banner) = &mut self.state.failure {
                banner.pressed = Some(target);
            }
        } else if mouse.kind == Up(Left) && pressed == Some(target) {
            let current = self
                .prompt_owner(self.session_id)
                .is_some_and(|row| self.foreground_owner_matches(&row));
            if current
                && self.current_failure_origin(id, banner.created)
                && banner.until > Instant::now()
            {
                for effect in self.state.tab_request(TabAction::Select(id), false) {
                    self.execute_effect(effect).await;
                }
            }
            self.state.failure = None;
        }
        true
    }
}
