//! A handoff remains bound to the same tab, turn and working directory while
//! the user reviews it. A later turn must never inherit that consent.
use super::{
    primary, safe_text, stale, Action, Host, Review, SessionRecord, ToolContext, ToolError,
    ToolOutput, PRIVATE,
};
use crate::tui::{
    app::workspace_host::directory_id, editor::ProtectedValues, workspace::DirectoryId,
};
use opencode_core::{
    background_shells::{BackgroundShells, KillReason, ShellEntry},
    normalize_path,
    permission::PermissionRequester,
};
use serde_json::json;
use std::sync::Arc;
use uuid::Uuid;

pub(super) const MAX_TEXT: usize = 4096;

pub(super) struct Work {
    session: Uuid,
    job: u64,
    // Each live host has its own permission channel. A reopened chat can
    // reuse a job number but cannot reuse the old host's channel.
    broker: Arc<dyn PermissionRequester>,
    credentials: Option<crate::runtime::aside::Guard>,
    directory: DirectoryId,
    workers: Vec<Uuid>,
    shells: Vec<Arc<ShellEntry>>,
}

impl PartialEq for Work {
    fn eq(&self, other: &Self) -> bool {
        self.session == other.session
            && self.job == other.job
            && self.directory == other.directory
            && self.credentials == other.credentials
            && Arc::ptr_eq(&self.broker, &other.broker)
            && self.workers == other.workers
            && self.shells.len() == other.shells.len()
            && self
                .shells
                .iter()
                .zip(&other.shells)
                .all(|(a, b)| Arc::ptr_eq(a, b))
    }
}

pub(super) fn message(source: Uuid, text: &str) -> String {
    format!("[Forwarded from chat {source}. Respond here. Do not send a reply back unless asked.]\n\n{text}")
}

pub(super) fn prompt_text(text: &str) -> bool {
    if crate::tui::goal::command(text)
        || crate::tui::aside::command(text)
        || crate::tui::credentials::reserved(text)
        || text.is_empty()
        || text.trim() != text
        || text.chars().count() > MAX_TEXT
        || text.to_ascii_lowercase().contains(";base64,")
    {
        return false;
    }
    safe_text(&text.replace(['\t', '\n'], " "), MAX_TEXT)
}

