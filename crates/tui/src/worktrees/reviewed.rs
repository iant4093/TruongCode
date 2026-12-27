//! Preview and revalidate a restricted Git worktree operation. The caller
//! owns user consent. Credentials, repository scripts, arbitrary destinations,
//! startup commands and workspace switching are deliberately outside this API.

use super::{
    canonical_path, git_command, parse_porcelain_z, removal, validate_worktree_name,
    worktree_base_dir, worktree_branch_name, RawWorktree, WorktreeError,
};
use opencode_core::normalize_path;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::Command,
};

pub(super) mod browse;
pub(super) mod create;
mod remove;
pub use remove::{review_worktree_remove, ReviewedWorktreeRemove};

const MAX_ROWS: usize = 32;
const MAX_GIT_BYTES: u64 = 256 * 1024;

fn unsafe_review() -> WorktreeError {
    WorktreeError::UnsafeLocation(
        "Could not verify the managed checkout. Review the repository again.".into(),
    )
}

// Keep only the environment required to locate Git and system utilities.
// Even inspection must not run a worktree hook, fsmonitor, or remote helper.
fn git(root: &Path) -> Command {
    let mut cmd = git_command(root);
    cmd.env_clear();
    for key in [
        "PATH",
        "TMPDIR",
        "TEMP",
        "TMP",
        "SystemRoot",
        "WINDIR",
        "PATHEXT",
        "COMSPEC",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd.env("LC_ALL", "C")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["-c", "maintenance.auto=false", "-c", "gc.auto=0"]);
    removal::harden(cmd)
}

fn run(root: &Path, args: &[&str], expected: i32) -> Result<String, WorktreeError> {
    removal::inspect_command(git(root), args, expected, |out| {
        let mut text = String::new();
        out.take(MAX_GIT_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|_| unsafe_review())?;
        if text.len() > MAX_GIT_BYTES as usize {
            return Err(unsafe_review());
        }
        Ok(text)
    })
    .map_err(|_| unsafe_review())
}

fn line(root: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let text = run(root, args, 0)?;
    let text = text.trim_end_matches(['\r', '\n']);
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(unsafe_review());
    }
    Ok(text.to_owned())
}

fn commit(root: &Path) -> Result<String, WorktreeError> {
    let id = line(root, &["rev-parse", "--verify", "HEAD^{commit}"])?;
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(unsafe_review());
    }
    Ok(id)
}

// Conditional includes and worktree-specific config can introduce new
// filters only once the destination branch or gitdir exists.
const UNSAFE_CONFIG: &[&str] = &[
    "config",
    "--no-includes",
    "--name-only",
    "--get-regexp",
    r"^(filter\..*\.(process|clean|smudge)|include(if\..*)?\.path|core\.(worktree|alternaterefscommand)|extensions\.worktreeconfig)$",
];

fn check_config(root: &Path) -> Result<(), WorktreeError> {
    run(root, UNSAFE_CONFIG, 1)?;
    Ok(())
}

fn exact(path: &Path) -> Result<PathBuf, WorktreeError> {
    let meta = fs::symlink_metadata(path).map_err(|_| unsafe_review())?;
    if removal::link(&meta) || canonical_path(path).map_err(|_| unsafe_review())? != path {
        return Err(unsafe_review());
    }
    Ok(path.to_owned())
}

fn checked_input(path: &Path) -> Result<PathBuf, WorktreeError> {
    let text = path.to_str().ok_or_else(unsafe_review)?;
    if !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || text.len() > 4096
        || text.chars().any(char::is_control)
        || Path::new(&normalize_path(path)) != path
    {
        return Err(unsafe_review());
    }
    // macOS temporary directories use the standard /var -> /private/var alias.
    #[cfg(target_os = "macos")]
    for prefix in ["/tmp", "/var"] {
        if path.starts_with(prefix) {
            return Ok(
                Path::new("/private").join(path.strip_prefix("/").map_err(|_| unsafe_review())?)
            );
        }
    }
    Ok(path.to_owned())
}

