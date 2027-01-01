//! One approved request at a time to the displayed chat's actual provider.
//! Optional source proposals have no execution authority. No runner turn,
//! file expansion, title generation or transcript writes.
#[path = "aside_host/handoff.rs"]
mod handoff;
#[path = "aside_host/lookup.rs"]
mod lookup;
#[path = "aside_host/saved.rs"]
mod saved;
#[path = "aside_host/selection.rs"]
mod selection;

use std::sync::Arc;

use opencode_core::agent::{AuxiliaryKind, AuxiliaryMeter};
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{aside_guard::PRIVATE, Background, Host, Overlay};
use crate::{
    runtime::aside::{
        self,
        explore::{self, Exploration},
    },
    tui::{
        aside::{escaped_source, AnswerView, Menu, Phase, Review, Route, Running, STALE},
        export,
        state::TranscriptEntry,
    },
    worktrees::WorkspaceDirectory,
};

const DENIED: &str = "The current permission policy blocks side questions.";

type Result<T> = std::result::Result<T, &'static str>;

pub(super) struct Reply {
    id: Uuid,
    result: Result<Response>,
}

enum Response {
    Provider(explore::Reply),
    Source(aside::lookup::LookupResult),
}

// Removing markup can join fragments of a protected value. Check the
// same projection as transcript copy, without retaining another answer.
fn checked_answer(
    answer: &str,
    current: &aside::Guard,
    sent: Option<&aside::Guard>,
) -> Option<AnswerView> {
    let safe = |value: &str| current.safe(value) && sent.is_none_or(|guard| guard.safe(value));
    if !safe(answer) || escaped_source(answer).is_some_and(|source| !safe(&source)) {
        return None;
    }
    let shown = crate::tui::markdown::search_text(answer, false);
    if shown == answer {
        return Some(AnswerView::Plain);
    }
    safe(&Zeroizing::new(shown.into_owned())).then_some(AnswerView::Markdown)
}

impl Host {
    // prompt_owner verifies the workspace and that the foreground runner
    // belongs to this session. An approved request may finish on either
    // side of the final TurnFinished event, never during the next turn.
    fn aside_scope_current(&self, menu: &Menu) -> bool {
        let idle = self.active_job.is_none() && self.turn_runner.is_none() && !self.state.busy;
        let Some(turn) = menu.turn else {
            return idle;
        };
        if self.job_seq != turn.job
            || turn.session != self.session_id
            || self.state.live_tab_job.is_some_and(|job| job != turn.job)
        {
            return false;
        }
        let finishing = menu.owns_paid_question()
            && self.state.turn_finished_seen
            && self.state.last_stop == Some(super::TurnStopReason::Completed);
        if menu.settled {
            return idle && finishing;
        }
        let Some(runner) = self.turn_runner.as_ref() else {
            return false;
        };
        let config = runner.config();
        let base = self.runner.config();
        self.active_job == Some(turn.job)
            && ((self.state.busy && !self.state.turn_finished_seen) || finishing)
            && runner.mode() == self.runner.mode()
            && config.model == base.model
            && Arc::ptr_eq(&config.provider, &base.provider)
            && Arc::ptr_eq(&config.permission_requester, &base.permission_requester)
    }

    fn aside_context(&self) -> Result<(opencode_storage::repository::SessionRecord, aside::Guard)> {
        let menu = self.state.displayed_aside().ok_or(STALE)?;
        let row = self.prompt_owner(menu.session).ok_or(STALE)?;
        let config = self.runner.config();
        let runtime = &self.runtime;
        let model = &config.model;
        if !self.tab_owner_matches(&row)
            || !self.visible_copy_owner(&row)
            || self.options.auto_approve
            || !self.aside_scope_current(menu)
            || self.runner.is_cancelled()
            || self.active_clipboard.is_some()
            || !self.live_tabs.is_empty()
            || self.active_agent.is_none() && model.id != row.model_id
            || model.retired_replacement.is_some()
            || runtime
                .repository
                .get_session_agent(row.id)
                .map_err(|_| STALE)?
                != self.active_agent
            || !aside::settings_current(&runtime.loaded)
        {
            return Err(STALE);
        }
        let target = format!("aside:{}/{}", model.provider, model.id);
        if !runtime.allows_interactive_auxiliary(
            self.active_agent.as_deref().unwrap_or("build"),
            model,
            AuxiliaryKind::Aside,
        ) {
            return Err(DENIED);
        }
        let guard = aside::Guard::new(runtime, &self.secret_store)?;
        if target.len() > 256 || !guard.safe(&target) || target.chars().any(char::is_control) {
            return Err(PRIVATE);
        }
        self.check_selection_owner(menu, &row)?;
        self.check_saved_origin(menu, &row, &guard)?;
        Ok((row, guard))
    }

