//! User-requested branch comparisons shared by CLI and desktop. Historical
//! comparisons never substitute current file contents for a committed blob.
//! Working-tree comparisons also check each candidate against the live tree.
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
    git_review::{
        review_branch_changes_guarded, review_committed_changes_guarded,
        review_worktree_changes_guarded, CommittedRevision, GitReviewPage, WorktreeRevision,
    },
    guarded_file::read_regular_prefix,
    repository::SqliteRepository,
    review::{ReviewSource, SessionReview},
};
use opencode_tools::path_guard::{protected_component, DenyFilter};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;

/// Avoid leaking a hidden ref, path, agent, or repository diagnostic.
pub const UNAVAILABLE: &str =
    "Cannot compare committed changes. Open the repository root and choose an available base branch.";

/// Do not distinguish a hidden branch from an absent or ambiguous one.
pub const BRANCH_UNAVAILABLE: &str =
    "Cannot compare this branch. Open the repository root and choose an available local or remote-tracking branch.";
/// Generic error for inaccessible or unverified working files.
pub const WORKTREE_UNAVAILABLE: &str =
    "Cannot review working-tree changes. Check repository access and permissions.";

pub(super) fn unavailable(source: ReviewSource) -> &'static str {
    match source {
        ReviewSource::Uncommitted => WORKTREE_UNAVAILABLE,
        ReviewSource::Branch => BRANCH_UNAVAILABLE,
        _ => UNAVAILABLE,
    }
}

const NOT_GIT: &str = "Not a git repository.";
const NO_COMMITS: &str = "No commits yet — nothing to compare against a base branch.";

/// Kept only by the native host. Equal patches can come from different refs.
#[derive(PartialEq, Eq)]
pub struct Receipt {
    revision: CommittedRevision,
    checkout: Checkout,
    agent: Option<String>,
    rules: Rules,
}

impl Receipt {
    /// Recheck disk policy and the selected primary agent after a host boundary.
    pub fn current(&self, paths: &ConfigPaths, agent: Option<&str>) -> bool {
        self.agent.as_deref() == agent
            && Rules::load(paths, agent).is_some_and(|rules| self.rules == rules)
            && self.checkout.current(&paths.workspace_root)
    }

    /// Recheck the recorded Git arguments against the host's current
    /// workspace and runner policies, without running Git.
    pub fn commands_permitted(&self, policies: &[Arc<dyn PermissionRequester>]) -> bool {
        !policies.is_empty()
            && self.revision.commands_permitted(|cmd| {
                policies
                    .iter()
                    .all(|p| !p.is_explicitly_denied(PermissionAction::Shell, cmd))
            })
    }

    /// Recheck the original checkout and selection at the save boundary.
    /// Call on a blocking worker, outside any app or repository lock. This
    /// supplements the complete fresh patch comparison before the save.
    pub fn revision_current(
        &self,
        paths: &ConfigPaths,
        agent: Option<&str>,
        events: EventBus,
        policies: Vec<Arc<dyn PermissionRequester>>,
    ) -> bool {
        if !self.current(paths, agent) {
            return false;
        }
        let Ok(access) = Access::load(paths, &self.rules, events, policies) else {
            return false;
        };
        self.revision.current(
            &paths.workspace_root,
            |name| access.reference(&self.checkout, name),
            |cmd| access.permitted(PermissionAction::Shell, cmd),
        ) && self.current(paths, agent)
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

impl Receipt {
    /// Resolve a checked historical file without opening its current
    /// working copy. The originating comparison and agent must still own
    /// the workspace on both sides of the read.
    pub fn committed_text(
        &self,
        paths: &ConfigPaths,
        agent: Option<&str>,
        events: EventBus,
        policies: Vec<Arc<dyn PermissionRequester>>,
        file: &opencode_storage::review::ReviewFile,
    ) -> Option<String> {
        if self.checkout.source != ReviewSource::Committed
            || !self.current(paths, agent)
            || !self.commands_permitted(&policies)
        {
            return None;
        }
        let root = &paths.workspace_root;
        let pin = WorkspaceDirectory::open(root).ok()?;
        let access = Access::load(paths, &self.rules, events, policies).ok()?;
        let text = self.revision.committed_text(
            root,
            file,
            |path| access.file(&self.checkout, path),
            |name| access.reference(&self.checkout, name),
            |cmd| access.permitted(PermissionAction::Shell, cmd),
        )?;
        (pin.is_current() && self.current(paths, agent) && access.file(&self.checkout, &file.path))
            .then_some(text)
    }
}

struct Access<'a> {
    root: &'a Path,
    physical: PathBuf,
    policies: Vec<Arc<dyn PermissionRequester>>,
    filters: Vec<DenyFilter>,
}

impl<'a> Access<'a> {
    fn load(
        paths: &'a ConfigPaths,
        rules: &Rules,
        events: EventBus,
        mut policies: Vec<Arc<dyn PermissionRequester>>,
    ) -> Result<Self, &'static str> {
        let root = &paths.workspace_root;
        let physical = root.canonicalize().map_err(|_| UNAVAILABLE)?;
        rules.extend(&mut policies, events)?;
        let filters = policies
            .iter()
            .map(|policy| DenyFilter::for_workspace(policy.clone(), PermissionAction::Glob, root))
            .collect::<Result<_, _>>()
            .map_err(|_| UNAVAILABLE)?;
        Ok(Self {
            root,
            physical,
            policies,
            filters,
        })
    }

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

