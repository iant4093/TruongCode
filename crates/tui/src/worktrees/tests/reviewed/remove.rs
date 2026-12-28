use super::*;
use opencode_core::background_shells::BackgroundShells;
use opencode_storage::repository::{NewSession, SqliteRepository};

fn checkout(repo: &Repo, name: &str) -> PathBuf {
    let draft = review(repo, name);
    let root = PathBuf::from(draft.destination());
    draft.create(|| true).unwrap();
    root
}
fn removal(repo: &Repo, name: &str) -> ReviewedWorktreeRemove {
    review_worktree_remove(&repo.active, &repo.data, name).unwrap()
}
fn db() -> SqliteRepository {
    SqliteRepository::open_in_memory().unwrap()
}

#[test]
fn reviewed_removal_retains_branch_and_guards_job_directory_until_git_exits() {
    let repo = init_repo();
    let root = checkout(&repo, "feature");
    let sibling = checkout(&repo, "sibling");
    let draft = removal(&repo, "feature");
    let before = git_ok(&repo.repo, &["rev-parse", "refs/heads/truongcode/feature"]);
    assert_eq!(draft.repo_root(), resolve_display_path(&repo.repo));
    assert_eq!(Path::new(draft.destination()), root);
    assert_eq!(draft.entry().head, before);
    let jobs = BackgroundShells::global();
    let _unrelated = jobs.claim_workdir(&sibling).unwrap();
    draft
        .remove(
            &db(),
            || true,
            || {
                assert!(jobs.claim_workdir(&root.join("new/child")).is_none());
                true
            },
        )
        .unwrap();
    assert!(!root.exists());
    assert_eq!(
        git_ok(&repo.repo, &["rev-parse", "refs/heads/truongcode/feature"]),
        before
    );
    assert!(sibling.join("README.md").is_file());
    assert!(jobs.claim_workdir(&root).is_some());
    assert!(review_worktree_remove(&repo.active, &repo.data, "feature").is_err());
}

#[test]
fn removal_rejects_unmanaged_or_non_exact_locations_and_current_checkout() {
    let repo = init_repo();
    let root = checkout(&repo, "only");
    for name in [
        "../only", " only", "only ", "Only", "main", "absent", "/only", r"..\only",
    ] {
        assert!(
            review_worktree_remove(&repo.active, &repo.data, name).is_err(),
            "{name}"
        );
    }
    assert!(review_worktree_remove(&root, &repo.data, "only").is_err());
    let outside = repo.root.path().join("alternate");
    git_ok(
        &repo.repo,
        &[
            "worktree",
            "add",
            "-qb",
            "truongcode/alternate",
            "--",
            &resolve_display_path(&outside),
            "HEAD",
        ],
    );
    assert!(review_worktree_remove(&repo.active, &repo.data, "alternate").is_err());
    git_ok(&root, &["branch", "-m", "unmanaged"]);
    assert!(review_worktree_remove(&repo.active, &repo.data, "only").is_err());
    assert!(root.join("README.md").is_file() && outside.join("README.md").is_file());
}

#[test]
fn removal_refuses_hidden_ignored_empty_or_assume_unchanged_data() {
    let repo = init_repo();
    fs::write(repo.repo.join(".gitignore"), ".env\ncache/\n").unwrap();
    git_commit(&repo.repo, "ignore");
    let root = checkout(&repo, "private");
    let draft = removal(&repo, "private");
    for file in [".env", "cache/keep", ".hidden", "fresh"] {
        let file = root.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "private").unwrap();
        assert!(review_worktree_remove(&repo.active, &repo.data, "private").is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "private");
        fs::remove_file(file).unwrap();
        if root.join("cache").exists() {
            assert!(review_worktree_remove(&repo.active, &repo.data, "private").is_err());
            fs::remove_dir(root.join("cache")).unwrap();
        }
    }
    git_ok(&root, &["update-index", "--assume-unchanged", "README.md"]);
    fs::write(root.join("README.md"), "secret").unwrap();
    assert!(draft.remove(&db(), || true, || true).is_err());
    assert_eq!(
        fs::read_to_string(root.join("README.md")).unwrap(),
        "secret"
    );
}

#[test]
fn approval_does_not_survive_lock_head_change_or_new_worktree_config() {
    for kind in ["locked", "head", "config", "backup", "include", "local"] {
        let repo = init_repo();
        let root = checkout(&repo, "target");
        let draft = removal(&repo, "target");
        let admin = repo.repo.join(".git/worktrees/target");
        match kind {
            "locked" => {
                git_ok(&repo.repo, &["worktree", "lock", "--", draft.destination()]);
            }
            "head" => {
                fs::write(root.join("README.md"), "updated").unwrap();
                git_commit(&root, "new head");
            }
            "config" => {
                git_ok(&repo.repo, &["config", "extensions.worktreeConfig", "true"]);
                fs::write(
                    admin.join("config.worktree"),
                    "[core]\nworktree = ../other\n",
                )
                .unwrap();
            }
            "backup" => fs::write(admin.join("local-backup"), "private").unwrap(),
            "include" => {
                git_ok(&repo.repo, &["config", "include.path", "other"]);
            }
            _ => fs::write(
                admin.join("config.worktree"),
                "[status]\nshowUntrackedFiles = no\n",
            )
            .unwrap(),
        }
        assert!(draft.remove(&db(), || true, || true).is_err(), "{kind}");
        assert!(root.join("README.md").is_file(), "{kind}");
        assert!(admin.exists());
    }
}

