//! Native compaction is an optional projection over the full transcript.
//! The synthetic marker is inserted only after authenticating the stored
//! window. It must never be persisted as a public text summary.

use super::{append_todo_section, summary_messages, AgentRunner, CompactionAttempt};
use crate::agent::{
    view, AuxiliaryKind, AuxiliaryMeter, NativeBoundary, NativeCheckpoint, NativeCompactor,
};
use crate::{
    now_millis, AgentEvent, CompletionRequest, Message, MessagePart, ProviderError, Role, TodoItem,
};
use uuid::Uuid;

const LABEL: &str =
    "The active model compacted its context. The original conversation is still available.";

fn marker(checkpoint: NativeCheckpoint, todos: &[TodoItem]) -> Message {
    let b = checkpoint.boundary;
    Message {
        id: b.id,
        session_id: b.session_id,
        role: Role::User,
        created_at: b.created_at,
        parts: vec![
            MessagePart::compaction(append_todo_section("", todos), b.cutoff),
            MessagePart::ProviderReplay(checkpoint.state),
        ],
    }
}

impl AgentRunner {
    pub(super) fn native_compactor(&self) -> Option<&dyn NativeCompactor> {
        let config = self.config();
        if !self.compaction.native_models.contains(&config.model.id) {
            return None;
        }
        config.provider.native_compactor(&config.model.id)
    }

    /// Restore at the original tail so newer usage reports still count.
    /// Canonical rows are rechecked after task credentials are redacted.
    pub(in crate::agent) fn restore_native_context(&self, history: &mut Vec<Message>) {
        history.retain(|row| !view::native_row(row));
        let Some(compactor) = self.native_compactor() else {
            return;
        };
        let config = self.config();
        let Ok(Some(checkpoint)) = config.store.native_checkpoint(config.session_id) else {
            return;
        };
        let b = checkpoint.boundary;
        if b.id.is_nil()
            || b.session_id != config.session_id
            || history
                .iter()
                .any(|row| row.id == b.id || row.session_id != b.session_id)
        {
            return;
        }
        let Some(index) = history.iter().position(|row| row.id == b.tail) else {
            return;
        };
        let (covered, newer) = history.split_at(index + 1);
        if !covered.iter().any(|row| row.id == b.cutoff)
            || view::latest_compaction(newer).is_some()
            || !compactor.accepts_checkpoint(
                &config.model.id,
                &checkpoint,
                &covered.iter().collect::<Vec<_>>(),
            )
        {
            return;
        }
        let todos = self
            .latest_todos()
            .filter(|rows| self.tasks.guard().safe(rows));
        history.insert(
            index + 1,
            marker(checkpoint, todos.as_deref().unwrap_or_default()),
        );
    }

    pub(in crate::agent) fn reject_native_context(&self, history: &mut Vec<Message>, id: Uuid) {
        history.retain(|row| row.id != id || !view::native_row(row));
        let config = self.config();
        if config
            .store
            .discard_native_checkpoint(config.session_id, id)
            .is_err()
        {
            self.emit(AgentEvent::Error {
                session_id: Some(config.session_id),
                message: "Could not remove an unusable private context window.".into(),
                fatal: false,
            });
        }
    }

