//! Running tabs in the same full-screen terminal. Only primary prompt turns
//! can leave the foreground. Keep their runner, cancellation token and exact
//! broker queues together. Inactive transcripts are released on completion.
use super::{
    local_commands::VariantDefaults, tab_host::load_checked_tab, AgentMode, Background, Effect,
    Host, NoticeKind, SessionRecord, Uuid,
};
use crate::tui::tabs::{Activity, RunState};
use std::{mem, sync::Arc};

pub(super) const BLOCKED: &str =
    "Finish running tabs before changing projects, models or saved chats.";
const INVALID: &str = "The chat or project changed. No tabs were switched.";
const UNSAFE: &str = "Finish the current action or answer its prompt before changing tabs.";
const LIMIT: usize = 4;

impl Host {
    /// A peer shares the project services and snapshot manager. Don't replace
    /// either service, or edit a hidden chat's saved identity, while it runs.
    pub(super) fn handle_live_navigation(&mut self, effect: &Effect) -> bool {
        let in_use = !self.live_tabs.is_empty();
        let result = match *effect {
            Effect::NewSession if self.active_job.is_some() => self.change_live_tab(None),
            Effect::LoadSession(id) if self.active_job.is_some() || in_use => self
                .runtime
                .repository
                .get_session(id)
                .ok()
                .flatten()
                .ok_or(INVALID)
                .and_then(|row| self.change_live_tab(Some(&row))),
            Effect::DeleteSession { id }
            | Effect::SetSessionArchived { id, .. }
            | Effect::RenameSession { id, .. }
                if in_use && (id == self.session_id || self.live_tabs.contains_key(&id)) =>
            {
                Err(BLOCKED)
            }
            Effect::Workspace { .. }
            | Effect::ChangeDirectory { .. }
            | Effect::Undo
            | Effect::Redo
            | Effect::ConnectModel(_)
            | Effect::SaveCredentials(_)
            | Effect::ToggleMcp(_)
            | Effect::SwitchModel(_)
            | Effect::ApplyModelEffort(_)
            | Effect::CycleModel { .. }
            | Effect::CycleFavorite { .. }
            | Effect::SetAgent(_)
                if in_use =>
            {
                Err(BLOCKED)
            }
            _ => return false,
        };
        if let Err(message) = result {
            self.state.push_notice(NoticeKind::Warning, message);
        }
        true
    }

