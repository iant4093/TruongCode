use super::*;
use std::cell::{Cell, RefCell};

const DIFF: &str = "git diff --no-color --no-ext-diff --no-textconv --ignore-submodules=all -M -C --find-copies-harder --relative";
const PATCH: &str = "--unified=3 --src-prefix=a/ --dst-prefix=b/";

fn example() -> RepoFixture {
    let repo = RepoFixture::new();
    repo.write("scope/a file.txt", "before\n");
    repo.write("scope/b.txt", "moved\n");
    repo.write("scope/hidden", "do not publish\n");
    repo.commit("base");
    repo.git(&["checkout", "-qb", "topic"]);
    repo.git(&["mv", "scope/b.txt", "scope/c.txt"]);
    repo.write("scope/a file.txt", "after\n");
    repo.write("scope/hidden", "private change\n");
    repo.commit("changes");
    repo.write("scope/extra", "local\n");
    repo
}

fn read(
    repo: &RepoFixture,
    nested: bool,
    committed: bool,
    command: impl Fn(&str) -> bool,
) -> Result<(SessionReview, CommittedRevision), SnapshotError> {
    let root = if nested {
        repo.workspace.join("scope")
    } else {
        repo.workspace.clone()
    };
    let review = if committed {
        review_committed_changes_guarded
    } else {
        review_branch_changes_guarded
    };
    review(
        &root,
        Uuid::nil(),
        Some("main"),
        GitReviewOptions {
            ignore_whitespace: true,
        },
        |path: &str| !path.ends_with("hidden"),
        |_: &str| true,
        command,
    )
}

#[test]
fn comparisons_bind_the_exact_listing_batch_patch_and_nested_scope() {
    let repo = example();
    let head = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let base = repo.git(&["rev-parse", "main"]).trim().to_owned();
    for committed in [true, false] {
        let observed = RefCell::new(Vec::new());
        let (review, receipt) = read(&repo, true, committed, |cmd| {
            assert!(
                !cmd.contains("scope/hidden") && !cmd.contains(" hidden"),
                "{cmd}"
            );
            observed.borrow_mut().push(cmd.to_owned());
            true
        })
        .unwrap();
        assert_eq!(review.files.len(), if committed { 2 } else { 3 });
        let reference = if committed {
            format!("{base}..{head}")
        } else {
            base.clone()
        };
        let scoped = format!("{DIFF}=scope/ --ignore-all-space");
        let mut expected = vec![
            format!("{DIFF} --ignore-all-space --name-status -z {reference} -- ."),
            format!("{scoped} --name-status -z {reference} -- scope/"),
            format!(
                "{scoped} --numstat -z {reference} -- scope/a file.txt scope/b.txt scope/c.txt"
            ),
            format!(
                "{DIFF}=scope/ {PATCH} --ignore-all-space {reference} -- scope/b.txt scope/c.txt"
            ),
            format!("{DIFF} {PATCH} --ignore-all-space {reference} -- a file.txt"),
            "git diff -- scope/b.txt".to_string(),
            "git diff -- c.txt".to_string(),
            "git diff --numstat".to_string(),
        ];
        if !committed {
            expected.push("git status --porcelain=v1 --ignore-submodules=all -z --untracked-files=all --no-renames -- scope/".to_owned());
        }
        let actual = observed.into_inner();
        let hardened = actual
            .iter()
            .find(|cmd| {
                cmd.starts_with("git -c core.longpaths=true ") && cmd.ends_with(&expected[2][3..])
            })
            .unwrap();
        expected.push(hardened.clone());
        for exact in expected {
            assert!(actual.contains(&exact), "missing {exact}");
            assert!(!receipt.commands_permitted(|cmd| cmd != exact));
            let err = read(&repo, true, committed, |cmd| cmd != exact)
                .err()
                .unwrap();
            assert_eq!(err.to_string(), guarded::unavailable().to_string());
        }
    }
}