    fn relative_allowed(&self, name: &str) -> bool {
        Path::new(name).ancestors().all(|ancestor| {
            let Some(path) = ancestor.to_str() else {
                return false;
            };
            path.is_empty()
                || (self.permitted(PermissionAction::Read, path)
                    && self.permitted(PermissionAction::Glob, path))
        })
    }

    // A nested workspace has two policy spellings for the same metadata.
    // Check the virtual project spelling and the actual ancestor, including
    // absolute paths and aliases, before probing that marker.
    fn metadata(&self, depth: usize, name: &str) -> bool {
        if !self.path(name) {
            return false;
        }
        if depth == 0 {
            return true;
        }
        let (Some(logical), Some(physical)) = (
            self.root.ancestors().nth(depth),
            self.physical.ancestors().nth(depth),
        ) else {
            return false;
        };
        let relative = format!("{}{name}", "../".repeat(depth));
        self.relative_allowed(&relative)
            && self
                .filters
                .iter()
                .all(|filter| !filter.selection_blocked(&logical.join(name), &physical.join(name)))
    }

    fn checkout(&self, branch: bool) -> Result<Checkout, &'static str> {
        self.checkout_for(if branch {
            ReviewSource::Branch
        } else {
            ReviewSource::Committed
        })
    }

    fn checkout_for(&self, source: ReviewSource) -> Result<Checkout, &'static str> {
        let error = unavailable(source);
        let branch = source != ReviewSource::Committed;
        if !self.commands_allowed(source) || !self.path(".") {
            return Err(error);
        }
        for (depth, directory) in self.root.ancestors().enumerate() {
            if depth > 128 || (!branch && depth != 0) || !self.metadata(depth, ".git") {
                return Err(error);
            }
            let marker = directory.join(".git");
            match marker.symlink_metadata() {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Ok(meta) if !redirected(&meta) && (meta.is_dir() || meta.is_file()) => {}
                _ => return Err(error),
            }
            let prefix = directory_prefix(self.root, directory).ok_or(error)?;
            if !prefix.is_empty() && (!visible(&prefix) || !self.relative_allowed(&prefix)) {
                return Err(error);
            }
            let marker = Marker::capture(directory).ok_or(error)?;
            return Ok(Checkout {
                depth,
                prefix,
                source,
                marker,
            });
        }
        Err(if branch { NOT_GIT } else { error })
    }

    fn commands_allowed(&self, source: ReviewSource) -> bool {
        let shell = |cmd: &str| self.permitted(PermissionAction::Shell, cmd);
        [
            "git",
            "git config",
            "git rev-parse",
            "git diff",
            "git diff --name-status",
            "git diff --numstat",
        ]
        .into_iter()
        .all(shell)
            && (source == ReviewSource::Uncommitted
                || [
                    "git branch",
                    "git merge-base",
                    "git symbolic-ref",
                    "git for-each-ref",
                    "git remote",
                ]
                .into_iter()
                .all(shell))
            && (source == ReviewSource::Committed
                || (shell("git status") && shell("git status --porcelain=v1")))
    }

    fn root(&self, checkout: &Checkout) -> bool {
        self.commands_allowed(checkout.source)
            && self.path(".")
            && (checkout.source == ReviewSource::Committed
                || self.metadata(checkout.depth, ".git/index"))
            && [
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
            .all(|name| self.metadata(checkout.depth, name))
            && checkout.current(self.root)
    }

    fn reference(&self, checkout: &Checkout, name: &str) -> bool {
        if name == "." {
            return self.root(checkout);
        }
        let Some(short) = name
            .strip_prefix("refs/heads/")
            .or_else(|| name.strip_prefix("refs/remotes/"))
        else {
            return false;
        };
        visible(name)
            && self.path(name)
            && self.path(short)
            && self.metadata(checkout.depth, &format!(".git/{name}"))
            && checkout.direct_ref(self.root, name)
    }

    fn file(&self, checkout: &Checkout, path: &str) -> bool {
        if path == "." {
            return self.root(checkout);
        }
        if !visible(path) || !self.path(path) {
            return false;
        }
        let operation = |name: &str| {
            self.permitted(PermissionAction::Shell, &format!("git diff -- {name}"))
                && (checkout.source != ReviewSource::Uncommitted
                    || self.permitted(PermissionAction::Shell, &format!("git status -- {name}")))
        };
        if !operation(path) {
            return false;
        }
        if checkout.source == ReviewSource::Committed {
            return true;
        }
        if !checkout.prefix.is_empty() {
            let relative = format!("{}/{path}", checkout.prefix);
            if !self.relative_allowed(&relative) || !operation(&relative) {
                return false;
            }
        }
        // Deleted files and rename sources may have no remaining leaf or
        // even no parent. Never follow a replacement link to answer a review.
        let mut cursor = self.physical.clone();
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            cursor.push(part);
            match cursor.symlink_metadata() {
                Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
                Ok(meta) if redirected(&meta) => return false,
                Ok(meta) if parts.peek().is_some() && !meta.is_dir() => return false,
                Ok(_) => {}
            }
        }
        read_regular_prefix(&self.physical, Path::new(path), 0).is_some()
    }
}