    pub(super) fn check_tab_origin(&self, id: Uuid) -> Result<(), &'static str> {
        if self.session_id != id
            || self.state.session_id != Some(id)
            || !self.state.overlay.is_none()
            || !self.state.tab_switch_ready()
            || self.terminal_action.is_some()
            || self.active_preview.is_some()
            || self.active_clipboard.is_some()
            || self.active_excerpt.is_some()
            || self.job_review.is_some()
            || self.worker_review.is_some()
            || self.subtask.is_some()
            || self.quitting
        {
            return Err(UNSAFE);
        }
        match (self.active_job, &self.turn_runner) {
            (None, None) if self.state.tab_idle() => {
                if self.state.worker_parent.is_none() {
                    self.check_workspace_owner(id).map_err(|_| INVALID)?;
                } else if !self.workspace_identity_matches() {
                    return Err(INVALID);
                }
            }
            (Some(job), Some(runner))
                if self.state.live_tab_job == Some(job)
                    && self.state.busy
                    && !runner.is_cancelled()
                    && self.options.mini_replay.is_none()
                    && !self.options.mini_scrollback
                    && runner.config().session_id == id
                    && runner.mode() == self.state.mode
                    && self.same_tab_route(runner)
                    && self.prompt_owner(id).is_some_and(|row| {
                        self.live_owner_matches(&row)
                            && self.state.tabs.find(id).is_some_and(|tab| tab.owns(&row))
                    }) => {}
            _ => return Err(UNSAFE),
        }
        Ok(())
    }

    fn primary_tab_target(&self, row: &SessionRecord) -> bool {
        row.model_id == self.runtime.model.id && self.navigable_tab(row)
    }

    pub(super) fn live_tab_target(&self, row: &SessionRecord) -> bool {
        row.parent_id.is_none()
            && row.workspace_path == self.runtime.workspace_key
            && matches!(row.mode, AgentMode::Build | AgentMode::Plan)
    }

    // The idle legacy path has no primary profile parameter. It can only
    // attach to a default agent while other chats share project services.
    fn navigable_tab(&self, row: &SessionRecord) -> bool {
        self.live_tab_target(row)
            && matches!(self.runtime.repository.get_session_agent(row.id), Ok(None))
    }

    pub(super) fn idle_tab_target(&self, row: &SessionRecord) -> bool {
        !self.live_tabs.contains_key(&row.id) && self.primary_tab_target(row)
    }

    pub(super) fn tab_owner_matches(&self, row: &SessionRecord) -> bool {
        self.active_agent.is_none() && self.live_owner_matches(row)
    }

    pub(super) fn same_tab_route(&self, runner: &super::AgentRunner) -> bool {
        let current = self.runner.config();
        let active = runner.config();
        active.model == current.model
            && Arc::ptr_eq(&active.provider, &current.provider)
            && Arc::ptr_eq(&active.permission_requester, &current.permission_requester)
    }

    pub(super) fn live_owner_matches(&self, row: &SessionRecord) -> bool {
        self.live_tab_target(row) && self.foreground_owner_matches(row)
    }

    // An idle foreground composer can also belong to Explore. Switching a
    // live chat keeps its stricter Build/Plan requirement above.
    pub(super) fn foreground_owner_matches(&self, row: &SessionRecord) -> bool {
        let config = self.runner.config();
        let route = match self.active_agent.as_deref() {
            None => {
                config.model == self.runtime.model
                    && Arc::ptr_eq(&config.provider, &self.runtime.provider)
                    && Arc::ptr_eq(
                        &config.permission_requester,
                        &self.runtime.permission_requester,
                    )
            }
            Some(name) => self
                .runtime
                .custom_primary_agent(name)
                .is_some_and(|entry| {
                    self.runtime.exact_primary_model(name) == Some(&config.model)
                        && Arc::ptr_eq(&config.provider, &entry.provider)
                        && self.state.displayed_model() == entry.model.id
                }),
        };
        route
            && self.session_id == row.id
            && self.state.session_id == Some(row.id)
            && self.state.worker_parent.is_none()
            && self.active_agent == self.state.active_agent
            && matches!(self.runtime.repository.get_session_agent(row.id), Ok(agent) if agent == self.active_agent)
            && self.runner.config().session_id == row.id
            && self.runner.config().workspace_root == self.runtime.workspace_root
            && self.state.mode == row.mode
            && self.runner.mode() == row.mode
            && self.state.model_id == row.model_id
            && row.model_id == self.runtime.model.id
            && row.parent_id.is_none()
            && row.workspace_path == self.runtime.workspace_key
            && self.workspace_identity_matches()
    }

    pub(super) fn new_tab_runtime(&self, mode: AgentMode) -> Result<super::Runtime, &'static str> {
        if self.live_tabs.len() >= LIMIT - 1 {
            return Err(
                "Four chats are open for live work. Return to one or wait for it to finish.",
            );
        }
        self.replacement_tab_runtime(mode)
    }

    // A queued handoff reuses its existing tab slot. The capacity check
    // in new_tab_runtime still runs before a new Host can be constructed.
    pub(super) fn replacement_tab_runtime(
        &self,
        mode: AgentMode,
    ) -> Result<super::Runtime, &'static str> {
        let mut runtime = self.runtime.for_terminal_tab(mode).map_err(|_| INVALID)?;
        // A temporary override (including Persistent) belongs to the current
        // chat. Match restore_variant on normal idle navigation.
        match self.variant_base {
            Some(VariantDefaults::Temporary {
                runtime: effort,
                config,
                explicit,
            }) => {
                runtime.reasoning_effort = effort;
                runtime.loaded.config.reasoning_effort = config;
                runtime.explicit_variant = explicit;
            }
            Some(VariantDefaults::Saved { explicit }) => runtime.explicit_variant = explicit,
            None => {}
        }
        Ok(runtime)
    }

    pub(super) fn new_tab_host(
        &self,
        target: Option<&SessionRecord>,
    ) -> Result<Box<Self>, &'static str> {
        let (mode, agent) = match target {
            Some(row) => (
                row.mode,
                self.runtime
                    .repository
                    .get_session_agent(row.id)
                    .map_err(|_| INVALID)?,
            ),
            None => self.runtime.fresh_chat_profile(self.state.mode)?,
        };
        let mut runtime = if self.active_job.is_some() {
            self.new_tab_runtime(mode)?
        } else {
            self.replacement_tab_runtime(mode)?
        };
        let mut options = self.options.clone();
        if let Some(row) = target.filter(|row| row.model_id != self.runtime.model.id) {
            runtime = runtime.select_tab_model(&row.model_id)?;
            options = options.with_model(row.model_id.clone());
        }
        options.mode = mode;
        if let Some(name) = agent.as_deref() {
            // An unavailable override can normally fall back to Automatic.
            // Switching while another chat runs must keep the exact profile.
            if runtime.custom_primary_agent(name).is_none()
                || runtime.exact_primary_model(name).is_none()
                || !runtime.handoff_settings_current()
            {
                return Err("This chat's agent or model changed. Reload before opening it.");
            }
        }
        let host = Host::open(runtime, options, target.cloned(), agent)
            .map_err(|_| "Could not open a second chat. The original turn is still running.")?;
        Ok(Box::new(host))
    }

    pub(super) fn change_live_tab(
        &mut self,
        target: Option<&SessionRecord>,
    ) -> Result<(), &'static str> {
        let previous = self.session_id;
        self.check_tab_origin(previous)?;
        let parking = self.active_job.is_some();
        if self.state.worker_parent.is_some()
            || self.active_agent != self.state.active_agent
            || self.options.mini_replay.is_some()
            || self.options.mini_scrollback
        {
            return Err(UNSAFE);
        }
        let repo = self.runtime.repository.clone();
        if let Some(row) = target {
            if row.id == previous {
                return Ok(());
            }
            if !self.live_tab_target(row)
                || self
                    .state
                    .tabs
                    .find(row.id)
                    .is_some_and(|tab| !tab.owns(row))
            {
                return Err(BLOCKED);
            }
        }
        let resumed = target.is_some_and(|row| self.live_tabs.contains_key(&row.id));
        let (mut next, row) = if let Some(row) = target.filter(|_| resumed) {
            let peer = self.live_tabs.get(&row.id).ok_or(INVALID)?;
            // Reject replaced rows before detaching the existing broker. The
            // selected chat can be awaiting a decision, so do not use its
            // outgoing-tab prompt guard for this incoming check.
            if !peer.live_owner_matches(row)
                || peer.active_job.is_none()
                || peer.active_job != peer.state.live_tab_job
                || !peer.live_tabs.is_empty()
                || !self.state.tabs.find(row.id).is_some_and(|t| t.owns(row))
            {
                return Err(INVALID);
            }
            let (_, row) = load_checked_tab(&repo, row, |_| Ok(()))?;
            (self.live_tabs.remove(&row.id).ok_or(INVALID)?, row)
        } else {
            if !parking && (self.live_tabs.is_empty() || target.is_none()) {
                return Err(INVALID);
            }
            let (next, row) = if let Some(saved) = target {
                load_checked_tab(&repo, saved, |row| self.new_tab_host(Some(row)))?
            } else {
                let next = self.new_tab_host(None)?;
                let row = repo
                    .get_session(next.session_id)
                    .ok()
                    .flatten()
                    .ok_or(INVALID)?;
                (next, row)
            };
            if !next.live_owner_matches(&row) || !self.workspace_identity_matches() {
                return Err(INVALID);
            }
            (next, row)
        };

        // All identity checks precede the exchange. Do not run a fallible
        // operation after taking ownership of a hidden turn.
        self.remember_tab_update();
        self.file_index.cancel();
        self.state.file_menu.reset();
        self.state.leave_tab();
        self.state
            .followups
            .transfer_paused(parking.then_some(previous), &mut next.state.followups);
        // An old screen's completion must not follow its host across a
        // switch. Keep the request IDs so existing prompts stay quiet.
        self.bells.hidden.clear();
        next.bells.hidden.clear();
        self.state.prompt_images = None;
        next.state.prompt_images = None;
        self.checkout_owner = Arc::new(());
        next.checkout_owner = Arc::new(());
        next.handoff_wait = None;
        for peer in self.live_tabs.values_mut() {
            peer.handoff_wait = None;
        }
        // Draining a parked tab batches its events. Those arrival times
        // cannot establish a live generation rate.
        self.state.usage.clear_rate();
        next.state.usage.clear_rate();
        self.state.exchange_tab_ui(&mut next.state);
        mem::swap(&mut self.workspaces, &mut next.workspaces);
        mem::swap(&mut self.live_tabs, &mut next.live_tabs);
        mem::swap(self, &mut next);
        self.state.tabs.running.remove(&row.id);
        self.state.session_title.clone_from(&row.title);
        self.state.enter_tab(&row);
        self.state.reset_interrupt();
        self.state.leader_at = None;
        self.state.suppress_repeat = true;
        self.state.scrollbar_input = None;
        if parking {
            self.state.tabs.running.insert(previous, next.activity());
            self.live_tabs.insert(previous, next);
        }
        Ok(())
    }

    pub(super) fn activity(&self) -> Activity {
        // Permission takes precedence if multiple channels are pending.
        // A private request exposes only the existing general input signal.
        let state = if self.state.pending_permission.is_some() {
            RunState::Permission
        } else if self.state.pending_question.is_some() {
            RunState::Question
        } else if self.state.pending_secret.is_some() {
            RunState::Input
        } else {
            RunState::Running
        };
        Activity {
            state,
            queued: self.state.queued().map_or(0, |prompts| prompts.len()),
        }
    }

    /// A hidden host never responds to commands or starts an automatic
    /// background shell resume. The foreground receives those notices too.
    async fn poll_hidden_turn(&mut self) {
        // Leave time for keyboard and other hosts even under a sustained stream.
        // Always process SessionCreated before a child's question or secret.
        for _ in 0..512 {
            use tokio::sync::broadcast::error::TryRecvError;
            match self.events.try_recv() {
                Ok(event) => self.handle_agent_event(event),
                Err(TryRecvError::Lagged(count)) => self.missed_events(count),
                Err(TryRecvError::Closed | TryRecvError::Empty) => break,
            }
        }
        if !self.events.is_empty() {
            return;
        }
        while let Ok(event) = self.question_rx.try_recv() {
            self.handle_question_event(event);
        }
        while let Ok(event) = self.secret_rx.try_recv() {
            self.handle_secret_event(event);
        }
        while let Ok(message) = self.bg_rx.try_recv() {
            if matches!(message, Background::Turn { .. }) {
                self.handle_background(message).await;
            }
        }
    }

    pub(super) async fn poll_live_tabs(&mut self) -> bool {
        let mut dirty = false;
        let validate = self
            .live_checked
            .is_none_or(|last| last.elapsed() >= std::time::Duration::from_secs(1));
        if validate {
            self.live_checked = Some(std::time::Instant::now());
        }
        for id in self.live_tabs.keys().copied().collect::<Vec<_>>() {
            let Some(peer) = self.live_tabs.get_mut(&id) else {
                continue;
            };
            if validate {
                let current = peer
                    .runtime
                    .repository
                    .get_session(id)
                    .ok()
                    .flatten()
                    .filter(|row| {
                        peer.live_owner_matches(row)
                            && self.state.tabs.find(id).is_some_and(|tab| tab.owns(row))
                    });
                let Some(row) = current else {
                    peer.cancel_active_work();
                    // Retain outstanding instructions without transferring
                    // authority to any future occupant of this chat ID.
                    peer.state
                        .followups
                        .transfer_direct(None, &mut self.state.followups);
                    self.live_tabs.remove(&id);
                    self.state.tabs.running.remove(&id);
                    self.state.push_notice(
                        NoticeKind::Warning,
                        "Stopped a hidden turn because its project or chat changed.",
                    );
                    dirty = true;
                    continue;
                };
                if peer.state.session_title != row.title {
                    peer.state.session_title.clone_from(&row.title);
                }
                if self
                    .state
                    .tabs
                    .find(id)
                    .is_some_and(|tab| tab.title != crate::tui::tabs::title_text(&row.title))
                {
                    self.state.tabs.rename(&row);
                    dirty = true;
                }
            }
            // exchange_tab_ui keeps preferences with the visible screen.
            // Settle using its current opt-in, never the parked host's copy.
            peer.state.view.terminal_status = self.state.view.terminal_status;
            peer.state.view.desktop_alerts = self.state.view.desktop_alerts;
            peer.poll_hidden_turn().await;
            // A title can arrive in the same batch as the final event,
            // before the next periodic owner check or even peer removal.
            if self.state.tabs.find(id).is_some_and(|tab| {
                tab.title != crate::tui::tabs::title_text(&peer.state.session_title)
            }) {
                if let Ok(Some(row)) = peer.runtime.repository.get_session(id) {
                    if peer.live_owner_matches(&row) {
                        self.state.tabs.rename(&row);
                        dirty = true;
                    }
                }
            }
            let activity = peer.activity();
            // Answering a new question or permission requires visiting the
            // tab. Never leave the source waiting for itself during a switch.
            if activity.waiting() || activity.queued != 0 {
                peer.handoff_wait = None;
            }
            let done = peer.active_job.is_none();
            let old = self.state.tabs.running.get(&id);
            let needs_input = activity.waiting() && !old.is_some_and(|old| old.waiting());
            if !done && old == Some(&activity) {
                continue;
            }
            let stopped = done && peer.state.last_exit_code != 0;
            if done {
                self.state.tabs.settle_hidden_turn(
                    id,
                    peer.state.last_exit_code == crate::runtime::EXIT_ERROR,
                );
                if peer.session_id == id {
                    let results = self.state.view.terminal_status
                        == crate::tui::display::TerminalStatus::Results;
                    let alerts = self.state.view.desktop_alerts;
                    let mut pulse = peer.take_local_signal(
                        self.state.view.bell != crate::tui::display::Bell::Off,
                        alerts,
                    );
                    if let Some((row, result)) = peer.take_program_result(results || alerts) {
                        pulse.alert = pulse.alert.max(Self::record_result(
                            &mut self.state.tabs,
                            true,
                            &row,
                            result,
                            results,
                            alerts,
                        ));
                    }
                    if pulse.ring || pulse.alert.is_some() {
                        self.bells.hidden.push((id, pulse));
                    }
                }
                peer.state
                    .followups
                    .transfer_paused(None, &mut self.state.followups);
                self.state.tabs.running.remove(&id);
                if peer.session_id == id {
                    if let Some(mut banner) = peer.state.failure.take() {
                        banner.keep_origin_only();
                        if banner.matches(&self.state) {
                            self.state.failure = Some(banner);
                        }
                    }
                }
                self.live_tabs.remove(&id);
            } else {
                self.state.tabs.running.insert(id, activity);
                if needs_input {
                    self.state.tabs.mark_unread(id);
                }
            }
            if done || needs_input {
                if let Some(position) = self.state.tabs.open.iter().position(|tab| tab.id == id) {
                    let number = position + 1;
                    let action = self.state.live_tab_key(number);
                    let message = if stopped {
                        "stopped"
                    } else if done {
                        "finished"
                    } else {
                        "needs input"
                    };
                    self.state.push_notice(
                        NoticeKind::Info,
                        format!("Tab {number} {message} · {action} to open"),
                    );
                }
            }
            dirty = true;
        }
        dirty
    }

    pub(super) fn cancel_live_tabs(&mut self) {
        for peer in self.live_tabs.values_mut() {
            peer.quitting = true;
            peer.cancel_active_work();
        }
        self.live_tabs.clear();
        self.state.tabs.running.clear();
    }
}
