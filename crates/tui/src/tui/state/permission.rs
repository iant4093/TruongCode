//! Per-request presentation. A larger view never carries approval or a
//! reviewed prefix from another request, workspace or obscured frame.
use super::{AppState, Overlay, PermissionRequest, Uuid};
use crossterm::event::MouseEventKind;
use opencode_core::permission::{
    engine::{is_paid_classification, requires_one_time_consent, PermissionEngine},
    PermissionAction, PermissionRequester,
};
use std::path::PathBuf;
use std::sync::Weak;

// A reopened tab can have the same session and job number. Keep identity
// only, without extending the lifetime of the runner or prompt broker.
#[derive(Debug, Clone)]
pub(in crate::tui) struct StopSource {
    pub(in crate::tui) job: u64,
    pub(in crate::tui) requester: Weak<dyn PermissionRequester>,
    pub(in crate::tui) engine: Weak<PermissionEngine>,
}

#[derive(Debug, Clone)]
pub(super) struct Layout {
    // The requester may be a child of the displayed session.
    request: PermissionRequest,
    owner: Option<Uuid>,
    workspace: PathBuf,
    stop: Option<StopSource>,
    expanded: bool,
    preview: bool,
    needs_frame: bool,
    // An ordinary long target can keep its end in view after reflow. This
    // is an offset only. A one-time chat review always restarts at the top.
    anchor: Option<(usize, usize)>,
}

impl AppState {
    pub(super) fn bind_permission(&mut self) {
        if let (Some(layout), Some(modal)) = (&self.permission_layout, &self.pending_permission) {
            let next = &modal.request;
            if layout.request.id == next.id {
                // A change of requester alone starts a fresh delegated
                // review. A changed target or owner stays invalid.
                if layout.request.session_id == next.session_id
                    || layout.owner != self.session_id
                    || layout.workspace != self.workspace_root
                    || layout.request.action != next.action
                    || layout.request.target != next.target
                    || layout.request.description != next.description
                    || modal.answered.is_some()
                {
                    return;
                }
            }
        }
        self.permission_selection = None;
        self.permission_view = None;
        self.permission_layout = self.pending_permission.as_ref().map(|modal| Layout {
            request: modal.request.clone(),
            owner: self.session_id,
            workspace: self.workspace_root.clone(),
            stop: None,
            expanded: false,
            preview: false,
            needs_frame: false,
            anchor: None,
        });
    }

    pub(in crate::tui) fn permission_current(&self) -> bool {
        self.pending_permission.as_ref().is_some_and(|modal| {
            self.permission_layout.as_ref().is_none_or(|layout| {
                layout.request == modal.request
                    && layout.owner == self.session_id
                    && layout.workspace == self.workspace_root
            })
        })
    }

    pub(in crate::tui) fn permission_fullscreen(&self) -> bool {
        self.permission_current()
            && self
                .permission_layout
                .as_ref()
                .is_some_and(|layout| layout.expanded)
    }

    pub(in crate::tui) fn permission_ready(&self) -> bool {
        self.pending_secret.is_none()
            && self.focused_question().is_none()
            && self.permission_current()
            && self.permission_layout.as_ref().is_none_or(|layout| {
                !layout.needs_frame
                    || self
                        .permission_view
                        .is_some_and(|view| view.id == layout.request.id)
            })
    }

    /// Other consent flows (including remote instructions, delegated
    /// requests, job controls and shell shortcuts) retain their own review.
    pub(in crate::tui) fn offers_permission_click(&self) -> bool {
        self.view.mouse_capture && self.ordinary_permission()
    }

    pub(in crate::tui) fn bind_permission_stop(
        &mut self,
        request: &PermissionRequest,
        source: StopSource,
    ) {
        if let Some(layout) = self
            .permission_layout
            .as_mut()
            .filter(|layout| layout.request == *request)
        {
            layout.stop.get_or_insert(source);
        }
    }

    pub(in crate::tui) fn permission_stop_matches(&self, current: &StopSource) -> bool {
        self.permission_layout
            .as_ref()
            .and_then(|layout| layout.stop.as_ref())
            .is_some_and(|source| {
                source.job == current.job
                    && source.requester.ptr_eq(&current.requester)
                    && source.engine.ptr_eq(&current.engine)
            })
    }

    pub(in crate::tui) fn permission_stop_request(&self) -> Option<Uuid> {
        let id = self.feedback_request()?;
        let layout = self.permission_layout.as_ref()?;
        if self.turn_finished_seen
            || self.permission_note.is_some()
            || self.directory_blurred
            || self.selection.active()
            || self.feedback_offer != Some((id, layout.stop.as_ref()?.job))
        {
            return None;
        }
        // Only Stop extends to these model tools. Never offer a new way to
        // select a decision, or repurpose another chat's one-shot review.
        let req = &layout.request;
        let model_tool = matches!(
            req.action,
            PermissionAction::Mcp | PermissionAction::Subagent
        ) && !requires_one_time_consent(req.action, &req.target)
            && !is_paid_classification(req.action, &req.target);
        (model_tool || self.ordinary_permission()).then_some(id)
    }

    pub(in crate::tui) fn offers_step_reads(&self) -> bool {
        let Some(id) = self.permission_stop_request() else {
            return false;
        };
        self.permission_layout.as_ref().is_some_and(|layout| {
            layout
                .stop
                .as_ref()
                .and_then(|s| s.engine.upgrade())
                .is_some_and(|engine| engine.can_decline_reviewed(id, layout.request.session_id))
        })
    }

