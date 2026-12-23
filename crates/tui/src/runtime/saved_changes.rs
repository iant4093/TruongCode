//! Display-only file previews. The runner saves the chat independently of
//! this optional cache. Re-read current credentials, configuration, agent
//! and path denials at both ends, without a permission prompt.
use super::{
    aside::{settings_current, Guard},
    LoadedConfig, ResolvedCustomAgent, Runtime, SessionRecord,
};
use crate::worktrees::WorkspaceDirectory;
use opencode_core::{
    agent::MessageStore, normalize_path, permission::engine::PermissionEngine, EventBus, Message,
    PermissionAction, PermissionRequester,
};
use opencode_integrations::env_secrets::EnvSecretStore;
use opencode_storage::repository::{
    ChangeGuard, SavedChangeKey, SavedToolChange, SqliteRepository,
};
use opencode_tools::path_guard::{protected_component, DenyFilter};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

struct Scope {
    loaded: LoadedConfig,
    repo: SqliteRepository,
    session: Uuid,
    created: i64,
    agent: Option<String>,
    key: String,
    root: PathBuf,
    identity: (u64, u64),
    active: Arc<dyn PermissionRequester>,
    base: Arc<PermissionEngine>,
    events: EventBus,
}

impl Scope {
    fn new(
        rt: &Runtime,
        owner: &SessionRecord,
        primary: Option<&ResolvedCustomAgent>,
        active: Arc<dyn PermissionRequester>,
    ) -> Option<Self> {
        if owner.parent_id.is_some() || owner.workspace_path != rt.workspace_key {
            return None;
        }
        Some(Self {
            loaded: rt.loaded.clone(),
            repo: rt.repository.clone(),
            session: owner.id,
            created: owner.created_at,
            agent: primary.map(|entry| entry.definition.name.clone()),
            key: rt.workspace_key.clone(),
            root: rt.workspace_root.clone(),
            identity: rt.change_root?,
            active,
            base: Arc::clone(&rt.permission_engine),
            events: rt.events.clone(),
        })
    }

    fn load(&self) -> Option<ChangeGuard> {
        let pin = WorkspaceDirectory::open(&self.root).ok()?;
        if pin.identity() != self.identity || !settings_current(&self.loaded) {
            return None;
        }
        let owner = self.repo.get_session(self.session).ok()??;
        if owner.parent_id.is_some()
            || owner.workspace_path != self.key
            || owner.created_at != self.created
            || self.repo.get_session_agent(self.session).ok()? != self.agent
        {
            return None;
        }
        // Check both the running policy and approvals saved by another
        // client since this runtime was initialized.
        let mut rules = self.loaded.config.permissions.clone();
        rules.extend(
            self.repo
                .list_approvals(&self.key)
                .ok()?
                .iter()
                .map(|a| a.to_rule()),
        );
        let fresh = PermissionEngine::new(self.events.clone(), rules, self.base.mode()).ok()?;
        let policies: [Arc<dyn PermissionRequester>; 3] =
            [Arc::clone(&self.active), self.base.clone(), Arc::new(fresh)];
        let root = self.root.clone();
        let protected = Guard::snapshot(
            &self.loaded,
            &root,
            &EnvSecretStore::from_paths(&self.loaded.paths),
        )
        .ok()?;
        let mut filters = Vec::new();
        for policy in &policies {
            for action in [PermissionAction::Glob, PermissionAction::Edit] {
                filters.push(DenyFilter::for_workspace(policy.clone(), action, &root).ok()?);
            }
        }
        Some(Box::new(move |paths, body| {
            let clean = if body.contains('\r') {
                protected.automatic(&body.replace("\r\n", "\n"))
            } else {
                protected.automatic(body)
            };
            let mut remaining = 65536usize;
            clean
                && pin.is_current()
                && !paths.is_empty()
                && paths.iter().all(|name| {
                    let Some(bytes) = remaining.checked_sub(name.len()) else {
                        return false;
                    };
                    remaining = bytes;
                    let file = root.join(name);
                    if name.split('/').count() > 128
                        || name.split('/').any(protected_component)
                        || !protected.safe(name)
                        || filters.iter().any(|f| f.selection_blocked(&file, &file))
                    {
                        return false;
                    }
                    for part in Path::new(name).ancestors() {
                        let path = if part.as_os_str().is_empty() {
                            ".".into()
                        } else {
                            normalize_path(part)
                        };
                        if policies.iter().any(|policy| {
                            [
                                PermissionAction::Read,
                                PermissionAction::Glob,
                                PermissionAction::Edit,
                            ]
                            .into_iter()
                            .any(|action| policy.is_explicitly_denied(action, &path))
                        }) {
                            return false;
                        }
                    }
                    visible(&root, name)
                })
                && pin.is_current()
        }))
    }
}

