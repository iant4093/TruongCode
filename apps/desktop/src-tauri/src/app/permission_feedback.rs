//! Optional text on an explicit denial. No approval, remote-control,
//! automatic reply or detached/background session uses these commands.
use super::{AppRuntime, Ordering, Uuid};

impl AppRuntime {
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
        // Hold the display lock through synchronous acceptance. A delayed
        // reply must not cross an owner, workspace or main document change.
        let state = self.inner.lock().await;
        let Some(turn) = state.steerable_turn() else {
            return false;
        };
        let engine = &turn.runtime.permission_engine;
        if session != turn.session_id
            || state.display_switching
            || state.transitioning
            || turn.document != self.review_window.load(Ordering::Acquire)
            || !engine.can_deny_with_feedback(request, session)
            || !self.pending_permissions.lock().is_ok_and(|list| {
                list.iter().any(|r| {
                    r.id == request && r.session_id == session && !r.target.trim().is_empty()
                })
            })
            || state.check_local_root(&turn.runtime).is_err()
            || turn.owner.read(&turn.runtime).is_err()
        {
            return false;
        }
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