pub(super) fn review(
    host: &Host,
    source: &SessionRecord,
    job: u64,
    id: Uuid,
    text: Option<&str>,
    protected: &ProtectedValues,
) -> Result<Review, ToolError> {
    let runtime = &host.runtime;
    if id != source.id && !host.live_tabs.contains_key(&id) {
        if let Some(text) = text {
            return super::idle::review(host, source, job, id, text, protected, false);
        }
    }
    let Some(peer) = host.live_tabs.get(&id).filter(|_| id != source.id) else {
        return Err(ToolError::InvalidInput(
            "Choose a different running primary tab here.".into(),
        ));
    };
    let row = primary(runtime, id)?;
    let runner = peer.active_parent(id).ok_or_else(stale)?;
    let turn = peer.active_job.ok_or_else(stale)?;
    if peer.state.live_tab_job != Some(turn)
        || !peer.live_owner_matches(&row)
        || !host.state.tabs.find(id).is_some_and(|tab| tab.owns(&row))
        || peer.quitting
        || runner.is_cancelled()
        || runner.mode() != row.mode
        || !peer.same_tab_route(runner)
        || runner.config().workspace_root != runtime.workspace_root
        || peer.runtime.workspace_root != runtime.workspace_root
        || peer.runtime.loaded.config.permissions != runtime.loaded.config.permissions
        || !peer.runtime.loaded.config.terminal_session_control
    {
        return Err(stale());
    }
    let config = runner.config();
    let agent = peer.state.active_agent_label();
    // Interruptions must remain possible after an edit to a profile. A
    // separately billed steer must use the exact, still-authorized route.
    let credentials = if text.is_some() {
        if !peer.runtime.handoff_settings_current()
            || !runtime.handoff_settings_current()
            || peer.runtime.handoff_model(agent, &row.model_id)?.effective != config.model
        {
            return Err(stale());
        }
        Some(
            crate::runtime::aside::Guard::new(&peer.runtime, &peer.secret_store)
                .map_err(|_| stale())?,
        )
    } else {
        None
    };
    let path = crate::runtime::cd::current(
        &runtime.repository,
        id,
        &runtime.workspace_root,
        &config.working_dir,
    )?;
    let directory = normalize_path(&path);
    let mut work = Work {
        session: id,
        job: turn,
        broker: Arc::clone(&config.permission_requester),
        credentials,
        directory: directory_id(&path).map_err(|_| stale())?,
        workers: Vec::new(),
        shells: Vec::new(),
    };
    let safe = |s: &str, limit| {
        safe_text(s, limit) && !protected.contains(s) && runtime.can_forward_verbatim(s)
    };
    if (!row.title.is_empty() && !safe(&row.title, super::TITLE_LIMIT))
        || !safe(&directory, 4096)
        || !safe(agent, 64)
        || !safe(&row.model_id, 256)
        || !safe(&config.model.provider, 256)
        || !safe(&config.model.id, 256)
    {
        return Err(ToolError::InvalidInput(PRIVATE.into()));
    }
    let (action, key, details) = if let Some(text) = text {
        let payload = message(source.id, text);
        if !prompt_text(text)
            || protected.contains(&payload)
            || !runtime.can_forward_verbatim(&payload)
            || !peer.runtime.can_forward_verbatim(&payload)
        {
            return Err(ToolError::InvalidInput(PRIVATE.into()));
        }
        let details = format!(
            "Steer the running turn once. This may incur model charges.\nForward this text?\n{}",
            json!(payload)
        );
        (
            Action::Prompt {
                session_id: id,
                text: text.to_owned(),
                queue: false,
            },
            "prompt",
            details,
        )
    } else {
        work.workers = runtime
            .repository
            .owned_worker_ids(id, &runtime.workspace_key, &Default::default())
            .map_err(|_| stale())?
            .into_iter()
            .collect();
        work.workers.sort_unstable();
        if work.workers.contains(&source.id) {
            return Err(stale());
        }
        for target in std::iter::once(&id).chain(&work.workers) {
            work.shells
                .extend(
                    BackgroundShells::global()
                        .list(*target)
                        .into_iter()
                        .filter(|shell| {
                            shell.workspace_root() == runtime.workspace_root
                                && shell.status().is_running()
                                && shell.kill_reason().is_none()
                        }),
                );
        }
        work.shells.sort_by(|a, b| a.id().cmp(b.id()));
        let count = work.shells.len();
        let mut details = format!(
            "Interrupt this turn and its workers?\nRunning background commands to stop: {count}\nExisting changes will remain. Queued prompts will pause."
        );
        // Use stable job IDs. Arguments and shell output may contain secrets.
        for shell in &work.shells {
            details.push_str(&format!("\n{} in chat {}", shell.id(), shell.session_id()));
        }
        (Action::Interrupt { session_id: id }, "interrupt", details)
    };
    let description = format!(
        "Workspace: {}\nFrom chat {}\nTo chat {} {}\nPrimary agent: {}\nBase model: {}\nModel: {} / {} ({:?}, effort: {})\nWorking directory: {}\n{}",
        json!(runtime.workspace_key),
        source.id, id, json!(row.title),json!(agent),json!(row.model_id),
        json!(config.model.provider), json!(config.model.id), row.mode,config.reasoning_effort.map_or("default",opencode_core::ReasoningEffort::as_str),
        json!(directory), details
    );
    if protected.contains(&description) || !runtime.can_forward_verbatim(&description) {
        return Err(ToolError::InvalidInput(PRIVATE.into()));
    }
    Ok(Review {
        job,
        owner_created_at: source.created_at,
        action,
        resource: format!("session://{key}/{id}"),
        target: Some(row),
        description,
        dispatch: super::Dispatch::Live(work),
    })
}

impl Work {
    pub(super) fn apply(
        self,
        host: &mut Host,
        action: &Action,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let peer = host.live_tabs.get_mut(&self.session).ok_or_else(stale)?;
        let runner = peer.active_parent(self.session).ok_or_else(stale)?;
        if ctx.cancel.is_cancelled()
            || runner.is_cancelled()
            || peer.active_job != Some(self.job)
            || !Arc::ptr_eq(&runner.config().permission_requester, &self.broker)
        {
            return Err(stale());
        }
        match action {
            Action::Prompt { text, .. } => {
                runner
                    .steer(&message(ctx.session_id, text))
                    .map_err(|_| stale())?;
                Ok(ToolOutput::text(format!(
                    "The running turn in chat {} accepted the message.",
                    self.session
                )))
            }
            Action::Interrupt { .. } => {
                peer.state.cancelling = true;
                peer.cancel_turn();
                let mut stopped = 0;
                for shell in self.shells {
                    if shell.request_kill(KillReason::Killed) {
                        shell.claim_notice();
                        stopped += 1;
                    }
                }
                Ok(ToolOutput::text(format!(
                    "Requested interruption of chat {} and {stopped} background commands.",
                    self.session
                )))
            }
            _ => Err(stale()),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn goal_commands_are_never_forwarded_to_running_or_idle_chats() {
        for line in ["/goal", "/GoAl resume", "/goal\nmultiline", "/goal clear"] {
            assert!(!super::prompt_text(line));
        }
        for line in [
            "/btw hidden",
            "/BTW\nanother",
            "/SIDE hidden",
            "/Side=hidden",
            " \u{feff}/side\thidden",
            "/secret NAME=value",
            "/Connect=raw",
        ] {
            assert!(!super::prompt_text(line));
        }
        assert!(super::prompt_text("Explain /goal without starting it"));
        assert!(super::prompt_text("/sidecar ordinary"));
    }
}
