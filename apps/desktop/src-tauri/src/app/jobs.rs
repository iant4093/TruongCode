//! Explicit desktop review of the selected chat's background shell registry.
//! A permission decision only authorizes its reviewed set and display generation.
//! Reads never consume the completion notice or follow a stored path.
use super::{
    AgentMode, AgentRunner, AppRuntime, BackgroundShells, Inner, PermissionAction,
    PermissionDecision, PermissionEffect, PermissionRequest, Runtime, DEFAULT_AGENT_ID,
};
use opencode_core::background_shells::{is_valid_shell_id, KillReason, ShellEntry};
use serde::Serialize;
use std::sync::Arc;
use uuid::Uuid;

const STALE: &str = "This chat or job changed. Refresh background jobs.";
const UNAVAILABLE: &str = "Background jobs require a primary Build chat with shell access.";
const DENIED: &str = "Shell access was denied. No action taken.";

#[derive(Serialize)]
pub(crate) struct JobRow {
    pub id: String,
    pub notification_id: Uuid,
    pub status: &'static str,
    pub stopping: bool,
    pub elapsed_ms: i64,
}

#[derive(Serialize)]
pub(crate) struct JobOutput {
    pub job: JobRow,
    pub lines: Vec<String>,
    pub clipped: bool,
}

fn row(entry: &ShellEntry) -> JobRow {
    let completion = entry.completion();
    let status = completion.as_ref().map_or(
        opencode_core::background_shells::ShellStatus::Running,
        |done| done.status,
    );
    let end = completion.map_or_else(opencode_core::now_millis, |done| done.completed_at);
    JobRow {
        id: entry.id().to_owned(),
        notification_id: entry.notification_id(),
        status: status.as_str(),
        stopping: status.is_running() && entry.kill_reason().is_some(),
        elapsed_ms: end.saturating_sub(entry.started_at()).max(0),
    }
}

/// Both the displayed chat and an optional running turn own a permission
/// engine. Never let a broader one override a denial or bypass a question.
struct Owner {
    session: Uuid,
    created: i64,
    display: Arc<Runtime>,
    runner: Arc<AgentRunner>,
    live: Option<(Uuid, Arc<Runtime>)>,
    stop: bool,
}

fn eligible(runtime: &Runtime, runner: &AgentRunner, session: Uuid, stop: bool) -> bool {
    let config = runner.config();
    let exposes = |name: &str| {
        config.tools.iter().any(|tool| {
            tool.name() == name
                && !tool.is_read_only()
                && tool.permission_action() == Some(PermissionAction::Shell)
        })
    };
    !runner.is_cancelled()
        && runner.mode() == AgentMode::Build
        && config.session_id == session
        && config.workspace_root == runtime.workspace_root
        && Arc::ptr_eq(&config.permission_requester, &runtime.permission_requester)
        && exposes("bash_output")
        && (!stop || exposes("bash_kill"))
}

