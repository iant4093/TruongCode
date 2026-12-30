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
fn authorized_revision_rechecks_automatic_and_explicit_choices_without_file_reads() {
    for committed in [false, true] {
        let repo = branches();
        let query = |label: Option<&str>| {
            let allow = |_: &str| true;
            let read = if committed {
                review_committed_changes_guarded
            } else {
                review_branch_changes_guarded
            };
            read(
                &repo.workspace,
                Uuid::new_v4(),
                label,
                GitReviewOptions::default(),
                allow,
                allow,
                allow,
            )
            .unwrap()
            .1
        };
        let automatic = query(None);
        let explicit = query(Some("refs/heads/main"));
        let current = |proof: &CommittedRevision| {
            proof.current(
                &repo.workspace,
                |name| {
                    assert!(name == "." || name.starts_with("refs/"));
                    true
                },
                |_| true,
            )
        };
        repo.write("output.tmp", "staged export\n");
        for proof in [&automatic, &explicit] {
            assert!(current(proof));
            assert!(!proof.current(&repo.root, |_| true, |_| true));
            assert!(!proof.current(&repo.workspace, |name| name != "refs/heads/main", |_| true));
            assert!(!proof.current(
                &repo.workspace,
                |_| true,
                |cmd| !cmd.starts_with("git merge-base ")
            ));
        }
        repo.git(&["branch", "release", "main"]);
        repo.git(&["config", "init.defaultBranch", "release"]);
        assert!(!current(&automatic));
        assert!(current(&explicit));
        repo.git(&["config", "--unset", "init.defaultBranch"]);
        assert!(current(&automatic));
        repo.git(&["branch", "-f", "main", "HEAD"]);
        assert!(!current(&automatic));
        assert!(!current(&explicit));
    }
}

#[test]
fn authorized_branch_keeps_only_fixed_non_git_and_unborn_diagnostics() {
    let repo = RepoFixture::new();
    let read = |path: &Path, deny: &str| {
        review_branch_changes_guarded(
            path,
            Uuid::new_v4(),
            None,
            GitReviewOptions::default(),
            |_| true,
            |name| name != deny,
            |_| true,
        )
        .err()
        .unwrap()
    };
    assert!(
        matches!(read(&repo.root, ""), SnapshotError::Other(msg) if msg == "Not a git repository.")
    );
    assert!(
        matches!(read(&repo.workspace, ""), SnapshotError::Other(msg) if msg == "No commits yet — nothing to compare against a base branch.")
    );
    for deny in [".", "refs/heads/main"] {
        assert!(
            matches!(read(&repo.workspace, deny), SnapshotError::Other(msg) if msg == "Cannot verify the selected Git changes."),
            "{deny}"
        );
    }
}