#[test]
fn vetoes_stop_further_git_and_invalidate_a_finished_review_and_base_picker() {
    let repo = example();
    let (bases, commands) =
        review_git_bases_with_commands(&repo.workspace, |_| true, |_| true).unwrap();
    assert!(!commands.permitted(|cmd| !cmd.contains(" --sort=refname ")));
    let selected = bases
        .into_iter()
        .find(|item| item.reference() == "refs/heads/main")
        .unwrap();
    assert!(review_git_bases_with_commands(
        &repo.workspace,
        |_| true,
        |cmd| !cmd.contains(" --sort=refname ")
    )
    .is_err());
    for source in [ReviewSource::Branch, ReviewSource::Committed] {
        let review = |allow: &dyn Fn(&str) -> bool| {
            selected.comparison_guarded(
                &repo.workspace,
                Uuid::nil(),
                source,
                |_| true,
                |path| !path.ends_with("hidden"),
                allow,
            )
        };
        let (result, receipt) = review(&|_| true).unwrap();
        assert!(receipt.matches_base(&selected));
        assert_eq!(result.source, source);
        let numstat = |cmd: &str| cmd.starts_with(DIFF) && cmd.contains(" --numstat ");
        assert!(!receipt.current(&repo.workspace, |_| true, |cmd| !numstat(cmd)));
        let denied = Cell::new(false);
        assert!(review(&|cmd| {
            assert!(!denied.get(), "another command followed a denial");
            if numstat(cmd) {
                denied.set(true);
                return false;
            }
            true
        })
        .is_err());
        assert!(denied.get());
        let checks = Cell::new(0);
        let patch = Cell::new(false);
        assert!(review(&|cmd| {
            if cmd.starts_with(DIFF) && cmd.contains(PATCH) {
                patch.set(true);
            }
            if numstat(cmd) {
                checks.set(checks.get() + 1);
                return checks.get() == 1;
            }
            true
        })
        .is_err());
        assert_eq!(checks.get(), 2);
        assert!(patch.get());
    }
    repo.git(&["branch", "-f", "main", "HEAD"]);
    let result = selected.comparison_guarded(
        &repo.workspace,
        Uuid::nil(),
        ReviewSource::Committed,
        |_| true,
        |path| {
            assert_eq!(path, ".");
            true
        },
        |cmd| {
            assert!(!cmd.starts_with(DIFF));
            true
        },
    );
    assert!(result.is_err());
}

#[test]
fn large_comparisons_keep_pathspec_groups_bounded_and_veto_the_second_batch() {
    let repo = RepoFixture::new();
    repo.write("root", "base\n");
    repo.commit("base");
    repo.git(&["checkout", "-qb", "feature"]);
    for index in 0..MAX_REVIEW_FILES {
        repo.write_bytes(
            &format!("file-{index:03}-{}.bin", "x".repeat(127)),
            &[0, 1, 2, 3],
        );
    }
    repo.commit("binary files");
    let batches = RefCell::new(std::collections::BTreeSet::new());
    let (review, receipt) = read(&repo, false, true, |cmd| {
        if cmd.starts_with(DIFF) && cmd.contains(" --numstat ") {
            assert!(cmd.len() < 13 * 1024);
            batches.borrow_mut().insert(cmd.to_string());
        }
        true
    })
    .unwrap();
    assert_eq!(review.files.len(), MAX_REVIEW_FILES);
    assert!(!review.totals.truncated);
    let batches = batches.into_inner().into_iter().collect::<Vec<_>>();
    assert!(batches.len() > 1);
    assert_eq!(
        batches
            .iter()
            .map(|cmd| cmd.matches("file-").count())
            .sum::<usize>(),
        MAX_REVIEW_FILES
    );
    assert!(!receipt.commands_permitted(|cmd| cmd != batches[1]));
    assert!(read(&repo, false, true, |cmd| cmd != batches[1]).is_err());
}

