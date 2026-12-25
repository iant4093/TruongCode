//! A failed preview alone does not mean a file is missing. Before offering
//! Quick Open for a short reference, distinguish absence from unreadable
//! entries, directories and aliases. This check never lists a directory.
use super::{
    review_export::context::{visible_name, visible_target},
    AppRuntime,
};
use crate::workspace_files::WorkspaceFileStat;
use std::{io::ErrorKind, path::Path};

const UNAVAILABLE: &str = "File search is unavailable for this reference.";

fn project_root(root: &Path, home: &Path) -> bool {
    // Avoid filesystem roots, the user's home (including aliases), its
    // ancestors, and conventional home directories of other users.
    let Some(parent) = root.parent() else {
        return false;
    };
    if !root.is_absolute() || home.starts_with(root) || parent.parent().is_none() {
        return false;
    }
    !parent.parent().is_some_and(|p| {
        p.parent().is_none()
            && parent
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("Users") || s.eq_ignore_ascii_case("home"))
    })
}

fn missing(root: &Path, name: &str) -> Result<WorkspaceFileStat, String> {
    if !visible_name(name) || name.len() > 2048 {
        return Err(UNAVAILABLE.into());
    }
    #[cfg(windows)]
    opencode_tools::path_guard::validate_windows_input(Path::new(name), root)
        .map_err(|_| UNAVAILABLE)?;
    let root = root.canonicalize().map_err(|_| UNAVAILABLE)?;
    let home = directories::BaseDirs::new()
        .and_then(|base| base.home_dir().canonicalize().ok())
        .ok_or(UNAVAILABLE)?;
    if !project_root(&root, &home)
        || visible_target(&root, name, true).is_none()
        || !root
            .join(name)
            .symlink_metadata()
            .is_err_and(|err| err.kind() == ErrorKind::NotFound)
    {
        return Err(UNAVAILABLE.into());
    }
    Ok(WorkspaceFileStat {
        path: name.into(),
        exists: false,
        size: 0,
        mtime_ms: 0,
    })
}

impl AppRuntime {
    pub(crate) async fn stat_missing_reference(
        &self,
        path: &str,
        workspace: &str,
    ) -> Result<WorkspaceFileStat, String> {
        self.read_preview(path, Some(workspace), missing).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_reference_skips_roots_home_ancestors_and_other_accounts() {
        let base = std::env::current_dir().unwrap();
        let root = base.ancestors().last().unwrap();
        let home = root.join("Users/alex");
        for wide in [
            root.to_path_buf(),
            root.join("projects"),
            root.join("Users"),
            home.clone(),
            root.join("users/other"),
            root.join("HOME/other"),
        ] {
            assert!(!project_root(&wide, &home), "{wide:?}");
        }
        assert!(project_root(&home.join("repo"), &home));
        assert!(project_root(&root.join("dev/projects"), &home));
    }

    #[test]
    fn missing_reference_never_descends_through_a_regular_file() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        let dir = root.join("src");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("main.rs"), b"").unwrap();
        for prefix in ["src/main.rs/file", "src/main.rs/nested/missing.rs"] {
            assert!(visible_target(&root, prefix, true).is_none(), "{prefix}");
            assert!(missing(&root, prefix).is_err());
        }
        assert!(visible_target(&root, "src/main.rs", true).is_some());
        assert!(visible_target(&root, "src/dir/missing.rs", true).is_some());
        assert!(missing(&root, "src/dir/missing.rs").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn missing_reference_refuses_alias_and_broken_chain() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        for (name, target) in [("alias", root.path()), ("other", outside.path())] {
            std::os::unix::fs::symlink(target, root.path().join(name)).unwrap();
            assert!(missing(root.path(), &format!("{name}/missing.rs")).is_err());
        }
        std::os::unix::fs::symlink("gone", root.path().join("broken.rs")).unwrap();
        assert!(missing(root.path(), "broken.rs").is_err());
        assert!(missing(root.path(), "gone.rs").is_ok());
    }
}
