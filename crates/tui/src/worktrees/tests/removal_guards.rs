use super::*;

fn checkout(repo: &Repo, name: &str) -> WorktreeInfo {
    create_for_run(&repo.repo, &repo.data, name).unwrap()
}

fn protected(repo: &Repo, tree: &WorktreeInfo, file: &str) {
    let path = Path::new(&tree.path).join(file);
    let before = fs::read(&path).unwrap();
    let error = remove_worktree(&repo.active, &repo.data, &tree.path).unwrap_err();
    assert_eq!(error, WorktreeError::DirtyWorktree);
    assert!(!error.to_string().contains(file));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn ignored_and_hidden_untracked_files_block_removal_even_when_status_hides_them() {
    let repo = init_repo();
    fs::write(repo.repo.join(".gitignore"), ".env\nignored/\n").unwrap();
    git_commit(&repo.repo, "ignore local files");
    let tree = checkout(&repo, "hidden");
    let path = Path::new(&tree.path);
    git_ok(path, &["config", "status.showUntrackedFiles", "no"]);
    git_ok(path, &["config", "core.untrackedCache", "true"]);
    fs::create_dir(path.join("ignored")).unwrap();
    for file in [".env", "ignored/.private", ".local-notes"] {
        fs::write(path.join(file), "do not lose me").unwrap();
        assert!(git_ok(path, &["status", "--porcelain"]).is_empty());
        protected(&repo, &tree, file);
        fs::remove_file(path.join(file)).unwrap();
    }
    fs::remove_dir(path.join("ignored")).unwrap();
    remove_worktree(&repo.active, &repo.data, &tree.path).unwrap();
}

#[test]
fn index_flags_and_staged_changes_do_not_hide_local_edits() {
    let repo = init_repo();
    for (name, flag) in [
        ("skip", "--skip-worktree"),
        ("assume", "--assume-unchanged"),
    ] {
        let tree = checkout(&repo, name);
        let path = Path::new(&tree.path);
        git_ok(path, &["update-index", flag, "README.md"]);
        fs::write(path.join("README.md"), "local override\n").unwrap();
        assert!(git_ok(path, &["status", "--porcelain"]).is_empty());
        protected(&repo, &tree, "README.md");
    }
    let tree = checkout(&repo, "staged");
    let path = Path::new(&tree.path);
    fs::write(path.join("secret-notes"), "draft\n").unwrap();
    git_ok(path, &["add", "secret-notes"]);
    protected(&repo, &tree, "secret-notes");
}

#[test]
fn a_dirty_local_submodule_is_protected_even_with_ignore_all() {
    let repo = init_repo();
    let module = repo.root.path().join("module");
    fs::create_dir(&module).unwrap();
    git_ok(&module, &["init", "-q", "-b", "main"]);
    fs::write(module.join("note.txt"), "committed\n").unwrap();
    git_commit(&module, "submodule");
    let tree = checkout(&repo, "contains-module");
    let root = Path::new(&tree.path);
    let local = resolve_display_path(&canonical_path(&module).unwrap());
    git_ok(
        root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            "--",
            &local,
            "dependency",
        ],
    );
    git_commit(root, "add local submodule");
    git_ok(root, &["config", "submodule.dependency.ignore", "all"]);
    fs::write(root.join("dependency/note.txt"), "local only\n").unwrap();
    assert!(git_ok(root, &["status", "--porcelain"]).is_empty());
    protected(&repo, &tree, "dependency/note.txt");
}

#[cfg(unix)]
#[test]
fn a_replaced_checkout_cannot_redirect_removal_to_a_sibling() {
    let repo = init_repo();
    let stale = checkout(&repo, "stale");
    let other = checkout(&repo, "other");
    fs::rename(&stale.path, repo.root.path().join("saved")).unwrap();
    std::os::unix::fs::symlink(&other.path, &stale.path).unwrap();
    assert!(remove_worktree(&repo.active, &repo.data, &stale.path).is_err());
    assert!(Path::new(&other.path).join("README.md").is_file());
}

#[cfg(unix)]
#[test]
fn symlinked_git_metadata_and_local_filter_drivers_are_refused() {
    use std::os::unix::fs::symlink;
    let repo = init_repo();
    let tree = checkout(&repo, "metadata");
    let root = Path::new(&tree.path);
    let saved = repo.root.path().join("link-backup");
    fs::rename(root.join(".git"), &saved).unwrap();
    symlink(&saved, root.join(".git")).unwrap();
    assert!(remove_worktree(&repo.active, &repo.data, &tree.path).is_err());
    assert!(root.join("README.md").is_file());
    fs::remove_file(root.join(".git")).unwrap();
    fs::rename(&saved, root.join(".git")).unwrap();
    git_ok(
        root,
        &[
            "config",
            "filter.fixture.clean",
            "echo invoked > executed; cat",
        ],
    );
    fs::write(
        repo.repo.join(".git/info/attributes"),
        "README.md filter=fixture\n",
    )
    .unwrap();
    fs::write(root.join("README.md"), "changed contents").unwrap();
    let refusal = remove_worktree(&repo.active, &repo.data, &tree.path).unwrap_err();
    assert!(!refusal.to_string().contains("fixture"));
    assert!(!root.join("executed").exists());
    assert!(root.join("README.md").is_file());
}

