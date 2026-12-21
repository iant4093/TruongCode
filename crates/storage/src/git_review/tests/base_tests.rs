use super::*;

fn fixture() -> RepoFixture {
    let repo = RepoFixture::new();
    repo.write("before", "old");
    repo.commit("baseline");
    repo.git(&["checkout", "-qb", "topic"]);
    repo.write("after", "new");
    repo.commit("change");
    repo
}

#[test]
fn guarded_base_inventory_is_local_filtered_and_never_uses_a_symbolic_alias() {
    let repo = fixture();
    repo.git(&["branch", "alias-target"]);
    repo.git(&[
        "symbolic-ref",
        "refs/heads/alias",
        "refs/heads/alias-target",
    ]);
    repo.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    repo.git(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    repo.git(&["branch", "private"]);
    repo.git(&["branch", "plus+name"]);
    repo.git(&["tag", "not-a-branch"]);
    let allow = |name: &str| !name.ends_with("/private");
    let refs = review_git_bases_guarded(&repo.workspace, allow).unwrap();
    let names = refs
        .iter()
        .map(GitReviewBase::reference)
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "refs/heads/alias-target",
            "refs/heads/main",
            "refs/heads/plus+name",
            "refs/remotes/origin/main"
        ]
    );
    let base = refs.last().unwrap();
    let result = base
        .review_guarded(&repo.workspace, Uuid::new_v4(), allow, |_| true)
        .unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(result.files[0].path, "after");
    assert!(
        result.base.is_none()
            && result.bases.is_empty()
            && result.current_branch.is_none()
            && result.label.is_none()
    );
    assert!(base
        .review_guarded(
            &repo.workspace,
            Uuid::new_v4(),
            |_| true,
            |path| path != "after"
        )
        .unwrap()
        .files
        .is_empty());
    assert!(review_git_bases_guarded(&repo.workspace, |path| path != ".").is_err());
    assert!(base
        .review_guarded(
            &repo.workspace,
            Uuid::new_v4(),
            |name| name != base.reference(),
            |_| true
        )
        .is_err());
}

#[test]
fn guarded_base_rejects_moved_refs_same_commit_switches_and_a_replaced_checkout() {
    let repo = fixture();
    let base = review_git_bases_guarded(&repo.workspace, |_| true)
        .unwrap()
        .remove(0);
    let no_patch = |path: &str| {
        assert_eq!(path, ".");
        true
    };
    let rejected = || {
        base.review_guarded(&repo.workspace, Uuid::new_v4(), |_| true, no_patch)
            .is_err()
    };
    repo.git(&["branch", "same"]);
    repo.git(&["checkout", "-q", "same"]);
    assert!(rejected());
    repo.git(&["checkout", "-q", "topic"]);
    repo.git(&["branch", "-f", "main", "topic"]);
    assert!(rejected());
    repo.git(&["branch", "-f", "main", "topic~"]);
    repo.git(&["branch", "target", "main"]);
    repo.git(&["symbolic-ref", "refs/heads/main", "refs/heads/target"]);
    assert!(rejected());
    let other = fixture();
    assert!(base
        .review_guarded(&other.workspace, Uuid::new_v4(), |_| true, no_patch)
        .is_err());
}

#[test]
fn guarded_base_revalidates_during_a_read_and_reports_no_partial_data() {
    let repo = fixture();
    let base = review_git_bases_guarded(&repo.workspace, |_| true)
        .unwrap()
        .remove(0);
    let moved = std::cell::Cell::new(false);
    let result = base.review_guarded(
        &repo.workspace,
        Uuid::new_v4(),
        |_| true,
        |path| {
            if path == "after" && !moved.replace(true) {
                repo.git(&["branch", "-f", "main", "topic"]);
            }
            true
        },
    );
    assert!(moved.get());
    assert!(result.is_err());
    assert!(!git_base_commands_allowed(Some(&base), |cmd| !cmd.starts_with("git merge-base ")));
    assert!(!git_base_commands_allowed(None, |cmd| !cmd.contains("refs/remotes/")));
}