#[cfg(not(windows))]
pub(crate) fn data_root(input: &Path) -> Result<PathBuf, WorktreeError> {
    checked_input(input)
}

// Windows can give the application a short TEMP path (e.g. RUNNER~1)
// or casing different from GetFinalPathNameByHandle. Expand only the
// application data or settings root. Reparse points and redirects still fail
// even if the resolved directory would be on the same volume.
#[cfg(windows)]
pub(crate) fn data_root(input: &Path) -> Result<PathBuf, WorktreeError> {
    if !input.is_absolute()
        || input
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(unsafe_review());
    }
    let ordinary = crate::runtime::strip_verbatim_prefix(input.to_path_buf());
    let path = checked_input(&ordinary)?;
    let mut resolved = PathBuf::new();
    let mut absent = false;
    for component in path.components() {
        let Component::Normal(name) = component else {
            resolved.push(component);
            continue;
        };
        let name = name.to_str().ok_or_else(unsafe_review)?;
        if name.ends_with(['.', ' ']) || name.contains(':') {
            return Err(unsafe_review());
        }
        let candidate = resolved.join(name);
        if absent || missing(&candidate)? {
            absent = true;
            resolved = candidate;
            continue;
        }
        let meta = fs::symlink_metadata(&candidate).map_err(|_| unsafe_review())?;
        if !meta.is_dir() || removal::link(&meta) {
            return Err(unsafe_review());
        }
        let canonical = canonical_path(&candidate).map_err(|_| unsafe_review())?;
        if canonical.parent() != Some(resolved.as_path()) {
            return Err(unsafe_review());
        }
        resolved = canonical;
    }
    Ok(resolved)
}

#[cfg(unix)]
fn directory_id(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn directory_id(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns this handle and info is writable for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

// Keep each directory open through review so moving it away and creating
// a different checkout at the same spelling cannot reuse its identity.
/// An open handle to the exact canonical directory that the user reviewed.
/// Keep it through a staged move and recheck it before committing the move.
#[derive(Debug)]
pub struct Pin {
    path: PathBuf,
    id: (u64, u64),
    _file: File,
}
impl Eq for Pin {}

impl PartialEq for Pin {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.id == other.id
    }
}
impl Pin {
    /// Stable volume and directory identity for verifying local previews
    /// after the original handle has been released.
    pub(crate) fn identity(&self) -> (u64, u64) {
        self.id
    }

    /// Detect replacement at the same path, including redirection through a symlink.
    pub fn is_current(&self) -> bool {
        Self::open(&self.path).is_ok_and(|current| current == *self)
    }

    /// Check both the spelling and physical identity before accepting the directory.
    pub fn open(path: &Path) -> Result<Self, WorktreeError> {
        let path = exact(path)?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            };
            options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(&path).map_err(|_| unsafe_review())?;
        let meta = file.metadata().map_err(|_| unsafe_review())?;
        if !meta.is_dir() || removal::link(&meta) {
            return Err(unsafe_review());
        }
        let id = directory_id(&file).map_err(|_| unsafe_review())?;
        Ok(Self {
            path,
            id,
            _file: file,
        })
    }
}

fn missing(path: &Path) -> Result<bool, WorktreeError> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Ok(_) => Ok(false),
        Err(_) => Err(unsafe_review()),
    }
}

#[derive(PartialEq, Eq)]
struct Scope {
    active: PathBuf,
    data: PathBuf,
    main: String,
    base: PathBuf,
    head: String,
    pins: Vec<Pin>,
    pending: Vec<PathBuf>,
    absent: Vec<PathBuf>,
    rows: Vec<RawWorktree>,
}

fn admin(root: &Path) -> Result<PathBuf, WorktreeError> {
    exact(&root.join(".git"))?;
    let path = line(root, &["rev-parse", "--absolute-git-dir"])?;
    exact(Path::new(&path))
}