#[test]
fn a_checkout_pointing_to_a_different_valid_gitdir_is_rejected() {
    let repo = init_repo();
    let tree = checkout(&repo, "first");
    let sibling = checkout(&repo, "second");
    let file = Path::new(&tree.path).join(".git");
    let sibling_index = Path::new(&sibling.path).join(".git");
    // Git for Windows can mark the checkout pointer hidden. Replace it
    // by name instead of overwriting a hidden file via CopyFile.
    fs::rename(&file, repo.root.path().join("original-pointer")).unwrap();
    fs::copy(&sibling_index, &file).unwrap();
    assert!(remove_worktree(&repo.active, &repo.data, &tree.path).is_err());
    assert!(sibling_index.is_file());
    assert!(file.is_file());
}

#[cfg(unix)]
#[test]
fn status_and_removal_never_run_local_fsmonitor_or_index_hooks() {
    use std::os::unix::fs::PermissionsExt;
    let repo = init_repo();
    let tree = checkout(&repo, "no-hooks");
    let hooks = repo.root.path().join("hooks");
    let marker = repo.root.path().join("hook marker");
    fs::create_dir(&hooks).unwrap();
    let monitor = hooks.join("watcher");
    for path in [&monitor, &hooks.join("post-index-change")] {
        fs::write(
            path,
            format!("#!/bin/sh\necho invoked >> '{}'\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    git_ok(
        &repo.repo,
        &["config", "core.hooksPath", hooks.to_str().unwrap()],
    );
    git_ok(
        &repo.repo,
        &["config", "core.fsmonitor", monitor.to_str().unwrap()],
    );
    let path = Path::new(&tree.path).join(".local");
    fs::write(&path, "keep").unwrap();
    protected(&repo, &tree, ".local");
    assert!(!marker.exists());
    fs::remove_file(path).unwrap();
    remove_worktree(&repo.active, &repo.data, &tree.path).unwrap();
    assert!(!marker.exists());
}

#[cfg(unix)]
#[test]
fn directory_aliases_share_the_same_worktree_claim() {
    use opencode_core::background_shells::BackgroundShells;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("real");
    let alias = temp.path().join("alias");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    let registry = BackgroundShells::new();
    let running = registry.claim_workdir(&alias.join("src")).unwrap();
    assert!(registry.reserve_worktree_removal(&root).is_none());
    drop(running);
    let _guard = registry.reserve_worktree_removal(&alias).unwrap();
    assert!(registry.claim_workdir(&root.join("src")).is_none());
}

#[test]
fn registered_removal_blocks_new_directory_users_and_rechecks_reviewed_branch() {
    use opencode_core::background_shells::BackgroundShells;
    let repo = init_repo();
    let target = checkout(&repo, "guarded");
    let registry = BackgroundShells::global();
    let path = Path::new(&target.path);
    let result = remove_worktree_guarded(&repo.active, &repo.data, &target.path, |entry| {
        assert_eq!(entry, &target);
        assert!(registry.claim_workdir(path).is_none());
        assert!(registry
            .claim_workdir(&path.join("missing/child"))
            .is_none());
        assert!(registry.claim_workdir(&repo.active).is_some());
        git_ok(path, &["branch", "-m", "changed"]);
        Ok(())
    });
    assert!(
        matches!(result, Err(WorktreeError::RemoveFailed(_))),
        "{result:?}"
    );
    assert!(path.join("README.md").is_file());
    assert!(registry.claim_workdir(path).is_some());
    remove_worktree(&repo.active, &repo.data, &target.path).unwrap();
}

#[test]
fn a_declined_host_reservation_preserves_the_checkout_and_releases_its_directory() {
    let repo = init_repo();
    let target = checkout(&repo, "refused");
    let result = remove_worktree_guarded(&repo.active, &repo.data, &target.path, |_| {
        Err::<(), _>(WorktreeError::WorktreeInUse)
    });
    assert_eq!(result.unwrap_err(), WorktreeError::WorktreeInUse);
    assert!(Path::new(&target.path).join("README.md").is_file());
    remove_worktree(&repo.active, &repo.data, &target.path).unwrap();
}

#[cfg(unix)]
#[test]
fn replacing_a_clean_directory_with_identical_git_metadata_invalidates_removal() {
    let repo = init_repo();
    let target = checkout(&repo, "identical");
    let path = Path::new(&target.path);
    let saved = repo.root.path().join("saved");
    let result = remove_worktree_guarded(&repo.active, &repo.data, &target.path, |_| {
        fs::rename(path, &saved).unwrap();
        fs::create_dir(path).unwrap();
        for file in [".git", "README.md"] {
            fs::rename(saved.join(file), path.join(file)).unwrap();
        }
        assert!(git_ok(path, &["status", "--porcelain"]).is_empty());
        let fresh = list_worktrees(&repo.active, &repo.data).unwrap();
        assert_eq!(find_listed_worktree(&fresh, &target.path), Some(&target));
        Ok(())
    });
    assert!(
        matches!(result, Err(WorktreeError::RemoveFailed(_))),
        "{result:?}"
    );
    assert!(path.join("README.md").is_file());
    assert!(saved.is_dir());
    remove_worktree(&repo.active, &repo.data, &target.path).unwrap();
}
