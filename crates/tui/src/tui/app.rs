//! Async host: the Ratatui event loop that binds [`AppState`] to the shared
//! `Runtime` and the `AgentRunner`.
//!
//! The loop owns three event sources:
//!
//! * **terminal input** — `crossterm::event::EventStream` (keys, mouse wheel,
//!   resize — raw mode means Ctrl+C arrives as a key event, not a signal);
//! * **runtime events** — the `AgentEvent` broadcast receiver subscribed
//!   before the session is created (streaming deltas, tool cards, permission
//!   prompts, token/cost steps, turn completion);
//! * **background jobs** — turn and compaction tasks send their final result
//!   over an unbounded channel so the UI never blocks on a provider call.
//!
//! Effects returned by [`crate::tui::state::AppState::handle_key`] are executed
//! here against the runtime: `runner.run_turn`, `runner.cancel`, `set_mode`,
//! session creation/switching, snapshot undo, compaction, model rebuilds and
//! `permission_engine.respond`.
//!
//! Background results are tagged with a monotonically increasing job id; a
//! cancelled or abandoned turn from a previous session can therefore never
//! overwrite the state of the session the user switched to.

use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use opencode_core::agent::{AgentError, AgentRunner, CompactionResult, TurnOutcome};
use opencode_core::event::{AgentEvent, TurnStopReason};
use opencode_core::permission::PermissionDecision;
use opencode_storage::repository::NewSession;

use crate::runtime::{exit_code_for, Runtime, EXIT_ERROR};
use crate::tui::completions::{collect_commands, list_workspace_files, MAX_WORKSPACE_FILES};
use crate::tui::render;
use crate::tui::state::{AppState, Effect, NoticeKind};
use crate::tui::terminal::TuiTerminal;
use crate::tui::{redo_last_snapshot, undo_last_snapshot, TuiError, TuiOptions, UndoError};

/// Tick interval for the spinner animation while a turn is active.
const TICK_INTERVAL: Duration = Duration::from_millis(120);

/// Results sent back from background turn / compaction tasks.
enum Background {
    Turn {
        job_id: u64,
        result: Result<TurnOutcome, AgentError>,
    },
    Compact {
        job_id: u64,
        result: Result<Option<CompactionResult>, AgentError>,
    },
}

/// Event-loop host owning the runtime, the current runner/session and state.
pub(crate) struct Host {
    runtime: Runtime,
    options: TuiOptions,
    runner: AgentRunner,
    session_id: Uuid,
    state: AppState,
    events: broadcast::Receiver<AgentEvent>,
    bg_tx: mpsc::UnboundedSender<Background>,
    bg_rx: mpsc::UnboundedReceiver<Background>,
    job_seq: u64,
    active_job: Option<u64>,
    denied_at_turn_start: bool,
    quitting: bool,
}

impl Host {
    /// Build the host and its first session. The event receiver is subscribed
    /// **before** `create_session` so the `SessionCreated` event is observed.
    pub(crate) fn new(runtime: Runtime, options: TuiOptions) -> Result<Self, TuiError> {
        let events = runtime.events.subscribe();
        let session = runtime.create_session()?;
        let runner = runtime.runner_for(&session);
        let mut state = AppState::new(runtime.workspace_root.clone())
            .with_mode(session.mode)
            .with_model(runtime.model.id.clone())
            .with_catalog(runtime.loaded.catalog.models.clone())
            .with_commands(collect_commands(&runtime.loaded.commands))
            .with_workspace_files(list_workspace_files(
                &runtime.workspace_root,
                MAX_WORKSPACE_FILES,
            ));
        state.begin_session(&session, &[]);
        state.model_id = runtime.model.id.clone();
        let (bg_tx, bg_rx) = mpsc::unbounded_channel();
        Ok(Self {
            runtime,
            options,
            runner,
            session_id: session.id,
            state,
            events,
            bg_tx,
            bg_rx,
            job_seq: 0,
            active_job: None,
            denied_at_turn_start: false,
            quitting: false,
        })
    }