fn directory_prefix(root: &Path, directory: &Path) -> Option<String> {
    let relative = root.strip_prefix(directory).ok()?.to_str()?;
    #[cfg(windows)]
    let relative = &relative.replace('\\', "/");
    Some(relative.to_owned())
}

#[derive(PartialEq, Eq)]
struct Checkout {
    depth: usize,
    prefix: String,
    source: ReviewSource,
    marker: Marker,
}

#[derive(PartialEq, Eq)]
enum Marker {
    Directory(WorkspaceDirectory),
    Worktree(blake3::Hash),
}

impl Marker {
    fn capture(directory: &Path) -> Option<Self> {
        let marker = directory.join(".git");
        let meta = marker.symlink_metadata().ok()?;
        if redirected(&meta) {
            return None;
        }
        if meta.is_dir() {
            return WorkspaceDirectory::open(&marker).ok().map(Self::Directory);
        }
        let bytes = read_regular_prefix(&directory.canonicalize().ok()?, Path::new(".git"), 4097)?;
        (bytes.len() <= 4096 && bytes.starts_with(b"gitdir: "))
            .then(|| Self::Worktree(blake3::hash(&bytes)))
    }
}

impl Checkout {
    fn current(&self, root: &Path) -> bool {
        let Some(directory) = root.ancestors().nth(self.depth) else {
            return false;
        };
        root.ancestors().take(self.depth).all(|folder| {
            folder
                .join(".git")
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        }) && directory_prefix(root, directory).as_ref() == Some(&self.prefix)
            && Marker::capture(directory).as_ref() == Some(&self.marker)
            && direct_metadata(directory, self.source != ReviewSource::Committed)
    }

    fn direct_ref(&self, root: &Path, name: &str) -> bool {
        if matches!(self.marker, Marker::Worktree(_)) {
            return true;
        }
        let Some(directory) = root.ancestors().nth(self.depth) else {
            return false;
        };
        let mut path = directory.join(".git");
        for part in name.split('/') {
            path.push(part);
            match path.symlink_metadata() {
                Err(e) => return e.kind() == std::io::ErrorKind::NotFound,
                Ok(meta) if redirected(&meta) => return false,
                Ok(_) => {}
            }
        }
        true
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

fn direct_metadata(root: &Path, branch: bool) -> bool {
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
        .chain(branch.then_some("index"))
        .all(|name| match marker.join(name).symlink_metadata() {
            Ok(meta) => !redirected(&meta) && (meta.is_dir() || meta.is_file()),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        }),
        _ => false,
    }
}

/// Compare a named or auto-detected base against HEAD. Host policies veto
/// the read independently of freshly loaded local rules.
pub fn read<'page>(
    paths: &ConfigPaths,
    session_id: Uuid,
    base: Option<&str>,
    options: impl Into<GitReviewPage<'page>>,
    agent: Option<&str>,
    events: EventBus,
    policies: Vec<Arc<dyn PermissionRequester>>,
) -> Result<(SessionReview, Receipt), &'static str> {
    compare(
        paths,
        session_id,
        Comparison::Committed(base),
        options,
        agent,
        events,
        policies,
    )
}

