//! An ordinary desktop Worktrees listing may attest to the *active*
//! app-managed checkout. Never enumerate other checkouts for Files and
//! never accept a metadata path from the WebView or the .git file.

use super::{Arc, Path, PathBuf, Runtime};
use crate::worktrees::{
    validate_worktree_name, worktree_branch_name, WorkspaceDirectory, WorktreeList,
};
use opencode_storage::snapshots::workspace_hash;
use opencode_tui::runtime::canonicalize_workspace;
use std::time::{Duration, Instant};

const MAX_AGE: Duration = Duration::from_secs(15 * 60);

fn real_directory(path: &Path) -> Option<String> {
    if canonicalize_workspace(path).ok()? != path {
        return None;
    }
    crate::file_identity::stamp(path, true, true)
}

fn file(path: &Path) -> Option<String> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    crate::file_identity::stamp(path, false, true)
}

// Only standard macOS /var and /tmp aliases and Windows short names
// may differ from the canonical application data directory.
fn data_root(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute()
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return None;
    }
    let physical = canonicalize_workspace(path).ok()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if !matches!(path.components().next()?, std::path::Component::Prefix(p)
            if matches!(p.kind(), std::path::Prefix::Disk(_)))
        {
            return None;
        }
        for part in path.ancestors() {
            if part.symlink_metadata().ok()?.file_attributes() & 0x400 != 0 {
                return None;
            }
        }
    }
    #[cfg(not(windows))]
    if path != physical {
        #[cfg(target_os = "macos")]
        if (path.starts_with("/var") || path.starts_with("/tmp"))
            && Path::new("/private").join(path.strip_prefix("/").ok()?) == physical
        {
            return Some(physical);
        }
        return None;
    }
    Some(physical)
}

pub(super) fn active_base(display: &Runtime) -> Option<&Path> {
    let root = &display.workspace_root;
    let name = root.file_name()?.to_str()?;
    if name.trim() != name || validate_worktree_name(name).is_err() {
        return None;
    }
    let parent = root.parent()?;
    let hash = parent.file_name()?.to_str()?;
    if hash.len() != 64
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || parent.parent()?.file_name()? != "worktrees"
    {
        return None;
    }
    let data = data_root(&display.loaded.paths.data_dir)?;
    if parent.parent()?.parent()? != data {
        return None;
    }
    Some(parent)
}

#[derive(PartialEq, Eq)]
struct Identity {
    folders: Vec<(PathBuf, String)>,
    marker: String,
}

impl Identity {
    fn capture(display: &Runtime, main: &Path) -> Option<Self> {
        let root = &display.workspace_root;
        let base = active_base(display)?;
        let data = base.parent()?.parent()?;
        #[cfg(windows)]
        if !matches!(main.components().next()?, std::path::Component::Prefix(p)
            if matches!(p.kind(), std::path::Prefix::Disk(_)))
        {
            return None;
        }
        if main.starts_with(data)
            || data.starts_with(main)
            || !main.is_absolute()
            || main.to_str()?.chars().any(char::is_control)
            || base.file_name()?.to_str()? != workspace_hash(main)
        {
            return None;
        }
        let common = main.join(".git");
        let worktrees = common.join("worktrees");
        // Git can choose a suffixed administrative folder on collisions.
        // Those layouts stay unavailable. Never derive it by following .git.
        let admin = worktrees.join(root.file_name()?);
        let mut folders = Vec::new();
        for path in [
            data,
            base.parent()?,
            base,
            root,
            main,
            &common,
            &worktrees,
            &admin,
        ] {
            folders.push((path.to_owned(), real_directory(path)?));
        }
        Some(Self {
            folders,
            marker: file(&root.join(".git"))?,
        })
    }
}

pub(crate) struct Inventory {
    display: std::sync::Weak<Runtime>,
    primary: PathBuf,
    identity: Identity,
    observed: Instant,
}

impl Inventory {
    /// Only metadata stamps for the linked checkout already being displayed.
    /// The inventory never starts Git or reads a file for status.
    pub(crate) fn capture(display: &Arc<Runtime>, list: &WorktreeList) -> Option<Arc<Self>> {
        if list.worktrees.len() > 256 || active_base(display)? != Path::new(&list.worktrees_dir) {
            return None;
        }
        let mut main = list.worktrees.iter().filter(|r| r.is_main);
        let mut active = list.worktrees.iter().filter(|r| r.is_current);
        let primary = main.next()?;
        let linked = active.next()?;
        if main.next().is_some()
            || active.next().is_some()
            || primary.prunable
            || primary.path != list.repo_root
            || linked.head.is_none()
            || linked.is_main
            || linked.detached
            || linked.prunable
            || linked.path != display.workspace_key
            || linked.name != display.workspace_root.file_name()?.to_str()?
            || linked.branch.as_ref()? != &worktree_branch_name(&linked.name)
        {
            return None;
        }
        let primary = PathBuf::from(&primary.path);
        let identity = Identity::capture(display, &primary)?;
        Some(Arc::new(Self {
            display: Arc::downgrade(display),
            primary,
            identity,
            observed: Instant::now(),
        }))
    }

    pub(crate) fn fresh(&self, display: &Arc<Runtime>) -> bool {
        self.observed.elapsed() < MAX_AGE
            && self
                .display
                .upgrade()
                .is_some_and(|old| Arc::ptr_eq(&old, display))
    }

    pub(crate) fn matches(&self, latest: Option<&Self>, display: &Arc<Runtime>) -> bool {
        latest.is_some_and(|other| {
            other.fresh(display)
                && self.display.ptr_eq(&other.display)
                && self.primary == other.primary
                && self.identity == other.identity
        })
    }

    pub(super) fn primary(&self) -> &Path {
        &self.primary
    }

    pub(super) fn pin(&self, display: &Arc<Runtime>) -> Option<Vec<WorkspaceDirectory>> {
        let guards: Vec<_> = self
            .identity
            .folders
            .iter()
            .map(|(path, _)| WorkspaceDirectory::open(path))
            .collect::<Result<_, _>>()
            .ok()?;
        if !self.current(display) {
            return None;
        }
        Some(guards)
    }

    pub(super) fn marker_matches(&self, display: &Runtime) -> bool {
        file(&display.workspace_root.join(".git")).is_some_and(|id| self.identity.marker == id)
    }

    fn current(&self, display: &Runtime) -> bool {
        Identity::capture(display, &self.primary).is_some_and(|id| id == self.identity)
    }
}
