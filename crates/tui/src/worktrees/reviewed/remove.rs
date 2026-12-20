//! Removal by name is deliberately narrower than the desktop's Worktrees
//! command. The caller reviews an exact live checkout, never a supplied path.
//! There is no fallback to pruning, deleting a branch or forcing Git.

use super::{
    check_config, exact, git, line, missing, normalize_path, removal, run, unsafe_review,
    validate_worktree_name, ManagedWorktree, Pin, Scope, WorktreeError,
};
use opencode_core::background_shells::BackgroundShells;
use opencode_storage::repository::SqliteRepository;
use std::{
    fs,
    io::{Read, Seek},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn one_line(path: &Path) -> Result<String, WorktreeError> {
    let mut text = String::new();
    let path = exact(path)?;
    if !path.is_file() {
        return Err(unsafe_review());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path).map_err(|_| unsafe_review())?;
    let meta = file.metadata().map_err(|_| unsafe_review())?;
    if !meta.is_file() || removal::link(&meta) {
        return Err(unsafe_review());
    }
    file.take(8193)
        .read_to_string(&mut text)
        .map_err(|_| unsafe_review())?;
    let value = text.strip_suffix('\n').unwrap_or(&text);
    let value = value.strip_suffix('\r').unwrap_or(value);
    if text.len() > 8192 || value.is_empty() || value.chars().any(char::is_control) {
        return Err(unsafe_review());
    }
    Ok(value.to_owned())
}

// Git removes the private administrative directory too. Refuse extra files
// (including local config, operation state, private refs and unknown backups)
// even when porcelain reports a clean checkout.
fn check_admin(
    checkout: &Path,
    admin: &Path,
    owner: &Path,
    entry: &ManagedWorktree,
) -> Result<Option<String>, WorktreeError> {
    if admin != owner.join("worktrees").join(&entry.name)
        || !missing(&owner.join("config.worktree"))?
        || one_line(&admin.join("commondir"))? != "../.."
        || one_line(&admin.join("HEAD"))? != format!("ref: refs/heads/{}", entry.branch)
        || one_line(&checkout.join(".git"))? != format!("gitdir: {}", normalize_path(admin))
        || one_line(&admin.join("gitdir"))? != normalize_path(&checkout.join(".git"))
    {
        return Err(unsafe_review());
    }
    let mut original = None;
    let private = fs::read_dir(admin).map_err(|_| unsafe_review())?;
    for child in private {
        let child = child.map_err(|_| unsafe_review())?;
        let path = exact(&child.path())?;
        match child.file_name().to_str() {
            Some("HEAD" | "commondir" | "gitdir" | "index") if path.is_file() => {}
            Some("ORIG_HEAD") if path.is_file() => {
                let id = one_line(&path)?;
                if id.len() != entry.head.len() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(unsafe_review());
                }
                original = Some(id);
            }
            Some("logs" | "refs") if path.is_dir() => {
                for extra in fs::read_dir(&path).map_err(|_| unsafe_review())? {
                    let extra = extra.map_err(|_| unsafe_review())?;
                    if extra.path() != admin.join("logs/HEAD") || !exact(&extra.path())?.is_file() {
                        return Err(unsafe_review());
                    }
                }
            }
            _ => return Err(unsafe_review()),
        }
    }
    Ok(original)
}

/// A one-use, locally reviewed checkout. Keep the repository, checkout and
/// both Git directories pinned for the entire permission dialog.
#[derive(PartialEq)]
pub struct ReviewedWorktreeRemove {
    scope: Scope,
    checkout: Pin,
    admin: Pin,
    entry: ManagedWorktree,
    destination: String,
    text: removal::TextSettings,
    original: Option<String>,
}

