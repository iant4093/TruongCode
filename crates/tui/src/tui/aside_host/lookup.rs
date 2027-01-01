//! Reviewed, single-use side lookups never use the main tool loop.
//! A lookup response returns to a priced review, never a provider call.
use super::*;
use crate::tui::aside::lookup::{Action, Plan};
use crossterm::event::KeyEvent;

impl Host {
    fn current_lookup_receipt(&self, menu: &Menu) -> Result<aside::Guard> {
        let approved = menu.receipt().ok_or(STALE)?;
        let (fresh, guard) = self.aside_review()?;
        if fresh != **approved || !approved.workspace.is_current() {
            return Err(STALE);
        }
        if let Phase::Lookup(_, plan) = &menu.phase {
            if guard != plan.guard || !guard.safe(plan.request.description()) {
                return Err(PRIVATE);
            }
        }
        Ok(guard)
    }

    // Recheck before another page can expose an excerpt, including after
    // a focus change. An unchanged idle frame never polls the repository.
    pub(in crate::tui::app) fn refresh_lookup_page(&mut self) {
        let Overlay::Aside(menu) = &self.state.overlay else {
            return;
        };
        if self.state.directory_blurred
            || !menu.check_lookup_page
            || menu.saved.panel.is_some()
            || !matches!(menu.phase, Phase::Lookup(..) | Phase::Review(_))
            || menu
                .receipt()
                .is_none_or(|review| review.exploration.is_none())
        {
            return;
        }
        let fresh = self.current_lookup_receipt(menu);
        if let Overlay::Aside(menu) = &mut self.state.overlay {
            if let Err(reason) = fresh {
                menu.question.clear();
                menu.cursor = 0;
                menu.set_phase(Phase::Failed(reason));
            }
            menu.check_lookup_page = false;
        }
    }

    pub(in crate::tui::app) fn aside_lookup_key(&mut self, key: KeyEvent, id: Uuid) {
        self.drain_events();
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return;
        };
        let Some(action) = menu.take_lookup(key, id) else {
            return;
        };
        if self.state.directory_blurred
            || self.state.selection.active()
            || self.state.terminals.focused()
        {
            menu.invalidate();
            return;
        }
        if let Err(reason) = self.perform_lookup_action(action, id) {
            if let Overlay::Aside(menu) = &mut self.state.overlay {
                menu.question.clear();
                menu.cursor = 0;
                menu.set_phase(Phase::Failed(reason));
            }
        }
    }

    fn perform_lookup_action(&mut self, action: Action, id: Uuid) -> Result<()> {
        let menu = self.state.displayed_aside().ok_or(STALE)?;
        let review = menu.receipt().ok_or(STALE)?;
        if action == Action::Send {
            // Recompute the exact message, method set, output cap, route
            // and owner immediately before starting the approved request.
            self.review_or_send_aside(id, Some(Arc::clone(review)));
            return Ok(());
        }
        let guard = self.current_lookup_receipt(menu)?;
        if action == Action::Run {
            let Phase::Lookup(review, plan) = &menu.phase else {
                return Err(STALE);
            };
            let review = Arc::clone(review);
            let target = Arc::clone(plan);
            let tx = self.bg_tx.clone();
            let task = tokio::spawn(async move {
                let result = target.request.execute().await.map(Response::Source);
                let _ = tx.send(Background::Aside(Reply { id, result }));
            });
            if let Overlay::Aside(menu) = &mut self.state.overlay {
                menu.set_phase(Phase::Looking(
                    review,
                    Arc::new(Running {
                        id,
                        task: task.abort_handle(),
                        guard,
                    }),
                ));
            }
            return Ok(());
        }

        // Compute the replacement before discarding the current review.
        // A rejected opt-in leaves the original, tool-free route available.
        let include = if action == Action::Chat {
            !menu.include
        } else {
            menu.include
        };
        let active = if action == Action::Chat {
            Ok(review.exploration.clone())
        } else if review.exploration.is_none() {
            Exploration::new(&self.runner).map(Some)
        } else {
            Ok(None)
        };
        let replacement = active.and_then(|next| self.aside_review_for(next.as_ref(), include));
        if let Overlay::Aside(menu) = &mut self.state.overlay {
            match replacement {
                Ok((next, _)) => {
                    menu.include = include;
                    menu.set_phase(Phase::Review(Arc::new(next)));
                }
                Err(reason) => {
                    menu.invalidate();
                    menu.error = Some(reason);
                }
            }
        }
        Ok(())
    }

    pub(super) fn next_aside_phase(
        &self,
        menu: &Menu,
        review: &Arc<Review>,
        running: &Running,
        result: Result<Response>,
    ) -> Result<Phase> {
        let guard = self.current_lookup_receipt(menu)?;
        match (result?, &menu.phase) {
            (Response::Provider(explore::Reply::Answer(answer)), Phase::Waiting(..)) => {
                let view = checked_answer(&answer, &guard, Some(&running.guard)).ok_or(PRIVATE)?;
                Ok(Phase::Answer(Arc::clone(review), answer, view))
            }
            (Response::Provider(explore::Reply::Lookup(proposal)), Phase::Waiting(..)) => {
                let active = review.exploration.as_ref().ok_or(STALE)?;
                if active.choices().is_empty() || guard != running.guard {
                    return Err(STALE);
                }
                let request = self.runtime.review_side_lookup(
                    &self.runner,
                    &review.row,
                    self.active_agent.as_deref(),
                    proposal,
                )?;
                if !guard.safe(request.description()) {
                    return Err(PRIVATE);
                }
                Ok(Phase::Lookup(
                    Arc::clone(review),
                    Arc::new(Plan { request, guard }),
                ))
            }
            (Response::Source(result), Phase::Looking(..)) => {
                if guard != running.guard || !guard.safe(result.body()) {
                    return Err(PRIVATE);
                }
                let next = review
                    .exploration
                    .as_ref()
                    .ok_or(STALE)?
                    .with_result(result)?;
                let (fresh, _) = self.aside_review_for(Some(&next), menu.include)?;
                Ok(Phase::Review(Arc::new(fresh)))
            }
            _ => Err(STALE),
        }
    }
}