    fn aside_review(&self) -> Result<(Review, aside::Guard)> {
        let menu = self.state.displayed_aside().ok_or(STALE)?;
        self.aside_review_for(
            menu.receipt()
                .and_then(|receipt| receipt.exploration.as_ref()),
            menu.include,
        )
    }

    fn aside_review_for(
        &self,
        exploration: Option<&Exploration>,
        include: bool,
    ) -> Result<(Review, aside::Guard)> {
        let (mut row, guard) = self.aside_context()?;
        let menu = self.state.displayed_aside().ok_or(STALE)?;
        let config = self.runner.config();
        let runtime = &self.runtime;
        let model = &config.model;
        let transcript = if include {
            let visible = &self.state.transcript;
            let end = menu.turn.map_or(visible.len(), |turn| turn.entries);
            visible.get(..end).ok_or(STALE)?
        } else {
            &[]
        };
        let visible = include.then(|| export::VisibleText::new(&self.state));
        let excerpts = transcript
            .iter()
            .enumerate()
            .rev()
            .take(128)
            .take_while(|(_, row)| !matches!(row, TranscriptEntry::Compaction { .. }))
            .filter_map(|(index, _)| visible.as_ref()?.part(index));
        let request = if let Some(selected) = &menu.selection {
            if include || exploration.is_some() {
                return Err(STALE);
            }
            let passage = &selected.0.passage;
            guard.review_selection(
                model,
                &menu.question,
                passage.role,
                passage.checked_source(&self.state, &guard)?,
                &passage.text,
            )?
        } else {
            guard.review_with_lookups(
                &self.runner,
                &menu.question,
                &menu.history,
                excerpts,
                exploration,
            )?
        };
        if menu.turn.is_some() {
            // Auto-titling and recency can advance during a running turn.
            // Neither is sent. Keep every ownership field for comparison.
            row.title.clear();
            row.updated_at = 0;
        }
        let workspace = WorkspaceDirectory::open(&runtime.workspace_root).map_err(|_| STALE)?;
        Ok((
            Review {
                selection: menu.selection.clone(),
                row,
                workspace,
                route: Route(Arc::clone(&config.provider)),
                model: model.clone(),
                pricing_known: opencode_integrations::config::model_pricing_known(
                    &runtime.loaded.catalog,
                    model,
                ),
                body: request.body,
                exploration: exploration.cloned(),
                entries: request.excerpts,
                exchanges: request.exchanges,
                limit: request.output_limit,
            },
            guard,
        ))
    }

