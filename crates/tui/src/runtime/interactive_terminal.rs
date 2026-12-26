//! Scope checks for a user-operated terminal. Nothing here grants consent,
//! runs a process, accepts commands or forwards input from the agent.

use super::{
    aside::Guard,
    primary_tool_allowed,
    user_shell::{shell_context, ShellAccess},
    AgentPermissionPolicy, ApprovalRecord, ConfigScope, GitSnapshotManager, PermissionEngine,
    PermissionMode, PermissionRule, PermissionScope, Runtime, SessionRecord, SnapshotHistory,
};
use opencode_core::{
    agent::{AgentRunner, AgentRunnerConfig},
    AgentMode, FileTracker, PermissionAction, PermissionEffect, PermissionRequester,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Once, Weak,
    },
};

#[cfg(test)]
mod tests;

const DENIED: &str =
    "An interactive terminal requires a Build chat with unrestricted shell access.";
const STALE: &str = "The chat, folder, agent or permissions changed. Reopen the chat to continue.";

// Two profiles may share both provider and requester. Each primary runner
// has its own tracker view. Clones share the same allocation, so a Weak
// pointer binds the profile without retaining a runner, session or tool.
const MAX_ROUTES: usize = 256;

struct Route {
    tracker: Weak<dyn FileTracker>,
    requester: Weak<dyn PermissionRequester>,
    session: uuid::Uuid,
    created_at: i64,
    agent: Option<String>,
}

#[derive(Default)]
pub(super) struct Routes(Mutex<Vec<Route>>);

impl Routes {
    pub(super) fn register(
        &self,
        owner: &SessionRecord,
        agent: Option<&str>,
        config: &AgentRunnerConfig,
    ) {
        let Ok(mut entries) = self.0.lock() else {
            return;
        };
        entries.retain(|entry| entry.tracker.strong_count() != 0);
        if entries.len() < MAX_ROUTES {
            entries.push(Route {
                tracker: Arc::downgrade(&config.file_tracker),
                requester: Arc::downgrade(&config.permission_requester),
                session: owner.id,
                created_at: owner.created_at,
                agent: agent.map(str::to_owned),
            });
        }
    }

    pub(super) fn owns(
        &self,
        owner: &SessionRecord,
        agent: Option<&str>,
        config: &AgentRunnerConfig,
    ) -> bool {
        let tracker = Arc::downgrade(&config.file_tracker);
        let requester = Arc::downgrade(&config.permission_requester);
        self.0.lock().is_ok_and(|entries| {
            entries.iter().any(|entry| {
                entry.session == owner.id
                    && entry.created_at == owner.created_at
                    && entry.agent.as_deref() == agent
                    && entry.tracker.ptr_eq(&tracker)
                    && entry.requester.ptr_eq(&requester)
            })
        })
    }
}

/// Keep this exact object through the separate one-time user review and
/// the lifetime of one terminal. A positive check never replaces that review.
pub struct TerminalAccess {
    source: ShellAccess,
    routes: Weak<Routes>,
    cwd: PathBuf,
    runner: AgentRunner,
    engine: Arc<PermissionEngine>,
    policy: Vec<PermissionRule>,
    approvals: Vec<ApprovalRecord>,
    credentials: Guard,
    revoked: AtomicBool,
    launched: Once,
    history: SnapshotHistory,
    snapshots: GitSnapshotManager,
}

fn shell_rules(engine: &PermissionEngine) -> Vec<PermissionRule> {
    engine
        .rules()
        .into_iter()
        .filter(|rule| rule.action == PermissionAction::Shell)
        .collect()
}

fn shell_approvals(source: &ShellAccess) -> Option<Vec<ApprovalRecord>> {
    let mut rows = source.approvals()?;
    rows.retain(|row| row.action == PermissionAction::Shell);
    Some(rows)
}

impl TerminalAccess {
    /// The physical directory covered by this review.
    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn active(&self) -> bool {
        self.routes.strong_count() != 0
            && !self.runner.is_cancelled()
            && self.runner.mode() == AgentMode::Build
    }