/// A working-tree comparison retains tracked, staged and untracked edits.
pub fn read_branch<'page>(
    paths: &ConfigPaths,
    session_id: Uuid,
    base: Option<&str>,
    options: impl Into<GitReviewPage<'page>>,
    agent: Option<&str>,
    events: EventBus,
    policies: Vec<Arc<dyn PermissionRequester>>,
) -> Result<(SessionReview, Receipt), &'static str> {
    if base.is_some_and(|label| label.starts_with('-') || label.chars().any(char::is_control)) {
        return Err("Invalid base ref. Choose a local or remote-tracking branch.");
    }
    compare(
        paths,
        session_id,
        Comparison::Branch(base),
        options,
        agent,
        events,
        policies,
    )
    .map_err(|error| {
        if error == UNAVAILABLE {
            BRANCH_UNAVAILABLE
        } else {
            error
        }
    })
}

enum Comparison<'a> {
    Committed(Option<&'a str>),
    Branch(Option<&'a str>),
}

fn compare<'page>(
    paths: &ConfigPaths,
    session_id: Uuid,
    comparison: Comparison<'_>,
    options: impl Into<GitReviewPage<'page>>,
    agent: Option<&str>,
    events: EventBus,
    policies: Vec<Arc<dyn PermissionRequester>>,
) -> Result<(SessionReview, Receipt), &'static str> {
    let root = &paths.workspace_root;
    let pin = WorkspaceDirectory::open(root).map_err(|_| UNAVAILABLE)?;
    let rules = Rules::load(paths, agent).ok_or(UNAVAILABLE)?;
    let access = Access::load(paths, &rules, events, policies)?;
    let checkout = access.checkout(matches!(comparison, Comparison::Branch(_)))?;
    let file = |path: &str| access.file(&checkout, path);
    let reference = |name: &str| access.reference(&checkout, name);
    let shell = |cmd: &str| access.permitted(PermissionAction::Shell, cmd);
    let (review, revision) = match comparison {
        Comparison::Committed(base) => review_committed_changes_guarded(
            root, session_id, base, options, file, reference, shell,
        )
        .map_err(|_| UNAVAILABLE)?,
        Comparison::Branch(base) => {
            review_branch_changes_guarded(root, session_id, base, options, file, reference, shell)
                .map_err(|err| match err {
                opencode_core::snapshot::SnapshotError::Other(message) if message == NOT_GIT => {
                    NOT_GIT
                }
                opencode_core::snapshot::SnapshotError::Other(message) if message == NO_COMMITS => {
                    NO_COMMITS
                }
                _ => BRANCH_UNAVAILABLE,
            })?
        }
    };
    let receipt = Receipt {
        revision,
        checkout,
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
    source: ReviewSource,
    session: Option<Uuid>,
    base: Option<&str>,
    options: GitReviewPage<'_>,
) -> Result<SessionReview, &'static str> {
    let error = unavailable(source);
    let workspace = opencode_core::normalize_path(&paths.workspace_root);
    let history = session
        .map(|id| {
            let repo = super::session::existing_repository(paths)
                .ok()
                .flatten()
                .ok_or(error)?;
            let before = owner(&repo, &workspace, id).map_err(|_| error)?;
            Ok::<_, &'static str>((repo, id, before))
        })
        .transpose()?;
    let agent = history
        .as_ref()
        .and_then(|(_, _, (_, agent))| agent.as_deref());
    let id = session.unwrap_or_else(Uuid::nil);
    let review = if source == ReviewSource::Uncommitted {
        read_worktree(paths, id, options, agent, EventBus::new(1), Vec::new())?.0
    } else {
        let compare = if source == ReviewSource::Branch {
            read_branch
        } else {
            read
        };
        compare(
            paths,
            id,
            base,
            options,
            agent,
            EventBus::new(1),
            Vec::new(),
        )?
        .0
    };
    if let Some((repo, id, before)) = history {
        if owner(&repo, &workspace, id).map_err(|_| error)? != before {
            return Err(error);
        }
    }
    Ok(review)
}

