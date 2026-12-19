//! Interactive, offline forks. Keep new branch prompts separate from the
//! original terminal history, including when the user switches back and forth.
use super::state::{AppState, Effect, NoticeKind, Overlay};
use crate::runtime::Runtime;
use opencode_core::{Message, MessagePart, Role};
use opencode_storage::{history::starts_turn, repository::SessionRecord};
use std::collections::HashSet;
use std::num::NonZeroUsize;

impl AppState {
    pub(super) fn submit_fork(&mut self, through: Option<NonZeroUsize>) -> Vec<Effect> {
        self.overlay = Overlay::None;
        if through.is_none() {
            return self.fork_picker(true);
        }
        let warning = if self.busy || self.cancelling {
            "Wait for this turn to finish before forking."
        } else if self.has_files() {
            "Send or detach staged files before forking."
        } else if self.queued().is_some() {
            "Restore pending prompts with Ctrl+K before forking."
        } else if let Some(session) = self.session_id {
            return vec![Effect::Fork { session, through }];
        } else {
            "Open a chat before forking."
        };
        self.push_notice(NoticeKind::Warning, warning);
        Vec::new()
    }

    pub(super) fn current_fork_command(&self, through: Option<NonZeroUsize>) -> bool {
        let draft = self.composer.text();
        let mut words = draft.split_whitespace();
        through.is_some()
            && !self.composer.has_recall_draft()
            && self.composer.cursor() == self.composer.chars().len()
            && !draft.chars().any(char::is_control)
            && words.next() == Some("/fork")
            && words
                .next()
                .and_then(|number| number.parse::<NonZeroUsize>().ok())
                == through
            && words.next().is_none()
    }

    pub(super) fn new_is_alias(&self) -> bool {
        !self
            .commands
            .iter()
            .any(|command| command.name.eq_ignore_ascii_case("new"))
    }

    pub(super) fn typed_fork(&mut self) -> Option<Vec<Effect>> {
        let draft = self.composer.text();
        let mut words = draft.split_whitespace();
        if words.next()? != "/fork" {
            return None;
        }
        let Some(raw) = words.next() else {
            return Some(self.submit_fork(None));
        };
        if raw.bytes().all(|ch| ch.is_ascii_digit()) && words.next().is_none() {
            if let Ok(turn) = raw.parse::<NonZeroUsize>() {
                return Some(self.submit_fork(Some(turn)));
            }
        }
        self.push_notice(
            NoticeKind::Warning,
            "Use /fork or /fork N, where N is a turn number starting at 1.",
        );
        Some(Vec::new())
    }

    pub(super) fn remember_fork(&mut self, fork: &SessionRecord, copied: &[Message]) {
        // Never add imported/model-supplied text or later source turns to
        // keyboard history. Copy only prompts the user previously submitted.
        let prompts: HashSet<_> = copied
            .iter()
            .filter(|m| m.role == Role::User)
            .flat_map(|m| m.parts.iter())
            .filter_map(|part| match part {
                MessagePart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let history = self
            .composer
            .history()
            .iter()
            .filter(|prompt| prompts.contains(prompt.as_str()))
            .cloned()
            .collect();
        self.tabs.seed_fork(fork, history);
    }

    pub(super) fn copy_session(
        &self,
        runtime: &Runtime,
        source: &SessionRecord,
        through: Option<NonZeroUsize>,
    ) -> Result<(SessionRecord, Vec<Message>), String> {
        if source.parent_id.is_some()
            || source.workspace_path != runtime.workspace_key
            || self.session_id != Some(source.id)
            || self.worker_parent.is_some()
        {
            return Err("Fork a top-level chat in this workspace.".to_owned());
        }
        let repo = &runtime.repository;
        let agent = repo
            .get_session_agent(source.id)
            .map_err(|e| e.to_string())?;
        if source.mode != self.mode
            || source.model_id != self.model_id
            || agent != self.active_agent
            || agent
                .as_deref()
                .is_some_and(|name| runtime.custom_primary_agent(name).is_none())
        {
            return Err("The chat settings changed. Reopen it before forking.".to_owned());
        }
        let through = through
            .map(|turn| {
                let messages = repo.load_messages(source.id).map_err(|e| e.to_string())?;
                messages
                    .iter()
                    .filter(|m| starts_turn(m))
                    .nth(turn.get() - 1)
                    .map(|m| m.id)
                    .ok_or_else(|| format!("No turn {turn} in this chat. Turn numbers start at 1."))
            })
            .transpose()?;
        let title = crate::cli::run_fork_title(&source.title);
        let fork = repo
            .fork_session_copy_through(source, through, title, agent.as_deref(), agent.is_some())
            .map_err(|error| format!("Could not fork this chat: {error}"))?
            .session;
        let messages = repo.load_messages(fork.id).map_err(|error| {
            format!("Fork created but could not be opened: {error}. Try Ctrl+L.")
        })?;
        Ok((fork, messages))
    }
}
