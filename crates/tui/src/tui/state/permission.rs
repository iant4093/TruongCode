//! Per-request presentation. A larger view never carries approval or a
//! reviewed prefix from another request, workspace or obscured frame.
use super::{AppState, Overlay, PermissionRequest, Uuid};
use crossterm::event::MouseEventKind;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub(super) struct Layout {
    // The requester may be a child of the displayed session.
    request: PermissionRequest,
    owner: Option<Uuid>,
    workspace: PathBuf,
    expanded: bool,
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
            expanded: false,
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

    fn ordinary_permission(&self) -> bool {
        use opencode_core::permission::{
            engine::{is_paid_classification, requires_one_time_consent},
            PermissionAction,
        };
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