// A deleted file may still have a historical diff. Never follow a new link
// or accept an alias of a hidden directory in its place.
fn visible(root: &Path, name: &str) -> bool {
    let mut current = root.to_owned();
    for part in name.split('/') {
        if part.is_empty() || part.starts_with('.') || part.contains(['\\', ':']) {
            return false;
        }
        current.push(part);
        let meta = match current.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) => return error.kind() == std::io::ErrorKind::NotFound,
        };
        if !meta.is_file() && !meta.is_dir() {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::MetadataExt;
            if meta.st_flags() & libc::UF_HIDDEN != 0 {
                return false;
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
            };
            if meta.file_attributes()
                & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_SYSTEM)
                != 0
            {
                return false;
            }
        }
        if !current
            .canonicalize()
            .is_ok_and(|actual| super::strip_verbatim_prefix(actual) == current)
        {
            return false;
        }
    }
    current.is_file()
}

impl Runtime {
    pub(super) fn change_store(
        &self,
        session: &SessionRecord,
        primary: Option<&ResolvedCustomAgent>,
        policy: Arc<dyn PermissionRequester>,
    ) -> Arc<dyn MessageStore> {
        let Some(scope) = Scope::new(self, session, primary, policy) else {
            return self.repository.runner_store(session, &self.workspace_key);
        };
        self.repository.runner_store_with_changes(
            session,
            &self.workspace_key,
            scope.identity,
            move || scope.load(),
        )
    }

    /// Approved local edits for a visible primary-chat window. Missing
    /// metadata or a failed safety check must never block opening a chat.
    pub fn saved_tool_changes(
        &self,
        session: &SessionRecord,
        messages: &[Message],
    ) -> Vec<SavedToolChange> {
        self.checked_changes(session, |identity| {
            self.repository
                .saved_tool_changes(session, messages, identity)
                .ok()
        })
        .unwrap_or_default()
    }

    pub(crate) fn review_saved_changes<'a>(
        &self,
        session: &SessionRecord,
        keys: impl Iterator<Item = &'a SavedChangeKey>,
    ) -> Vec<SavedToolChange> {
        self.checked_changes(session, |identity| {
            self.repository
                .saved_changes_for_keys(session, keys, identity)
                .ok()
        })
        .unwrap_or_default()
    }

    fn checked_changes(
        &self,
        session: &SessionRecord,
        read: impl FnOnce((u64, u64)) -> Option<Vec<SavedToolChange>>,
    ) -> Option<Vec<SavedToolChange>> {
        if session.workspace_path != self.workspace_key || session.parent_id.is_some() {
            return None;
        }
        let mut changes = read(self.change_root?)?;
        if changes.is_empty() {
            return None;
        }
        let name = self.repository.get_session_agent(session.id).ok()?;
        let primary = match name.as_deref() {
            Some(name) => Some(self.custom_primary_agent(name)?),
            None => None,
        };
        let policy = match primary {
            Some(agent) => self.agent_permission_requester(&agent.definition),
            None => self.permission_requester.clone(),
        };
        let check = Scope::new(self, session, primary, policy)?.load()?;
        changes.retain(|change| {
            let paths = change.paths.iter().map(String::as_str).collect::<Vec<_>>();
            check(&paths, &change.diff)
        });
        Some(changes)
    }
}

#[cfg(test)]
mod tests;