    /// Synchronous filesystem and database checks. Run on the terminal
    /// worker before spawning, before forwarding input and while idle.
    /// Once revoked, the old review cannot become valid again.
    pub fn current(&self) -> bool {
        if self.revoked.load(Ordering::Acquire) {
            return false;
        }
        if !self.active()
            || !self.source.current()
            || !self
                .source
                .protected()
                .is_some_and(|values| values == self.credentials)
            || !shell_approvals(&self.source).is_some_and(|rows| rows == self.approvals)
            || shell_rules(&self.engine) != self.policy
            || !self.source.locations_current()
            || !self.active()
        {
            self.revoked.store(true, Ordering::Release);
            return false;
        }
        !self.revoked.load(Ordering::Acquire)
    }

    /// Call immediately after a successful spawn, even if startup then
    /// fails. Merely reviewing or allocating a PTY must leave redo intact.
    pub fn launched(&self) {
        self.launched.call_once(|| {
            self.history
                .invalidate_redo(&self.snapshots, self.runner.session_id());
            self.runner.config().file_tracker.clear();
        });
    }
}

impl Runtime {
    fn terminal_route(&self, runner: &AgentRunner, agent: Option<&str>) -> bool {
        let config = runner.config();
        if !config.events.sender().same_channel(&self.events.sender())
            || !config.tools.iter().any(|tool| {
                tool.name() == "bash"
                    && tool.permission_action() == Some(PermissionAction::Shell)
                    && !tool.is_read_only()
            })
        {
            return false;
        }
        let Some(name) = agent else {
            return config.model == self.model
                && Arc::ptr_eq(&config.provider, &self.provider)
                && Arc::ptr_eq(&config.permission_requester, &self.permission_requester);
        };
        let Some(entry) = self.custom_primary_agent(name) else {
            return false;
        };
        let definition = &entry.definition;
        let scope = match definition.scope {
            ConfigScope::Global => PermissionScope::Global,
            ConfigScope::Project => PermissionScope::Project,
        };
        self.exact_primary_model(name) == Some(&config.model)
            && Arc::ptr_eq(&config.provider, &entry.provider)
            && primary_tool_allowed(&definition.tools, "bash")
            && AgentPermissionPolicy::new(scope, definition.permissions.clone()).is_ok_and(
                |policy| {
                    !policy.rules().iter().any(|rule| {
                        rule.action == PermissionAction::Shell
                            && rule.effect == PermissionEffect::Deny
                    })
                },
            )
    }

    /// Validate a root Build chat before the host asks for explicit, physical
    /// confirmation. An interactive shell has no single command target, so
    /// any shell denial is a veto, including a narrow pattern under an allow.
    pub fn prepare_terminal_session(
        &self,
        runner: &AgentRunner,
        owner: &SessionRecord,
        agent: Option<&str>,
    ) -> Result<TerminalAccess, &'static str> {
        if self.permission_engine.mode() != PermissionMode::Interactive
            || owner.mode != AgentMode::Build
            || owner.model_id != self.model.id
            || !self.terminal_route(runner, agent)
        {
            return Err(DENIED);
        }
        let (source, cwd) = self.local_access(runner, owner, agent, false, STALE)?;
        if self.change_root != Some(source.root_identity()) {
            return Err(STALE);
        }
        let context = shell_context(runner, cwd.clone());
        opencode_tools::path_guard::guard_workspace_path(&context, ".").map_err(|_| STALE)?;
        let credentials = source.protected().ok_or(STALE)?;
        if !cwd
            .to_str()
            .is_some_and(|text| !text.chars().any(char::is_control) && credentials.safe(text))
        {
            return Err(STALE);
        }
        let approvals = shell_approvals(&source).ok_or(STALE)?;
        let policy = shell_rules(&self.permission_engine);
        let expected = self
            .loaded
            .config
            .permissions
            .iter()
            .filter(|rule| rule.action == PermissionAction::Shell)
            .cloned()
            .chain(approvals.iter().map(ApprovalRecord::to_rule));
        if policy
            .iter()
            .any(|rule| rule.effect == PermissionEffect::Deny)
            || expected.ne(policy.iter().cloned())
        {
            return Err(DENIED);
        }
        let access = TerminalAccess {
            source,
            routes: Arc::downgrade(&self.terminal_routes),
            cwd,
            runner: runner.clone(),
            engine: self.permission_engine.clone(),
            policy,
            approvals,
            credentials,
            revoked: AtomicBool::new(false),
            launched: Once::new(),
            history: self.snapshot_history.clone(),
            snapshots: self.snapshot_manager.clone(),
        };
        access.current().then_some(access).ok_or(STALE)
    }
}
