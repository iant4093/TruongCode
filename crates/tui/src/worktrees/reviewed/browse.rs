//! Local worktree metadata for the terminal's explicit project picker.
//! Check registrations in both directions before letting Git inspect them.
//! The operation never calls checkout, status, startup scripts or remotes.
use super::*;
use crate::worktrees::WorktreeInfo;
use std::collections::BTreeMap;

#[derive(PartialEq, Eq)]
pub(crate) struct ProjectWorktrees {
    scope: Scope,
    entries: Vec<WorktreeInfo>,
}

impl ProjectWorktrees {
    pub(crate) fn entries(&self) -> &[WorktreeInfo] {
        &self.entries
    }

    pub(crate) fn repo_root(&self) -> &str {
        &self.scope.main
    }

    pub(crate) fn current(&self) -> bool {
        self.scope.pins.iter().all(Pin::is_current)
    }

    pub(crate) fn recheck(
        &self,
        allow: impl FnMut(&Path, &str) -> bool,
    ) -> Result<(), WorktreeError> {
        if &browse_project_worktrees(&self.scope.active, &self.scope.data, allow)? != self {
            return Err(unsafe_review());
        }
        Ok(())
    }
}

// Never turn untrusted Git metadata into a UNC, device or relative lookup.
fn local(path: &Path) -> Result<PathBuf, WorktreeError> {
    let text = path.to_str().ok_or_else(unsafe_review)?;
    if text.starts_with("//") || text.starts_with('\\') || text.contains('\u{fffd}') {
        return Err(unsafe_review());
    }
    #[cfg(windows)]
    if !matches!(path.components().next(),Some(Component::Prefix(prefix))
        if matches!(prefix.kind(),std::path::Prefix::Disk(_)))
    {
        return Err(unsafe_review());
    }
    #[cfg(windows)]
    opencode_tools::path_guard::validate_windows_input(path, path).map_err(|_| unsafe_review())?;
    checked_input(path)
}

fn permit(
    root: &Path,
    relative: &str,
    allow: &mut impl FnMut(&Path, &str) -> bool,
) -> Result<(), WorktreeError> {
    allow(root, relative)
        .then_some(())
        .ok_or_else(unsafe_review)
}

fn pointer(path: &Path) -> Result<PathBuf, WorktreeError> {
    let value = one_line(&path.join(".git"))?;
    local(Path::new(
        value.strip_prefix("gitdir: ").ok_or_else(unsafe_review)?,
    ))
}

fn main_checkout(
    active: &Path,
    allow: &mut impl FnMut(&Path, &str) -> bool,
) -> Result<PathBuf, WorktreeError> {
    permit(active, ".git", allow)?;
    let marker = exact(&active.join(".git"))?;
    if marker.is_dir() {
        return Ok(active.to_owned());
    }
    let linked = pointer(active)?;
    let main = linked.ancestors().nth(3).ok_or_else(unsafe_review)?;
    if linked.parent() != Some(main.join(".git/worktrees").as_path()) {
        return Err(unsafe_review());
    }
    permit(main, ".git", allow)?;
    Ok(main.to_owned())
}

fn checked_head(
    root: &Path,
    admin: &Path,
    main: &Path,
    allow: &mut impl FnMut(&Path, &str) -> bool,
) -> Result<String, WorktreeError> {
    let head = one_line(&admin.join("HEAD"))?;
    if let Some(branch) = head.strip_prefix("ref: refs/heads/") {
        let name = Path::new(branch);
        if branch.len() > 1024
            || branch.is_empty()
            || branch.contains('\\')
            || !name.components().all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(unsafe_review());
        }
        #[cfg(windows)]
        opencode_tools::path_guard::validate_windows_input(name, main)
            .map_err(|_| unsafe_review())?;
        let relative = format!(".git/refs/heads/{branch}");
        permit(root, &relative, allow)?;
        permit(main, &relative, allow)?;
        let mut path = main.to_owned();
        for part in Path::new(&relative).components() {
            path.push(part);
            if missing(&path)? {
                break;
            }
            exact(&path)?;
            if path == main.join(&relative) && !path.is_file() {
                return Err(unsafe_review());
            }
        }
    } else if !matches!(head.len(), 40 | 64) || !head.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(unsafe_review());
    }
    Ok(head)
}

type Registrations = BTreeMap<PathBuf, (String, Vec<Pin>)>;

