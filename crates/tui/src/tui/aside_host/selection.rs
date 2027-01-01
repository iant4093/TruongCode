//! A released drag or a painted Find match supplies one exact excerpt.
//! Neither the clipboard nor the primary editor is a staging area for it.

use super::{checked_answer, Host, Menu, Overlay, Phase, Result, STALE};
use crate::tui::{
    app::EditorField,
    aside::{Selected, SelectionProof},
    clipboard::selection::Passage,
    state::NoticeKind,
};
use opencode_core::Role;
use opencode_storage::repository::SessionRecord;
use std::sync::Arc;
use uuid::Uuid;
use zeroize::Zeroizing;

const RESELECT: &str = "Select a passage from one saved message in the current chat.";

impl Host {
    fn selection_revision(&self, row: &SessionRecord, passage: &Passage) -> Result<Uuid> {
        let db = &self.runtime.repository;
        let source = passage.source(&self.state).ok_or(RESELECT)?;
        let mut projection = db
            .review_side_selection(
                row.id,
                &row.workspace_path,
                row.created_at,
                passage.message,
                false,
            )
            .map_err(|_| STALE)?
            .ok_or(RESELECT)?;
        let [message] = projection.messages.as_mut_slice() else {
            return Err(RESELECT);
        };
        let original = Zeroizing::new(std::mem::take(&mut message.text));
        if projection.session != *row
            || projection.truncated
            || message.clipped
            || message.id != passage.message
            || !matches!(
                (message.role, passage.role),
                (Role::User, "user") | (Role::Assistant, "assistant")
            )
            || original.as_str() != source
            || passage.prompt_time.is_some_and(|time| {
                !db.matches_saved_prompt(row, passage.message, time, source)
                    .unwrap_or(false)
            })
        {
            return Err(RESELECT);
        }
        projection.revision.ok_or(STALE)
    }

    pub(in crate::tui::app) fn paint_find_ask(&mut self) {
        if let Some(mut ask) = self.state.find_ask.take() {
            ask.field = EditorField::identity(self, false);
            self.state.find_ask = Some(ask);
        }
    }

    pub(in crate::tui::app) fn ask_find_passage(&mut self) {
        let Some(mut ask) = self.state.find_ask.take() else {
            return;
        };
        let Some(editor) = ask.field.take().filter(|field| field.same_field(self)) else {
            return;
        };
        let Some(passage) = ask.passage(&self.state) else {
            return;
        };
        // Replace only this exact Find. Preserve the filter and cursor if
        // the local owner or saved source check rejects the transition.
        let find = std::mem::replace(&mut self.state.overlay, Overlay::None);
        if let Err(reason) = self.open_selection_editor(Some((passage, editor))) {
            self.state.overlay = find;
            self.state.invalidate_navigation_page();
            self.state.push_notice(NoticeKind::Warning, reason);
        } else {
            self.state.navigation_page = None;
            self.state.reset_interrupt();
        }
        self.state.suppress_repeat = true;
    }

    pub(in crate::tui::app) fn ask_selected_passage(&mut self) {
        if !self.state.may_ask_selection() {
            return;
        }
        let result = self.open_selection_editor(None);
        self.state.selection.clear();
        self.state.suppress_repeat = true;
        if let Err(reason) = result {
            if matches!(self.state.overlay, Overlay::Aside(_)) {
                self.state.close_overlay();
            }
            self.state.push_notice(NoticeKind::Warning, reason);
        }
    }

    fn open_selection_editor(&mut self, found: Option<(Passage, EditorField)>) -> Result<()> {
        let guard = self.copy_guard().map_err(|_| RESELECT)?;
        let (passage, editor) = if let Some((passage, editor)) = found {
            let source = passage.checked_source(&self.state, &guard)?;
            guard.check_selection(passage.role, source, &passage.text)?;
            (passage, editor)
        } else {
            let passage = self.state.selection.passage(&self.state, &guard)?;
            (passage, self.state.selection.take_field().ok_or(STALE)?)
        };
        if !editor.same_field(self) {
            return Err(STALE);
        }
        self.state.selection.clear();
        if !self.state.request_aside(false).is_empty() {
            return Err(STALE);
        }
        let (row, current) = self.aside_context()?;
        if current != guard || !editor.same_field(self) {
            return Err(STALE);
        }
        let proof = SelectionProof {
            revision: self.selection_revision(&row, &passage)?,
            passage,
            editor,
            history: self.state.composer.history_revision(),
            queue: self.state.followups.revision(),
            mini: self.state.mini_replay,
            view: self.state.view,
        };
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return Err(STALE);
        };
        menu.selection = Some(Selected(Arc::new(proof)));
        menu.include = false;
        self.bind_aside_destination(false);
        Ok(())
    }

    pub(super) fn check_selection_owner(&self, menu: &Menu, row: &SessionRecord) -> Result<()> {
        let Some(Selected(proof)) = &menu.selection else {
            return Ok(());
        };
        let state = &self.state;
        if menu.include
            || menu.turn.is_some()
            || menu.slash.is_some()
            || !menu.history.is_empty()
            // A request already approved in focus can finish in private.
            // Recheck its receipt on focus before painting or acting on it.
            || (state.directory_blurred && !matches!(menu.phase, Phase::Waiting(..)))
            || state.permission_note.is_some()
            || state.pip.is_some()
            || state.terminals.private()
            || state.selection.active()
            || state.history_barrier
            || state.picker_barrier
            || state.clipboard_barrier
            || !proof.editor.same_field(self)
            || !proof.history.ptr_eq(&state.composer.history_revision())
            || proof.queue != state.followups.revision()
            || proof.mini != state.mini_replay
            || proof.view != state.view
            || self.selection_revision(row, &proof.passage)? != proof.revision
        {
            return Err(STALE);
        }
        Ok(())
    }

    /// A new page, resize or focus change invalidates a private review.
    /// An unchanged draw never performs a history lookup.
    pub(in crate::tui::app) fn refresh_selection_page(&mut self) {
        let Overlay::Aside(menu) = &self.state.overlay else {
            return;
        };
        if self.state.directory_blurred
            || menu.selection.is_none()
            || menu.saved.panel.is_some()
            || !menu.check_lookup_page
        {
            return;
        }
        let (receipt, answer) = match &menu.phase {
            Phase::Review(receipt) => (receipt, None),
            Phase::Answer(receipt, answer, _) => (receipt, Some(answer)),
            _ => return,
        };
        let current = self.aside_review().is_ok_and(|(fresh, guard)| {
            fresh == **receipt
                && receipt.workspace.is_current()
                && answer.is_none_or(|text| checked_answer(text, &guard, None).is_some())
        });
        if let Overlay::Aside(menu) = &mut self.state.overlay {
            menu.check_lookup_page = false;
            if !current {
                menu.question.clear();
                menu.cursor = 0;
                menu.set_phase(Phase::Failed(STALE));
            }
        }
    }
}
