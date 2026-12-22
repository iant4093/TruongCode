//! A known TruongCode checkout has an exact, independently predictable
//! metadata location. Never follow a path read from a Git file.
use super::{
    absent, direct, local_metadata, read_status, unavailable, GitWorktreePath, ListedGitStatus,
    Metadata, SnapshotError,
};
use crate::{guarded_file::read_regular_prefix, snapshots::workspace_hash};
use opencode_core::normalize_path;
use std::path::{Path, PathBuf};

/// Status for the current app-managed checkout only. The host must pin
/// active, primary and administrative directories from its trusted inventory
/// and authorize both projects in the policy callbacks. No repository is
/// discovered, no branch or directory from Git becomes an argument.
pub fn listed_worktree_status(
    workspace: &Path,
    primary: &Path,
    listed: &[&str],
    allow: impl Fn(&str) -> bool,
    shell: impl Fn(&str) -> bool,
) -> Result<ListedGitStatus, SnapshotError> {
    let link = Link::new(workspace, primary).ok_or_else(unavailable)?;
    read_status(workspace, Some(&link), listed, allow, shell)
}

pub(super) struct Link {
    primary: PathBuf,
    name: String,
}

fn canonical(root: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    if root.to_str()?.contains('\\') {
        return None;
    }
    let physical = root.canonicalize().ok()?;
    let absolute = normalize_path(&physical);
    let plain = absolute.strip_prefix("//?/").unwrap_or(&absolute);
    (physical.to_str().is_some() && !plain.starts_with("//") && plain == normalize_path(root))
        .then_some(physical)
}

fn line(root: &Path, relative: &str, expected: &str) -> bool {
    let Some(data) = read_regular_prefix(root, Path::new(relative), 4097) else {
        return false;
    };
    if data.len() > 4096 {
        return false;
    }
    let Ok(value) = std::str::from_utf8(&data) else {
        return false;
    };
    let value = value.strip_suffix('\n').unwrap_or(value);
    value.strip_suffix('\r').unwrap_or(value) == expected
}

impl Link {
    fn new(root: &Path, primary: &Path) -> Option<Self> {
        let name = root.file_name()?.to_str()?;
        let base = root.parent()?;
        if name.len() > 64
            || name.starts_with(['.', '-'])
            || name.ends_with('.')
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            || base.file_name()?.to_str()? != workspace_hash(primary)
            || base.parent()?.file_name()? != "worktrees"
            || root.starts_with(primary)
            || primary.starts_with(root)
        {
            return None;
        }
        Some(Self {
            primary: primary.to_path_buf(),
            name: name.to_owned(),
        })
    }

    fn admin(&self) -> String {
        format!(".git/worktrees/{}", self.name)
    }

    pub(super) fn metadata(&self) -> Result<Metadata, SnapshotError> {
        Ok(Metadata::Managed {
            checkout: GitWorktreePath::new(&self.primary.join(self.admin()))
                .map_err(|_| unavailable())?,
            common: GitWorktreePath::new(&self.primary.join(".git")).map_err(|_| unavailable())?,
        })
    }

    pub(super) fn verify(&self, root: &Path, allow: &impl Fn(&str) -> bool) -> bool {
        if !local_metadata(&self.primary, allow) || !direct(&root.join(".git"), false) {
            return false;
        }
        let (Some(active), Some(main)) = (canonical(root), canonical(&self.primary)) else {
            return false;
        };
        let admin = self.admin();
        for dir in [".git/worktrees", &admin] {
            if !allow(dir) || !direct(&main.join(dir), true) {
                return false;
            }
        }
        for file in ["commondir", "HEAD", "gitdir", "index"] {
            let key = format!("{admin}/{file}");
            if !allow(&key) || !direct(&main.join(key), false) {
                return false;
            }
        }
        for file in ["config", "config.worktree"] {
            let key = format!("{admin}/{file}");
            if !allow(&key) || !absent(&main.join(key)) {
                return false;
            }
        }
        let branch = format!("refs/heads/truongcode/{}", self.name);
        for (key, dir) in [
            (".git/refs/heads/truongcode".to_owned(), true),
            (format!(".git/{branch}"), false),
        ] {
            let path = main.join(&key);
            if !allow(&key) || !(absent(&path) || direct(&path, dir)) {
                return false;
            }
        }
        line(
            &active,
            ".git",
            &format!("gitdir: {}", normalize_path(&self.primary.join(&admin))),
        ) && line(
            &main,
            &format!("{admin}/gitdir"),
            &normalize_path(&root.join(".git")),
        ) && line(&main, &format!("{admin}/commondir"), "../..")
            && line(&main, &format!("{admin}/HEAD"), &format!("ref: {branch}"))
    }
}
