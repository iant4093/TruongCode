use super::*;

mod remove;

fn review(repo: &Repo, name: &str) -> ReviewedWorktreeCreate {
    review_worktree_create(&repo.active, &repo.data, name).unwrap()
}

#[test]
fn review_never_creates_directories_and_exact_checkout_uses_the_reviewed_commit() {
    let mut repo = init_repo();
    repo.data = repo.data.join("first launch").join("app");
    let expected = worktree_base_dir(&repo.data, &repo.repo).join("feature");
    let original = git_ok(&repo.repo, &["rev-parse", "HEAD"]);
    let list = review_managed_worktrees(&repo.active, &repo.data).unwrap();
    assert!(list.entries().is_empty());
    assert!(!list.truncated());
    let draft = review(&repo, "feature");
    assert_eq!(draft.repo_root(), resolve_display_path(&repo.repo));
    assert_eq!(draft.destination(), resolve_display_path(&expected));
    assert_eq!(draft.name(), "feature");
    assert_eq!(draft.branch(), "truongcode/feature");
    assert_eq!(draft.head(), original);
    assert!(!repo.data.exists());
    assert!(draft.create(|| false).is_err());
    assert!(!repo.data.exists());
    fs::write(repo.repo.join("README.md"), "uncommitted").unwrap();
    let branch = review(&repo, "feature").create(|| true).unwrap();
    assert_eq!(branch.name, "feature");
    assert_eq!(branch.head, original);
    assert!(!branch.is_current && !branch.locked);
    assert_eq!(
        fs::read_to_string(expected.join("README.md")).unwrap(),
        "hello worktree\n"
    );
    assert_eq!(
        fs::read_to_string(repo.repo.join("README.md")).unwrap(),
        "uncommitted"
    );
    assert_eq!(git_ok(&repo.repo, &["branch", "--show-current"]), "main");
    assert!(list.recheck().is_err());
    let fresh = review_managed_worktrees(&repo.active, &repo.data).unwrap();
    assert_eq!(fresh.entries(), &[branch]);
    fresh.recheck().unwrap();
    assert!(review_worktree_create(&repo.active, &repo.data, "feature").is_err());
}

#[test]
fn reviewed_creation_refuses_active_head_or_parent_identity_changes() {
    let repo = init_repo();
    let draft = review(&repo, "moved");
    fs::write(repo.repo.join("README.md"), "updated").unwrap();
    git_commit(&repo.repo, "change head");
    assert!(draft.create(|| true).is_err());
    let changed = review(&repo, "renamed");
    git_ok(&repo.repo, &["branch", "-m", "other"]);
    assert!(changed.create(|| true).is_err());
    let replaced = review(&repo, "replaced");
    fs::rename(&repo.data, repo.root.path().join("earlier")).unwrap();
    fs::create_dir(&repo.data).unwrap();
    assert!(replaced.create(|| true).is_err());
    assert!(!repo.data.join("worktrees").exists());
    assert_eq!(branches(&repo.repo), vec!["other"]);
}

#[test]
fn inventory_shows_only_live_managed_refs_and_detects_stale_lock_or_branch_changes() {
    let repo = init_repo();
    let other = repo.root.path().join("unrelated");
    git_ok(
        &repo.repo,
        &[
            "worktree",
            "add",
            "-qb",
            "truongcode/unrelated",
            "--",
            &resolve_display_path(&other),
            "HEAD",
        ],
    );
    let first = create_for_run(&repo.active, &repo.data, "one").unwrap();
    let linked = Path::new(&first.path);
    let list = review_managed_worktrees(linked, &repo.data).unwrap();
    assert_eq!(list.entries().len(), 1);
    assert_eq!(list.entries()[0].branch, "truongcode/one");
    assert!(list.entries()[0].is_current);
    git_ok(
        &repo.repo,
        &[
            "worktree",
            "lock",
            "--reason",
            "private details",
            &first.path,
        ],
    );
    assert!(list.recheck().is_err());
    let locked = review_managed_worktrees(&repo.active, &repo.data).unwrap();
    assert!(locked.entries()[0].locked);
    git_ok(&repo.repo, &["worktree", "unlock", &first.path]);
    git_ok(linked, &["branch", "-m", "private-branch"]);
    assert!(locked.recheck().is_err());
    let hidden = review_managed_worktrees(&repo.active, &repo.data).unwrap();
    assert!(hidden.entries().is_empty());
}

