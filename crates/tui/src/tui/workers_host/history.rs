//! A local display snapshot only. Never switch runner, put text in a
//! composer or load tool arguments when browsing a busy worker.
use super::super::excerpt_host::reference_protection;
use super::{Host, Overlay, Uuid, STALE};
use crate::tui::{
    editor::{sensitive_line, ProtectedValues},
    export, find, markdown,
    saved_search::scan::Access,
    state::workers::{Details, History},
};
use opencode_storage::repository::{WorkerHistory, WorkerLine};
use zeroize::Zeroizing;

const DENIED: &str = "Worker transcript unavailable.";

fn snapshot(saved: WorkerHistory, guard: &ProtectedValues) -> Result<History, &'static str> {
    let mut lines = Vec::new();
    for part in saved.lines {
        let (role, text) = match part {
            WorkerLine::Request(s) => ("Task", s),
            WorkerLine::Reply(s) => ("Reply", s),
            WorkerLine::ToolCall => ("Action", "Tool requested".into()),
            WorkerLine::ToolResult => ("Result", "Tool returned".into()),
            WorkerLine::Withheld => ("Hidden", "Content omitted".into()),
        };
        let text = Zeroizing::new(text);
        if text
            .chars()
            .any(|c| !matches!(c, '\t' | '\n' | '\r') && !find::safe_character(c))
            || text.lines().any(sensitive_line)
            || text.lines().take(1025).count() > 1024
            || role == "Task" && export::synthetic_prompt(&text)
        {
            lines.push(("Hidden", Zeroizing::new("Content omitted".to_owned())));
        } else {
            lines.push((role, Zeroizing::new(markdown::sanitize(&text))));
        }
    }
    if export::protected_fragments(guard, lines.iter().map(|(_, line)| line.as_str())) {
        return Err(DENIED);
    }
    Ok(History {
        lines,
        limited: saved.limited,
        from_bottom: 0,
        max: 0,
    })
}

impl Host {
    fn showing_details(&self, id: Uuid) -> bool {
        matches!(&self.state.overlay,Overlay::Workers(menu) if menu.confirm.is_none()
            && matches!(&menu.details,Some(Details{id:shown,..}) if *shown==id))
    }
    pub(super) fn worker_history_allowed(
        &self,
        snapshot: &super::WorkerInventory,
        mut id: Uuid,
    ) -> bool {
        let access = Access {
            agent: self.runner.config().permission_requester.clone(),
            base: self.runtime.permission_requester.clone(),
        };
        // A nested worker is reachable only through the entire reviewed path.
        // Never authorize a child through a restricted parent or a cycle.
        for _ in 0..snapshot.rows.len() {
            let Some(row) = snapshot.rows.iter().find(|row| row.id == id) else {
                return false;
            };
            if !access.permits(id) {
                return false;
            }
            id = row.parent_id;
            if id == self.session_id {
                return access.permits(id);
            }
        }
        false
    }
    pub(super) fn worker_history(&mut self, id: Uuid) -> Result<(), &'static str> {
        let review = self.worker_review.as_ref().ok_or(STALE)?;
        if !self.showing_details(id) || !self.worker_history_allowed(&review.snapshot, id) {
            return Err(DENIED);
        }
        let guard = reference_protection(&self.runtime, &self.secret_store).map_err(|_| DENIED)?;
        let saved = self
            .runtime
            .repository
            .worker_history(
                self.session_id,
                &self.runtime.workspace_key,
                &review.snapshot,
                id,
            )
            .map_err(|_| DENIED)?
            .ok_or(STALE)?;
        let history = snapshot(saved, &guard)?;
        self.drain_events();
        let review = self.worker_review.as_ref().ok_or(STALE)?;
        let current = self.worker_snapshot(self.session_id)?;
        if !self.showing_details(id)
            || !self.worker_review_current(review, id, &current)
            || !self.worker_history_allowed(&current, id)
            || reference_protection(&self.runtime, &self.secret_store).map_err(|_| DENIED)? != guard
        {
            return Err(STALE);
        }
        let Overlay::Workers(menu) = &mut self.state.overlay else {
            return Err(STALE);
        };
        menu.details.as_mut().ok_or(STALE)?.history = Some(history);
        menu.disarm();
        Ok(())
    }
}