/// Refuse uncertain, dirty, detached, locked, active or non-managed checkouts
/// before asking for consent. This inspection does not switch workspaces.
pub fn review_worktree_remove(
    workspace: &Path,
    data: &Path,
    name: &str,
) -> Result<ReviewedWorktreeRemove, WorktreeError> {
    validate_worktree_name(name)?;
    if name.trim() != name {
        return Err(WorktreeError::NameInvalid);
    }
    let scope = Scope::capture(workspace, data)?;
    if !scope.pending.is_empty() {
        return Err(unsafe_review());
    }
    let root = scope.base.join(name);
    let destination = normalize_path(&root);
    let row = scope
        .rows
        .iter()
        .find(|r| r.path == destination)
        .ok_or_else(unsafe_review)?;
    if scope.eligible(row).as_deref() != Some(name) || row.locked || scope.active.starts_with(&root)
    {
        return Err(unsafe_review());
    }
    if scope.rows.iter().any(|other| {
        other.path != destination
            && (other.path.eq_ignore_ascii_case(&destination)
                || other.branch == row.branch
                || Path::new(&other.path).starts_with(&root)
                || root.starts_with(&other.path))
    }) {
        return Err(unsafe_review());
    }
    let (entry, checkout, admin) = scope.verify(row, name.to_owned())?;
    let main = Path::new(&scope.main);
    check_config(&root)?;
    let owner = main.join(".git");
    let original = check_admin(&root, &admin.path, &owner, &entry)?;
    if Path::new(&line(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?) != owner
    {
        return Err(unsafe_review());
    }
    if let Some(id) = original.as_deref().filter(|id| *id != entry.head) {
        run(&root, &["merge-base", "--is-ancestor", id, &entry.head], 0)?;
    }
    // Include empty and ignored directories. No --exclude-standard or
    // tracked-only status setting should turn them into deletion candidates.
    if !run(&root, &["ls-files", "--others", "--directory", "-z"], 0)?.is_empty() {
        return Err(WorktreeError::DirtyWorktree);
    }
    let text = removal::verified_clean(main, &root)?;
    Ok(ReviewedWorktreeRemove {
        scope,
        checkout,
        admin,
        entry,
        destination,
        original,
        text,
    })
}

impl ReviewedWorktreeRemove {
    pub fn repo_root(&self) -> &str {
        &self.scope.main
    }
    pub fn destination(&self) -> &str {
        &self.destination
    }
    pub fn entry(&self) -> &ManagedWorktree {
        &self.entry
    }

    fn pins_current(&self) -> bool {
        self.scope.pins.iter().all(Pin::is_current)
            && self.admin.is_current()
            && self.checkout.is_current()
    }

    /// Catch changes during host validation. Reject any extra output, even
    /// files hidden by ordinary status and unexpected metadata or warnings.
    fn final_check(&self, deadline: Instant) -> Result<(), WorktreeError> {
        let root = Path::new(&self.destination);
        if check_admin(
            root,
            &self.admin.path,
            &Path::new(&self.scope.main).join(".git"),
            &self.entry,
        )? != self.original
        {
            return Err(unsafe_review());
        }
        let mut config = git(root);
        config.args(super::UNSAFE_CONFIG);
        bounded(config, deadline, 1, Some(&[]))?;
        let mut others = git(root);
        others.args(["ls-files", "--others", "--directory", "-z"]);
        bounded(others, deadline, 0, Some(&[]))?;
        let mut status = self.text.apply(git(root));
        status.args([
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--no-ahead-behind",
            "--untracked-files=all",
            "--ignored",
            "--ignore-submodules=none",
        ]);
        let expected = format!(
            "# branch.oid {}\0# branch.head {}\0",
            self.entry.head, self.entry.branch
        );
        bounded(status, deadline, 0, Some(expected.as_bytes()))
    }

    /// The caller holds its UI reservation throughout this operation. The
    /// final token check must be nonblocking and must not use the repository.
    pub fn remove(
        self,
        repository: &SqliteRepository,
        revalidate: impl FnOnce() -> bool,
        still_allowed: impl Fn() -> bool,
    ) -> Result<(), WorktreeError> {
        let root = Path::new(&self.destination);
        let _directory = BackgroundShells::global()
            .reserve_worktree_removal(root)
            .ok_or(WorktreeError::WorktreeInUse)?;
        if self != review_worktree_remove(&self.scope.active, &self.scope.data, &self.entry.name)?
            || !revalidate()
        {
            return Err(unsafe_review());
        }
        let mut command = self.text.apply(git(Path::new(&self.scope.main)));
        command.args(["worktree", "remove", "--", &self.destination]);
        let verified = Instant::now();
        let path = root.to_owned();
        repository
            .with_unused_worktree(&path, move || {
                if !still_allowed()
                    || !self.pins_current()
                    || verified.elapsed() > Duration::from_secs(1)
                {
                    return Err(unsafe_review());
                }
                let deadline = Instant::now() + Duration::from_secs(3);
                self.final_check(deadline)?;
                if !self.pins_current()
                    || !still_allowed()
                    || deadline.saturating_duration_since(Instant::now()) < Duration::from_secs(1)
                {
                    return Err(unsafe_review());
                }
                // A Windows checkout and its admin directory cannot be removed
                // while our comparison handles are open.
                drop(self);
                bounded(command, deadline, 0, None)
            })
            .map_err(|_| unsafe_review())?
            .ok_or(WorktreeError::WorktreeInUse)?
    }
}

// The storage writer reservation is held only for the final admission and
// this local Git command. Keep its lifetime below the SQLite busy timeout.
fn bounded(
    mut command: Command,
    deadline: Instant,
    code: i32,
    expected: Option<&[u8]>,
) -> Result<(), WorktreeError> {
    if Instant::now() >= deadline {
        return Err(unsafe_review());
    }
    let mut capture = None;
    if expected.is_some() {
        let file = tempfile::tempfile().map_err(|_| unsafe_review())?;
        command
            .stdout(file.try_clone().map_err(|_| unsafe_review())?)
            .stderr(file.try_clone().map_err(|_| unsafe_review())?);
        capture = Some(file);
    } else {
        command.stdout(Stdio::null()).stderr(Stdio::null());
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command
        .stdin(Stdio::null())
        .spawn()
        .map_err(|_| unsafe_review())?;
    #[cfg(unix)]
    let group = super::super::process_group_of(child.id());
    #[cfg(windows)]
    let job = {
        use std::os::windows::io::AsHandle;
        opencode_core::background_shells::WindowsJob::attach(child.as_handle())
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.code() == Some(code) => break,
            Ok(Some(_)) => return Err(unsafe_review()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                #[cfg(unix)]
                super::super::kill_process_tree(&mut child, group);
                #[cfg(windows)]
                if let Some(job) = job {
                    job.kill();
                }
                let _ = child.kill();
                let _ = child.wait();
                return Err(unsafe_review());
            }
        }
    }
    if let (Some(mut file), Some(expected)) = (capture, expected) {
        let mut bytes = Vec::new();
        file.rewind()
            .and_then(|()| file.take(expected.len() as u64 + 1).read_to_end(&mut bytes))
            .map_err(|_| unsafe_review())?;
        if bytes != expected {
            return Err(unsafe_review());
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
#[test]
fn stalled_final_git_command_is_reaped_before_the_database_timeout() {
    let mut command = Command::new("/bin/sleep");
    command.arg("30");
    let start = Instant::now();
    assert!(bounded(command, start + Duration::from_millis(60), 0, None).is_err());
    assert!(start.elapsed() < Duration::from_secs(4));
}