#[test]
fn consent_must_still_belong_to_the_caller_after_directory_preparation() {
    let repo = init_repo();
    let draft = review(&repo, "second-check");
    let path = PathBuf::from(draft.destination());
    let calls = std::cell::Cell::new(0);
    let result = draft.create(|| {
        calls.set(calls.get() + 1);
        calls.get() == 1
    });
    assert!(result.is_err());
    assert_eq!(calls.get(), 2);
    assert!(!path.exists());
    assert_eq!(branches(&repo.repo), vec!["main"]);
}

#[test]
fn only_exact_names_roots_and_available_destinations_can_be_reviewed() {
    let repo = init_repo();
    for invalid in [
        "",
        "/outside",
        ".",
        "..",
        "two words",
        "foo/",
        " x",
        "x ",
        "COM1",
        "--force",
        "x.lock",
        "a\\b",
    ] {
        assert!(
            review_worktree_create(&repo.active, &repo.data, invalid).is_err(),
            "{invalid:?}"
        );
    }
    let sub = repo.repo.join("sub");
    fs::create_dir(&sub).unwrap();
    assert!(review_worktree_create(&sub, &repo.data, "here").is_err());
    assert!(review_worktree_create(&repo.active, &sub, "here").is_err());
    let draft = review(&repo, "already");
    git_ok(&repo.repo, &["branch", "truongcode/already"]);
    assert!(draft.create(|| true).is_err());
    assert!(review_worktree_create(&repo.active, &repo.data, "already").is_err());
    let other = review(&repo, "other");
    let path = PathBuf::from(other.destination());
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("keep.txt"), "preserved").unwrap();
    assert!(other.create(|| true).is_err());
    assert!(review_worktree_create(&repo.active, &repo.data, "other").is_err());
    assert_eq!(
        fs::read_to_string(path.join("keep.txt")).unwrap(),
        "preserved"
    );
}

