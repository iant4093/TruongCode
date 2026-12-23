use super::{Arc, Effect, Host, Instant, Uuid};

// Bind this small, static footer hit to the exact foreground launches.
// Neither command text nor output participates in matching or dispatch.
pub(super) struct BackgroundPointer {
    session: Uuid,
    owner: std::sync::Weak<()>,
    epoch: u64,
    job: u64,
    message: Uuid,
    calls: Vec<(String, Instant)>,
    pub(super) screen: ratatui::layout::Size,
    pub(super) hit: ratatui::layout::Rect,
    pub(super) pressed: Option<(u16, u16)>,
}

impl BackgroundPointer {
    fn current(&self, host: &Host) -> bool {
        let state = &host.state;
        host.session_id == self.session
            && state.session_id == Some(self.session)
            && host.active_job == Some(self.job)
            && host.job_seq == self.job
            && state.transcript_epoch == self.epoch
            && state.background_hint == Some(self.hit)
            && self.owner.ptr_eq(&Arc::downgrade(&host.checkout_owner))
            && state.workspace_root == host.runtime.workspace_root
            && state.overlay.is_none()
            && state.prompt_available()
            && state.busy
            && !state.leader_pending()
            && state.status_location().is_none()
            && state.restored_review().is_none()
            && !state.selection.active()
            && state.view.mouse_capture
            && host.active_clipboard.is_none()
            && host.terminal_action.is_none()
            && !host.quitting
            && state.foreground_launches().eq(self
                .calls
                .iter()
                .map(|(call, start)| (self.message, call.as_str(), *start)))
    }

    // Only on an explicit press/release. The regular repaint path needs
    // neither a database lookup nor the foreground registry lock.
    fn verified(&self, host: &Host) -> bool {
        if !self.current(host)
            || !host
                .active_parent(self.session)
                .is_some_and(|runner| !runner.is_cancelled() && host.same_tab_route(runner))
            || !host
                .runtime
                .repository
                .get_session(self.session)
                .ok()
                .flatten()
                .is_some_and(|row| {
                    host.visible_copy_owner(&row) && host.foreground_owner_matches(&row)
                })
        {
            return false;
        }
        let active = host.runtime.foreground_shells.running(self.session);
        active.len() == self.calls.len()
            && active.iter().all(|(message, call)| {
                *message == self.message && self.calls.iter().any(|(id, _)| id == call)
            })
    }
}

impl Host {
    pub(super) fn paint_background_hint(&mut self, screen: ratatui::layout::Size) {
        let prior = self.background_pointer.take();
        let Some(hit) = self.state.background_hint else {
            return;
        };
        if let Some(pointer) = prior.filter(|p| p.screen == screen && p.current(self)) {
            self.background_pointer = Some(pointer);
            return;
        }
        let Some(job) = self.active_job else {
            return;
        };
        let Some((message, _)) = self.state.foreground_shells().next() else {
            return;
        };
        let mut calls = Vec::new();
        for (owner, call, start) in self.state.foreground_launches() {
            if owner != message
                || call.is_empty()
                || calls.len() >= opencode_core::agent::MAX_TOOL_CALLS_PER_STEP
                || call.len() > opencode_core::agent::MAX_TOOL_IDENTITY_BYTES
            {
                return;
            }
            calls.push((call.to_owned(), start));
        }
        let pointer = BackgroundPointer {
            hit,
            screen,
            job,
            message,
            calls,
            session: self.session_id,
            epoch: self.state.transcript_epoch,
            owner: Arc::downgrade(&self.checkout_owner),
            pressed: None,
        };
        if pointer.current(self) {
            self.background_pointer = Some(Box::new(pointer));
        }
    }

    pub(super) fn background_click(
        &mut self,
        mut target: Box<BackgroundPointer>,
        mouse: crossterm::event::MouseEvent,
    ) -> Option<Vec<Effect>> {
        use crossterm::event::{MouseButton, MouseEventKind};
        let point = (mouse.column, mouse.row);
        if mouse.kind == MouseEventKind::Moved {
            target.pressed = None;
            self.background_pointer = Some(target);
            return None;
        }
        if !mouse.modifiers.is_empty() || !target.hit.contains(point.into()) {
            return None;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) if target.verified(self) => {
                target.pressed = Some(point);
                self.background_pointer = Some(target);
                Some(Vec::new())
            }
            MouseEventKind::Up(MouseButton::Left)
                if target.pressed == Some(point) && target.verified(self) =>
            {
                Some(self.state.background_request().into_iter().collect())
            }
            _ => None,
        }
    }
}