fn check_link(root: &Path, owner: &Path) -> Result<Pin, WorktreeError> {
    let linked = admin(root)?;
    if linked.parent() != Some(owner.join("worktrees").as_path()) {
        return Err(unsafe_review());
    }
    for part in ["HEAD", "commondir"] {
        if !exact(&linked.join(part))?.is_file() {
            return Err(unsafe_review());
        }
    }
    removal::verify_links(root, &linked).map_err(|_| unsafe_review())?;
    Pin::open(&linked)
}

impl Scope {
    fn capture(workspace: &Path, data: &Path) -> Result<Self, WorktreeError> {
        let active = checked_input(workspace)?;
        let data = data_root(data)?;
        let mut pins = vec![Pin::open(&active)?];
        let actual_admin = admin(&active)?;
        check_config(&active)?;
        let listing = run(&active, &["worktree", "list", "--porcelain", "-z"], 0)?;
        if !listing.ends_with("\0\0") || listing.matches("\0\0").count() > 256 {
            return Err(unsafe_review());
        }
        let rows = parse_porcelain_z(listing.as_bytes());
        let mut seen = BTreeSet::new();
        if rows.iter().any(|row| row.bare || !seen.insert(&row.path)) {
            return Err(unsafe_review());
        }
        let main = checked_input(Path::new(&rows.first().ok_or_else(unsafe_review)?.path))?;
        let owner = main.join(".git");
        pins.extend([Pin::open(&main)?, Pin::open(&owner)?]);
        if main != active {
            pins.push(check_link(&active, &owner)?);
            if admin(&main)? != owner {
                return Err(unsafe_review());
            }
            check_config(&main)?;
        } else if actual_admin != owner {
            return Err(unsafe_review());
        }
        let head = commit(&active)?;
        if !rows.iter().any(|row| {
            Path::new(&row.path) == active && !row.prunable && row.head.as_ref() == Some(&head)
        }) {
            return Err(unsafe_review());
        }
        let base = worktree_base_dir(&data, &main);
        if rows
            .iter()
            .any(|row| data.starts_with(Path::new(&row.path)))
        {
            return Err(unsafe_review());
        }
        let mut pending = Vec::new();
        let mut anchor = data.as_path();
        while missing(anchor)? {
            if pending.len() >= 16 {
                return Err(unsafe_review());
            }
            pending.push(anchor.to_owned());
            anchor = anchor.parent().ok_or_else(unsafe_review)?;
        }
        pins.push(Pin::open(anchor)?);
        pending.reverse();
        for path in [data.join("worktrees"), base.clone()] {
            if missing(&path)? {
                pending.push(path);
            } else {
                pins.push(Pin::open(&path)?);
            }
        }
        // Reject redirects in Git's own metadata before any branch creation.
        for part in ["config", "HEAD", "packed-refs"] {
            let path = owner.join(part);
            if !missing(&path)? && !exact(&path)?.is_file() {
                return Err(unsafe_review());
            }
        }
        let mut absent = Vec::new();
        for part in [
            "worktrees",
            "refs",
            "refs/heads",
            "refs/heads/truongcode",
            "logs",
            "logs/refs",
            "logs/refs/heads",
            "logs/refs/heads/truongcode",
            "objects",
        ] {
            let path = owner.join(part);
            if missing(&path)? {
                absent.push(path);
            } else {
                pins.push(Pin::open(&path)?);
            }
        }
        Ok(Self {
            active,
            data,
            main: normalize_path(&main),
            base,
            head,
            pins,
            pending,
            absent,
            rows,
        })
    }

    fn eligible(&self, row: &RawWorktree) -> Option<String> {
        let path = Path::new(&row.path);
        let name = path.file_name()?.to_str()?;
        if row.detached
            || row.prunable
            || path.parent()? != self.base
            || name.trim() != name
            || validate_worktree_name(name).is_err()
            || row.branch.as_ref()? != &worktree_branch_name(name)
        {
            return None;
        }
        Some(name.to_owned())
    }