#[test]
fn reviewed_and_cli_checkouts_skip_project_startup_and_checkout_hooks() {
    let repo = init_repo();
    set_worktree_startup(&repo.active, "echo invoked > ran-startup").unwrap();
    let hooks = repo.root.path().join("hooks");
    fs::create_dir(&hooks).unwrap();
    for hook in ["post-checkout", "reference-transaction", "fsmonitor"] {
        let path = hooks.join(hook);
        fs::write(&path, "#!/bin/sh\necho ran > \"$0.invoked\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    git_ok(
        &repo.repo,
        &["config", "core.hooksPath", &resolve_display_path(&hooks)],
    );
    git_ok(
        &repo.repo,
        &[
            "config",
            "core.fsmonitor",
            &resolve_display_path(&hooks.join("fsmonitor")),
        ],
    );
    let reviewed = review(&repo, "safe");
    let path = PathBuf::from(reviewed.destination());
    reviewed.create(|| true).unwrap();
    let cli = create_for_run(&repo.active, &repo.data, "cli").unwrap();
    for checkout in [path, PathBuf::from(cli.path)] {
        assert!(checkout.join("README.md").is_file());
        assert!(!checkout.join("ran-startup").exists());
    }
    for name in ["post-checkout", "reference-transaction", "fsmonitor"] {
        assert!(!hooks.join(format!("{name}.invoked")).exists(), "{name}");
    }
}

#[test]
fn checkout_filters_and_conditional_configuration_block_creation_without_running() {
    let repo = init_repo();
    fs::write(repo.repo.join(".gitattributes"), "README.md filter=local\n").unwrap();
    git_commit(&repo.repo, "attributes");
    for key in [
        "filter.local.smudge",
        "filter.local.process",
        "filter.local.clean",
        "includeIf.onbranch:truongcode/*.path",
    ] {
        let draft = review(&repo, "blocked");
        git_ok(
            &repo.repo,
            &["config", key, "echo secret-marker > ran-filter"],
        );
        let error = draft.create(|| true).unwrap_err();
        assert!(!error.to_string().contains("secret-marker"));
        assert!(review_worktree_create(&repo.active, &repo.data, "blocked").is_err());
        assert!(!repo.data.join("worktrees").exists());
        assert!(!repo.repo.join("ran-filter").exists());
        git_ok(&repo.repo, &["config", "--unset", key]);
    }
}

#[cfg(unix)]
#[test]
fn worktree_or_git_metadata_symlinks_cannot_redirect_a_reviewed_checkout() {
    use std::os::unix::fs::symlink;
    let repo = init_repo();
    let elsewhere = repo.root.path().join("unrelated");
    fs::create_dir(&elsewhere).unwrap();
    let draft = review(&repo, "unsafe");
    let outer = repo.data.join("worktrees");
    symlink(&elsewhere, &outer).unwrap();
    assert!(draft.create(|| true).is_err());
    assert!(review_worktree_create(&repo.active, &repo.data, "unsafe").is_err());
    fs::remove_file(&outer).unwrap();
    let refs = repo.repo.join(".git/refs/heads/truongcode");
    let next = review(&repo, "unsafe");
    symlink(&elsewhere, &refs).unwrap();
    assert!(next.create(|| true).is_err());
    assert!(review_worktree_create(&repo.active, &repo.data, "unsafe").is_err());
    fs::remove_file(&refs).unwrap();
    let another = review(&repo, "unsafe");
    assert!(another
        .create(|| {
            symlink(&elsewhere, &outer).unwrap();
            true
        })
        .is_err());
    assert_eq!(fs::read_dir(elsewhere).unwrap().count(), 0);
    assert_eq!(branches(&repo.repo), vec!["main"]);
}

#[test]
fn linked_checkout_uses_its_own_reviewed_commit_and_keeps_the_primary_checkout() {
    let repo = init_repo();
    let first = create_for_run(&repo.active, &repo.data, "first").unwrap();
    let linked = Path::new(&first.path);
    let main = git_ok(&repo.active, &["rev-parse", "HEAD"]);
    fs::write(linked.join("README.md"), "linked").unwrap();
    git_commit(linked, "linked changes");
    let source = git_ok(linked, &["rev-parse", "HEAD"]);
    assert_ne!(source, main);
    let draft = review_worktree_create(linked, &repo.data, "second").unwrap();
    assert_eq!(draft.repo_root(), resolve_display_path(&repo.repo));
    assert_eq!(draft.head(), source);
    let destination = PathBuf::from(draft.destination());
    assert_eq!(draft.create(|| true).unwrap().head, source);
    assert_eq!(
        fs::read_to_string(destination.join("README.md")).unwrap(),
        "linked"
    );
    assert_eq!(git_ok(&repo.active, &["rev-parse", "HEAD"]), main);
    assert_eq!(
        git_ok(linked, &["branch", "--show-current"]),
        "truongcode/first"
    );
}

#[test]
fn final_application_lock_cannot_mask_an_occupied_destination_or_ref() {
    let repo = init_repo();
    for name in ["checkout", "branch"] {
        let draft = review(&repo, name);
        let path = PathBuf::from(draft.destination());
        let blocker = if name == "branch" {
            repo.active.join(".git/refs/heads/truongcode")
        } else {
            path.clone()
        };
        let calls = std::cell::Cell::new(0);
        assert!(draft
            .create(|| {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    fs::create_dir(&blocker).unwrap();
                }
                true
            })
            .is_err());
        assert_eq!(calls.get(), 2);
        assert_eq!(fs::read_dir(blocker).unwrap().count(), 0);
        assert_eq!(branches(&repo.repo), vec!["main"]);
    }
}

#[test]
fn inventory_is_bounded_and_does_not_repeat_or_invent_checkouts() {
    let repo = init_repo();
    let parent = worktree_base_dir(&repo.data, &repo.repo);
    for i in 0..33 {
        let name = format!("item-{i:02}");
        git_ok(
            &repo.repo,
            &[
                "worktree",
                "add",
                "-qb",
                &format!("truongcode/{name}"),
                "--",
                &resolve_display_path(&parent.join(name)),
                "HEAD",
            ],
        );
    }
    let list = review_managed_worktrees(&repo.active, &repo.data).unwrap();
    assert!(list.truncated());
    assert_eq!(list.entries().len(), 32);
    let mut names = std::collections::BTreeSet::new();
    for item in list.entries() {
        assert!(names.insert(&item.name));
        assert!(parent.join(&item.name).join(".git").is_file());
    }
}