#[test]
fn authorized_branch_rechecks_discovery_and_status_commands_without_choosing_another_base() {
    let repo = branches();
    repo.git(&["remote", "add", "origin", "."]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    let query = |deny: &str| {
        review_branch_changes_guarded(
            &repo.workspace,
            Uuid::new_v4(),
            None,
            GitReviewOptions::default(),
            |path| {
                if !deny.is_empty() {
                    assert_eq!(path, ".");
                }
                true
            },
            |_| true,
            |cmd| cmd != deny,
        )
    };
    let (review, proof) = query("").unwrap();
    assert_eq!(review.base.as_deref(), Some("origin/main"));
    for denied in [
        "git symbolic-ref --quiet refs/remotes/origin/HEAD",
        "git config --get init.defaultBranch",
        "git for-each-ref --sort=refname --format=%(refname:short) refs/heads",
        "git rev-parse --verify --quiet --end-of-options origin/main^{commit}",
        "git status --porcelain=v1 --ignore-submodules=all -z --untracked-files=all --no-renames -- .",
    ] {
        assert!(query(denied).is_err(), "{denied}");
        assert!(!proof.commands_permitted(|cmd|cmd != denied), "{denied}");
    }
}

#[test]
fn authorized_branch_preserves_local_edits_and_only_permitted_paths_and_refs() {
    let repo = branches();
    repo.git(&["branch", "secret-branch"]);
    let session = Uuid::new_v4();
    let expected = base(&repo);
    for endpoint in ["old", "renamed"] {
        let (review, revision) = review_branch_changes_guarded(
            &repo.workspace,
            session,
            None,
            GitReviewOptions {
                ignore_whitespace: true,
            },
            |path| path != endpoint && path != "staged",
            |name| name != "refs/heads/secret-branch",
            |_| true,
        )
        .unwrap();
        assert!(revision.matches_base(&expected));
        assert_eq!(review.session_id, session);
        assert_eq!(review.source, ReviewSource::Branch);
        assert_eq!(review.label.as_deref(), Some("vs main"));
        assert_eq!(review.base.as_deref(), Some("main"));
        assert_eq!(review.current_branch.as_deref(), Some("topic"));
        assert!(review.ignore_whitespace && review.is_git && !review.totals.truncated);
        assert_eq!(paths(&review), ["gone", "image.bin", "scratch", "tracked"]);
        let json = serde_json::to_string(&review).unwrap();
        assert!(json.contains("+working copy") && json.contains("+untracked local note"));
        assert!(!json.contains("secret-branch") && !json.contains("staged version"));
        assert!(!revision.commands_permitted(|cmd| !cmd.starts_with("git merge-base ")));
        assert!(!revision.permitted(|name| name != "refs/heads/main"));
        assert!(!revision.permitted(|name| name != "refs/heads/topic"));
    }
    for denied in [".", "refs/heads/topic", "refs/heads/main", "command"] {
        let result = review_branch_changes_guarded(
            &repo.workspace,
            session,
            None,
            GitReviewOptions::default(),
            |path| {
                assert_eq!(path, ".");
                true
            },
            |name| name != denied,
            |cmd| denied != "command" || !cmd.starts_with("git merge-base "),
        );
        assert!(result.is_err(), "{denied}");
    }
}

#[test]
fn authorized_branch_never_substitutes_a_fallback_or_carries_a_moved_ref_forward() {
    let repo = RepoFixture::new();
    repo.write("base", "original\n");
    repo.commit("base");
    let session = Uuid::new_v4();
    let read = |base: Option<&str>| {
        review_branch_changes_guarded(
            &repo.workspace,
            session,
            base,
            GitReviewOptions::default(),
            |_| true,
            |_| true,
            |_| true,
        )
    };
    let (clean, original) = read(None).unwrap();
    assert!(clean.files.is_empty());
    assert_eq!(clean.current_branch.as_deref(), Some("main"));
    assert_eq!(clean.base, clean.current_branch);
    repo.write("base", "modified\n");
    let (edited, current) = read(None).unwrap();
    assert_eq!(paths(&edited), ["base"]);
    assert!(current == original && edited != clean);
    repo.git(&["branch", "-m", "main", "trunk"]);
    assert!(read(None).is_err());
    let (manual, renamed) = read(Some("refs/heads/trunk")).unwrap();
    assert_eq!(manual.files, edited.files);
    assert!(renamed != current);

    let repo = branches();
    let expected = base(&repo);
    let moved = std::cell::Cell::new(false);
    let result = review_branch_changes_guarded(
        &repo.workspace,
        session,
        None,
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
    let (_, proof) = review_branch_changes_guarded(
        &repo.workspace,
        session,
        None,
        GitReviewOptions::default(),
        |_| true,
        |_| true,
        |_| true,
    )
    .unwrap();
    assert!(!proof.matches_base(&expected));
    assert!(proof.matches_base(&base(&repo)));
}

#[cfg(unix)]
#[test]
fn authorized_branch_includes_only_symlink_metadata() {
    let repo = branches();
    std::fs::write(repo.root.join("outside"), "sensitive external content").unwrap();
    std::os::unix::fs::symlink("../outside", repo.workspace.join("pointer")).unwrap();
    let (review, _) = review_branch_changes_guarded(
        &repo.workspace,
        Uuid::new_v4(),
        None,
        GitReviewOptions::default(),
        |path| matches!(path, "." | "pointer"),
        |_| true,
        |_| true,
    )
    .unwrap();
    assert_eq!(paths(&review), ["pointer"]);
    assert!(review.files[0].diff.contains("120000"));
    assert!(review.files[0].diff.contains("+../outside"));
    assert!(!review.files[0].diff.contains("sensitive external content"));
}

#[test]
fn authorized_reviews_never_infer_a_unique_short_ref_from_a_bounded_prefix() {
    let repo = branches();
    repo.git(&["branch", "origin/main", "main"]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "HEAD"]);
    let oid = repo.git(&["rev-parse", "HEAD"]);
    // The matching remote-tracking ref comes after the listing cap. Write
    // synthetic loose refs in this private fixture without 256 Git children.
    for i in 0..256 {
        repo.write(
            &format!(".git/refs/remotes/filler/branch-{i:03}"),
            &format!("{}\n", oid.trim()),
        );
    }
    for committed in [false, true] {
        let query = |label: &str, deny_target: bool| {
            let command = |cmd: &str| !deny_target || !cmd.ends_with(" refs/remotes/origin/main");
            let scope = |_: &str| true;
            let read = if committed {
                review_committed_changes_guarded
            } else {
                review_branch_changes_guarded
            };
            read(
                &repo.workspace,
                Uuid::new_v4(),
                Some(label),
                GitReviewOptions::default(),
                scope,
                scope,
                command,
            )
        };
        assert!(query("origin/main", false).is_err());
        assert!(query("main", false).is_err());
        let (local, _) = query("refs/heads/origin/main", false).unwrap();
        assert_eq!(local.base.as_deref(), Some("refs/heads/origin/main"));
        let (remote, proof) = query("refs/remotes/origin/main", false).unwrap();
        assert_eq!(remote.base.as_deref(), Some("refs/remotes/origin/main"));
        assert_ne!(local.files, remote.files);
        assert!(proof.commands_permitted(|_| true));
        assert!(!proof.commands_permitted(|cmd| !cmd.ends_with(" refs/remotes/origin/main")));
        assert!(query("refs/remotes/origin/main", true).is_err());
    }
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

#[test]
fn committed_context_reads_exact_regular_blob_ignoring_index_disk_and_other_sources() {
    let repo = branches();
    let root = &repo.workspace;
    let (review, revision) = review_committed_changes_guarded(
        root,
        Uuid::new_v4(),
        None,
        GitReviewOptions::default(),
        |_| true,
        |_| true,
        |_| true,
    )
    .unwrap();
    let file = review.files.iter().find(|f| f.path == "tracked").unwrap();
    let read =
        |file: &ReviewFile| revision.committed_text(root, file, |_| true, |_| true, |_| true);
    let before = repo.git(&["status", "--porcelain=v1"]);
    assert_eq!(read(file).as_deref(), Some("in the commit\n"));
    assert_eq!(repo.git(&["status", "--porcelain=v1"]), before);
    for other in review
        .files
        .iter()
        .filter(|f| f.status != ReviewFileStatus::Modified || f.binary)
    {
        assert!(read(other).is_none());
    }
    let (_, branch) = review_branch_changes_guarded(
        root,
        Uuid::new_v4(),
        None,
        GitReviewOptions::default(),
        |_| true,
        |_| true,
        |_| true,
    )
    .unwrap();
    assert!(branch
        .committed_text(root, file, |_| true, |_| true, |_| true)
        .is_none());
    for bad in [
        "../tracked",
        "/tracked",
        "./tracked",
        "a//b",
        ".git/config",
        "tracked\n",
        "tracked:stream",
        "tracked\\suffix",
        "tracked/.env",
        "",
    ] {
        let mut other = file.clone();
        other.path = bad.into();
        assert!(read(&other).is_none());
    }
    let mut stale = file.clone();
    stale.diff = stale.diff.replace(" 100644\n", " 100755\n");
    assert_ne!(&stale, file);
    assert!(read(&stale).is_none());
    let mut stale = file.clone();
    stale.diff = stale.diff.replace("..", "..0000000000000000000000");
    assert!(read(&stale).is_none());
    repo.remove("tracked");
    assert_eq!(read(file).as_deref(), Some("in the commit\n"));
    repo.git(&["commit", "--allow-empty", "-qm", "next"]);
    assert!(read(file).is_none());
}

#[test]
fn committed_context_authorizes_exact_argv_and_refuses_late_revocation() {
    use std::cell::Cell;
    let repo = branches();
    let root = &repo.workspace;
    let (review, revision) = review_committed_changes_guarded(
        root,
        Uuid::new_v4(),
        None,
        GitReviewOptions::default(),
        |_| true,
        |_| true,
        |_| true,
    )
    .unwrap();
    let file = review.files.iter().find(|f| f.path == "tracked").unwrap();
    let head = repo.git(&["rev-parse", "HEAD"]);
    let blob = repo.git(&["rev-parse", "HEAD:tracked"]);
    let tree = format!("git ls-tree -l -z --full-tree {} -- tracked", head.trim());
    let cat = format!("git cat-file blob {}", blob.trim());
    for deny in [
        "git ls-tree",
        "git ls-tree -- tracked",
        &tree,
        "git cat-file",
        &cat,
    ] {
        let denied = Cell::new(false);
        let output = revision.committed_text(
            root,
            file,
            |_| true,
            |_| true,
            |cmd| {
                if cmd == deny {
                    denied.set(true);
                    return false;
                }
                assert!(!denied.get() || !cmd.contains(" cat-file blob "));
                true
            },
        );
        assert!(output.is_none() && denied.get(), "{deny}");
    }
    for denied in [".", "tracked"] {
        assert!(revision
            .committed_text(
                root,
                file,
                |p| p != denied,
                |_| true,
                |_| panic!("authorization after denial")
            )
            .is_none());
    }
    assert!(revision
        .committed_text(
            root,
            file,
            |_| true,
            |name| !name.ends_with("/main"),
            |_| true
        )
        .is_none());
    let revoked = Cell::new(false);
    assert!(revision
        .committed_text(
            root,
            file,
            |_| !revoked.get(),
            |_| true,
            |cmd| {
                if cmd == cat {
                    revoked.set(true);
                }
                true
            }
        )
        .is_none());
    assert!(revoked.get());
}

#[test]
fn committed_context_checks_dense_literal_paths_and_size_before_object_read() {
    let repo = RepoFixture::new();
    let name = "lib/notes [1] 東京.txt";
    let big = format!("{}old\n", "bounded\n".repeat(8300));
    repo.write(name, "old\n");
    repo.write("large", &big);
    repo.commit("initial");
    repo.git(&["checkout", "-qb", "work"]);
    repo.write(name, "new\n");
    repo.write("large", &big.replace("old", "new"));
    repo.commit("edit");
    let (review, revision) = review_committed_changes_guarded(
        &repo.workspace,
        Uuid::new_v4(),
        None,
        GitReviewOptions::default(),
        |_| true,
        |_| true,
        |_| true,
    )
    .unwrap();
    let large = review.files.iter().find(|f| f.path == "large").unwrap();
    let named = review.files.iter().find(|f| f.path == name).unwrap();
    assert_eq!(
        revision
            .committed_text(&repo.workspace, named, |_| true, |_| true, |_| true)
            .as_deref(),
        Some("new\n")
    );
    assert!(revision
        .committed_text(
            &repo.workspace,
            large,
            |_| true,
            |_| true,
            |cmd| {
                assert!(!cmd.contains(" cat-file blob "));
                true
            }
        )
        .is_none());
}

#[test]
fn identical_commits_skip_subprocesses_but_still_list_local_changes() {
    let repo = RepoFixture::new();
    repo.write("tracked", "old\n");
    repo.commit("initial");
    repo.git(&["checkout", "-qb", "topic"]);
    repo.write("tracked", "new\n");
    repo.write("untracked", "local\n");
    let observe = |source| {
        let calls = std::cell::RefCell::new(Vec::new());
        let observe = |command: &str| {
            calls.borrow_mut().push(command.to_owned());
            true
        };
        let commands = guarded::Commands::new(&observe);
        let ctx = detect_with_commands(
            &repo.workspace,
            Instant::now() + MAX_REVIEW_GIT_TIME,
            Some(&commands),
        )
        .unwrap()
        .unwrap();
        let review = review_in_repo(
            &ctx,
            Uuid::new_v4(),
            source,
            Some("main"),
            GitReviewOptions::default(),
            Some(&|_| true),
        )
        .unwrap();
        let seen = |operation: &str| {
            calls
                .borrow()
                .iter()
                .any(|cmd| cmd.split_ascii_whitespace().any(|word| word == operation))
        };
        assert!(seen("rev-parse"));
        (review, seen("merge-base"), seen("diff"))
    };
    let (review, merge, diff) = observe(ReviewSource::Committed);
    assert!(!merge && !diff);
    assert!(review.files.is_empty() && !review.totals.truncated);
    assert_eq!(review.label.as_deref(), Some("Commits vs main"));
    let (review, merge, diff) = observe(ReviewSource::Branch);
    assert!(!merge && diff);
    assert_eq!(paths(&review), ["tracked", "untracked"]);
    assert!(file(&review, "tracked").diff.contains("+new"));

    repo.commit("topic now ahead");
    repo.git(&["branch", "-f", "main", "HEAD"]);
    repo.git(&["checkout", "-q", "--detach", "HEAD^"]);
    let (review, merge, diff) = observe(ReviewSource::Committed);
    assert!(merge && !diff);
    assert!(review.files.is_empty() && !review.totals.truncated);
}

#[test]
fn identical_commits_still_require_current_and_permitted_references() {
    let repo = RepoFixture::new();
    repo.write("tracked", "original\n");
    repo.commit("initial");
    repo.git(&["checkout", "-qb", "topic"]);
    let (view, revision) = review_committed_changes_guarded(
        &repo.workspace,
        Uuid::new_v4(),
        Some("main"),
        GitReviewOptions::default(),
        |_| true,
        |_| true,
        |_| true,
    )
    .unwrap();
    assert!(view.files.is_empty());
    assert_eq!(view.current_branch.as_deref(), Some("topic"));
    assert!(!revision.permitted(|name| name != "refs/heads/main"));
    assert!(!revision.commands_permitted(|cmd| !cmd.starts_with("git merge-base ")));
    assert!(revision.current(&repo.workspace, |_| true, |_| true));
    repo.git(&["commit", "--allow-empty", "-qm", "different head"]);
    assert!(!revision.current(&repo.workspace, |_| true, |_| true));
}
