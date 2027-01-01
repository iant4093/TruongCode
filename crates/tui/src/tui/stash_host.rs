//! One ticket per operation. Never trust a cached selection, project
//! path, loaded credential list or background job state.
use super::{excerpt_host::reference_protection, AgentRunner, Host, NoticeKind, Overlay};
use crate::tui::{
    editor,
    state::stash::saved::{Action, Entry, Mode, Panel, BLOCKED, IDLE},
};
use uuid::Uuid;

#[path = "stash/store.rs"]
pub(super) mod store;

const READ_BLOCKED: &str =
    "Cannot verify this memory draft. Reopen the draft browser to try again.";

fn memory_policy<'a>(
    runner: &'a AgentRunner,
    guard: &'a editor::ProtectedValues,
) -> impl Fn(&Entry) -> bool + 'a {
    let redactor = guard.output_redactor();
    move |row| {
        !guard.contains_diff_value(&row.text)
            && (!redactor.is_active() || redactor.redact(&row.text) == row.text)
            && row.labels().all(|(_, worker, label)| {
                editor::validate(label, guard).is_ok()
                    && (!worker
                        || label.strip_prefix('@').is_some_and(|name| {
                            runner.can_mention_worker(name) && editor::validate(name, guard).is_ok()
                        }))
            })
    }
}

impl Host {
    // Inspect the bounded list once on entry. Filtering and rendering
    // consult only the resulting set of local identities.
    pub(super) fn offer_memory_reads(&mut self) {
        self.state.clear_memory_reads();
        if self.state.stash_len() == 0
            || !self.state.tab_idle()
            || !self.state.stash_available()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
            || self.turn_runner.is_some()
            || self.active_job.is_some()
            || self.check_draft_owner(self.session_id).is_err()
        {
            return;
        }
        if let Ok(guard) = reference_protection(&self.runtime, &self.secret_store) {
            self.state
                .offer_memory_reads(self.session_id, memory_policy(&self.runner, &guard));
        }
    }

    fn check_draft_owner(&self, session: Uuid) -> Result<(), &'static str> {
        let (owner, _) = self
            .runtime
            .repository
            .try_primary_chat_pair(session, self.active_agent.as_deref(), session)
            .map_err(|_| store::STALE)?
            .ok_or(store::STALE)?;
        if !self.primary_route_current()
            || !self
                .state
                .tabs
                .find(session)
                .is_some_and(|tab| tab.owns(&owner))
        {
            return Err(store::STALE);
        }
        Ok(())
    }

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
            Err(message) => {
                self.state.picker_barrier |= action.reading();
                let message = if panel.mode == Mode::MemoryRead {
                    self.state.clear_memory_reads();
                    READ_BLOCKED
                } else {
                    message
                };
                self.state.push_notice(NoticeKind::Warning, message);
            }
        }
    }

    // Stay entirely in the memory chooser. Neither the initial reveal
    // nor a page movement may access the saved-drafts store.
    fn read_memory_draft(&mut self, panel: &mut Panel, action: Action) -> Result<(), &'static str> {
        let epoch = self.state.transcript_epoch;
        let row = self
            .state
            .memory_candidate(panel.memory)
            .ok_or(READ_BLOCKED)?;
        if panel.memory_id != Some(row.id) {
            return Err(READ_BLOCKED);
        }
        self.check_draft_owner(panel.session)?;
        let guard = reference_protection(&self.runtime, &self.secret_store)?;
        if !memory_policy(&self.runner, &guard)(&row)
            || !self.runtime.can_forward_verbatim(&row.text)
        {
            return Err(READ_BLOCKED);
        }
        match action {
            Action::Read => {
                let (screen, area) = self.state.memory_read_source(panel).ok_or(READ_BLOCKED)?;
                self.state.interrupt_drafts(None);
                panel.begin_memory_read(row, epoch, screen, area);
            }
            Action::ReadPage(down)
                if panel.can_read_page(epoch)
                    && self.state.memory_read_current(panel)
                    && panel.rows.get(panel.selected) == Some(&row) =>
            {
                panel.turn_page(epoch, down)
            }
            _ => return Err(READ_BLOCKED),
        }
        Ok(())
    }

    fn apply_saved_draft(&mut self, panel: &mut Panel, action: Action) -> Result<(), &'static str> {
        self.check_workspace_owner(panel.session)?;
        if !self.state.stash_available()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
        {
            return Err(IDLE);
        }
        if panel.mode == Mode::MemoryRead {
            return self.read_memory_draft(panel, action);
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
            Action::Read => panel.mode == Mode::List && armed,
            Action::ReadPage(_) => panel.can_read_page(self.state.transcript_epoch),
            Action::Preview => panel.mode == Mode::List && panel.marked() && armed,
            Action::Copy => {
                armed
                    && match panel.mode {
                        Mode::List => !panel.marked(),
                        Mode::Restore => panel.marked(),
                        _ => false,
                    }
            }
            Action::Delete => panel.mode == Mode::Delete && armed,
            Action::Save => panel.mode == Mode::Save && armed && candidate.as_ref() == selected,
        };
        if !allowed {
            return Err(store::STALE);
        }
        let chosen = candidate.as_ref().or(selected);
        if !matches!(action, Action::Load | Action::Delete) {
            let row = chosen.filter(|entry| entry.valid()).ok_or(store::STALE)?;
            if row.marked() || action.reading() {
                let mut labels = Vec::new();
                for (_, worker, label) in row.labels() {
                    labels.push(label);
                    if worker {
                        let name = label.strip_prefix('@').ok_or(store::STALE)?;
                        if !self.runner.can_mention_worker(name) {
                            return Err("A selected worker is unavailable in this chat. The draft was kept.");
                        }
                        labels.push(name);
                    }
                }
                self.check_draft_owner(panel.session)?;
                if !labels.is_empty() {
                    self.check_excerpt_text(&labels)?;
                }
                if !self.runtime.can_forward_verbatim(&row.text) {
                    return Err(BLOCKED);
                }
            }
        }
        let guard = reference_protection(&self.runtime, &self.secret_store)?;
        let entries = self.saved_drafts.as_ref().ok_or(store::INVALID)?.access(
            &self.runtime,
            &guard,
            action,
            chosen,
        )?;
        if action == Action::Read {
            panel.begin_read();
            return Ok(());
        }
        if let Action::ReadPage(down) = action {
            panel.turn_page(self.state.transcript_epoch, down);
            return Ok(());
        }
        if action == Action::Preview {
            panel.disarm();
            panel.mode = Mode::Restore;
            return Ok(());
        }
        if action == Action::Copy {
            self.state
                .copy_saved(entries.first().ok_or(store::STALE)?)?;
            self.state.picker_barrier = true;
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
