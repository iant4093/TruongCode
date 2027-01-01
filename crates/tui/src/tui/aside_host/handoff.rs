//! Transfer text only after the exact source and destination are rechecked.
//! No side storage, prompt submission or parser is involved.
use super::{
    saved::{check_display, Change},
    Arc, Host, Menu, Overlay, Result, STALE,
};
use crate::tui::{
    app::EditorField,
    aside::{
        handoff::{Draft, Field, Input, Target},
        saved::{Action, Entry, Owner, Panel, View},
    },
};

const BUSY: &str = "Draft kept. Open /btw with an empty prompt and no pending work.";

impl Host {
    fn aside_input(&self, typed: bool) -> Option<Input> {
        let state = &self.state;
        let draft = &state.composer;
        let menu = state.displayed_aside()?;
        if !state.tab_idle()
            || state.has_files()
            || state.queued().is_some()
            || !draft.can_clear_prompt()
            || draft.has_recall_draft()
            || draft.selection().is_some()
            || draft.cursor() != draft.chars().len()
            || state.selection.active()
            || state.directory_blurred
            || state.terminals.focused()
            || self.active_job.is_some()
            || self.check_rewind_idle().is_err()
        {
            return None;
        }
        match menu.slash.as_ref().map(|text| text.as_str()) {
            None if draft.is_empty() && draft.plain_queue_input() && !draft.has_draft_edits() => {
                Some(Input::Empty)
            }
            Some("/btw") if typed && draft.isolated_side_command() => Some(Input::Bare("/btw")),
            Some("/side") if typed && draft.isolated_side_command() => Some(Input::Bare("/side")),
            Some(_) if !menu.question.is_empty() => Some(Input::Question),
            _ => None,
        }
    }

    pub(in crate::tui::app) fn bind_aside_destination(&mut self, typed: bool) {
        let Some(input) = self.aside_input(typed) else {
            return;
        };
        let Some(editor) = EditorField::identity(self, input != Input::Empty) else {
            return;
        };
        let field = Field {
            input,
            editor,
            stamp: self.state.stash_stamp(),
            history: self.state.composer.history_revision(),
            queue: self.state.followups.revision(),
            mini: self.state.mini_replay,
        };
        if let Overlay::Aside(menu) = &mut self.state.overlay {
            menu.destination = Some(Target(Arc::new(field)));
        }
    }

    fn aside_destination_current(&self, target: &Target) -> bool {
        let prior = &target.0;
        self.aside_input(matches!(prior.input, Input::Bare(_))) == Some(prior.input)
            && prior.editor.same_field(self)
            && prior.stamp == self.state.stash_stamp()
            && prior
                .history
                .ptr_eq(&self.state.composer.history_revision())
            && prior.queue == self.state.followups.revision()
            && prior.mini == self.state.mini_replay
            && !self.state.history_barrier
            && !self.state.picker_barrier
            && !self.state.clipboard_barrier
    }

    pub(super) fn aside_command_current(&self) -> bool {
        self.state
            .displayed_aside()
            .filter(|menu| menu.slash.is_some())
            .and_then(|menu| menu.destination.as_ref())
            .is_some_and(|target| self.aside_destination_current(target))
    }

    pub(super) fn aside_handoff(
        &self,
        menu: &Menu,
        owner: Arc<Owner>,
        action: Action,
    ) -> Result<Change> {
        let Some(target) = menu
            .destination
            .as_ref()
            .filter(|dest| self.aside_destination_current(dest))
        else {
            return Ok(Change::Return(BUSY));
        };
        let command = match target.0.input {
            Input::Bare(command) => Some(command),
            Input::Empty => None,
            Input::Question => return Err(STALE),
        };
        if !self.primary_route_current() || !self.directory_owner() {
            return Err(STALE);
        }
        let view = menu.saved.panel.as_deref().map(|p| &p.view);
        let source = match view {
            None => None,
            Some(View::Read { row, history }) => Some((row, history)),
            Some(View::Draft(draft)) => draft
                .previous
                .as_deref()
                .map(|(row, history)| (row, history)),
            _ => return Err(STALE),
        };
        let (guard, history, previous) = if let Some((seen, reviewed)) = source {
            if !menu.can_browse() {
                return Err(STALE);
            }
            let (parent, guard) = self.aside_context()?;
            let db = &self.runtime.repository;
            if !guard
                .side_threads(db, &parent)?
                .into_iter()
                .map(Entry::from)
                .any(|row| row == *seen)
            {
                return Err(STALE);
            }
            let history = guard.load_thread(db, &parent, seen.key)?;
            if history != *reviewed {
                return Err(STALE);
            }
            (
                guard,
                history,
                Some(Box::new((seen.clone(), reviewed.clone()))),
            )
        } else {
            let (_, guard, history) = self.completed_aside(menu)?;
            (guard, history, None)
        };
        // An answer may be safe to read yet ineligible for the local
        // draft. Keep the approved live answer in its original dialog.
        let body = match check_display(&guard, &history).and_then(|()| guard.side_handoff(&history))
        {
            Ok(body) => body,
            Err(reason) if view.is_none() && action == Action::ReviewDraft => {
                return Ok(Change::Return(reason))
            }
            Err(reason) => return Err(reason),
        };
        if !self.runtime.can_forward_verbatim(&body)
            || !owner.workspace.is_current()
            || !self.aside_destination_current(target)
        {
            return Err(STALE);
        }
        let draft = Draft {
            previous,
            body,
            command,
            target: target.clone(),
        };
        match action {
            Action::ReviewDraft => Ok(Change::Panel(Panel::new(owner, View::Draft(draft)), None)),
            Action::Insert if matches!(view,Some(View::Draft(shown)) if shown==&draft) => {
                Ok(Change::Insert(draft.body))
            }
            _ => Err(STALE),
        }
    }
}
