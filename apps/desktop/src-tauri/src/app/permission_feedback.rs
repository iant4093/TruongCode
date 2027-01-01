//! Explicit foreground denials, with either a note or a reviewed tool batch.
//! No approval, remote-control, automatic reply or detached/background session
//! uses either path.
use super::{AppRuntime, Inner, Ordering, PermissionAction, PermissionRequest, RunningTurn, Uuid};
use opencode_core::permission::engine::requires_one_time_consent;

pub(crate) enum ReviewedDecline {
    Probe,
    Deny,
    DenyStepReads,
}

fn reviewed_read(request: &PermissionRequest) -> bool {
    let target = request.target.trim();
    matches!(
        request.action,
        PermissionAction::Read | PermissionAction::Glob | PermissionAction::Grep
    ) && request.target.len() <= 4096
        && request
            .description
            .as_ref()
            .is_none_or(|text| text.len() <= 4096)
        && !requires_one_time_consent(request.action, target)
        && !target
            .chars()
            .all(|c| c.is_whitespace() || matches!(c, '*' | '•'))
        && !matches!(
            target.to_ascii_lowercase().as_str(),
            "[hidden]" | "<hidden>" | "[redacted]" | "<redacted>"
        )
}

impl AppRuntime {
    /// Validate the displayed tool under the same lock as delivery. Manual
    /// workspace requests have no active tool, even if the chat is busy.
    fn reviewed_tool_turn<'a>(
        &self,
        state: &'a Inner,
        request: Uuid,
        session: Uuid,
        eligible: impl Fn(&PermissionRequest) -> bool,
    ) -> Option<&'a RunningTurn> {
        let turn = state.steerable_turn()?;
        let engine = &turn.runtime.permission_engine;
        if session != turn.session_id
            || state.display_switching
            || state.transitioning
            || turn.document != self.review_window.load(Ordering::Acquire)
            || !engine.can_deny_with_feedback(request, session)
            || !self.pending_permissions.lock().is_ok_and(|list| {
                list.iter().any(|r| {
                    r.id == request
                        && r.session_id == session
                        && !r.target.trim().is_empty()
                        && eligible(r)
                })
            })
            || state.check_local_root(&turn.runtime).is_err()
            || turn.owner.read(&turn.runtime).is_err()
        {
            return None;
        }
        Some(turn)
    }

    /// Only a current foreground tool with an exact on-screen match may
    /// disclose its pattern. Never reveal a hidden target by looking up an ID.
    pub(crate) async fn preview_permission_rule(
        &self,
        request_id: &str,
        session_id: &str,
        action: PermissionAction,
        target: &str,
        visible: impl Fn() -> bool,
    ) -> Option<String> {
        let request = Uuid::parse_str(request_id).ok()?;
        let session = Uuid::parse_str(session_id).ok()?;
        if request.is_nil()
            || session.is_nil()
            || request.to_string() != request_id
            || session.to_string() != session_id
            || !visible()
            || target.len() > 64 * 1024
            || target
                .chars()
                .all(|c| c.is_whitespace() || matches!(c, '*' | '•'))
        {
            return None;
        }
        let label = target.to_ascii_lowercase();
        if ["[redacted]", "<redacted>", "[hidden]", "<hidden>"]
            .iter()
            .any(|hidden| label.contains(hidden))
        {
            return None;
        }
        let state = self.inner.lock().await;
        let turn = self.reviewed_tool_turn(&state, request, session, |r| {
            r.action == action && r.target == target
        })?;
        if !turn.runtime.can_forward_verbatim(target) {
            return None;
        }
        let pattern = turn
            .runtime
            .permission_engine
            .preview_project_pattern(request, session, action, target)?;
        let display = format!("{pattern:?}");
        (turn.runtime.can_forward_verbatim(&display)
            && visible()
            && !turn.runner.is_cancelled()
            && turn.document == self.review_window.load(Ordering::Acquire)
            && turn
                .runtime
                .permission_engine
                .can_deny_with_feedback(request, session))
        .then_some(display)
    }

    pub(crate) async fn reviewed_decline(
        &self,
        request_id: &str,
        session_id: &str,
        action: ReviewedDecline,
        visible: impl Fn() -> bool,
    ) -> bool {
        let (Ok(request), Ok(session)) = (Uuid::parse_str(request_id), Uuid::parse_str(session_id))
        else {
            return false;
        };
        if request.is_nil()
            || session.is_nil()
            || request.to_string() != request_id
            || session.to_string() != session_id
            || !visible()
        {
            return false;
        }
        let state = self.inner.lock().await;
        let Some(turn) = self.reviewed_tool_turn(&state, request, session, reviewed_read) else {
            return false;
        };
        let engine = &turn.runtime.permission_engine;
        visible()
            && !turn.runner.is_cancelled()
            && turn.document == self.review_window.load(Ordering::Acquire)
            && engine.can_decline_reviewed(request, session)
            && match action {
                ReviewedDecline::Probe => true,
                ReviewedDecline::Deny => engine.decline_reviewed(request, session),
                ReviewedDecline::DenyStepReads => engine.decline_step_reads(request, session),
            }
    }

    pub(crate) async fn permission_feedback(
        &self,
        request_id: &str,
        session_id: &str,
        text: Option<&str>,
    ) -> bool {
        let (Ok(request), Ok(session)) = (Uuid::parse_str(request_id), Uuid::parse_str(session_id))
        else {
            return false;
        };
        let state = self.inner.lock().await;
        let Some(turn) = self.reviewed_tool_turn(&state, request, session, |_| true) else {
            return false;
        };
        let engine = &turn.runtime.permission_engine;
        let Some(text) = text else { return true };
        let Some(note) = turn.runtime.permission_feedback(text) else {
            return false;
        };
        !turn.runner.is_cancelled()
            && turn.document == self.review_window.load(Ordering::Acquire)
            && turn.owner.read(&turn.runtime).is_ok()
            && engine.deny_with_feedback(request, session, note)
    }
}