#[test]
fn removal_refuses_claims_cancellation_and_saved_nested_sessions_after_review() {
    let repo = init_repo();
    let root = checkout(&repo, "held");
    let jobs = BackgroundShells::global();
    let repo_db = db();
    let draft = removal(&repo, "held");
    let active = jobs.claim_workdir(&root.join("pending/child")).unwrap();
    assert_eq!(
        draft.remove(&repo_db, || true, || true),
        Err(WorktreeError::WorktreeInUse)
    );
    drop(active);
    let count = std::cell::Cell::new(0);
    assert!(removal(&repo, "held")
        .remove(
            &repo_db,
            || {
                count.set(count.get() + 1);
                true
            },
            || {
                count.set(count.get() + 1);
                count.get() == 1
            }
        )
        .is_err());
    assert_eq!(count.get(), 2);
    let draft = removal(&repo, "held");
    repo_db
        .create_session(&NewSession::new(
            normalize_path(&root.join("stale/subfolder")),
            "model",
        ))
        .unwrap();
    assert_eq!(
        draft.remove(&repo_db, || true, || true),
        Err(WorktreeError::WorktreeInUse)
    );
    assert!(jobs.claim_workdir(&root).is_some());
    assert!(root.join("README.md").is_file());
}

#[cfg(unix)]
#[test]
fn removal_rejects_substitution_with_matching_branch_head_and_contents() {
    let repo = init_repo();
    let root = checkout(&repo, "stale");
    let draft = removal(&repo, "stale");
    let saved = repo.root.path().join("saved");
    fs::rename(&root, &saved).unwrap();
    fs::create_dir(&root).unwrap();
    for name in [".git", "README.md"] {
        fs::rename(saved.join(name), root.join(name)).unwrap();
    }
    assert!(git_ok(&root, &["status", "--porcelain"]).is_empty());
    assert!(draft.remove(&db(), || true, || true).is_err());
    assert!(root.join("README.md").is_file());
    assert!(saved.is_dir());
}

#[test]
fn a_last_moment_ignored_write_or_branch_change_revokes_approval() {
    for mutation in ["ignored", "branch"] {
        let repo = init_repo();
        fs::write(repo.repo.join(".gitignore"), ".private\n").unwrap();
        git_commit(&repo.repo, "ignore");
        let root = checkout(&repo, "late");
        let review = removal(&repo, "late");
        let result = review.remove(
            &db(),
            || {
                if mutation == "ignored" {
                    fs::write(root.join(".private"), "keep").unwrap();
                } else {
                    git_ok(&root, &["branch", "-m", "changed"]);
                }
                true
            },
            || true,
        );
        assert!(result.is_err(), "{mutation}");
        assert!(root.join("README.md").exists());
        if mutation == "ignored" {
            assert_eq!(fs::read_to_string(root.join(".private")).unwrap(), "keep");
        }
    }
}

#[test]
fn reviewed_git_removal_rechecks_owners_published_in_other_histories_after_review() {
    let mut repo = init_repo();
    repo.data = repo.data.join("opencode-rs");
    fs::create_dir_all(&repo.data).unwrap();
    let default = repo.data.join("opencode.db");
    let name = "cross";
    let checkout = checkout(&repo, name);
    let head = git_ok(&repo.repo, &["rev-parse", "refs/heads/truongcode/cross"]);
    let current = SqliteRepository::open_history(repo.data.join("history/current.db"))
        .unwrap()
        .with_approval_authority(&default)
        .unwrap();
    assert!(!current.worktree_has_sessions(&checkout).unwrap());
    for path in [default.clone(), repo.data.join("history/elsewhere.db")] {
        let draft = removal(&repo, name);
        let sibling = SqliteRepository::open_history(&path).unwrap();
        let row = sibling
            .create_session(&NewSession::new(
                normalize_path(&checkout.join("nested")),
                "model",
            ))
            .unwrap();
        assert_eq!(
            draft.remove(&current, || true, || true),
            Err(WorktreeError::WorktreeInUse)
        );
        assert!(checkout.join("README.md").is_file());
        assert!(current.worktree_has_sessions(&checkout).unwrap());
        assert!(sibling.delete_session(row.id).unwrap());
        assert!(!current.worktree_has_sessions(&checkout).unwrap());
    }
    removal(&repo, name)
        .remove(&current, || true, || true)
        .unwrap();
    assert!(!checkout.exists());
    assert_eq!(
        git_ok(&repo.repo, &["rev-parse", "refs/heads/truongcode/cross"]),
        head
    );
}