fn registrations(
    main: &Path,
    allow: &mut impl FnMut(&Path, &str) -> bool,
) -> Result<Registrations, WorktreeError> {
    let owner = main.join(".git");
    let mut pins = vec![Pin::open(main)?, Pin::open(&owner)?];
    for part in [
        "HEAD",
        "config",
        "packed-refs",
        "objects",
        "refs",
        "refs/heads",
        "refs/heads/truongcode",
        "worktrees",
        "objects/info",
        "logs",
        "logs/refs",
        "logs/refs/heads",
        "logs/refs/heads/truongcode",
    ] {
        permit(main, &format!(".git/{part}"), allow)?;
        let path = owner.join(part);
        if !missing(&path)? {
            exact(&path)?;
            if matches!(part, "HEAD" | "config" | "packed-refs") && !path.is_file() {
                return Err(unsafe_review());
            }
        }
    }
    for part in [
        "config.worktree",
        "commondir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        permit(main, &format!(".git/{part}"), allow)?;
        if !missing(&owner.join(part))? {
            return Err(unsafe_review());
        }
    }
    let head = checked_head(main, &owner, main, allow)?;
    let mut rows = BTreeMap::new();
    let worktrees = owner.join("worktrees");
    if missing(&worktrees)? {
        rows.insert(main.to_owned(), (head, pins));
        return Ok(rows);
    }
    pins.push(Pin::open(&worktrees)?);
    rows.insert(main.to_owned(), (head, pins));
    for entry in fs::read_dir(&worktrees).map_err(|_| unsafe_review())? {
        let entry = entry.map_err(|_| unsafe_review())?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| unsafe_review())?;
        if rows.len() >= MAX_ROWS || name.len() > 255 || name.chars().any(char::is_control) {
            return Err(unsafe_review());
        }
        for part in [
            "gitdir",
            "commondir",
            "HEAD",
            "index",
            "locked",
            "config.worktree",
        ] {
            permit(main, &format!(".git/worktrees/{name}/{part}"), allow)?;
        }
        let admin = entry.path();
        let pin = Pin::open(&admin)?;
        let back = local(Path::new(&one_line(&admin.join("gitdir"))?))?;
        let root = back.parent().ok_or_else(unsafe_review)?;
        if back.file_name() != Some(std::ffi::OsStr::new(".git")) || rows.contains_key(root) {
            return Err(unsafe_review());
        }
        permit(root, ".git", allow)?;
        let folder = Pin::open(root)?;
        if pointer(root)? != admin
            || one_line(&admin.join("commondir"))? != "../.."
            || !missing(&admin.join("config.worktree"))?
        {
            return Err(unsafe_review());
        }
        let locked = admin.join("locked");
        if !missing(&locked)? && !exact(&locked)?.is_file() {
            return Err(unsafe_review());
        }
        removal::verify_links(root, &admin).map_err(|_| unsafe_review())?;
        let head = checked_head(root, &admin, main, allow)?;
        rows.insert(root.to_owned(), (head, vec![pin, folder]));
    }
    Ok(rows)
}

pub(crate) fn browse_project_worktrees(
    workspace: &Path,
    data: &Path,
    mut allow: impl FnMut(&Path, &str) -> bool,
) -> Result<ProjectWorktrees, WorktreeError> {
    let active = local(workspace)?;
    let main = main_checkout(&active, &mut allow)?;
    let mut registered = registrations(&main, &mut allow)?;
    if !registered.contains_key(&active) {
        return Err(unsafe_review());
    }
    check_config(&main)?;
    let mut scope = Scope::capture(&active, data)?;
    if Path::new(&scope.main) != main || scope.rows.len() != registered.len() {
        return Err(unsafe_review());
    }
    let mut entries = Vec::new();
    for (i, row) in scope.rows.iter().enumerate() {
        let root = local(Path::new(&row.path))?;
        let (expected, pins) = registered.remove(&root).ok_or_else(unsafe_review)?;
        permit(&root, ".git", &mut allow)?;
        let head = row.head.as_deref().ok_or_else(unsafe_review)?;
        let matches = match (&row.branch, row.detached) {
            (Some(branch), false) => expected == format!("ref: refs/heads/{branch}"),
            (None, true) => expected == head,
            _ => false,
        };
        if row.prunable
            || (root == main) != (i == 0)
            || !matches
            || !pins.iter().all(Pin::is_current)
            || commit(&root)? != head
        {
            return Err(unsafe_review());
        }
        scope.pins.extend(pins);
        entries.push(WorktreeInfo {
            name: root
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(unsafe_review)?
                .to_owned(),
            path: normalize_path(&root),
            head: row.head.clone(),
            branch: row.branch.clone(),
            is_main: i == 0,
            is_current: root == active,
            detached: row.detached,
            locked: row.locked,
            prunable: false,
        });
    }
    Ok(ProjectWorktrees { scope, entries })
}
