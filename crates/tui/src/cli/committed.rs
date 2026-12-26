//! User-requested commit comparisons shared by CLI and desktop. Git supplies
//! the historical content. No changed path is opened through the working tree.
use crate::{reference::lines::unsafe_character, worktrees::WorkspaceDirectory};
use opencode_core::{
    event::EventBus,
    permission::{
        engine::{
            AgentPermissionPolicy, AgentPermissionRequester, PermissionEngine, PermissionMode,
        },
        PermissionAction, PermissionRequester, PermissionRule, PermissionScope,
    },
};
use opencode_integrations::config::{load_config, load_custom_agents, ConfigPaths, ConfigScope};
use opencode_storage::{
    git_review::{review_committed_changes_guarded, CommittedRevision, GitReviewOptions},
    repository::SqliteRepository,
    review::SessionReview,
};
use opencode_tools::path_guard::{protected_component, DenyFilter};
use std::{path::Path, sync::Arc};
use uuid::Uuid;

/// Avoid leaking a hidden ref, path, agent, or repository diagnostic.
pub const UNAVAILABLE: &str =
    "Cannot compare committed changes. Open the repository root and choose an available base branch.";

/// Kept only by the native host. Equal patches can come from different refs.
#[derive(PartialEq, Eq)]
pub struct Receipt {
    revision: CommittedRevision,
    agent: Option<String>,
    rules: Rules,
}

impl Receipt {
    /// Recheck disk policy and the selected primary agent after a host boundary.
    pub fn current(&self, paths: &ConfigPaths, agent: Option<&str>) -> bool {
        self.agent.as_deref() == agent
            && Rules::load(paths, agent).is_some_and(|rules| self.rules == rules)
    }
}

#[derive(PartialEq, Eq)]
struct Rules {
    workspace: Vec<PermissionRule>,
    agent: Option<(PermissionScope, Vec<PermissionRule>)>,
}

impl Rules {
    fn load(paths: &ConfigPaths, agent: Option<&str>) -> Option<Self> {
        match paths.project_config.symlink_metadata() {
            Ok(meta) if redirected(&meta) || !meta.is_file() => return None,
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return None,
            _ => {}
        }
        let workspace = load_config(paths).ok()?.permission_rules().to_vec();
        let agent = match agent {
            None | Some("build") => None,
            Some(name) => {
                let definition = load_custom_agents(paths).ok()?.agents.remove(name)?;
                if !definition.mode.is_primary_selectable() {
                    return None;
                }
                let scope = match definition.scope {
                    ConfigScope::Global => PermissionScope::Global,
                    ConfigScope::Project => PermissionScope::Project,
                };
                Some((scope, definition.permissions))
            }
        };
        Some(Self { workspace, agent })
    }

    fn extend(
        &self,
        policies: &mut Vec<Arc<dyn PermissionRequester>>,
        events: EventBus,
    ) -> Result<(), &'static str> {
        let engine = Arc::new(
            PermissionEngine::new(
                events,
                self.workspace.clone(),
                PermissionMode::NonInteractive,
            )
            .map_err(|_| UNAVAILABLE)?,
        );
        policies.push(engine.clone());
        if let Some((scope, rules)) = &self.agent {
            let policy =
                AgentPermissionPolicy::new(*scope, rules.clone()).map_err(|_| UNAVAILABLE)?;
            policies.push(Arc::new(AgentPermissionRequester::new(engine, policy)));
        }
        Ok(())
    }
}

fn visible(path: &str) -> bool {
    path.len() <= 4096
        && !path.contains(['\\', ':', '\u{fffd}'])
        && !path.chars().any(unsafe_character)
        && path.split('/').count() <= 128
        && path.split('/').all(|part| {
            let name = part.to_ascii_lowercase();
            !part.is_empty()
                && part.trim() == part
                && !part.ends_with('.')
                && !protected_component(part)
                && !matches!(
                    name.as_str(),
                    ".git"
                        | ".ssh"
                        | ".netrc"
                        | ".npmrc"
                        | ".aws"
                        | ".gnupg"
                        | ".docker"
                        | ".kube"
                        | ".pypirc"
                        | ".yarnrc"
                        | ".yarnrc.yml"
                )
                && !name.contains("credential")
                && ![".env", "sk-", "ghp_", "github_pat_"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
        })
}

struct Access<'a> {
    root: &'a Path,
    physical: &'a Path,
    policies: Vec<Arc<dyn PermissionRequester>>,
    filters: Vec<DenyFilter>,
}

