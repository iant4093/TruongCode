use super::*;
use std::cell::Cell;

fn choices(repo: &Repo) -> CheckoutChoices {
    let list = list_worktrees(&repo.active, &repo.data).unwrap();
    review_checkout_choices(&repo.active, &repo.data, &list).unwrap()
}

fn no_checkout(repo: &Repo, name: &str) {
    assert!(!worktree_base_dir(&repo.data, &repo.repo)
        .join(name)
        .exists());
    assert!(!git(
        &repo.repo,
        &[
            "show-ref",
            "--verify",
            &format!("refs/heads/truongcode/{name}")
        ]
    )
    .status
    .success());
}

#[test]
fn checkout_choice_uses_a_local_commit_even_when_a_tag_and_subdirectory_share_its_name() {
    let mut repo = init_repo();
    let release = git_ok(&repo.repo, &["rev-parse", "HEAD"]);
    git_ok(&repo.repo, &["branch", "release"]);
    fs::write(repo.repo.join("after"), "only on main").unwrap();
    git_commit(&repo.repo, "advance");
    git_ok(&repo.repo, &["tag", "release"]);
    repo.active = repo.repo.join("release");
    fs::create_dir(&repo.active).unwrap();
    let plan = choices(&repo);
    assert_ne!(plan.head(), release);
    assert!(plan
        .branches()
        .contains(&("release".into(), release.clone())));
    let result = plan
        .create("copy", Some("release"), &release, || true)
        .unwrap();
    assert_eq!(result.worktree.head, Some(release));
    assert_eq!(result.worktree.branch.as_deref(), Some("truongcode/copy"));
    assert!(!Path::new(&result.worktree.path).join("after").exists());
    assert_eq!(result.startup.status, WorktreeStartupStatus::Skipped);
    assert_eq!(git_ok(&repo.repo, &["branch", "--show-current"]), "main");
    // The same picker should work from a linked checkout with its own HEAD.
    repo.active = result.worktree.path.into();
    assert_eq!(
        choices(&repo).head(),
        git_ok(&repo.active, &["rev-parse", "HEAD"])
    );
}

#[test]
fn checkout_choice_rejects_moved_head_base_wrong_hash_and_intervening_script() {
    let repo = init_repo();
    git_ok(&repo.repo, &["branch", "release"]);
    let old = choices(&repo);
    let release = old.head().to_owned();
    fs::write(repo.repo.join("after"), "a later commit").unwrap();
    git_commit(&repo.repo, "advance");
    assert!(old.create("old", None, &release, || true).is_err());
    no_checkout(&repo, "old");
    let plan = choices(&repo);
    let head = plan.head().to_owned();
    assert!(choices(&repo)
        .create("wrong", Some("release"), &head, || true)
        .is_err());
    no_checkout(&repo, "wrong");
    git_ok(&repo.repo, &["branch", "-f", "release", "HEAD"]);
    assert!(plan
        .create("drift", Some("release"), &release, || true)
        .is_err());
    no_checkout(&repo, "drift");
    let plan = choices(&repo);
    set_worktree_startup(&repo.repo, "echo changed > marker.txt").unwrap();
    assert!(plan.create("stale", None, &head, || true).is_err());
    no_checkout(&repo, "stale");
}

#[test]
fn checkout_choice_preserves_the_new_branch_when_setup_changes_after_git() {
    let repo = init_repo();
    set_worktree_startup(&repo.repo, "echo original > marker.txt").unwrap();
    let plan = choices(&repo);
    let head = plan.head().to_owned();
    let path = worktree_base_dir(&repo.data, &repo.repo).join("kept");
    let changed = Cell::new(false);
    let result = plan
        .create("kept", None, &head, || {
            if path.join(".git").is_file() {
                set_worktree_startup(&repo.repo, "echo updated > marker.txt").unwrap();
                changed.set(true);
            }
            true
        })
        .unwrap();
    assert!(changed.get());
    assert_eq!(result.startup.status, WorktreeStartupStatus::Failed);
    assert!(result.startup.output.contains("Setup was skipped"));
    assert!(!result.startup.output.contains("marker.txt"));
    assert!(!path.join("marker.txt").exists());
    assert_eq!(git_ok(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git_ok(&path, &["branch", "--show-current"]),
        "truongcode/kept"
    );
}

#[test]
fn checkout_review_rechecks_owner_and_settings_after_the_final_user_interface_callback() {
    let repo = init_repo();
    let plan = choices(&repo);
    let head = plan.head().to_owned();
    let visits = Cell::new(0);
    assert!(plan
        .create("stop", Some("main"), &head, || {
            visits.set(visits.get() + 1);
            if visits.get() == 2 {
                set_worktree_startup(&repo.repo, "echo changed > marker.txt").unwrap();
            }
            true
        })
        .is_err());
    assert_eq!(visits.get(), 2);
    no_checkout(&repo, "stop");
    assert!(choices(&repo)
        .create("closed", None, &head, || false)
        .is_err());
    no_checkout(&repo, "closed");
}

#[cfg(unix)]
#[test]
fn linked_startup_settings_are_not_a_valid_checkout_review() {
    let repo = init_repo();
    let file = repo.root.path().join("other");
    fs::write(&file, "[worktree]\nstartup = 'echo elsewhere'\n").unwrap();
    std::os::unix::fs::symlink(&file, repo.repo.join("opencode.toml")).unwrap();
    let list = list_worktrees(&repo.active, &repo.data).unwrap();
    assert!(review_checkout_choices(&repo.active, &repo.data, &list).is_err());
}
