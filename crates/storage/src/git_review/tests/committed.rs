use super::*;

fn branches() -> RepoFixture {
    let repo = RepoFixture::new();
    repo.write("tracked", "original\n");
    repo.write("gone", "gone\n");
    repo.write("space", "some text\n");
    repo.write("old", "this exact file will change its name\n");
    repo.commit("base");
    repo.git(&["branch", "topic"]);
    repo.write("only-on-main", "must never appear\n");
    repo.commit("primary moved");
    repo.git(&["checkout", "-q", "topic"]);
    repo.write("tracked", "in the commit\n");
    repo.write("space", "some     text\n");
    repo.remove("gone");
    repo.git(&["mv", "old", "renamed"]);
    repo.write_bytes("image.bin", &[0, 23, 12, 0]);
    repo.commit("topic");
    repo.write("tracked", "staged version\n");
    repo.write("staged", "staged file\n");
    repo.git(&["add", "staged", "tracked"]);
    repo.write("gone", "untracked replacement\n");
    repo.write("tracked", "working copy\n");
    repo.write("scratch", "untracked local note\n");
    repo
}

fn base(repo: &RepoFixture) -> GitReviewBase {
    review_git_bases_guarded(&repo.workspace, |_| true)
        .unwrap()
        .into_iter()
        .find(|base| base.reference() == "refs/heads/main")
        .unwrap()
}

#[test]
fn committed_review_uses_the_common_ancestor_and_excludes_every_local_layer() {
    let repo = branches();
    let status = repo.git(&["status", "--porcelain=v1"]);
    let index = std::fs::read(repo.workspace.join(".git/index")).unwrap();
    let review = repo.review(ReviewSource::Committed, None);
    assert_eq!(review.source, ReviewSource::Committed);
    assert_eq!(
        serde_json::to_string(&review.source).unwrap(),
        "\"committed\""
    );
    assert_eq!(review.base.as_deref(), Some("main"));
    assert_eq!(
        paths(&review),
        ["gone", "image.bin", "renamed", "space", "tracked"]
    );
    assert_eq!(
        (
            review.totals.files,
            review.totals.additions,
            review.totals.deletions
        ),
        (5, 2, 3)
    );
    assert!(!review.totals.truncated);
    assert_eq!(review.files[0].status, ReviewFileStatus::Deleted);
    assert!(review.files[1].binary && review.files[1].diff.is_empty());
    assert_eq!(review.files[2].old_path.as_deref(), Some("old"));
    let patch = &review.files[4].diff;
    assert!(
        patch.contains("+in the commit\n") && patch.contains("-original\n"),
        "{patch}"
    );
    assert!(!patch.contains("staged") && !patch.contains("working copy"));
    let filtered = repo.review_with(ReviewSource::Committed, Some("refs/heads/main"), true);
    assert_eq!(
        paths(&filtered),
        ["gone", "image.bin", "renamed", "tracked"]
    );
    assert!(filtered.ignore_whitespace && !filtered.totals.truncated);
    assert_eq!(
        std::fs::read(repo.workspace.join(".git/index")).unwrap(),
        index
    );
    assert_eq!(repo.git(&["status", "--porcelain=v1"]), status);
    let branch = repo.review(ReviewSource::Branch, Some("main"));
    assert!(paths(&branch).contains(&"scratch") && paths(&branch).contains(&"staged"));
    assert!(branch
        .files
        .iter()
        .any(|file| file.diff.contains("+working copy")));
}

#[test]
fn committed_review_guards_both_endpoints_and_never_enumerates_worktree_files() {
    let repo = branches();
    let base = base(&repo);
    let session = Uuid::new_v4();
    for denied in ["old", "renamed"] {
        let review = base
            .review_committed_guarded(
                &repo.workspace,
                session,
                |_| true,
                |path| {
                    assert!(
                        !matches!(path, "scratch" | "staged" | "only-on-main"),
                        "{path}"
                    );
                    path != denied && path != "tracked"
                },
            )
            .unwrap();
        assert_eq!(review.source, ReviewSource::Committed);
        assert_eq!(review.session_id, session);
        assert_eq!(paths(&review), ["gone", "image.bin", "space"]);
        assert_eq!(review.totals.files, 3);
        assert!(
            review.base.is_none()
                && review.bases.is_empty()
                && review.current_branch.is_none()
                && review.label.is_none()
        );
    }
    assert!(base
        .review_committed_guarded(
            &repo.workspace,
            session,
            |name| name != base.reference(),
            |_| true
        )
        .is_err());
    assert!(base
        .review_committed_guarded(&repo.workspace, session, |_| true, |path| path != ".")
        .is_err());
    assert!(!git_base_commands_allowed(Some(&base), |cmd| !cmd
        .starts_with("git merge-base ")
        || cmd.ends_with(" HEAD")));
    repo.git(&["branch", "-f", "main", "topic"]);
    assert!(base
        .review_committed_guarded(&repo.workspace, session, |_| true, |_| true)
        .is_err());
}