#[test]
fn native_application_data_path_can_be_reviewed_created_and_removed() {
    let repo = init_repo();
    let data = repo.root.path().join("Data home").join("opencode-rs");
    fs::create_dir_all(&data).unwrap();
    let exact = canonical_path(&data).unwrap();
    let first = review_worktree_create(&repo.active, &data, "native").unwrap();
    let expected = worktree_base_dir(&exact, &repo.active).join("native");
    assert_eq!(Path::new(first.destination()), expected);
    #[cfg(windows)]
    {
        let verbatim = fs::canonicalize(&data).unwrap();
        let alias = review_worktree_create(&repo.active, &verbatim, "native").unwrap();
        assert_eq!(first.destination(), alias.destination());
        let differently_cased = repo.root.path().join("DATA HOME").join("opencode-rs");
        if differently_cased.exists() {
            let alias = review_worktree_create(&repo.active, &differently_cased, "native").unwrap();
            assert_eq!(first.destination(), alias.destination());
        }
    }
    first.create(|| true).unwrap();
    let listed = review_managed_worktrees(&repo.active, &data).unwrap();
    assert_eq!(listed.entries().len(), 1);
    listed.recheck().unwrap();
    drop(listed);
    remove_worktree(&repo.active, &data, &normalize_path(&expected)).unwrap();
    assert!(!expected.exists());
}

#[test]
fn staging_another_directory_at_the_same_path_invalidates_the_original_handle() {
    let repo = init_repo();
    let path = repo.data.join("destination");
    fs::create_dir(&path).unwrap();
    let reviewed = WorkspaceDirectory::open(&path).unwrap();
    assert!(reviewed.is_current());
    fs::rename(&path, repo.data.join("old")).unwrap();
    assert!(!reviewed.is_current());
    fs::create_dir(&path).unwrap();
    assert!(!reviewed.is_current());
    assert!(WorkspaceDirectory::open(&path).unwrap().is_current());
}

#[test]
fn move_destination_tracks_exact_checkout_branch_commit_and_lock() {
    let repo = init_repo();
    for name in ["missing", "../elsewhere", " alias", "a/b"] {
        assert!(review_worktree_move(&repo.active, &repo.data, name).is_err());
    }
    let draft = review(&repo, "feature");
    let destination = PathBuf::from(draft.destination());
    draft.create(|| true).unwrap();
    let target = || review_worktree_move(&repo.active, &repo.data, "feature");
    let verified = target().unwrap();
    assert_eq!(verified.entry().name, "feature");
    assert_eq!(verified.entry().branch, "truongcode/feature");
    assert_eq!(verified.destination(), normalize_path(&destination));
    assert_eq!(verified.repo_root(), normalize_path(&repo.repo));
    verified.recheck().unwrap();
    assert!(review_worktree_move(&destination, &repo.data, "feature").is_err());
    assert!(review_worktree_move(&repo.active, &repo.data, "Feature").is_err());
    git_ok(&repo.repo, &["worktree", "lock", verified.destination()]);
    assert!(!verified.is_current());
    assert!(verified.recheck().is_err());
    assert!(target().is_err());
    git_ok(&repo.repo, &["worktree", "unlock", verified.destination()]);
    git_ok(&repo.repo, &["pack-refs", "--all"]);
    let packed = target().unwrap();
    assert_eq!(packed.entry().head, verified.entry().head);
    assert!(packed.is_current());
    fs::write(destination.join("README.md"), "new commit\n").unwrap();
    git_commit(&destination, "later");
    assert!(!packed.is_current());
    assert!(packed.recheck().is_err());
    let newer = target().unwrap();
    assert_ne!(newer.entry().head, verified.entry().head);
    git_ok(&destination, &["checkout", "--detach"]);
    assert!(!newer.is_current());
    assert!(target().is_err());
}

#[test]
fn move_destination_refuses_replaced_directory_even_with_matching_git_pointer() {
    let repo = init_repo();
    let draft = review(&repo, "feature");
    let root = PathBuf::from(draft.destination());
    draft.create(|| true).unwrap();
    let verified = review_worktree_move(&repo.active, &repo.data, "feature").unwrap();
    let backup = repo.data.join("backup");
    fs::rename(&root, &backup).unwrap();
    fs::create_dir(&root).unwrap();
    fs::copy(backup.join(".git"), root.join(".git")).unwrap();
    assert!(!verified.is_current());
    assert!(verified.recheck().is_err());
    #[cfg(unix)]
    {
        fs::remove_file(root.join(".git")).unwrap();
        fs::remove_dir(&root).unwrap();
        std::os::unix::fs::symlink(backup, &root).unwrap();
        assert!(review_worktree_move(&repo.active, &repo.data, "feature").is_err());
    }
}
