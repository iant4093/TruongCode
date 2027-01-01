//! All storage traffic goes through the same foreground authorization as
//! /btw. A panel never starts a request or writes the parent's messages.
use super::{
    aside, checked_answer, Arc, Host, Menu, Overlay, Phase, Result, Route, Uuid,
    WorkspaceDirectory, STALE,
};
use crate::tui::aside::saved::{Action, Entry, Origin, Owner, Panel, View};
use aside::{Guard, PrivateText, SideHistory, MAX_EXCHANGES};
use crossterm::event::KeyEvent;
use opencode_storage::repository::SessionRecord;

const CHANGED: &str = "The saved conversation changed. Reopen Saved to review it.";
const UNAVAILABLE: &str = "Cannot display this copy. Ctrl+D reviews deletion.";

pub(super) enum Change {
    Panel(Panel, Option<&'static str>),
    Continue(Arc<Origin>),
    Saved(Arc<Origin>),
    Insert(PrivateText),
    Return(&'static str),
}

pub(super) fn check_display(guard: &Guard, history: &SideHistory) -> Result<()> {
    guard.check_thread(history)?;
    // The saved view shows literal source. A tab is distinguishable from
    // a typed backslash followed by t, just as in live answer source.
    for text in history.pairs().flat_map(|(q, a)| [q, a]) {
        if crate::tui::aside::escaped_source(text).is_some_and(|source| !guard.safe(&source)) {
            return Err(super::PRIVATE);
        }
    }
    Ok(())
}

impl Host {
    fn saved_aside_owner(&self) -> Result<Arc<Owner>> {
        let cfg = self.runner.config();
        let workspace =
            WorkspaceDirectory::open(&self.runtime.workspace_root).map_err(|_| STALE)?;
        if !workspace.is_current() || self.quitting || self.terminal_action.is_some() {
            return Err(STALE);
        }
        Ok(Arc::new(Owner {
            tab: self
                .state
                .tabs
                .find(self.session_id)
                .ok_or(STALE)?
                .identity(),
            job: self.job_seq,
            epoch: self.state.transcript_epoch,
            workspace,
            route: Route(Arc::clone(&cfg.provider)),
            model: cfg.model.clone(),
            mode: self.state.mode,
        }))
    }

    // Also used by every later paid review, approval, answer, and follow-up.
    // Never quote an externally replaced, deleted or newly private copy.
    pub(super) fn check_saved_origin(
        &self,
        menu: &Menu,
        row: &SessionRecord,
        guard: &Guard,
    ) -> Result<()> {
        let Some(origin) = &menu.saved.origin else {
            return Ok(());
        };
        if origin.owner != self.saved_aside_owner()?
            || !origin.owner.workspace.is_current()
            || guard.load_thread(&self.runtime.repository, row, origin.key)? != origin.history
        {
            return Err(CHANGED);
        }
        Ok(())
    }

    pub(super) fn completed_aside(
        &self,
        menu: &Menu,
    ) -> Result<(super::Review, Guard, SideHistory)> {
        let Phase::Answer(approved, answer, _) = &menu.phase else {
            return Err(STALE);
        };
        let (fresh, guard) = self.aside_review()?;
        if fresh != **approved
            || !approved.workspace.is_current()
            || checked_answer(answer, &guard, None).is_none()
        {
            return Err(STALE);
        }
        // Only the user's own question and completed answer, never the
        // reviewed provider body, parent excerpts or partial token stream.
        let mut history = menu.history.clone();
        history.remember(&menu.question, answer)?;
        Ok((fresh, guard, history))
    }

    fn save_answer(&self, menu: &Menu, owner: Arc<Owner>, action: Action) -> Result<Change> {
        let (fresh, guard, history) = self.completed_aside(menu)?;
        let dropped = menu.history.len() == MAX_EXCHANGES;
        if let Err(reason) = check_display(&guard, &history) {
            return Ok(Change::Return(reason));
        }
        let previous = menu.saved.origin.as_ref().map(|origin| origin.key);
        let view = View::Write {
            previous,
            history,
            dropped,
        };
        if action == Action::ReviewSave {
            return Ok(Change::Panel(Panel::new(owner, view), None));
        }
        let panel = menu.saved.panel.as_ref().ok_or(STALE)?;
        if view != panel.view || !owner.workspace.is_current() {
            return Err(CHANGED);
        }
        let View::Write { history, .. } = view else {
            return Err(STALE);
        };
        match guard.save_thread(&self.runtime.repository, &fresh.row, previous, &history) {
            Ok(key) => Ok(Change::Saved(Arc::new(Origin {
                owner,
                key,
                history,
            }))),
            Err(reason) => Ok(Change::Return(reason)),
        }
    }

    fn save_or_browse(&self, action: Action) -> Result<Change> {
        let menu = self.state.displayed_aside().ok_or(STALE)?;
        let owner = self.saved_aside_owner()?;
        let panel = menu.saved.panel.as_deref();
        if panel.is_some_and(|p| p.owner != owner || !p.owner.workspace.is_current()) {
            return Err(STALE);
        }
        if matches!(action, Action::ReviewDraft | Action::Insert) {
            return self.aside_handoff(menu, owner, action);
        }
        if matches!(action, Action::ReviewSave | Action::Save) {
            return self.save_answer(menu, owner, action);
        }
        if !menu.can_browse() {
            return Err(STALE);
        }
        let (parent, guard) = self.aside_context()?;
        let db = &self.runtime.repository;
        let rows = guard
            .side_threads(db, &parent)?
            .into_iter()
            .map(Entry::from)
            .collect::<Vec<_>>();
        if !owner.workspace.is_current() {
            return Err(STALE);
        }
        let panel_for = |view| Change::Panel(Panel::new(owner.clone(), view), None);
        if let Action::Browse(previous) = action {
            let selected = rows
                .iter()
                .position(|r| Some(r.key) == previous)
                .unwrap_or(0);
            return Ok(panel_for(View::List { rows, selected }));
        }
        let (seen, key) = match (&panel.ok_or(CHANGED)?.view, action) {
            (View::List { rows, selected }, Action::Read(key) | Action::ReviewDelete(key)) => {
                (rows.get(*selected).ok_or(CHANGED)?, key)
            }
            (View::Read { row, .. }, Action::Continue(key)) => (row, key),
            (View::Delete(row), Action::Delete(key)) => (row, key),
            _ => return Err(CHANGED),
        };
        let selected = rows
            .iter()
            .position(|row| row.key == key && row == seen)
            .ok_or(CHANGED)?;
        match action {
            Action::Read(_) => {
                let Ok(history) = guard.load_thread(db, &parent, key) else {
                    return Ok(Change::Panel(
                        Panel::new(owner, View::List { rows, selected }),
                        Some(UNAVAILABLE),
                    ));
                };
                check_display(&guard, &history)?;
                Ok(panel_for(View::Read {
                    row: seen.clone(),
                    history,
                }))
            }
            Action::Continue(_) => {
                let View::Read {
                    history: reviewed, ..
                } = &panel.ok_or(CHANGED)?.view
                else {
                    return Err(CHANGED);
                };
                let history = guard.load_thread(db, &parent, key)?;
                check_display(&guard, &history)?;
                if *reviewed != history || !owner.workspace.is_current() {
                    return Err(CHANGED);
                }
                Ok(Change::Continue(Arc::new(Origin {
                    owner,
                    key,
                    history,
                })))
            }
            Action::ReviewDelete(_) => Ok(panel_for(View::Delete(seen.clone()))),
            Action::Delete(_) => {
                // A protected label or body must not prevent removal by
                // reviewed ID. Never load answers to authorize deletion.
                db.delete_side_thread(&parent, key).map_err(|_| CHANGED)?;
                Ok(Change::Return(
                    "Deleted this local copy. Ctrl+S opens Saved.",
                ))
            }
            _ => Err(CHANGED),
        }
    }

    // A list scroll, page change, refocus or resize can expose previously
    // hidden lines. Check the local snapshot before painting a new page.
    // The idle redraw loop never polls the database for unchanged pages.
    pub(in crate::tui::app) fn refresh_saved_aside_page(&mut self) {
        let Overlay::Aside(menu) = &self.state.overlay else {
            return;
        };
        // Losing focus invalidates the paint, not the source or the
        // approved answer. Refocus rechecks the same page before reveal.
        if !menu.saved.check_page || self.state.directory_blurred {
            return;
        }
        let Some(panel) = menu.saved.panel.as_deref() else {
            return;
        };
        let current = match &panel.view {
            View::List { rows, .. } => matches!(self.save_or_browse(Action::Browse(None)),
                Ok(Change::Panel(Panel{view:View::List{rows:fresh,..},..},_)) if rows==&fresh),
            View::Delete(row) => matches!(self.save_or_browse(Action::Browse(None)),
                Ok(Change::Panel(Panel{view:View::List{rows:fresh,..},..},_)) if fresh.contains(row)),
            View::Read { row, .. } => matches!(
                self.save_or_browse(Action::Continue(row.key)),
                Ok(Change::Continue(_))
            ),
            View::Draft(_) => matches!(self.save_or_browse(Action::ReviewDraft),
                Ok(Change::Panel(fresh,_)) if fresh.view==panel.view),
            View::Write { .. } => matches!(self.save_or_browse(Action::ReviewSave),
                Ok(Change::Panel(fresh,_)) if fresh.view==panel.view),
        };
        if let Overlay::Aside(menu) = &mut self.state.overlay {
            menu.saved.check_page = false;
            if !current {
                menu.question = PrivateText::new(String::new());
                menu.cursor = 0;
                menu.set_phase(Phase::Failed(STALE));
            }
        }
    }

    pub(in crate::tui::app) fn saved_aside_key(&mut self, key: KeyEvent, id: Uuid) {
        self.drain_events();
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return;
        };
        let Some(action) = menu.take_local(key, id) else {
            return;
        };
        if self.state.directory_blurred
            || self.state.selection.active()
            || self.state.terminals.focused()
        {
            menu.invalidate();
            return;
        }
        let change = self.save_or_browse(action);
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return;
        };
        match change {
            Ok(Change::Panel(panel, note)) => {
                menu.local_view(Some(panel));
                menu.error = note;
            }
            Ok(Change::Insert(text)) => {
                self.state.close_overlay();
                self.state.composer.set_external_prompt(&text);
                self.state.command_input = None;
                self.state.picker_barrier = true;
                self.state.history_barrier = true;
                self.state.suppress_repeat = true;
            }
            Ok(Change::Continue(origin)) => {
                menu.history = origin.history.clone();
                menu.saved.origin = Some(origin);
                menu.include = false;
                menu.cursor = 0;
                menu.set_phase(Phase::Edit);
            }
            Ok(Change::Saved(origin)) => {
                menu.local_view(None);
                menu.saved.origin = Some(origin);
                menu.error = Some("Saved locally in this chat.");
            }
            Ok(Change::Return(note)) => {
                menu.local_view(None);
                menu.error = Some(note);
            }
            Err(reason) => {
                menu.question = PrivateText::new(String::new());
                menu.cursor = 0;
                menu.set_phase(Phase::Failed(reason));
            }
        }
    }
}
