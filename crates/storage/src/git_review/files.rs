//! Opt-in, metadata-only status for the visible Files tree. Never assemble a
//! patch or return a path from Git. Only the caller's row numbers cross back.

use super::{
    validate_relative_path, worktree_status, GitRecords, GitRunner, GitWorktreePath, Metadata,
    SnapshotError,
};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

mod managed;
pub use managed::listed_worktree_status;

const MAX_FILES: usize = 2000;
// Leave room for quoting, the executable path and Git's fixed options on Windows.
const BATCH_BYTES: usize = 12 * 1024;
const MAX_BATCHES: usize = 8;
pub(super) const STATUS_ARGS: &[&str] = &[
    "status",
    "--porcelain=v1",
    "--ignore-submodules=all",
    "-z",
    "--untracked-files=all",
    "--no-renames",
    "--",
];

/// Indices into the exact listing supplied, paired with Git porcelain XY.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ListedGitStatus {
    /// Only visible changed paths. A missing entry makes no claim of cleanliness.
    pub changes: Vec<(usize, String)>,
    /// The lookup was bounded or a listed file could not be checked.
    pub partial: bool,
}

fn unavailable() -> SnapshotError {
    SnapshotError::Git("Git status is unavailable for these files.".into())
}

pub(super) fn direct(path: &Path, directory: bool) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        !m.is_symlink() && if directory { m.is_dir() } else { m.is_file() }
    })
}

// File status has no authority to discover a parent checkout, linked
// worktree metadata or alternate object databases outside the project.
pub(super) fn local_metadata(root: &Path, allow: &impl Fn(&str) -> bool) -> bool {
    if !allow(".") {
        return false;
    }
    for (path, directory, required) in [
        (".git", true, true),
        (".git/config", false, true),
        (".git/HEAD", false, true),
        (".git/objects", true, true),
        (".git/refs", true, true),
        (".git/refs/heads", true, false),
        (".git/objects/info", true, false),
        (".git/objects/pack", true, false),
        (".git/info", true, false),
        (".git/info/exclude", false, false),
        (".git/info/attributes", false, false),
        (".git/index", false, false),
        (".git/packed-refs", false, false),
    ] {
        if !allow(path) {
            return false;
        }
        let full = root.join(path);
        if !direct(&full, directory) && (required || !absent(&full)) {
            return false;
        }
    }
    [
        ".git/commondir",
        ".git/objects/info/alternates",
        ".git/objects/info/http-alternates",
    ]
    .into_iter()
    .all(|path| allow(path) && absent(&root.join(path)))
}

pub(super) fn absent(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn listed_path(root: &Path, name: &str, allow: &impl Fn(&str) -> bool) -> bool {
    if name
        .split('/')
        .any(|part| part.is_empty() || part.starts_with('.'))
        || name.chars().any(char::is_control)
        || validate_relative_path(name).is_err()
        || !allow(name)
    {
        return false;
    }
    let path = root.join(name);
    direct(&path, false) && path.canonicalize().is_ok_and(|real| real == path)
}

/// Return bounded, read-only changes for ordinary visible files in a direct
/// checkout. The caller must revalidate its active owner whenever asked for
/// "." and apply the current read/global policy to each supplied path.
/// Unavailable or unsafe sources are errors, never empty successes.
pub fn listed_git_status(
    workspace: &Path,
    listed: &[&str],
    allow: impl Fn(&str) -> bool,
    shell: impl Fn(&str) -> bool,
) -> Result<ListedGitStatus, SnapshotError> {
    read_status(workspace, None, listed, allow, shell)
}

pub(super) fn status_allowed(shell: &impl Fn(&str) -> bool) -> bool {
    [
        "git",
        "git config",
        "git config --local --no-includes --null --name-only --list",
        &super::isolation::text_command(),
        "git status",
        "git status --porcelain=v1",
    ]
    .into_iter()
    .all(shell)
}

fn read_status(
    workspace: &Path,
    managed: Option<&managed::Link>,
    listed: &[&str],
    allow: impl Fn(&str) -> bool,
    shell: impl Fn(&str) -> bool,
) -> Result<ListedGitStatus, SnapshotError> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let trusted = || match managed {
        Some(link) => link.verify(workspace, &allow),
        None => local_metadata(workspace, &allow),
    };
    if listed.len() > MAX_FILES || !status_allowed(&shell) || !direct(workspace, true) || !trusted()
    {
        return Err(unavailable());
    }
    let root = workspace.canonicalize().map_err(|_| unavailable())?;
    let runner = GitRunner {
        commands: None,
        checkout: GitWorktreePath::new(&root).map_err(|_| unavailable())?,
        prefix: String::new(),
        deadline,
        metadata: managed.map_or(Ok(Metadata::Direct), managed::Link::metadata)?,
        autocrlf: Default::default(),
    };
    let mut changes = Vec::new();
    let mut partial = false;
    let mut remaining = listed.iter().copied().enumerate().peekable();
    for _ in 0..MAX_BATCHES {
        let mut batch = STATUS_ARGS.to_vec();
        let mut indices = HashMap::new();
        let mut room = BATCH_BYTES;
        while let Some(&(index, name)) = remaining.peek() {
            if Instant::now() >= deadline {
                return Err(unavailable());
            }
            let cost = name.len() + 4;
            if cost > BATCH_BYTES {
                remaining.next();
                partial = true;
                continue;
            }
            if cost > room {
                break;
            }
            remaining.next();
            if !listed_path(&root, name, &allow) {
                partial = true;
                continue;
            }
            if indices.insert(name, index).is_some() {
                return Err(unavailable());
            }
            room -= cost;
            batch.push(name);
        }
        if indices.is_empty() {
            break;
        }
        if !shell(&format!("git {}", batch.join(" "))) || !trusted() {
            return Err(unavailable());
        }
        // Recheck ownership and both metadata links between config
        // inspection and each subsequent child, including status.
        runner.load_autocrlf().map_err(|_| unavailable())?;
        if !trusted() {
            return Err(unavailable());
        }
        runner.check_config().map_err(|_| unavailable())?;
        if !trusted() {
            return Err(unavailable());
        }
        let output = runner
            .run_command(&batch, 64 * 1024)
            .map_err(|_| unavailable())?;
        if !output.success || output.truncated || !output.stderr.is_empty() {
            return Err(unavailable());
        }
        let mut rows = GitRecords::new(&output.stdout, false);
        while let Some(chunk) = rows.next_token()? {
            let (status, raw) = worktree_status(chunk)?;
            let name = std::str::from_utf8(raw).map_err(|_| unavailable())?;
            let Some(index) = indices.remove(name) else {
                // A directory replacement, duplicate or a path whose spelling
                // changed must not be attributed to a different row.
                return Err(unavailable());
            };
            if status == b"!!" || !listed_path(&root, name, &allow) {
                partial = true;
                continue;
            }
            let code = std::str::from_utf8(status).map_err(|_| unavailable())?;
            changes.push((index, code.to_owned()));
        }
        if remaining.peek().is_none() {
            break;
        }
    }
    if Instant::now() >= deadline || !trusted() {
        return Err(unavailable());
    }
    partial |= remaining.peek().is_some();
    changes.sort_unstable_by_key(|(index, _)| *index);
    Ok(ListedGitStatus { changes, partial })
}