#[test]
fn oversize_commands_fail_closed_and_cannot_be_retried_in_the_same_read() {
    let gate = guarded::Commands::new(&|_| true);
    let mut command = Command::new("git");
    command.args(["status", "--"]);
    command.arg("r".repeat(65536));
    assert!(gate.authorize(&["status", "--", "p"], &command).is_err());
    assert!(gate
        .authorize(&["status"], Command::new("git").arg("status"))
        .is_err());
}

fn working(
    repo: &RepoFixture,
    metadata: bool,
    allow: impl Fn(&str) -> bool,
) -> Result<(SessionReview, WorktreeRevision), SnapshotError> {
    review_worktree_changes_guarded(
        &repo.workspace,
        Uuid::nil(),
        GitReviewOptions::default(),
        metadata,
        |path| !path.ends_with("hidden"),
        |name| !name.ends_with("/private"),
        allow,
    )
}

#[test]
fn worktree_diff_checks_the_pinned_object_and_head_spelling_with_authorized_metadata() {
    let repo = example();
    repo.git(&["branch", "private"]);
    repo.write("scope/a file.txt", "staged\n");
    repo.git(&["add", "scope/a file.txt"]);
    repo.write("scope/a file.txt", "working\n");
    repo.write("scope/hidden", "secret\n");
    let oid = repo.git(&["rev-parse", "HEAD"]).trim().to_owned();
    let before = std::fs::read(repo.workspace.join(".git/index")).unwrap();
    let (result, proof) = working(&repo, true, |cmd| {
        assert!(!cmd.contains("scope/hidden") && !cmd.contains("private^{commit}"));
        true
    })
    .unwrap();
    assert_eq!(result.source, ReviewSource::Uncommitted);
    assert_eq!(result.label.as_deref(), Some("Working tree"));
    assert_eq!(result.current_branch.as_deref(), Some("topic"));
    assert_eq!(result.bases, ["main"]);
    assert_eq!(paths(&result), ["scope/a file.txt", "scope/extra"]);
    assert!(result.files[0].diff.contains("+working") && !result.files[0].diff.contains("staged"));
    assert!(proof.current(&repo.workspace, |_| true, |_| true));
    for target in ["HEAD", &oid] {
        for exact in [
            format!("{DIFF} --name-status -z {target} -- ."),
            format!("{DIFF} --numstat -z {target} -- scope/a file.txt"),
            format!("{DIFF} {PATCH} {target} -- scope/a file.txt"),
        ] {
            assert!(!proof.commands_permitted(|cmd| cmd != exact));
            assert!(working(&repo, true, |cmd| cmd != exact).is_err());
        }
    }
    let (private, _) = working(&repo, false, |cmd| !cmd.starts_with("git remote")).unwrap();
    assert!(private.bases.is_empty() && private.current_branch.is_none());
    assert_eq!(paths(&private), paths(&result));
    assert_eq!(
        std::fs::read(repo.workspace.join(".git/index")).unwrap(),
        before
    );
    repo.git(&["checkout", "-qb", "same-bytes"]);
    assert!(!proof.current(&repo.workspace, |_| true, |_| true));
}

#[test]
fn working_tree_binds_unborn_detached_and_mid_read_identity_without_changing_git() {
    let repo = RepoFixture::new();
    repo.write("file", "pending\n");
    repo.git(&["add", "file"]);
    let (empty, first) = working(&repo, true, |_| true).unwrap();
    assert_eq!(empty.current_branch.as_deref(), Some("main"));
    assert_eq!(paths(&empty), ["file"]);
    assert!(first.current(&repo.workspace, |_| true, |_| true));
    repo.commit("initial");
    assert!(!first.current(&repo.workspace, |_| true, |_| true));
    repo.git(&["checkout", "-q", "--detach", "HEAD"]);
    repo.write("file", "work\n");
    let (detached, second) = working(&repo, true, |_| true).unwrap();
    assert!(detached.current_branch.is_none());
    assert_eq!(paths(&detached), ["file"]);
    assert!(second.current(&repo.workspace, |_| true, |_| true));
    let changed = Cell::new(false);
    let result = working(&repo, false, |cmd| {
        if cmd.starts_with(DIFF) && cmd.contains(PATCH) && !changed.replace(true) {
            repo.git(&["checkout", "-qb", "moved"]);
        }
        true
    });
    assert!(changed.get() && result.is_err());
    assert!(!second.current(&repo.workspace, |_| true, |_| true));
}

