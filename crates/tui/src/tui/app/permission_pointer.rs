//! A one-time answer is bound to the exact visible row on press and release.
use super::Host;
use crate::tui::state::ToolFrame;
use crossterm::event::{
    MouseButton::Left,
    MouseEvent,
    MouseEventKind::{Down, Up},
};
use opencode_core::permission::PermissionDecision;

impl Host {
    pub(super) async fn permission_click(
        &mut self,
        mouse: MouseEvent,
        prior: Option<(ToolFrame, (u16, u16))>,
    ) -> bool {
        if !mouse.modifiers.is_empty()
            || !matches!(mouse.kind, Down(Left) | Up(Left))
            || !self.state.offers_permission_click()
        {
            return false;
        }
        let (Some(view), Some(frame)) = (self.state.permission_view, self.state.painted_tool)
        else {
            return false;
        };
        let Some(choices) = view
            .choices
            .filter(|_| view.max == 0 && view.offset == 0 && view.review_complete)
        else {
            return false;
        };
        let point = (mouse.column, mouse.row);
        let decision = if choices.once.contains(point.into()) {
            PermissionDecision::Allow
        } else if choices.deny.contains(point.into()) {
            PermissionDecision::Deny
        } else {
            return false;
        };
        if !self.can_grant_tool() || !self.runtime.permission_engine.is_prompt_pending(view.id) {
            self.state.invalidate_permission_frame();
            return true;
        }
        if mouse.kind == Down(Left) {
            if let Some(view) = self.state.permission_view.as_mut() {
                view.press = Some((frame, point));
            }
            return true;
        }
        if prior != Some((frame, point)) {
            return false;
        }
        self.state.reset_interrupt();
        for effect in self.state.answer_permission(decision) {
            self.execute_effect(effect).await;
        }
        true
    }
}
