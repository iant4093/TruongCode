//! A paired page can act only on the ordinary question shown for its
//! current chat. Desktop commands can also manage requests in other chats.

use super::{AppRuntime, Inner, PairedAction};
use crate::questions::{PairedQuestion, QuestionAnswerInput, QuestionError};
use uuid::Uuid;

impl AppRuntime {
    fn visible_question(
        &self,
        state: &Inner,
        target: &PairedAction,
        reply: Option<(Uuid, i64)>,
    ) -> Option<PairedQuestion> {
        let id = target.chat.session_id?;
        let turn = target.turn?;
        if state.retired
            || !self.questions.has_tool_question(id)
            || state.auto_resumed.contains(&id)
        {
            return None;
        }
        let job = state.running.get(&id)?;
        let runtime = state.runtime.as_ref()?;
        if job.id != turn
            || job.command_parent.is_some()
            || job.runner.is_cancelled()
            || job.runner.session_id() != id
            || job.runtime.workspace_key != runtime.workspace_key
            || !target.matches(state, runtime)
            || !job.owner.matches(&state.reviewed_primary(runtime)?)
        {
            return None;
        }
        // Do not bypass the desktop's higher-priority requests. The mirror
        // can briefly contain a resolved permission awaiting bridge delivery.
        if !self.secrets.pending().is_empty()
            || self
                .pending_permissions
                .lock()
                .ok()?
                .iter()
                .any(|request| state.prompt_pending(request.id))
        {
            return None;
        }
        self.questions.paired_question(id, turn, reply)
    }

    pub(crate) async fn paired_question(&self, target: &PairedAction) -> Option<PairedQuestion> {
        let state = self.inner.lock().await;
        self.visible_question(&state, target, None)
    }

    pub(crate) async fn resolve_paired_question(
        &self,
        target: &PairedAction,
        id: Uuid,
        created_at: i64,
        answers: Option<&[QuestionAnswerInput]>,
    ) -> Result<bool, String> {
        // Keep the display lock through synchronous broker delivery. A tab
        // switch, cancellation or later turn cannot win between these checks.
        let state = self.inner.lock().await;
        if self
            .visible_question(&state, target, Some((id, created_at)))
            .is_none()
        {
            return Ok(false);
        }
        let result = match answers {
            Some(values) => self.questions.answer(id, values),
            None => self.questions.skip(id),
        };
        match result {
            Ok(_) => Ok(true),
            Err(QuestionError::NotPending(_)) => Ok(false),
            Err(_) => Err("Review the answers and try again.".to_owned()),
        }
    }
}
