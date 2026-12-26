//! The worker section shares an @ lookup and its owner with file rows,
//! but never a path, file permission, or launch. A choice only annotates
//! a literal name in this draft.
use super::{AgentRunner, AppState, Effect, Overlay, Pick, Target, Uuid, MAX_COMPLETION_ITEMS};
use crate::tui::{excerpt::DRAFT_LIMIT, state::UserShell};
use opencode_integrations::config::{validate_agent_name_format, CUSTOM_AGENT_NAME_MAX_CHARS};
use std::sync::Weak;

#[derive(Default)]
pub(in crate::tui) struct Rows {
    names: Vec<String>,
    shown: Option<Review>,
}

struct Review {
    index: usize,
    name: String,
    revision: Weak<()>,
    batch: Uuid,
    epoch: u64,
    busy: bool,
}

impl Rows {
    pub(in crate::tui) fn names(&self) -> &[String] {
        &self.names
    }

    pub(in crate::tui) fn get(&self, files: usize, position: usize) -> Option<&str> {
        self.names
            .get(position.checked_sub(files)?)
            .map(String::as_str)
    }

    pub(super) fn invalidate(&mut self) {
        self.shown = None;
    }
}

impl AppState {
    pub(in crate::tui) fn accepts_worker(&self, target: &Target) -> bool {
        !target.directory
            && target.folder.is_none()
            && !target.query.is_empty()
            && target.query.len() <= CUSTOM_AGENT_NAME_MAX_CHARS
            && target
                .query
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && self.user_shell == UserShell::Off
            && !self.directory_blurred
            && !self.cancelling
            && self.composer.chars().len() <= DRAFT_LIMIT
            && self.composer.path_pointer_origin(target.start)
            && self
                .composer
                .skill_completion_available(target.start..target.cursor)
            && self
                .composer
                .chars()
                .get(target.cursor)
                .is_none_or(|ch| ch.is_whitespace())
    }

    /// Resolve names against the live registered tool, not the agent manager.
    /// A primary-only, disabled or filtered role isn't a worker suggestion.
    pub(in crate::tui) fn publish_workers(
        &mut self,
        runner: &AgentRunner,
        target: &Target,
        visible: impl Fn(&str) -> bool,
    ) {
        self.file_menu.workers = Rows::default();
        let query = target.query.to_ascii_lowercase();
        let custom = runner
            .config()
            .custom_subagents
            .iter()
            .map(|a| a.name.as_str());
        // Protect an exact name at the cap. Bound the number of policy checks
        // even if a large project contributes many matching agent definitions.
        let candidates = ["explore", "general"]
            .into_iter()
            .chain(custom)
            .filter(|name| name.starts_with(&query) && *name != query)
            .take(MAX_COMPLETION_ITEMS * 4);
        self.file_menu.workers.names = std::iter::once(query.as_str())
            .chain(candidates)
            .filter(|name| {
                validate_agent_name_format(name).is_ok()
                    && runner.can_mention_worker(name)
                    && visible(name)
            })
            .take(MAX_COMPLETION_ITEMS)
            .map(str::to_owned)
            .collect();
    }

    pub(in crate::tui) fn selected_worker(&self) -> Option<(usize, &str)> {
        let Overlay::Files {
            matches, selected, ..
        } = &self.overlay
        else {
            return None;
        };
        let name = self.file_menu.workers.get(matches.len(), *selected)?;
        Some((*selected, name))
    }

    pub(in crate::tui) fn bind_worker(&mut self, painted: Option<usize>) {
        self.file_menu.workers.shown = self
            .selected_worker()
            .filter(|(index, _)| Some(*index) == painted)
            .map(|(index, name)| Review {
                index,
                name: name.to_owned(),
                revision: self.composer.projection_revision(),
                batch: self.pending_files.batch_id(),
                epoch: self.transcript_epoch,
                busy: self.busy,
            });
    }

    pub(in crate::tui) fn worker_current(&self, target: &Target, index: usize, name: &str) -> bool {
        let menu = &self.file_menu;
        !menu.needs_frame
            && !menu.awaiting_scan()
            && self.selected_worker() == Some((index, name))
            && menu.row_owner.as_deref() == Some(target)
            && self.file_target().as_ref() == Some(target)
            && self.accepts_worker(target)
            && menu.workers.shown.as_ref().is_some_and(|shown| {
                shown.index == index
                    && shown.name == name
                    && shown.batch == self.pending_files.batch_id()
                    && shown.epoch == self.transcript_epoch
                    && shown.busy == self.busy
                    && shown.revision.ptr_eq(&self.composer.projection_revision())
            })
    }

    pub(in crate::tui) fn select_worker_mention(&mut self) -> Vec<Effect> {
        self.suppress_repeat = true;
        let (Some(target), Some((index, name))) = (self.file_target(), self.selected_worker())
        else {
            return Vec::new();
        };
        if !self.worker_current(&target, index, name) || self.file_menu.pick.is_some() {
            return Vec::new();
        }
        let id = Uuid::new_v4();
        self.file_menu.pick = Some((id, target, index, name.to_owned(), Pick::Worker));
        vec![Effect::ChooseWorkspaceFile(id)]
    }
}

impl Target {
    pub(in crate::tui) fn worker_owner(&self, runner: &AgentRunner) -> bool {
        self.mode == runner.mode()
            && self.session == runner.config().session_id
            && self.workspace == runner.config().workspace_root
            && self.model == runner.config().model.id
    }
}