#[test]
fn working_tree_checks_the_full_nested_batch_and_keeps_large_literal_paths() {
    let repo = RepoFixture::new();
    let root = repo.workspace.join("nested folder");
    repo.write("marker", "initial\n");
    repo.commit("base");
    for n in 0..MAX_REVIEW_FILES {
        repo.write_bytes(
            &format!("nested folder/entry {n:03} {}.bin", "y".repeat(111)),
            &[0, 2, 3],
        );
    }
    repo.git(&["add", "nested folder"]);
    let read = |deny: &str| {
        review_worktree_changes_guarded(
            &root,
            Uuid::nil(),
            GitReviewOptions::default(),
            false,
            |_| true,
            |_| true,
            |cmd| cmd != deny,
        )
    };
    let (review, proof) = read("").unwrap();
    assert_eq!(review.files.len(), MAX_REVIEW_FILES);
    assert!(!review.totals.truncated);
    assert!(review
        .files
        .iter()
        .all(|file| file.binary && !file.path.contains("nested folder/")));
    let batches = RefCell::new(Vec::new());
    assert!(proof.commands_permitted(|cmd| {
        if cmd.starts_with(DIFF) && cmd.contains(" --numstat -z HEAD -- nested folder/") {
            batches.borrow_mut().push(cmd.to_owned());
        }
        true
    }));
    let batches = batches.into_inner();
    assert!(batches.len() >= 2);
    assert!(read(&batches[1]).is_err());
    assert!(read("git status --porcelain=v1 --ignore-submodules=all -z --untracked-files=all --no-renames -- nested folder/").is_err());
}

#[test]
fn opening_a_review_never_refreshes_the_index_after_a_stat_only_change() {
    let repo = example();
    repo.git(&["config", "diff.autoRefreshIndex", "true"]);
    let file = repo.workspace.join("scope/a file.txt");
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let index = repo.workspace.join(".git/index");
    let initial = std::fs::read(&index).unwrap();
    let observed = RefCell::new(Vec::new());
    let (result, proof) = working(&repo, false, |command| {
        if command.starts_with("git -c ") && command.contains(" --name-status ") {
            observed.borrow_mut().push(command.to_string());
        }
        true
    })
    .unwrap();
    assert_eq!(paths(&result), ["scope/extra"]);
    assert_eq!(std::fs::read(&index).unwrap(), initial);
    let commands = observed.into_inner();
    let actual = commands
        .iter()
        .find(|s| s.contains(" -c diff.autoRefreshIndex=false diff ") && !s.contains(" HEAD -- "))
        .unwrap();
    let previous = actual.replace(" -c diff.autoRefreshIndex=false diff ", " diff ");
    let oid = repo.git(&["rev-parse", "HEAD"]);
    let former = previous.replace(oid.trim(), "HEAD");
    assert_ne!(former, previous);
    for target in [actual, &previous, &former] {
        assert!(commands.contains(target), "{target}");
        assert!(!proof.commands_permitted(|cmd| cmd != target));
        assert!(working(&repo, false, |cmd| cmd != target).is_err());
    }
    read(&repo, true, false, |_| true).unwrap();
    assert_eq!(std::fs::read(index).unwrap(), initial);
    assert!(!repo.workspace.join(".git/index.lock").exists());
}