    fn verify(
        &self,
        row: &RawWorktree,
        name: String,
    ) -> Result<(ManagedWorktree, Pin, Pin), WorktreeError> {
        let path = self.base.join(&name);
        let checkout = Pin::open(&path)?;
        let metadata = check_link(&path, &Path::new(&self.main).join(".git"))?;
        let branch = worktree_branch_name(&name);
        let head = commit(&path)?;
        if line(&path, &["symbolic-ref", "HEAD"])? != format!("refs/heads/{branch}")
            || Some(&head) != row.head.as_ref()
        {
            return Err(unsafe_review());
        }
        Ok((
            ManagedWorktree {
                name,
                branch,
                head,
                is_current: path == self.active,
                locked: row.locked,
            },
            checkout,
            metadata,
        ))
    }
}

/// Verified metadata only. Never includes private directories, arbitrary
/// branch names, startup output, commit messages or lock reasons.
#[derive(Debug, PartialEq, Eq)]
pub struct ManagedWorktree {
    pub name: String,
    pub branch: String,
    pub head: String,
    pub is_current: bool,
    pub locked: bool,
}

/// A bounded inventory for one checkout. Recheck after review before use.
#[derive(PartialEq)]
pub struct ReviewedWorktrees {
    scope: Scope,
    entries: Vec<ManagedWorktree>,
    truncated: bool,
}
impl ReviewedWorktrees {
    pub fn repo_root(&self) -> &str {
        &self.scope.main
    }
    pub fn entries(&self) -> &[ManagedWorktree] {
        &self.entries
    }
    pub fn truncated(&self) -> bool {
        self.truncated
    }
    pub fn recheck(&self) -> Result<(), WorktreeError> {
        if self != &review_managed_worktrees(&self.scope.active, &self.scope.data)? {
            return Err(unsafe_review());
        }
        Ok(())
    }
}

/// Inspect only intact, linked, app-managed checkouts. No directories are
/// created and no permission decision is made by this blocking helper.
pub fn review_managed_worktrees(
    workspace: &Path,
    data_dir: &Path,
) -> Result<ReviewedWorktrees, WorktreeError> {
    let mut scope = Scope::capture(workspace, data_dir)?;
    let mut entries = Vec::new();
    let mut names = BTreeSet::new();
    let mut truncated = false;
    for row in &scope.rows {
        let Some(name) = scope.eligible(row) else {
            continue;
        };
        if !names.insert(name.to_ascii_lowercase()) {
            return Err(unsafe_review());
        }
        if entries.len() == MAX_ROWS {
            truncated = true;
            continue;
        }
        let (item, folder, admin) = scope.verify(row, name)?;
        entries.push(item);
        scope.pins.extend([folder, admin]);
    }
    Ok(ReviewedWorktrees {
        scope,
        entries,
        truncated,
    })
}

/// One immutable checkout request. Paths are for the local review prompt.
#[derive(PartialEq)]
pub struct ReviewedWorktreeCreate {
    scope: Scope,
    name: String,
    branch: String,
    destination: String,
}

