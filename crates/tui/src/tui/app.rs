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
//! * **background-shell completions** (T90) — the process-global
//!   [`opencode_core::background_shells::BackgroundShells`] completion broadcast
//!   wakes the host after a short debounce; if the currently displayed session
//!   is idle and still has a pending completion notice, the host starts a
//!   normal turn that delivers it (the TUI equivalent of the desktop
//!   `AppRuntime` auto-resume). `auto_resume = false` in the global config
//!   disables it at TUI startup. Inline `bash_wait`/`bash_kill` claims suppress
//!   it exactly as on the desktop, and the one-shot `run` CLI path never
//!   auto-resumes.
//!
//! Effects returned by [`crate::tui::state::AppState::handle_key`] are executed
//! here against the runtime: `runner.run_turn`, `runner.cancel`, `set_mode`,
//! session creation/switching, snapshot undo, compaction, model rebuilds and
//! `permission_engine.respond`.
//!
//! Background results are tagged with a monotonically increasing job id; a
//! cancelled or abandoned turn from a previous session can therefore never
//! overwrite the state of the session the user switched to.

use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{Event, EventStream};
use futures::StreamExt;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use opencode_core::agent::{AgentError, AgentRunner, CompactionResult, TurnOutcome};
use opencode_core::background_shells::{BackgroundShells, BACKGROUND_RESUME_DEBOUNCE};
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
    /// T90: a debounced background-shell completion for `session_id` (already
    /// filtered to this host's workspace by the listener). The handler checks
    /// the displayed session, idleness and pending notices before starting an
    /// auto-resume turn.
    ShellCompleted { session_id: Uuid },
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
    /// T90: background-shell completion listener task; aborted when the host
    /// is dropped so it never outlives the TUI.
    shell_listener: tokio::task::JoinHandle<()>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.shell_listener.abort();
    }
}