#[test]
fn committed_comparison_aborts_when_a_ref_moves_during_path_authorization() {
    use std::cell::Cell;
    for target in ["main", "topic"] {
        let repo = branches();
        let moved = Cell::new(false);
        let result = review_git_changes_guarded(
            &repo.workspace,
            Uuid::new_v4(),
            ReviewSource::Committed,
            Some("main"),
            |path| {
                if path == "tracked" && !moved.replace(true) {
                    repo.git(&["update-ref", &format!("refs/heads/{target}"), "HEAD~1"]);
                }
                true
            },
        );
        assert!(moved.get() && result.is_err(), "{target}");
    }
}

#[test]
fn committed_review_reports_missing_baselines_and_limits_patches_to_the_workspace() {
    let repo = RepoFixture::new();
    let get = |base| {
        review_git_changes(
            &repo.workspace,
            Uuid::new_v4(),
            ReviewSource::Committed,
            base,
        )
    };
    assert!(get(None).is_err());
    repo.write("nested/file", "first\n");
    repo.commit("initial");
    repo.git(&["checkout", "-qb", "topic"]);
    repo.write("nested/file", "second\n");
    repo.write("outside", "outside the project\n");
    repo.commit("updates");
    repo.write("nested/file", "current\n");
    assert!(get(Some("absent")).is_err());
    assert!(get(Some("main..HEAD")).is_err());
    let view = review_git_changes(
        &repo.workspace.join("nested"),
        Uuid::new_v4(),
        ReviewSource::Committed,
        Some("main"),
    )
    .unwrap();
    assert_eq!(paths(&view), ["file"]);
    assert!(view.files[0].diff.contains("+second"));
    assert!(!view.files[0].diff.contains("current"));
    assert!(get(Some("HEAD")).unwrap().files.is_empty());
}

#[cfg(unix)]
#[test]
fn committed_review_reads_a_symlink_blob_without_opening_the_target() {
    let repo = RepoFixture::new();
    repo.write("base", "first");
    repo.commit("initial");
    repo.git(&["checkout", "-qb", "topic"]);
    std::fs::write(repo.root.join("outside"), "sensitive external content").unwrap();
    std::os::unix::fs::symlink("../outside", repo.workspace.join("pointer")).unwrap();
    repo.commit("link");
    let review = repo.review(ReviewSource::Committed, Some("main"));
    assert_eq!(paths(&review), ["pointer"]);
    assert!(
        review.files[0].diff.contains("120000") && review.files[0].diff.contains("+../outside")
    );
    assert!(!review.files[0].diff.contains("sensitive external content"));
}