impl ReviewedWorktreeCreate {
    pub fn repo_root(&self) -> &str {
        &self.scope.main
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn branch(&self) -> &str {
        &self.branch
    }
    pub fn destination(&self) -> &str {
        &self.destination
    }
    pub fn head(&self) -> &str {
        &self.scope.head
    }

    /// Recheck the live scope. The caller must confirm the reviewed action
    /// still belongs to the active request immediately before applying it.
    pub fn create(
        self,
        still_allowed: impl Fn() -> bool,
    ) -> Result<ManagedWorktree, WorktreeError> {
        let commit = self.scope.head.clone();
        self.create_at(&commit, still_allowed)
            .map(|(entry, _, _)| entry)
    }

    // Only a checked, exact commit may cross into Git. The desktop also
    // keeps both destination handles until its separate setup review ends.
    fn create_at(
        self,
        selected: &str,
        still_allowed: impl Fn() -> bool,
    ) -> Result<(ManagedWorktree, Pin, Pin), WorktreeError> {
        if self != review_worktree_create(&self.scope.active, &self.scope.data, &self.name)?
            || !still_allowed()
        {
            return Err(unsafe_review());
        }
        let mut created = Vec::new();
        for path in &self.scope.pending {
            let parent = path.parent().ok_or_else(unsafe_review)?;
            let pin = Pin::open(parent)?;
            if !self.scope.pins.iter().chain(&created).any(|p| p == &pin) {
                return Err(unsafe_review());
            }
            fs::create_dir(path).map_err(|_| unsafe_review())?;
            created.push(Pin::open(path)?);
        }
        check_config(&self.scope.active)?;
        if commit(&self.scope.active)? != self.scope.head || !still_allowed() {
            return Err(unsafe_review());
        }
        // The caller's check may block on an application lock. Look again
        // for directory replacements and newly occupied paths after it.
        for pin in self.scope.pins.iter().chain(&created) {
            if &Pin::open(&pin.path)? != pin {
                return Err(unsafe_review());
            }
        }
        for path in &self.scope.absent {
            if !missing(path)? {
                return Err(unsafe_review());
            }
        }
        // Use the reviewed commit, never a moving ref. A competing creator
        // may own a failed destination. Leave any cleanup to Git.
        run(
            &self.scope.active,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                &self.branch,
                "--",
                &self.destination,
                selected,
            ],
            0,
        )?;
        let after = Scope::capture(&self.scope.active, &self.scope.data)?;
        let row = after
            .rows
            .iter()
            .find(|r| Path::new(&r.path) == Path::new(&self.destination))
            .ok_or_else(unsafe_review)?;
        if after.main != self.scope.main
            || after.eligible(row).as_deref() != Some(self.name.as_str())
        {
            return Err(unsafe_review());
        }
        let (entry, directory, admin) = after.verify(row, self.name)?;
        if entry.head != selected || entry.is_current || entry.locked {
            return Err(unsafe_review());
        }
        Ok((entry, directory, admin))
    }
}

/// Prepare a checkout at exactly the current HEAD under the managed data
/// directory. The only caller-selected component is a validated branch slug.
pub fn review_worktree_create(
    workspace: &Path,
    data_dir: &Path,
    name: &str,
) -> Result<ReviewedWorktreeCreate, WorktreeError> {
    validate_worktree_name(name)?;
    if name != name.trim() {
        return Err(WorktreeError::NameInvalid);
    }
    prepare_create(Scope::capture(workspace, data_dir)?, name)
}

fn prepare_create(mut scope: Scope, name: &str) -> Result<ReviewedWorktreeCreate, WorktreeError> {
    let branch = worktree_branch_name(name);
    let destination = scope.base.join(name);
    if scope.rows.iter().any(|r| Path::new(&r.path) == destination) {
        return Err(unsafe_review());
    }
    let owner = Path::new(&scope.main).join(".git");
    for path in [
        destination.clone(),
        owner.join("worktrees").join(name),
        owner.join("refs/heads").join(&branch),
        owner.join("logs/refs/heads").join(&branch),
    ] {
        if !missing(&path)? {
            return Err(unsafe_review());
        }
        scope.absent.push(path);
    }
    run(
        &scope.active,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
        1,
    )?;
    Ok(ReviewedWorktreeCreate {
        scope,
        name: name.to_owned(),
        branch,
        destination: normalize_path(&destination),
    })
}

fn small_metadata(path: &Path, limit: u64) -> Result<String, WorktreeError> {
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
    file.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|_| unsafe_review())?;
    if text.len() as u64 > limit {
        return Err(unsafe_review());
    }
    Ok(text)
}

fn one_line(path: &Path) -> Result<String, WorktreeError> {
    let text = small_metadata(path, 8192)?;
    let value = text.strip_suffix('\n').unwrap_or(&text);
    let value = value.strip_suffix('\r').unwrap_or(value);
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(unsafe_review());
    }
    Ok(value.to_owned())
}

fn check_mapping(
    checkout: &Path,
    admin: &Path,
    owner: &Path,
    entry: &ManagedWorktree,
) -> Result<(), WorktreeError> {
    if admin != owner.join("worktrees").join(&entry.name)
        || !missing(&owner.join("config.worktree"))?
        || one_line(&admin.join("commondir"))? != "../.."
        || one_line(&admin.join("HEAD"))? != format!("ref: refs/heads/{}", entry.branch)
        || one_line(&checkout.join(".git"))? != format!("gitdir: {}", normalize_path(admin))
        || one_line(&admin.join("gitdir"))? != normalize_path(&checkout.join(".git"))
    {
        return Err(unsafe_review());
    }
    Ok(())
}