/// Private owner and HEAD identity for a fresh working-tree review. Equal
/// rendered patches alone cannot verify a changed branch or permissions.
#[derive(PartialEq, Eq)]
pub struct WorkingReceipt {
    revision: WorktreeRevision,
    checkout: Checkout,
    agent: Option<String>,
    rules: Rules,
}

impl WorkingReceipt {
    /// Verify the active agent, local policy and checkout marker.
    pub fn current(&self, paths: &ConfigPaths, agent: Option<&str>) -> bool {
        self.agent.as_deref() == agent
            && Rules::load(paths, agent).is_some_and(|rules| self.rules == rules)
            && self.checkout.current(&paths.workspace_root)
    }

    /// Reject stale command approvals without running any Git commands.
    pub fn commands_permitted(&self, policies: &[Arc<dyn PermissionRequester>]) -> bool {
        !policies.is_empty()
            && self.revision.commands_permitted(|cmd| {
                policies
                    .iter()
                    .all(|p| !p.is_explicitly_denied(PermissionAction::Shell, cmd))
            })
    }

    /// Re-verify HEAD, the checkout and commands around a native export.
    /// Requires a separate full snapshot check before opening the destination.
    pub fn revision_current(
        &self,
        paths: &ConfigPaths,
        agent: Option<&str>,
        events: EventBus,
        policies: Vec<Arc<dyn PermissionRequester>>,
    ) -> bool {
        if !self.current(paths, agent) {
            return false;
        }
        let Ok(access) = Access::load(paths, &self.rules, events, policies) else {
            return false;
        };
        self.revision.current(
            &paths.workspace_root,
            |name| access.reference(&self.checkout, name),
            |cmd| access.permitted(PermissionAction::Shell, cmd),
        ) && self.current(paths, agent)
    }
}

/// Read the live checkout under the supplied host policies, including
/// the selected primary agent and the target workspace's current rules.
pub fn read_worktree<'page>(
    paths: &ConfigPaths,
    session_id: Uuid,
    options: impl Into<GitReviewPage<'page>>,
    agent: Option<&str>,
    events: EventBus,
    policies: Vec<Arc<dyn PermissionRequester>>,
) -> Result<(SessionReview, WorkingReceipt), &'static str> {
    read_worktree_filtered(paths, session_id, options, agent, events, policies, None)
}

pub(crate) struct TerminalFilter<'a> {
    pub file: &'a dyn Fn(&str) -> bool,
    pub reference: &'a dyn Fn(&str) -> bool,
    pub active: &'a dyn Fn() -> bool,
}

pub(crate) fn read_worktree_filtered<'page>(
    paths: &ConfigPaths,
    session_id: Uuid,
    options: impl Into<GitReviewPage<'page>>,
    agent: Option<&str>,
    events: EventBus,
    policies: Vec<Arc<dyn PermissionRequester>>,
    terminal: Option<TerminalFilter<'_>>,
) -> Result<(SessionReview, WorkingReceipt), &'static str> {
    let root = &paths.workspace_root;
    let pin = WorkspaceDirectory::open(root).map_err(|_| WORKTREE_UNAVAILABLE)?;
    let rules = Rules::load(paths, agent).ok_or(WORKTREE_UNAVAILABLE)?;
    let access = Access::load(paths, &rules, events, policies).map_err(|_| WORKTREE_UNAVAILABLE)?;
    let checkout = access.checkout_for(ReviewSource::Uncommitted)?;
    let (review, revision) = review_worktree_changes_guarded(
        root,
        session_id,
        options,
        terminal.is_none(),
        |path| {
            terminal.as_ref().is_none_or(|filter| (filter.file)(path))
                && access.file(&checkout, path)
        },
        |name| {
            terminal
                .as_ref()
                .is_none_or(|filter| (filter.reference)(name))
                && access.reference(&checkout, name)
        },
        |cmd| {
            terminal.as_ref().is_none_or(|filter| (filter.active)())
                && access.permitted(PermissionAction::Shell, cmd)
        },
    )
    .map_err(|error| match error {
        opencode_core::snapshot::SnapshotError::Other(message) if message == NOT_GIT => NOT_GIT,
        _ => WORKTREE_UNAVAILABLE,
    })?;
    let receipt = WorkingReceipt {
        revision,
        checkout,
        agent: agent.map(str::to_owned),
        rules,
    };
    if !pin.is_current() || !receipt.current(paths, agent) {
        return Err(WORKTREE_UNAVAILABLE);
    }
    Ok((review, receipt))
}