#[test]
fn authorized_commit_comparison_preserves_only_permitted_names_and_checks_whitespace() {
    let repo = branches();
    repo.git(&["branch", "secret-branch"]);
    let session = Uuid::new_v4();
    let (review, revision) = review_committed_changes_guarded(
        &repo.workspace,
        session,
        None,
        GitReviewOptions {
            ignore_whitespace: true,
        },
        |path| !matches!(path, "old" | "tracked"),
        |name| {
            assert!(
                name == "." || name.starts_with("refs/heads/") || name.starts_with("refs/remotes/")
            );
            name != "refs/heads/secret-branch"
        },
        |_| true,
    )
    .unwrap();
    assert!(revision.permitted(|_| true));
    assert!(!revision.permitted(|name| name != "refs/heads/main"));
    assert!(!revision.permitted(|name| name != "refs/heads/topic"));
    assert_eq!(review.session_id, session);
    assert!(review.ignore_whitespace && review.is_git && review.baseline.is_none());
    assert_eq!(review.source, ReviewSource::Committed);
    assert_eq!(paths(&review), ["gone", "image.bin"]);
    assert_eq!(review.totals.files, 2);
    assert_eq!(review.base.as_deref(), Some("main"));
    assert_eq!(review.current_branch.as_deref(), Some("topic"));
    assert_eq!(review.label.as_deref(), Some("Commits vs main"));
    assert!(!serde_json::to_string(&review)
        .unwrap()
        .contains("secret-branch"));
    let denied_command = review_committed_changes_guarded(
        &repo.workspace,
        session,
        Some("main"),
        GitReviewOptions::default(),
        |path| {
            assert_eq!(path, ".");
            true
        },
        |_| true,
        |cmd| !cmd.starts_with("git merge-base ") || cmd.ends_with(" HEAD"),
    );
    assert!(denied_command.is_err());
    for name in ["refs/heads/topic", "refs/heads/main", "."] {
        let denied = review_committed_changes_guarded(
            &repo.workspace,
            session,
            Some("main"),
            GitReviewOptions::default(),
            |path| {
                assert_eq!(path, ".");
                true
            },
            |candidate| candidate != name,
            |_| true,
        );
        assert!(denied.is_err());
    }
}

#[test]
fn authorized_commit_revision_detects_identical_diffs_after_empty_commits_and_branch_switch() {
    let repo = RepoFixture::new();
    repo.write("base", "initial\n");
    repo.commit("initial");
    let session = Uuid::new_v4();
    let compare = |base: Option<&str>| {
        review_committed_changes_guarded(
            &repo.workspace,
            session,
            base,
            GitReviewOptions::default(),
            |_| true,
            |_| true,
            |_| true,
        )
        .unwrap()
    };
    let current = compare(None).0;
    assert!(current.files.is_empty() && current.base.as_deref() == Some("main"));
    repo.git(&["checkout", "-qb", "feature"]);
    repo.write("new", "visible");
    repo.commit("new file");
    let (original, first) = compare(Some("refs/heads/main"));
    assert_eq!(original.base.as_deref(), Some("refs/heads/main"));
    assert!(compare(Some("refs/heads/main")).1 == first);
    repo.git(&["commit", "--allow-empty", "-qm", "unchanged patch"]);
    let (same, second) = compare(Some("refs/heads/main"));
    assert_eq!(original, same);
    assert!(first != second);
    repo.git(&["checkout", "-q", "--detach", "HEAD"]);
    let (detached, third) = compare(Some("refs/heads/main"));
    assert_eq!(detached.current_branch, None);
    assert!(second != third);
}

#[test]
fn authorized_commit_comparison_never_guesses_an_ambiguous_name_or_uses_a_symbolic_alias() {
    let repo = branches();
    repo.git(&["branch", "origin/main", "main"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    let checked = |label: &str, hide: bool| {
        review_committed_changes_guarded(
            &repo.workspace,
            Uuid::new_v4(),
            Some(label),
            GitReviewOptions::default(),
            |_| true,
            |name| !hide || name != "refs/remotes/origin/main",
            |_| true,
        )
    };
    for name in [
        "origin/main",
        "origin/HEAD",
        "refs/remotes/origin/HEAD",
        "refs/tags/main",
        "HEAD~1",
        "main..HEAD",
        "-w",
        " main ",
    ] {
        assert!(checked(name, false).is_err(), "{name}");
    }
    assert!(checked("origin/main", true).is_err());
    let (local, _) = checked("refs/heads/origin/main", false).unwrap();
    let (remote, _) = checked("refs/remotes/origin/main", false).unwrap();
    assert!(!local.files.is_empty());
    assert!(remote.files.is_empty());
    assert!(!local.bases.iter().any(|name| name == "origin/main"));
}

#[test]
fn authorized_commit_review_drops_a_stale_checkout_even_if_the_files_have_not_changed() {
    let repo = branches();
    let moved = std::cell::Cell::new(false);
    let result = review_committed_changes_guarded(
        &repo.workspace,
        Uuid::new_v4(),
        Some("main"),
        GitReviewOptions::default(),
        |name| {
            if name == "tracked" && !moved.replace(true) {
                repo.git(&["branch", "-f", "main", "HEAD"]);
            }
            true
        },
        |_| true,
        |_| true,
    );
    assert!(moved.get() && result.is_err());
}