/// An exact managed checkout with its source, destination and Git metadata
/// pinned during a review. No file from a moved conversation is copied here.
#[derive(PartialEq, Eq)]
pub struct ReviewedWorktreeMove {
    scope: Scope,
    checkout: Pin,
    admin: Pin,
    entry: ManagedWorktree,
    destination: String,
}

impl std::fmt::Debug for ReviewedWorktreeMove {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReviewedWorktreeMove")
            .finish_non_exhaustive()
    }
}

fn reviewed_target(
    workspace: &Path,
    data: &Path,
    name: &str,
) -> Result<ReviewedWorktreeMove, WorktreeError> {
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
    check_mapping(&root, &admin.path, &owner, &entry)?;
    if Path::new(&line(
        &root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?) != owner
    {
        return Err(unsafe_review());
    }
    Ok(ReviewedWorktreeMove {
        scope,
        checkout,
        admin,
        entry,
        destination,
    })
}

/// Inspect a named checkout without loading its project configuration,
/// running startup commands, or changing any worktree files.
pub fn review_worktree_move(
    workspace: &Path,
    data: &Path,
    name: &str,
) -> Result<ReviewedWorktreeMove, WorktreeError> {
    let review = reviewed_target(workspace, data, name)?;
    if !review.is_current() {
        return Err(unsafe_review());
    }
    Ok(review)
}

impl ReviewedWorktreeMove {
    // A change preview belongs to a single pinned, explicitly chosen
    // checkout. The caller also applies both workspaces' path policies.
    pub(crate) fn change_examples(&self) -> Result<Vec<String>, WorktreeError> {
        self.recheck()?;
        let names =
            removal::change_examples(Path::new(self.repo_root()), Path::new(self.destination()))?;
        self.recheck()?;
        Ok(names)
    }

    pub fn repo_root(&self) -> &str {
        &self.scope.main
    }
    pub fn destination(&self) -> &str {
        &self.destination
    }
    pub fn entry(&self) -> &ManagedWorktree {
        &self.entry
    }

    /// Rerun the full Git validation after the permission round trip.
    pub fn recheck(&self) -> Result<(), WorktreeError> {
        if self != &review_worktree_move(&self.scope.active, &self.scope.data, &self.entry.name)? {
            return Err(unsafe_review());
        }
        Ok(())
    }

    /// A short final check after waiting for the database writer. Do not
    /// spawn Git or load settings while the transaction is open.
    pub fn is_current(&self) -> bool {
        let owner = Path::new(&self.scope.main).join(".git");
        self.scope.pins.iter().all(Pin::is_current)
            && self.checkout.is_current()
            && self.admin.is_current()
            && check_mapping(&self.checkout.path, &self.admin.path, &owner, &self.entry).is_ok()
            && missing(&self.admin.path.join("locked")).is_ok_and(|absent| absent)
            && self.branch_current(&owner).is_ok_and(|current| current)
    }

    fn branch_current(&self, owner: &Path) -> Result<bool, WorktreeError> {
        let reference = format!("refs/heads/{}", self.entry.branch);
        let path = owner.join(&reference);
        if !missing(&path)? {
            return Ok(one_line(&path)? == self.entry.head);
        }
        // A regular Git maintenance run can pack an otherwise unchanged
        // branch. Only accept a unique, exact reference to the reviewed tip.
        let packed = small_metadata(&owner.join("packed-refs"), MAX_GIT_BYTES)?;
        let mut refs = packed.lines().filter_map(|line| {
            let (oid, name) = line.split_once(' ')?;
            (name == reference).then_some(oid)
        });
        Ok(refs.next() == Some(self.entry.head.as_str()) && refs.next().is_none())
    }
}