    pub(super) async fn compact_natively(
        &self,
        history: &mut Vec<Message>,
        projection: Option<&[Message]>,
        split: usize,
        compactor: &dyn NativeCompactor,
        current: super::Current<'_>,
        commit: Option<crate::agent::CompactionCommit<'_>>,
    ) -> CompactionAttempt {
        let config = self.config();
        if config.cancel.is_cancelled() {
            return CompactionAttempt::Cancelled;
        }
        if let Some(message) = config.model.retirement_notice() {
            return CompactionAttempt::Failed(message);
        }
        if !config.store.supports_native_compaction() {
            return CompactionAttempt::Failed(
                "This store cannot save a private context window. No request was sent.".into(),
            );
        }
        let Some(prefix) = projection.unwrap_or(history).get(..split) else {
            return CompactionAttempt::NothingToCompact;
        };
        let Some(cutoff) = prefix.last().map(|row| row.id) else {
            return CompactionAttempt::NothingToCompact;
        };
        let rows = history
            .iter()
            .filter(|row| !view::native_row(row))
            .collect::<Vec<_>>();
        let Some(tail) = rows.last().map(|row| row.id) else {
            return CompactionAttempt::NothingToCompact;
        };
        if !rows.iter().any(|row| row.id == cutoff)
            || rows.iter().any(|row| row.session_id != config.session_id)
            || !prefix
                .iter()
                .any(|row| !view::summary_row(row) && !view::accounting_only(row))
        {
            return CompactionAttempt::NothingToCompact;
        }
        let boundary = NativeBoundary {
            id: Uuid::new_v4(),
            session_id: config.session_id,
            cutoff,
            tail,
            created_at: now_millis(),
        };
        let mut reductions = super::reduce::Reductions::new(prefix);
        let mut messages = summary_messages(prefix);
        let state = loop {
            let mut projected = view::pair_interrupted_calls(messages);
            if config.model.supports_tools == Some(false) {
                view::project_chat_history(&mut projected);
            }
            let request = CompletionRequest {
                model_id: config.model.id.clone(),
                system_prompt: config.system_prompt.clone(),
                messages: projected,
                tools: self
                    .tools_for_mode(self.mode())
                    .iter()
                    .map(|tool| tool.definition())
                    .collect(),
                max_tokens: config.model.max_output,
                temperature: None,
                reasoning_effort: None,
                prompt_cache_breakpoints: Vec::new(),
            };
            if !current() {
                return CompactionAttempt::Failed(super::STALE_REVIEW.into());
            }
            let mut meter = AuxiliaryMeter::new(
                config.session_id,
                AuxiliaryKind::Compaction,
                &config.model,
                config.provider.as_ref(),
                config.store.as_ref(),
                &config.events,
            );
            let result = tokio::select! {
                biased;
                _=config.cancel.cancelled()=>return CompactionAttempt::Cancelled,
                result=compactor.compact_window(request,boundary,&rows,&mut meter)=>result,
            };
            let billed = meter.reported_usage();
            drop(meter);
            if config.cancel.is_cancelled() {
                return CompactionAttempt::Cancelled;
            }
            match result {
                Ok(state) => break state,
                Err(ProviderError::Cancelled) => return CompactionAttempt::Cancelled,
                Err(error) => {
                    if !billed {
                        if let Some(shorter) = reductions.next(&error) {
                            messages = shorter;
                            continue;
                        }
                    }
                    return CompactionAttempt::Failed("Native compaction failed. The saved conversation is unchanged. Check the model or switch to text summaries.".into());
                }
            }
        };
        let checkpoint = NativeCheckpoint { boundary, state };
        if !compactor.accepts_checkpoint(&config.model.id, &checkpoint, &rows) {
            return CompactionAttempt::Failed("The model returned an invalid context window. The saved conversation is unchanged.".into());
        }
        if config.cancel.is_cancelled() {
            return CompactionAttempt::Cancelled;
        }
        if !current() {
            return CompactionAttempt::Failed(super::STALE_REVIEW.into());
        }
        let saved = match commit {
            Some(write) => write(crate::agent::CompactionWrite::Native(&checkpoint)),
            None => config.store.save_native_checkpoint(&checkpoint),
        };
        if saved.is_err() {
            return CompactionAttempt::Failed(
                "Could not save the private context window. The saved conversation is unchanged."
                    .into(),
            );
        }
        let label = if reductions.reduced() {
            super::reduce::NOTICE
        } else {
            LABEL
        };
        history.retain(|row| !view::native_row(row));
        let todos = self
            .latest_todos()
            .filter(|rows| self.tasks.guard().safe(rows));
        let message = marker(checkpoint, todos.as_deref().unwrap_or_default());
        self.publish_compaction(history, message, label.into(), cutoff, todos)
    }
}