impl Owner {
    fn capture(state: &Inner, id: Uuid, workspace: &str, stop: bool) -> Result<Self, &'static str> {
        let display = state.runtime.as_ref().ok_or(STALE)?;
        let runner = state.runner.as_ref().ok_or(UNAVAILABLE)?;
        let session = state.session.as_ref().ok_or(STALE)?;
        if state.retired
            || state.transitioning
            || state.display_switching
            || state.pending_new_session
            || state.pending_turns.contains(&id)
            || state.user_shell.is_some()
            || session.id != id
            || display.workspace_key != workspace
            || session.workspace_path != workspace
        {
            return Err(STALE);
        }
        if session.parent_id.is_some()
            || state.mode != AgentMode::Build
            || session.mode != AgentMode::Build
            || state.agent != DEFAULT_AGENT_ID
            || !eligible(display, runner, id, stop)
        {
            return Err(UNAVAILABLE);
        }
        let live = if let Some(turn) = state.running.get(&id) {
            if turn.command_parent.is_some()
                || turn.session_id != id
                || turn.runtime.workspace_key != workspace
                || turn.runner.config().model != runner.config().model
                || !eligible(&turn.runtime, &turn.runner, id, stop)
            {
                return Err(UNAVAILABLE);
            }
            Some((turn.id, Arc::clone(&turn.runtime)))
        } else {
            None
        };
        Ok(Self {
            session: id,
            created: session.created_at,
            display: Arc::clone(display),
            runner: Arc::clone(runner),
            live,
            stop,
        })
    }

    fn current(&self, state: &Inner) -> Result<(), &'static str> {
        let active = Self::capture(state, self.session, &self.display.workspace_key, self.stop)?;
        if active.created != self.created
            || !Arc::ptr_eq(&active.display, &self.display)
            || !Arc::ptr_eq(&active.runner, &self.runner)
            || active.live.as_ref().map(|(id, _)| id) != self.live.as_ref().map(|(id, _)| id)
        {
            return Err(STALE);
        }
        Ok(())
    }

    fn check_saved(&self) -> Result<(), &'static str> {
        let repository = &self.display.repository;
        let session = repository
            .get_session(self.session)
            .map_err(|_| STALE)?
            .ok_or(STALE)?;
        if session.parent_id.is_some()
            || session.mode != AgentMode::Build
            || session.created_at != self.created
            || session.workspace_path != self.display.workspace_key
            || session.model_id != self.runner.config().model.id
            || repository
                .get_session_agent(self.session)
                .map_err(|_| STALE)?
                .is_some()
        {
            return Err(STALE);
        }
        Ok(())
    }

    fn lookup(&self, id: &str, notification: Uuid) -> Result<Arc<ShellEntry>, &'static str> {
        if !is_valid_shell_id(id) {
            return Err(STALE);
        }
        BackgroundShells::global()
            .find(self.session, &self.display.workspace_root, id)
            .filter(|entry| {
                entry.session_id() == self.session
                    && entry.notification_id() == notification
                    && !entry.notice_claimed()
            })
            .ok_or(STALE)
    }

    fn authority(&self, target: &str) -> Result<&Runtime, &'static str> {
        let effect = |runtime: &Runtime| {
            runtime
                .permission_engine
                .evaluate(PermissionAction::Shell, target)
        };
        let primary = effect(&self.display);
        if primary == PermissionEffect::Deny {
            return Err(DENIED);
        }
        if let Some((_, live)) = &self.live {
            match effect(live) {
                PermissionEffect::Deny => return Err(DENIED),
                PermissionEffect::Ask if primary == PermissionEffect::Allow => return Ok(live),
                _ => {}
            }
        }
        Ok(&self.display)
    }

    async fn authorize(&self, app: &AppRuntime, targets: &[String]) -> Result<(), &'static str> {
        self.check_saved()?;
        // Avoid presenting a partial set of prompts if any row is forbidden.
        for target in targets {
            self.authority(target)?;
        }
        for target in targets {
            self.current(&*app.inner.lock().await)?;
            let request = PermissionRequest {
                id: Uuid::new_v4(),
                session_id: self.session,
                action: PermissionAction::Shell,
                target: target.clone(),
                description: None,
            };
            let decision = self
                .authority(target)?
                .permission_requester
                .request(request);
            tokio::pin!(decision);
            // A switched or closed chat can retire its bridge. Dropping the
            // request withdraws its own permission without resolving another.
            let received = loop {
                tokio::select! {
                    result = &mut decision => break result,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                        self.current(&*app.inner.lock().await)?;
                    }
                }
            };
            if !matches!(
                received,
                Ok(PermissionDecision::Allow | PermissionDecision::AllowAlways)
            ) {
                return Err(DENIED);
            }
        }
        Ok(())
    }

    fn verify(&self, state: &Inner, targets: &[String]) -> Result<(), &'static str> {
        self.current(state)?;
        self.check_saved()?;
        for target in targets {
            self.authority(target)?;
        }
        Ok(())
    }
}

impl AppRuntime {
    pub(crate) async fn list_session_jobs(
        &self,
        session: Uuid,
        workspace: &str,
    ) -> Result<Vec<JobRow>, String> {
        let owner = Owner::capture(&*self.inner.lock().await, session, workspace, false)?;
        let jobs: Vec<_> = BackgroundShells::global()
            .list(session)
            .into_iter()
            .filter(|job| {
                job.session_id() == session
                    && job.workspace_root() == owner.display.workspace_root
                    && !job.notice_claimed()
            })
            .collect();
        let mut targets = vec!["bash_output list".to_owned()];
        targets.extend(jobs.iter().map(|job| format!("bash_output {}", job.id())));
        owner.authorize(self, &targets).await?;
        let state = self.inner.lock().await;
        owner.verify(&state, &targets)?;
        Ok(jobs
            .iter()
            .filter_map(|job| owner.lookup(job.id(), job.notification_id()).ok())
            .map(|entry| row(&entry))
            .collect())
    }

    pub(crate) async fn read_session_job(
        &self,
        session: Uuid,
        workspace: &str,
        id: &str,
        notification: Uuid,
    ) -> Result<JobOutput, String> {
        let owner = Owner::capture(&*self.inner.lock().await, session, workspace, false)?;
        let entry = owner.lookup(id, notification)?;
        let targets = [format!("bash_output {id}")];
        owner.authorize(self, &targets).await?;
        owner.verify(&*self.inner.lock().await, &targets)?;
        let runtime = Arc::clone(&owner.display);
        let (lines, clipped) = tokio::task::spawn_blocking(move || {
            opencode_tui::tui::session_job_output(&runtime, &entry)
        })
        .await
        .map_err(|_| "Background output unavailable.")??;
        let state = self.inner.lock().await;
        owner.verify(&state, &targets)?;
        let entry = owner.lookup(id, notification)?;
        Ok(JobOutput {
            job: row(&entry),
            lines,
            clipped,
        })
    }

    pub(crate) async fn stop_session_job(
        &self,
        session: Uuid,
        workspace: &str,
        id: &str,
        notification: Uuid,
    ) -> Result<JobRow, String> {
        let owner = Owner::capture(&*self.inner.lock().await, session, workspace, true)?;
        let entry = owner.lookup(id, notification)?;
        if !entry.status().is_running() || entry.kill_reason().is_some() {
            return Err(STALE.into());
        }
        let targets = [format!("bash_kill {id}")];
        owner.authorize(self, &targets).await?;
        let state = self.inner.lock().await;
        owner.verify(&state, &targets)?;
        let entry = owner.lookup(id, notification)?;
        if !entry.status().is_running() || !entry.request_kill(KillReason::Killed) {
            return Err(STALE.into());
        }
        Ok(row(&entry))
    }
}
