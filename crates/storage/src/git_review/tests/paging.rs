use super::*;
use crate::review::ReviewCursor;

fn working(repo: &RepoFixture, after: Option<&ReviewCursor>, deny: &str) -> SessionReview {
    review_worktree_changes_guarded(
        &repo.workspace,
        Uuid::nil(),
        GitReviewOptions::default().page(after),
        false,
        |path| path != deny,
        |_| true,
        |_| true,
    )
    .unwrap()
    .0
}

#[test]
fn interleaved_worktree_pages_filter_before_limiting_and_recheck_each_path() {
    let f = RepoFixture::new();
    f.write("initial", "initial\n");
    f.commit("base");
    for i in 0..MAX_REVIEW_FILES {
        f.write_bytes(&format!("m{i:03}.bin"), &[0, 1, 2]);
    }
    f.git(&["add", "-A"]);
    f.write("a-visible", "untracked\n");
    f.write("b-denied", "private\n");
    f.write("z-last", "last\n");
    let first = working(&f, None, "b-denied");
    assert_eq!(first.files.len(), MAX_REVIEW_FILES);
    assert_eq!(first.files[0].path, "a-visible");
    assert_eq!(
        first.files.last().unwrap().path,
        format!("m{:03}.bin", MAX_REVIEW_FILES - 2)
    );
    assert!(first.totals.truncated);
    let next = first.next_page.as_ref().unwrap();
    assert!(!serde_json::to_string(&first).unwrap().contains("b-denied"));
    let last = working(&f, Some(next), "b-denied");
    assert_eq!(last.files.len(), 2);
    assert_eq!(
        last.files[0].path,
        format!("m{:03}.bin", MAX_REVIEW_FILES - 1)
    );
    assert!(last.files[0].binary);
    assert_eq!(last.files[1].path, "z-last");
    assert!(last.files[1].diff.contains("+last"));
    assert!(last.next_page.is_none());
    assert!(last.totals.truncated);
    let narrower = working(&f, Some(next), "z-last");
    assert_eq!(narrower.files.len(), 1);
    assert!(narrower.files[0].binary);
    let removed = format!("m{:03}.bin", MAX_REVIEW_FILES - 1);
    f.remove("z-last");
    f.git(&["rm", "-q", "-f", "--", &removed]);
    let exact = working(&f, None, "b-denied");
    assert_eq!(exact.files.len(), MAX_REVIEW_FILES);
    assert!(exact.next_page.is_none());
    assert!(!exact.totals.truncated);
}

#[test]
fn unborn_page_order_merges_staged_and_untracked_names_before_the_limit() {
    let f = RepoFixture::new();
    for i in 0..=MAX_REVIEW_FILES {
        f.write_bytes(&format!("middle-{i:03}"), &[0, 1]);
    }
    f.git(&["add", "-A"]);
    f.write("first", "new\n");
    let first = working(&f, None, "never");
    assert_eq!(first.files.len(), MAX_REVIEW_FILES);
    assert_eq!(first.files[0].path, "first");
    let next = first.next_page.as_ref().unwrap();
    let last = working(&f, Some(next), "never");
    assert_eq!(last.files.len(), 2);
    assert_eq!(
        last.files[0].path,
        format!("middle-{:03}", MAX_REVIEW_FILES - 1)
    );
    assert_eq!(last.files[1].path, format!("middle-{MAX_REVIEW_FILES:03}"));
    assert!(last.next_page.is_none());
    assert!(last.totals.truncated);
}

#[test]
fn committed_and_branch_pages_keep_both_rename_endpoints_guarded_and_skip_the_first_page_commands()
{
    let f = RepoFixture::new();
    f.write("a-origin", "an unchanged and unique rename\n");
    f.commit("base");
    f.git(&["checkout", "-q", "-b", "topic"]);
    for i in 0..MAX_REVIEW_FILES {
        f.write_bytes(&format!("middle-{i:03}"), &[0, 2, 3]);
    }
    f.git(&["mv", "a-origin", "z-dest"]);
    f.commit("move and add files");
    for branch in [false, true] {
        let read = |after: Option<&ReviewCursor>, excluded: &str| {
            let file = |path: &str| path != excluded;
            let options = GitReviewOptions::default().page(after);
            let command = |text: &str| {
                if after.is_some() {
                    assert!(
                        !text.contains("middle-"),
                        "a prior candidate entered the command: {text}"
                    );
                } else {
                    assert!(
                        !text.contains("z-dest"),
                        "the extra candidate was materialized: {text}"
                    );
                }
                true
            };
            let root = &f.workspace;
            let id = Uuid::nil();
            if branch {
                review_branch_changes_guarded(
                    root,
                    id,
                    Some("main"),
                    options,
                    file,
                    |_| true,
                    command,
                )
            } else {
                review_committed_changes_guarded(
                    root,
                    id,
                    Some("main"),
                    options,
                    file,
                    |_| true,
                    command,
                )
            }
            .unwrap()
            .0
        };
        let first = read(None, "never");
        assert_eq!(first.files.len(), MAX_REVIEW_FILES);
        assert!(first.files.iter().all(|file| file.binary));
        let after = first.next_page.as_ref().unwrap();
        let tail = read(Some(after), "never");
        assert_eq!(tail.source, first.source);
        assert_eq!(tail.base, first.base);
        assert_eq!(tail.files.len(), 1);
        assert_eq!(tail.files[0].path, "z-dest");
        assert_eq!(tail.files[0].old_path.as_deref(), Some("a-origin"));
        assert!(tail.totals.truncated);
        assert!(tail.next_page.is_none());
        for denied in ["a-origin", "z-dest"] {
            let refused = read(Some(after), denied);
            assert!(refused.files.is_empty());
            assert!(refused.next_page.is_none());
        }
    }
}