impl Access<'_> {
    fn permitted(&self, action: PermissionAction, target: &str) -> bool {
        self.policies
            .iter()
            .all(|policy| !policy.is_explicitly_denied(action, target))
    }

    fn path(&self, path: &str) -> bool {
        // Keep both logical and physical workspace spellings. Resolving the
        // historical suffix on disk would substitute today's paths or links.
        let suffix = Path::new(path);
        #[cfg(windows)]
        if opencode_tools::path_guard::validate_windows_input(suffix, self.root).is_err() {
            return false;
        }
        // DenyFilter checks relative and absolute ancestors too. A rule for
        // "." needs an explicit check since it has no relative suffix.
        let logical = self.root.join(suffix);
        let physical = self.physical.join(suffix);
        self.permitted(PermissionAction::Glob, path)
            && self.permitted(PermissionAction::Read, path)
            && self
                .filters
                .iter()
                .all(|filter| !filter.selection_blocked(&logical, &physical))
    }

    fn root(&self) -> bool {
        let shell = |cmd: &str| self.permitted(PermissionAction::Shell, cmd);
        [
            "git",
            "git config",
            "git rev-parse",
            "git diff",
            "git diff --name-status",
            "git diff --numstat",
            "git branch",
            "git merge-base",
            "git symbolic-ref",
            "git for-each-ref",
            "git remote",
        ]
        .into_iter()
        .all(shell)
            && [
                ".",
                ".git",
                ".git/config",
                ".git/HEAD",
                ".git/objects",
                ".git/refs",
                ".git/packed-refs",
                ".git/refs/heads",
                ".git/refs/remotes",
            ]
            .into_iter()
            .all(|name| self.path(name))
            && direct_metadata(self.root)
    }

    fn reference(&self, name: &str) -> bool {
        if name == "." {
            return self.root();
        }
        let Some(short) = name
            .strip_prefix("refs/heads/")
            .or_else(|| name.strip_prefix("refs/remotes/"))
        else {
            return false;
        };
        visible(name) && self.path(name) && self.path(short) && self.path(&format!(".git/{name}"))
    }
}

fn redirected(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn direct_metadata(root: &Path) -> bool {
    let marker = root.join(".git");
    match marker.symlink_metadata() {
        Ok(meta) if redirected(&meta) => false,
        Ok(meta) if meta.is_file() => true, // Linked worktree.
        Ok(meta) if meta.is_dir() => [
            "config",
            "HEAD",
            "objects",
            "refs",
            "packed-refs",
            "refs/heads",
            "refs/remotes",
        ]
        .into_iter()
        .all(|name| match marker.join(name).symlink_metadata() {
            Ok(meta) => !redirected(&meta) && (meta.is_dir() || meta.is_file()),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        }),
        _ => false,
    }
}

/// Compare a named or auto-detected base against HEAD. Host policies veto
/// the read independently of freshly loaded local rules.
pub fn read(
    paths: &ConfigPaths,
    session_id: Uuid,
    base: Option<&str>,
    options: GitReviewOptions,
    agent: Option<&str>,
    events: EventBus,
    mut policies: Vec<Arc<dyn PermissionRequester>>,
) -> Result<(SessionReview, Receipt), &'static str> {
    let root = &paths.workspace_root;
    let pin = WorkspaceDirectory::open(root).map_err(|_| UNAVAILABLE)?;
    let physical = root.canonicalize().map_err(|_| UNAVAILABLE)?;
    let rules = Rules::load(paths, agent).ok_or(UNAVAILABLE)?;
    rules.extend(&mut policies, events)?;
    let filters = policies
        .iter()
        .map(|policy| DenyFilter::for_workspace(policy.clone(), PermissionAction::Glob, root))
        .collect::<Result<_, _>>()
        .map_err(|_| UNAVAILABLE)?;
    let access = Access {
        root,
        physical: &physical,
        policies,
        filters,
    };
    let (review, revision) = review_committed_changes_guarded(
        root,
        session_id,
        base,
        options,
        |path| {
            if path == "." {
                access.root()
            } else {
                visible(path) && access.path(path)
            }
        },
        |name| access.reference(name),
        |cmd| access.permitted(PermissionAction::Shell, cmd),
    )
    .map_err(|_| UNAVAILABLE)?;
    let receipt = Receipt {
        revision,
        agent: agent.map(str::to_owned),
        rules,
    };
    if !pin.is_current() || !receipt.current(paths, agent) {
        return Err(UNAVAILABLE);
    }
    Ok((review, receipt))
}

/// Check only owner metadata and the active agent. No transcript is read.
pub fn owner(
    repository: &SqliteRepository,
    workspace: &str,
    id: Uuid,
) -> Result<(i64, Option<String>), &'static str> {
    let (_, _, created) = repository
        .unarchived_session_owners(&[id], false)
        .ok()
        .and_then(|mut rows| rows.pop())
        .filter(|(_, root, _)| root == workspace)
        .ok_or(UNAVAILABLE)?;
    Ok((
        created,
        repository.get_session_agent(id).map_err(|_| UNAVAILABLE)?,
    ))
}

pub(super) fn for_cli(
    paths: &ConfigPaths,
    session: Option<Uuid>,
    base: Option<&str>,
    options: GitReviewOptions,
) -> Result<SessionReview, &'static str> {
    let workspace = opencode_core::normalize_path(&paths.workspace_root);
    let history = session
        .map(|id| {
            let repo = super::session::existing_repository(paths)
                .ok()
                .flatten()
                .ok_or(UNAVAILABLE)?;
            let before = owner(&repo, &workspace, id)?;
            Ok::<_, &'static str>((repo, id, before))
        })
        .transpose()?;
    let agent = history
        .as_ref()
        .and_then(|(_, _, (_, agent))| agent.as_deref());
    let (review, _) = read(
        paths,
        session.unwrap_or_else(Uuid::nil),
        base,
        options,
        agent,
        EventBus::new(1),
        Vec::new(),
    )?;
    if let Some((repo, id, before)) = history {
        if owner(&repo, &workspace, id)? != before {
            return Err(UNAVAILABLE);
        }
    }
    Ok(review)
}