/// T90: read the top-level global `auto_resume` boolean from the raw config
/// file. Missing/unreadable/invalid values default to `true` (OpenCode
/// parity); only lines before the first `[table]` header are considered.
fn auto_resume_enabled(global_config: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(global_config) else {
        return true;
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != "auto_resume" {
            continue;
        }
        let value = value.split('#').next().unwrap_or("").trim();
        return match value {
            "false" => false,
            "true" => true,
            _ => true,
        };
    }
    true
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
        // T90: listen for background-shell completions in this workspace and
        // wake the host after the shared debounce window. The handler only
        // starts a turn when the displayed session is idle and a notice is
        // still pending; the listener is aborted when the host is dropped.
        let auto_resume = auto_resume_enabled(&runtime.loaded.paths.global_config);
        let mut completions = BackgroundShells::global().subscribe_completions();
        let shell_tx = bg_tx.clone();
        let shell_workspace = runtime.workspace_root.clone();
        let shell_listener = tokio::spawn(async move {
            loop {
                match completions.recv().await {
                    Ok(event) => {
                        if !auto_resume || event.workspace_root != shell_workspace {
                            continue;
                        }
                        let session_id = event.session_id;
                        let wake = shell_tx.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(BACKGROUND_RESUME_DEBOUNCE).await;
                            let _ = wake.send(Background::ShellCompleted { session_id });
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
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
            shell_listener,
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

    /// T90: start a normal turn that delivers pending background-shell
    /// completion notices to the currently displayed session, without a user
    /// prompt. The caller has already checked `!busy`, `!quitting`, the session
    /// id and that at least one notice is pending; the runner re-checks the
    /// notices at its first step boundary (and finishes with zero steps and no
    /// provider call if they disappeared in the meantime).
    fn start_auto_resume_turn(&mut self) {
        if self.state.busy || self.quitting {
            return;
        }
        if self.runner.is_cancelled() {
            self.rebuild_runner();
        }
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
            let result = runner.run_background_resume_turn().await;
            let _ = sender.send(Background::Turn { job_id, result });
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
            Background::ShellCompleted { session_id } => {
                // T90: debounced completion wake-up. Only the displayed session
                // can auto-resume in the single-session TUI, and only while it
                // is idle; inline bash_wait/bash_kill (or a user turn that
                // started during the debounce) already claimed the notice, so
                // the pending count is the final source of truth. Never retry
                // in a loop: a refused/idle-race attempt simply waits for the
                // next user turn or the next completion.
                if self.quitting || self.state.busy || session_id != self.session_id {
                    return;
                }
                if BackgroundShells::global().pending_notice_count(session_id) == 0 {
                    return;
                }
                self.start_auto_resume_turn();
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    use opencode_core::background_shells::{ShellCompletion, ShellEntry, ShellStatus};
    use opencode_core::mode::AgentMode;
    use opencode_integrations::config::ConfigPaths;
    use serde_json::{json, Value};
    use tempfile::TempDir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::tui::state::TranscriptEntry;

    fn sse(event: &str, data: Value) -> String {
        format!("event: {event}\ndata: {data}\n\n")
    }

    /// Minimal Anthropic SSE text answer (same frame contract as the desktop
    /// scripted provider; every request gets a valid one-step text turn).
    fn text_sse(text: &str) -> String {
        [
            sse(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": "msg_tui_test",
                        "type": "message",
                        "role": "assistant",
                        "model": "test-model",
                        "content": [],
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": {
                            "input_tokens": 12,
                            "cache_creation_input_tokens": 0,
                            "cache_read_input_tokens": 0,
                            "output_tokens": 1
                        }
                    }
                }),
            ),
            sse(
                "content_block_start",
                json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "text", "text": ""}
                }),
            ),
            sse(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "text_delta", "text": text}
                }),
            ),
            sse(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": 0}),
            ),
            sse(
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "end_turn", "stop_sequence": null},
                    "usage": {"output_tokens": 5}
                }),
            ),
            sse("message_stop", json!({"type": "message_stop"})),
        ]
        .concat()
    }

    /// Loopback Anthropic-compatible provider for TUI auto-resume tests. Title
    /// requests are answered immediately with a mock title and excluded from
    /// [`Self::turn_requests`].
    struct MockAnthropic {
        base_url: String,
        requests: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl MockAnthropic {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind mock provider");
            let address = listener.local_addr().expect("mock provider address");
            let requests = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&requests);
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let recorded = Arc::clone(&recorded);
                    tokio::spawn(async move {
                        let mut buffer: Vec<u8> = Vec::new();
                        let mut scratch = [0u8; 4096];
                        let body_start = loop {
                            if let Some(position) =
                                buffer.windows(4).position(|window| window == b"\r\n\r\n")
                            {
                                break position + 4;
                            }
                            if buffer.len() > 512 * 1024 {
                                return;
                            }
                            let Ok(read) = stream.read(&mut scratch).await else {
                                return;
                            };
                            if read == 0 {
                                return;
                            }
                            buffer.extend_from_slice(&scratch[..read]);
                        };
                        let head = String::from_utf8_lossy(&buffer[..body_start]).into_owned();
                        let content_length: usize = head
                            .lines()
                            .find_map(|line| {
                                let (name, value) = line.split_once(':')?;
                                if name.eq_ignore_ascii_case("content-length") {
                                    value.trim().parse().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        let mut body = buffer[body_start..].to_vec();
                        while body.len() < content_length {
                            let Ok(read) = stream.read(&mut scratch).await else {
                                return;
                            };
                            if read == 0 {
                                break;
                            }
                            body.extend_from_slice(&scratch[..read]);
                        }
                        body.truncate(content_length);
                        let body = String::from_utf8_lossy(&body).into_owned();
                        if let Ok(mut guard) = recorded.lock() {
                            guard.push(body.clone());
                        }
                        let payload = if body.contains("You create short titles") {
                            text_sse("Mock TUI title")
                        } else {
                            text_sse("TUI auto response")
                        };
                        let head = format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                            payload.len()
                        );
                        let _ = stream.write_all(head.as_bytes()).await;
                        let _ = stream.write_all(payload.as_bytes()).await;
                        let _ = stream.flush().await;
                        let _ = stream.shutdown().await;
                    });
                }
            });
            Self {
                base_url: format!("http://{address}"),
                requests,
                task,
            }
        }

        fn turn_requests(&self) -> Vec<String> {
            self.requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .filter(|body| !body.contains("You create short titles"))
                .cloned()
                .collect()
        }

        fn shutdown(self) {
            self.task.abort();
        }
    }

    struct TuiFixture {
        _root: TempDir,
        workspace: PathBuf,
        paths: ConfigPaths,
        state_root: PathBuf,
    }

    impl TuiFixture {
        fn new(base_url: &str) -> Self {
            let root = TempDir::new().expect("temp root");
            let workspace = root.path().join("workspace");
            let config_home = root.path().join("config-home");
            let data_home = root.path().join("data-home");
            let state_root = root.path().join("state-home");
            for dir in [&workspace, &config_home, &data_home, &state_root] {
                std::fs::create_dir_all(dir).expect("create temp dir");
            }
            let base = base_url.trim_end_matches('/');
            let models_path = root.path().join("models.toml");
            std::fs::write(
                &models_path,
                format!(
                    "[[providers]]\n\
                     id = \"anthropic\"\n\
                     kind = \"anthropic\"\n\
                     base_url = \"{base}\"\n\
                     api_key_env = \"TRUONGCODE_TUI_AUTO_RESUME_TEST_KEY\"\n\n\
                     [[models]]\n\
                     id = \"test-model\"\n\
                     provider = \"anthropic\"\n\
                     context_window = 200000\n\
                     max_output = 16384\n\
                     input_cost_per_mtok = 1.0\n\
                     output_cost_per_mtok = 2.0\n"
                ),
            )
            .expect("write models.toml");
            std::fs::write(
                workspace.join("opencode.toml"),
                "default_model = \"test-model\"\n\n\
                 [agents.build]\n\
                 model = \"test-model\"\n\n\
                 [agents.plan]\n\
                 model = \"test-model\"\n\n\
                 [agents.explore]\n\
                 model = \"test-model\"\n",
            )
            .expect("write opencode.toml");
            let paths = ConfigPaths::from_roots(&config_home, &data_home, &workspace)
                .with_model_catalog(&models_path);
            paths
                .auth_store()
                .save_api_key("anthropic", "tui-test-key")
                .expect("seed temp auth");
            Self {
                _root: root,
                workspace,
                paths,
                state_root,
            }
        }

        fn options(&self) -> TuiOptions {
            TuiOptions::new(&self.workspace)
                .with_mode(AgentMode::Build)
                .with_paths(self.paths.clone())
                .with_state_root(&self.state_root)
        }
    }

    async fn test_host(fixture: &TuiFixture) -> Host {
        let runtime = Runtime::build(fixture.options().runtime_options())
            .await
            .expect("build TUI runtime");
        Host::new(runtime, fixture.options()).expect("build TUI host")
    }

    fn finish_shell(host: &Host, output: &str, claim_first: bool) -> Arc<ShellEntry> {
        let entry = Arc::new(ShellEntry::new(
            host.session_id,
            host.runtime.workspace_root.clone(),
            "printf 'TUI_AUTO_DONE\\n'",
            Some(1234),
        ));
        BackgroundShells::global()
            .register(Arc::clone(&entry))
            .expect("register shell");
        if claim_first {
            // Exactly what inline `bash_wait` / `bash_kill` do when they return
            // the final result to the model.
            assert!(entry.claim_notice());
        }
        entry.append_output(output.as_bytes());
        entry.finish(ShellCompletion {
            status: ShellStatus::Exited,
            exit_code: Some(0),
            signal: None,
            completed_at: opencode_core::now_millis().max(entry.started_at() + 1),
        });
        entry
    }

    #[test]
    fn auto_resume_enabled_reads_only_the_top_level_global_key() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("config.toml");
        assert!(auto_resume_enabled(&path), "missing config defaults to ON");
        std::fs::write(&path, "[permissions]\nshell = \"allow\"\n").expect("write");
        assert!(auto_resume_enabled(&path), "absent key defaults to ON");
        std::fs::write(
            &path,
            "auto_resume = false\n[permissions]\nshell = \"allow\"\n",
        )
        .expect("write");
        assert!(
            !auto_resume_enabled(&path),
            "explicit false disables TUI auto-resume"
        );
        std::fs::write(&path, "auto_resume = true\n").expect("write");
        assert!(auto_resume_enabled(&path));
        std::fs::write(&path, "  auto_resume = false  # desktop preference\n").expect("write");
        assert!(!auto_resume_enabled(&path), "comments are tolerated");
        std::fs::write(&path, "[background]\nauto_resume = false\n").expect("write");
        assert!(
            auto_resume_enabled(&path),
            "a nested table key is not the top-level auto_resume preference"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_auto_resumes_the_idle_displayed_session_when_a_background_shell_finishes() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;

        // A shell owned by the displayed session exits while the TUI is idle.
        let entry = finish_shell(&host, "TUI_AUTO_DONE\n", false);
        assert_eq!(
            BackgroundShells::global().pending_notice_count(session_id),
            1
        );

        // The completion listener debounces, then wakes the host through the
        // normal background channel.
        let wake = tokio::time::timeout(Duration::from_secs(3), host.bg_rx.recv())
            .await
            .expect("debounced shell completion wake-up")
            .expect("background message");
        assert!(
            matches!(wake, Background::ShellCompleted { session_id: id } if id == session_id),
            "expected a ShellCompleted wake-up"
        );
        assert!(
            !host.state.busy,
            "the TUI is idle before the wake-up is handled"
        );
        host.handle_background(wake).await;
        assert!(host.state.busy, "the auto-resume turn started on the host");

        // The auto turn finishes like any other TUI turn.
        let turn_message = tokio::time::timeout(Duration::from_secs(10), host.bg_rx.recv())
            .await
            .expect("auto-resume turn result")
            .expect("background turn message");
        let (job_id, result) = match turn_message {
            Background::Turn { job_id, result } => (job_id, result),
            _ => panic!("expected a turn result"),
        };
        let outcome = result.expect("auto-resume turn succeeds");
        assert_eq!(outcome.reason, TurnStopReason::Completed);
        assert_eq!(outcome.steps, 1, "one provider step answers the notice");
        assert_eq!(outcome.final_text.as_deref(), Some("TUI auto response"));
        host.handle_background(Background::Turn {
            job_id,
            result: Ok(outcome),
        })
        .await;
        assert!(
            !host.state.busy,
            "the TUI is idle again after the auto turn"
        );

        // Transcript: synthetic notice + model answer, through the same
        // SteerInjected/TextDelta/TurnFinished reducer as a user turn.
        assert!(
            host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::User { text } if text.contains("TUI_AUTO_DONE") && text.contains("<background-result")
            )),
            "the synthetic completion notice is shown in the TUI transcript: {:?}",
            host.state.transcript
        );
        assert!(
            host.state.transcript.iter().any(|entry| matches!(
                entry,
                TranscriptEntry::Assistant { text, .. } if text.contains("TUI auto response")
            )),
            "the auto turn's assistant answer is shown in the TUI transcript"
        );
        let turn_requests = provider.turn_requests();
        assert_eq!(
            turn_requests.len(),
            1,
            "exactly one auto-resume turn request"
        );
        assert!(turn_requests[0].contains("<background-result"));
        assert!(turn_requests[0].contains("TUI_AUTO_DONE"));
        assert_eq!(
            BackgroundShells::global().pending_notice_count(session_id),
            0,
            "the notice was claimed exactly once"
        );
        assert_eq!(entry.status(), ShellStatus::Exited);
        BackgroundShells::global()
            .shutdown_session(session_id, Duration::from_millis(200))
            .await;
        drop(host);
        provider.shutdown();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tui_inline_claim_and_busy_sessions_do_not_auto_resume() {
        let provider = MockAnthropic::start().await;
        let fixture = TuiFixture::new(&provider.base_url);
        let mut host = test_host(&fixture).await;
        let session_id = host.session_id;

        // 1. A notice already claimed inline (bash_wait / bash_kill) must not
        // start a turn even though the completion event still wakes the host.
        let _claimed = finish_shell(&host, "CLAIMED_INLINE\n", true);
        let wake = tokio::time::timeout(Duration::from_secs(3), host.bg_rx.recv())
            .await
            .expect("completion wake-up")
            .expect("background message");
        host.handle_background(wake).await;
        tokio::time::sleep(BACKGROUND_RESUME_DEBOUNCE * 3).await;
        assert!(!host.state.busy, "a claimed notice must not start a turn");
        assert!(
            provider.turn_requests().is_empty(),
            "a claimed notice must not call the provider"
        );

        // 2. A busy TUI (user turn / compaction in progress) never starts an
        // auto-resume turn; the pending notice stays for the next user turn.
        host.state.busy = true;
        let pending = finish_shell(&host, "BUSY_PENDING\n", false);
        let wake = tokio::time::timeout(Duration::from_secs(3), host.bg_rx.recv())
            .await
            .expect("completion wake-up while busy")
            .expect("background message");
        host.handle_background(wake).await;
        tokio::time::sleep(BACKGROUND_RESUME_DEBOUNCE * 3).await;
        assert!(provider.turn_requests().is_empty());
        assert_eq!(
            BackgroundShells::global().pending_notice_count(session_id),
            1,
            "the busy TUI leaves the notice pending: {}",
            pending.id()
        );
        assert!(host.state.busy, "the host stayed busy and started nothing");
        BackgroundShells::global()
            .shutdown_session(session_id, Duration::from_millis(200))
            .await;
        drop(host);
        provider.shutdown();
    }
}
