//! One ticket per operation. Never trust a cached selection, project
//! path, loaded credential list or background job state.
use super::{excerpt_host::reference_protection, Host, NoticeKind, Overlay};
use crate::tui::state::stash::saved::{Action, Mode, Panel, BLOCKED, IDLE};
use uuid::Uuid;

#[path = "stash/store.rs"]
pub(super) mod store;

impl Host {
    pub(super) fn saved_draft(&mut self, ticket: Uuid) {
        let Overlay::SavedDrafts(panel) = &self.state.overlay else {
            return;
        };
        let Some((expected, action)) = panel.pending else {
            return;
        };
        if expected != ticket {
            return;
        }
        let Overlay::SavedDrafts(mut panel) =
            std::mem::replace(&mut self.state.overlay, Overlay::None)
        else {
            return;
        };
        panel.pending = None;
        match self.apply_saved_draft(&mut panel, action) {
            Ok(()) if action != Action::Copy => self.state.overlay = Overlay::SavedDrafts(panel),
            Ok(()) => {}
            Err(message) => self.state.push_notice(NoticeKind::Warning, message),
        }
    }

    fn apply_saved_draft(&mut self, panel: &mut Panel, action: Action) -> Result<(), &'static str> {
        self.check_workspace_owner(panel.session)?;
        if !self.state.stash_available()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
        {
            return Err(IDLE);
        }
        let review = matches!(action, Action::Review | Action::Save);
        let candidate = if review {
            let draft = self.state.memory_candidate(panel.memory).ok_or(BLOCKED)?;
            if panel.memory_id != Some(draft.id) {
                return Err(store::STALE);
            }
            Some(draft)
        } else {
            None
        };
        let selected = panel.rows.get(panel.selected);
        let armed = panel.armed(self.state.transcript_epoch);
        let allowed = match action {
            Action::Load | Action::Review => panel.mode == Mode::List,
            Action::Copy => panel.mode == Mode::List && armed,
            Action::Delete => panel.mode == Mode::Delete && armed,
            Action::Save => panel.mode == Mode::Save && armed && candidate.as_ref() == selected,
        };
        if !allowed {
            return Err(store::STALE);
        }
        let guard = reference_protection(&self.runtime, &self.secret_store)?;
        let entries = self.saved_drafts.as_ref().ok_or(store::INVALID)?.access(
            &self.runtime,
            &guard,
            action,
            candidate.as_ref().or(selected),
        )?;
        if action == Action::Copy {
            self.state
                .copy_saved(entries.first().ok_or(store::STALE)?)?;
            self.state.picker_barrier |= panel.filter.active();
            return Ok(());
        }
        panel.disarm();
        panel.filter.invalidate();
        panel.selected = if action == Action::Delete {
            panel.selected.min(entries.len().saturating_sub(1))
        } else {
            0
        };
        panel.rows = entries.into();
        panel.mode = if action == Action::Review {
            Mode::Save
        } else {
            Mode::List
        };
        if action == Action::Save {
            self.state
                .push_notice(NoticeKind::Success, "Saved a local copy for this project.");
        }
        Ok(())
    }
}