    /// The arrow menu is painted only when the entire request and all
    /// choices fit. A scrolled, clipped or selected prompt keeps the
    /// ordinary single-request denial.
    pub(in crate::tui) fn reviewed_read_prompt(&self) -> Option<Uuid> {
        let id = self.permission_stop_request()?;
        let request = &self.pending_permission.as_ref()?.request;
        let view = self.permission_view?;
        let menu = view.menu?;
        (matches!(
            request.action,
            PermissionAction::Read | PermissionAction::Glob | PermissionAction::Grep
        ) && view.id == id
            && view.press.is_none()
            && menu.choice.is_none()
            && self.permission_menu(menu.screen) == Some(menu))
        .then_some(id)
    }

    fn ordinary_permission(&self) -> bool {
        self.overlay.is_none()
            && !self.directory_blurred
            && !self.selection.active()
            && !self.cancelling
            && self.user_shell == super::UserShell::Off
            && self.permission_current()
            && self.pending_secret.is_none()
            && self.pending_question.is_none()
            && self.pending_permission.as_ref().is_some_and(|modal| {
                let req = &modal.request;
                modal.answered.is_none()
                    && Some(req.session_id) == self.session_id
                    && matches!(
                        req.action,
                        PermissionAction::Read
                            | PermissionAction::Glob
                            | PermissionAction::Grep
                            | PermissionAction::Shell
                            | PermissionAction::Edit
                            | PermissionAction::Webfetch
                    )
                    && !requires_one_time_consent(req.action, &req.target)
                    && !is_paid_classification(req.action, &req.target)
            })
    }

    pub(in crate::tui) fn prepare_permission_frame(&mut self) {
        self.bind_permission();
        if let Some(layout) = &mut self.permission_layout {
            layout.needs_frame = true;
        }
    }

    pub(in crate::tui) fn permission_anchor(&self) -> Option<(usize, usize)> {
        self.permission_layout.as_ref()?.anchor
    }

    pub(in crate::tui) fn invalidate_permission_frame(&mut self) {
        self.permission_selection = None;
        self.painted_tool = None;
        self.prepare_permission_frame();
        if let Some(layout) = &mut self.permission_layout {
            layout.anchor = self.permission_view.map(|view| (view.offset, view.max));
        }
        self.permission_view = None;
        if let Overlay::Excerpt(review) = &mut self.overlay {
            review.grant_visible = None;
        }
    }

    pub(in crate::tui) fn offers_rule_preview(&self) -> bool {
        self.ordinary_permission()
            && self.feedback_request().is_some()
            && self.permission_note.is_none()
            && !self.turn_finished_seen
    }

    pub(in crate::tui) fn previewing_rule(&self) -> bool {
        self.permission_layout
            .as_ref()
            .is_some_and(|layout| layout.preview)
    }

    pub(in crate::tui) fn set_rule_preview(&mut self, preview: bool) {
        // A painted pattern is never a painted request. Re-enter both
        // views at the beginning, without the prior selection or press.
        self.invalidate_permission_frame();
        if let Some(layout) = &mut self.permission_layout {
            layout.preview = preview;
            layout.anchor = None;
        }
    }

    pub(in crate::tui) fn toggle_permission_fullscreen(&mut self) {
        if self
            .pending_permission
            .as_ref()
            .is_none_or(|modal| modal.answered.is_some())
            || !self.permission_current()
        {
            return;
        }
        self.invalidate_permission_frame();
        if let Some(layout) = &mut self.permission_layout {
            layout.expanded = !layout.expanded;
        }
    }

    pub(in crate::tui) fn scroll_permission(&mut self, kind: MouseEventKind) {
        if !self.permission_ready()
            || self
                .pending_permission
                .as_ref()
                .is_none_or(|modal| modal.answered.is_some())
        {
            return;
        }
        if let Some(view) = &mut self.permission_view {
            // Tiny views must not jump over unread rows.
            let rows = view.page.min(3);
            match kind {
                MouseEventKind::ScrollDown => {
                    view.offset = view.offset.saturating_add(rows).min(view.max)
                }
                MouseEventKind::ScrollUp => view.offset = view.offset.saturating_sub(rows),
                _ => {}
            }
        }
    }
}

/// Horizontal navigation is opt-in per request. An untouched Enter can
/// never approve a tool, even on a newly promoted permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Choice {
    Once,
    Always,
    Deny,
    Confirm,
}

impl Choice {
    pub(in crate::tui) fn step(self, right: bool) -> Self {
        match (self, right) {
            (Self::Once, true) | (Self::Deny, false) => Self::Always,
            (Self::Always, true) | (Self::Once, false) => Self::Deny,
            (Self::Always, false) | (Self::Deny, true) => Self::Once,
            (Self::Confirm, _) => Self::Always,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Menu {
    pub(in crate::tui) screen: ratatui::layout::Size,
    pub(in crate::tui) choice: Option<Choice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Selection {
    frame: super::ToolFrame,
    menu: Menu,
}

impl AppState {
    pub(in crate::tui) fn permission_menu(&self, screen: ratatui::layout::Size) -> Option<Menu> {
        if !self.ordinary_permission() || self.feedback_request().is_none() {
            return None;
        }
        let choice = self
            .permission_selection
            .filter(|s| s.menu.screen == screen && self.tool_frame() == Some(s.frame))
            .and_then(|s| s.menu.choice);
        Some(Menu { screen, choice })
    }

    pub(in crate::tui) fn retain_permission_selection(&mut self) {
        if let Some(selected) = self.permission_selection {
            if self.permission_view.and_then(|v| v.menu) != Some(selected.menu)
                || self.painted_tool != Some(selected.frame)
            {
                self.permission_selection = None;
            }
        }
    }

    pub(in crate::tui) fn select_permission(&mut self, mut menu: Menu, choice: Choice) {
        if let Some(frame) = self.painted_tool.take() {
            menu.choice = Some(choice);
            self.permission_selection = Some(Selection { frame, menu });
        }
    }
}