    /// Run the event loop until the user quits, then shut down MCP/LSP children
    /// and return the exit code derived from the last turn.
    pub(crate) async fn run(mut self, mut terminal: TuiTerminal) -> Result<i32, TuiError> {
        let result = self.event_loop(&mut terminal).await;
        // T81: leaving the TUI is the end of the process: stop any background
        // shells started in this workspace before reaping MCP/LSP children.
        self.runtime.shutdown_background_shells().await;
        self.runtime.shutdown().await;
        result
    }

    async fn event_loop(&mut self, terminal: &mut TuiTerminal) -> Result<i32, TuiError> {
        let mut input = EventStream::new();
        let mut ticker = tokio::time::interval(TICK_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut dirty = true;
        loop {
            if dirty {
                terminal
                    .draw(|frame| render::draw(frame, &self.state))
                    .map_err(TuiError::Io)?;
                dirty = false;
            }
            if self.quitting {
                break;
            }
            tokio::select! {
                biased;
                maybe_input = input.next() => {
                    match maybe_input {
                        Some(Ok(event)) => self.handle_terminal_event(event).await,
                        Some(Err(error)) => return Err(TuiError::Io(error)),
                        None => {
                            self.state.push_notice(NoticeKind::Warning, "Terminal input stream closed; exiting");
                            break;
                        }
                    }
                    dirty = true;
                }
                received = self.events.recv() => {
                    match received {
                        Ok(event) => self.handle_agent_event(event),
                        Err(broadcast::error::RecvError::Lagged(skipped)) => self.state.push_notice(
                            NoticeKind::Warning,
                            format!("Event stream lagged; {skipped} events were dropped"),
                        ),
                        Err(broadcast::error::RecvError::Closed) => {}
                    }
                    self.drain_events();
                    dirty = true;
                }
                maybe_background = self.bg_rx.recv() => {
                    if let Some(message) = maybe_background {
                        self.handle_background(message).await;
                        dirty = true;
                    }
                }
                _ = ticker.tick() => {
                    // Only animate (and redraw) while a spinner is on screen;
                    // an idle TUI stays quiet instead of repainting 8x/second.
                    if self.state.busy {
                        self.state.tick = self.state.tick.wrapping_add(1);
                        dirty = true;
                    }
                }
            }
        }
        Ok(self.state.last_exit_code)
    }

    async fn handle_terminal_event(&mut self, event: Event) {
        match event {
            Event::Key(key) => {
                let effects = self.state.handle_key(key, Instant::now());
                for effect in effects {
                    self.execute_effect(effect).await;
                }
            }
            Event::Mouse(mouse) => self.state.handle_mouse(mouse.kind),
            Event::Resize(_, _) => {
                // Ratatui autoresizes on the next draw; nothing else to do.
            }
            _ => {}
        }
    }

    async fn execute_effect(&mut self, effect: Effect) {
        match effect {
            Effect::SendPrompt(prompt) => self.start_turn(prompt),
            Effect::CancelTurn => {
                self.runner.cancel();
            }
            Effect::Quit => {
                self.quitting = true;
            }
            Effect::SetMode(mode) => {
                // `AgentRunner::set_mode` persists the mode through the SQLite
                // message store (best-effort) and the next step sees it.
                self.runner.set_mode(mode);
            }
            Effect::NewSession => self.new_session(),
            Effect::OpenSessions => self.open_sessions(),
            Effect::LoadSession(id) => self.load_session(id).await,
            Effect::Undo => self.undo().await,
            Effect::Redo => self.redo().await,
            Effect::Compact => self.start_compaction(),
            Effect::SwitchModel(model_id) => self.switch_model(model_id).await,
            Effect::AnswerPermission {
                request_id,
                decision,
            } => {
                let accepted = self
                    .runtime
                    .permission_engine
                    .respond(request_id, decision)
                    .await;
                if !accepted {
                    self.state.permission_response_lost(request_id);
                }
            }
        }
    }

    fn start_turn(&mut self, prompt: String) {
        // A cancelled runner has a spent cancellation token; rebuild it before
        // starting the next turn so it can actually run.
        if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        // T58: accepting a new turn invalidates any pending redo (OpenCode
        // semantics: new work commits the undone state); undo history stays.
        self.runtime
            .snapshot_history
            .invalidate_redo(&self.runtime.snapshot_manager, self.session_id);
        self.state.busy = true;
        self.state.cancelling = false;
        self.state.last_error = None;
        self.state.last_stop = None;
        self.state.turn_finished_seen = false;
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        self.denied_at_turn_start = self.runtime.permission_tracker.is_denied();
        let runner = self.runner.clone();
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let result = runner.run_turn(&prompt).await;
            let _ = sender.send(Background::Turn { job_id, result });
        });
    }

    fn start_compaction(&mut self) {
        if !self.state.begin_compaction() {
            return;
        }
        if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
        self.job_seq = self.job_seq.wrapping_add(1);
        let job_id = self.job_seq;
        self.active_job = Some(job_id);
        let runner = self.runner.clone();
        let sender = self.bg_tx.clone();
        tokio::spawn(async move {
            let result = runner.compact_now().await;
            let _ = sender.send(Background::Compact { job_id, result });
        });
    }

    fn new_session(&mut self) {
        if self.state.busy {
            self.runner.cancel();
        }
        self.active_job = None;
        let mode = self.state.mode;
        let new_session = NewSession::new(
            self.runtime.workspace_key.clone(),
            self.runtime.model.id.clone(),
        )
        .with_mode(mode);
        match self.runtime.repository.create_session(&new_session) {
            Ok(session) => {
                self.runtime.announce_session(&session);
                let runner = self.runtime.runner_for(&session);
                self.runner = runner;
                self.session_id = session.id;
                self.state.begin_session(&session, &[]);
                self.state.model_id = self.runtime.model.id.clone();
            }
            Err(error) => self.state.push_notice(
                NoticeKind::Error,
                format!("Failed to create a new session: {error}"),
            ),
        }
    }

    fn open_sessions(&mut self) {
        match self.runtime.repository.list_sessions() {
            Ok(sessions) if sessions.is_empty() => self.state.push_notice(
                NoticeKind::Info,
                "No saved sessions yet — press Ctrl+N to create one",
            ),
            Ok(sessions) => self.state.open_sessions(sessions),
            Err(error) => self.state.push_notice(
                NoticeKind::Error,
                format!("Failed to list sessions: {error}"),
            ),
        }
    }

    async fn load_session(&mut self, id: Uuid) {
        let session = match self.runtime.repository.get_session(id) {
            Ok(Some(session)) => session,
            Ok(None) => {
                self.state
                    .push_notice(NoticeKind::Error, format!("Session {id} was not found"));
                return;
            }
            Err(error) => {
                self.state.push_notice(
                    NoticeKind::Error,
                    format!("Failed to load session: {error}"),
                );
                return;
            }
        };
        let messages = match self.runtime.repository.load_messages(id) {
            Ok(messages) => messages,
            Err(error) => {
                self.state.push_notice(
                    NoticeKind::Error,
                    format!("Failed to load session messages: {error}"),
                );
                return;
            }
        };
        if self.state.busy {
            self.runner.cancel();
        }
        self.active_job = None;

        // Restore the model recorded on the session when the catalog still has
        // it; otherwise keep the current runtime model.
        if session.model_id != self.runtime.model.id
            && self
                .runtime
                .loaded
                .catalog
                .model(&session.model_id)
                .is_some()
        {
            if let Err(error) = self.switch_model_runtime(&session.model_id).await {
                self.state.push_notice(
                    NoticeKind::Warning,
                    format!(
                        "Could not restore session model `{}` ({error}); keeping {}",
                        session.model_id, self.runtime.model.id
                    ),
                );
            }
        }
        let runner = self.runtime.runner_for(&session);
        self.runner = runner;
        self.session_id = session.id;
        self.state.begin_session(&session, &messages);
        self.state.model_id = self.runtime.model.id.clone();
    }

    async fn undo(&mut self) {
        if self.state.busy {
            self.state.push_notice(
                NoticeKind::Warning,
                "Undo is unavailable while a turn is running — press Esc to cancel first",
            );
            return;
        }
        match undo_last_snapshot(&self.runtime, self.session_id).await {
            Ok(outcome) => {
                let list = if outcome.files.is_empty() {
                    "(no files recorded)".to_owned()
                } else {
                    outcome.files.join(", ")
                };
                self.state.push_notice(
                    NoticeKind::Success,
                    format!(
                        "Undid snapshot — restored {} file(s): {list}",
                        outcome.files.len()
                    ),
                );
            }
            Err(UndoError::NoSnapshot) => self.state.push_notice(
                NoticeKind::Warning,
                "Nothing to undo for this session yet — run a turn that edits a file first",
            ),
            Err(error) => self
                .state
                .push_notice(NoticeKind::Error, format!("Undo failed: {error}")),
        }
    }

    async fn redo(&mut self) {
        if self.state.busy {
            self.state.push_notice(
                NoticeKind::Warning,
                "Redo is unavailable while a turn is running — press Esc to cancel first",
            );
            return;
        }
        match redo_last_snapshot(&self.runtime, self.session_id).await {
            Ok(outcome) => {
                let list = if outcome.files.is_empty() {
                    "(no files recorded)".to_owned()
                } else {
                    outcome.files.join(", ")
                };
                self.state.push_notice(
                    NoticeKind::Success,
                    format!(
                        "Redid snapshot — restored {} file(s): {list}",
                        outcome.files.len()
                    ),
                );
            }
            Err(UndoError::NoRedo) => self
                .state
                .push_notice(NoticeKind::Warning, "Nothing to redo."),
            Err(error) => self
                .state
                .push_notice(NoticeKind::Error, format!("Redo failed: {error}")),
        }
    }

    async fn switch_model(&mut self, model_id: String) {
        if self.state.busy {
            self.state.push_notice(
                NoticeKind::Warning,
                "Cannot switch models while a turn is running — press Esc to cancel first",
            );
            return;
        }
        if model_id == self.runtime.model.id {
            self.state.set_model(&model_id);
            self.state
                .push_notice(NoticeKind::Info, format!("Already using {model_id}"));
            return;
        }
        match self.switch_model_runtime(&model_id).await {
            Ok(()) => {
                if let Err(error) = self
                    .runtime
                    .repository
                    .update_session_model(self.session_id, model_id.clone())
                {
                    self.state.push_notice(
                        NoticeKind::Warning,
                        format!(
                            "Model switched, but the session row could not be updated: {error}"
                        ),
                    );
                }
                self.rebuild_runner();
                self.state.set_model(&model_id);
                self.state
                    .push_notice(NoticeKind::Success, format!("Model switched to {model_id}"));
            }
            Err(error) => self.state.push_notice(
                NoticeKind::Error,
                format!("Failed to switch model: {error}"),
            ),
        }
    }

    /// Rebuild the shared runtime with a different catalog model while keeping
    /// the same workspace, config paths, SQLite database and state root. The
    /// previous runtime is shut down only after the replacement built
    /// successfully, so a bad model id leaves the current runtime intact.
    async fn switch_model_runtime(&mut self, model_id: &str) -> Result<(), String> {
        let options = self.options.clone().with_model(model_id.to_owned());
        let runtime_options = options.runtime_options();
        let new_runtime = Runtime::build(runtime_options)
            .await
            .map_err(|error| error.to_string())?;
        let new_events = new_runtime.events.subscribe();
        let old_runtime = std::mem::replace(&mut self.runtime, new_runtime);
        self.options = options;
        self.events = new_events;
        old_runtime.shutdown().await;
        Ok(())
    }

    /// Rebuild the runner for the current session (fresh cancellation token,
    /// same live mode). Used after cancellation/errors and after a model switch.
    fn rebuild_runner(&mut self) {
        match self.runtime.repository.get_session(self.session_id) {
            Ok(Some(session)) => {
                let runner = self.runtime.runner_for(&session);
                if runner.mode() != self.state.mode {
                    runner.set_mode(self.state.mode);
                }
                self.runner = runner;
            }
            Ok(None) => self.state.push_notice(
                NoticeKind::Error,
                "The current session no longer exists in the database",
            ),
            Err(error) => self.state.push_notice(
                NoticeKind::Error,
                format!("Failed to reload the session: {error}"),
            ),
        }
    }

    fn handle_agent_event(&mut self, event: AgentEvent) {
        // A permission prompt from an abandoned session must never open a modal
        // on the new session; deny it so the old turn can wind down.
        if let AgentEvent::PermissionRequested { request } = &event {
            if self.state.session_id != Some(request.session_id) {
                let engine = self.runtime.permission_engine.clone();
                let request_id = request.id;
                tokio::spawn(async move {
                    let _ = engine.respond(request_id, PermissionDecision::Deny).await;
                });
                return;
            }
        }
        self.state.apply_event(&event);
    }

    fn drain_events(&mut self) {
        loop {
            match self.events.try_recv() {
                Ok(event) => self.handle_agent_event(event),
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => self.state.push_notice(
                    NoticeKind::Warning,
                    format!("Event stream lagged; {skipped} events were dropped"),
                ),
                Err(broadcast::error::TryRecvError::Closed)
                | Err(broadcast::error::TryRecvError::Empty) => break,
            }
        }
    }

    async fn handle_background(&mut self, message: Background) {
        match message {
            Background::Turn { job_id, result } => {
                if self.active_job != Some(job_id) {
                    return;
                }
                self.active_job = None;
                // `TurnFinished` is published before `run_turn` returns; pull
                // any events still queued so the reducer sees them first.
                self.drain_events();
                let denied =
                    self.runtime.permission_tracker.is_denied() && !self.denied_at_turn_start;
                match result {
                    Ok(outcome) => {
                        self.state.last_exit_code = exit_code_for(&outcome, denied);
                        if !self.state.turn_finished_seen {
                            self.state.finish_turn_from_outcome(&outcome);
                        }
                        if outcome.reason == TurnStopReason::Cancelled || self.runner.is_cancelled()
                        {
                            // The cancellation token is spent; rebuild the runner
                            // so the next prompt can run.
                            self.rebuild_runner();
                        }
                    }
                    Err(error) => {
                        self.state.last_exit_code = EXIT_ERROR;
                        if !self.state.turn_finished_seen {
                            self.state.finish_turn_with_error(&error.to_string());
                        }
                        self.rebuild_runner();
                    }
                }
            }
            Background::Compact { job_id, result } => {
                if self.active_job != Some(job_id) {
                    return;
                }
                self.active_job = None;
                let mark = self.state.transcript.len();
                self.drain_events();
                self.state.busy = false;
                self.state.cancelling = false;
                let cancelled = self.runner.is_cancelled();
                match result {
                    Ok(Some(_)) => {
                        // `ContextCompacted` already added the summary block.
                    }
                    Ok(None) => self
                        .state
                        .push_notice(NoticeKind::Info, "Nothing to compact yet"),
                    Err(error) => {
                        if cancelled || error.to_string().contains("cancelled") {
                            self.state
                                .push_notice(NoticeKind::Warning, "Compaction cancelled");
                        } else if !self.state.has_error_notice_since(mark) {
                            self.state.push_notice(
                                NoticeKind::Error,
                                format!("Compaction failed: {error}"),
                            );
                        }
                    }
                }
                if cancelled {
                    self.rebuild_runner();
                }
            }
        }
    }
}

/// Helper used by `run_tui` to report MCP startup outcomes on stderr before
/// entering the alternate screen (never on stdout while the TUI is active).
pub(crate) fn report_mcp_outcomes(runtime: &Runtime) {
    for outcome in &runtime.mcp_outcomes {
        match outcome {
            opencode_integrations::mcp::McpServerOutcome::Failed { name, error } => {
                eprintln!("warning: MCP server `{name}` was skipped: {error}");
            }
            opencode_integrations::mcp::McpServerOutcome::Disabled { name } => {
                eprintln!("note: MCP server `{name}` is disabled");
            }
            opencode_integrations::mcp::McpServerOutcome::Connected(_) => {}
        }
    }
}