    pub(super) fn aside_action(&mut self, id: Uuid) {
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return;
        };
        if menu.pending != Some(id)
            || menu.saved.pending()
            || menu.lookup_pending()
            || menu.saved.panel.is_some()
            || menu
                .receipt()
                .is_some_and(|review| review.exploration.is_some())
        {
            return;
        }
        menu.pending = None;
        let approved = match &menu.phase {
            Phase::Edit => None,
            Phase::Review(review) if menu.paint.visible && menu.paint.complete => {
                Some(Arc::clone(review))
            }
            _ => return,
        };
        self.review_or_send_aside(id, approved);
    }

    fn review_or_send_aside(&mut self, id: Uuid, approved: Option<Arc<Review>>) {
        let fresh = self.aside_review();
        let consuming_command = approved.is_some() && self.aside_command_current();
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return;
        };
        let (review, guard) = match fresh {
            Err(reason) => {
                menu.set_phase(Phase::Failed(reason));
                return;
            }
            Ok((current, guard)) => (Arc::new(current), guard),
        };
        let Some(approved) = approved else {
            menu.set_phase(Phase::Review(review));
            return;
        };
        if approved != review || !approved.workspace.is_current() {
            menu.set_phase(Phase::Failed(STALE));
            return;
        }
        if menu.slash.take().is_some() {
            self.state.composer.clear();
            menu.destination = None;
        }
        let config = self.runner.config();
        let store = Arc::clone(&config.store);
        let events = config.events.clone();
        let tx = self.bg_tx.clone();
        let active = Arc::clone(&review);
        let task = tokio::spawn(async move {
            let result = {
                let mut meter = AuxiliaryMeter::new(
                    active.row.id,
                    AuxiliaryKind::Aside,
                    &active.model,
                    active.route.0.as_ref(),
                    store.as_ref(),
                    &events,
                );
                if active.workspace.is_current() {
                    explore::collect_reviewed(
                        active.route.0.as_ref(),
                        active.row.id,
                        &active.model,
                        &active.body,
                        &mut meter,
                        active.exploration.as_ref(),
                    )
                    .await
                    .map(Response::Provider)
                } else {
                    Err(STALE)
                }
            };
            let _ = tx.send(Background::Aside(Reply { id, result }));
        });
        menu.set_phase(Phase::Waiting(
            review,
            Arc::new(Running {
                id,
                task: task.abort_handle(),
                guard,
            }),
        ));
        if consuming_command {
            self.bind_aside_destination(false);
        }
    }

    /// The original snapshot is required even after the foreground turn
    /// settles. A new question will capture its own context on Enter.
    pub(super) async fn answer_from_key(
        &mut self,
        key: crossterm::event::KeyEvent,
        ticket: Uuid,
        send: impl AsyncFnOnce(&str) -> std::io::Result<&'static str>,
    ) {
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return;
        };
        if menu.pending != Some(ticket) {
            return;
        }
        menu.pending = None;
        if menu.answer_key.take() != Some(key.code) || !menu.answer_gesture(key) {
            return;
        }

        let fresh = self.aside_review();
        let Overlay::Aside(menu) = &mut self.state.overlay else {
            return;
        };
        let Phase::Answer(review, answer, view) = &mut menu.phase else {
            return;
        };
        if !fresh.is_ok_and(|(current, guard)| {
            current == **review
                && review.workspace.is_current()
                && checked_answer(answer, &guard, None).is_some()
        }) {
            menu.question.clear();
            menu.cursor = 0;
            menu.set_phase(Phase::Failed(STALE));
            return;
        }
        let follow = matches!(key.code, crossterm::event::KeyCode::Char('f' | 'F'));
        if follow || matches!(key.code, crossterm::event::KeyCode::Char('r' | 'R')) {
            if follow {
                if let Err(reason) = menu.history.remember(&menu.question, answer) {
                    menu.set_phase(Phase::Failed(reason));
                    return;
                }
                menu.question = Zeroizing::new(String::new());
                menu.selection = None;
                // Reusing a side answer never opts the next question into
                // sharing more of the foreground conversation.
                menu.include = false;
            }
            if menu.settled {
                menu.turn = None;
                menu.settled = false;
            }
            menu.cursor = menu.question.len();
            menu.set_phase(Phase::Edit);
            if !follow {
                menu.error = Some("Edit the question. Enter for a fresh review.");
            }
        } else if *view == AnswerView::Markdown
            || matches!(key.code, crossterm::event::KeyCode::Char('s' | 'S'))
        {
            // C on a formatted answer opens its source. A separate C is
            // accepted only after that exact source was fully painted.
            *view = if *view == AnswerView::Source {
                AnswerView::Markdown
            } else {
                AnswerView::Source
            };
            menu.error = None;
            menu.invalidate();
        } else {
            menu.error = Some(match send(answer).await {
                Ok(status) => status,
                Err(_) => "Clipboard unavailable.",
            });
        }
    }

    pub(super) fn finish_aside(&mut self, reply: Reply) {
        let Some(menu) = self.state.displayed_aside() else {
            if matches!(&self.state.overlay, Overlay::Aside(menu)
                if matches!(&menu.phase, Phase::Waiting(_,running) | Phase::Looking(_,running)
                    if running.id == reply.id))
            {
                self.state.close_overlay();
            }
            return;
        };
        let (Phase::Waiting(review, running) | Phase::Looking(review, running)) = &menu.phase
        else {
            return;
        };
        if running.id != reply.id {
            return;
        }
        let phase = self
            .next_aside_phase(menu, review, running, reply.result)
            .unwrap_or_else(Phase::Failed);
        if let Overlay::Aside(menu) = &mut self.state.overlay {
            if matches!(phase, Phase::Failed(_)) {
                menu.question.clear();
                menu.cursor = 0;
            }
            menu.set_phase(phase);
        }
    }
}
