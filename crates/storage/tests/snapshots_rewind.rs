//! Real file, SQLite and hidden-Git history tests. No user Git checkout.
use opencode_core::snapshot::{SnapshotManager, SnapshotRecord};
use opencode_core::{normalize_path, Message, Role};
use opencode_storage::{
    history::{RewindOutcome, RewindReview},
    repository::{NewSession, SessionRecord, SqliteRepository},
    snapshots::GitSnapshotManager,
};
use std::{fs, path::PathBuf};
use tempfile::TempDir;
use uuid::Uuid;

struct Case {
    _temp: TempDir,
    project: PathBuf,
    repo: SqliteRepository,
    session: SessionRecord,
    manager: GitSnapshotManager,
}

impl Case {
    fn new() -> Self {
        Self::with_storage_inside(false)
    }
    fn with_storage_inside(inside: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("plain project");
        fs::create_dir(&project).unwrap();
        let project = fs::canonicalize(project).unwrap();
        let db = if inside {
            fs::write(project.join(".gitignore"), "/.runtime.db*\n").unwrap();
            project.join(".runtime.db")
        } else {
            temp.path().join("test.db")
        };
        let repo = SqliteRepository::open(&db).unwrap();
        let session = repo
            .create_session(&NewSession::new(normalize_path(&project), "test"))
            .unwrap();
        let manager =
            GitSnapshotManager::new(project.clone(), temp.path().join("state"), db).unwrap();
        Self {
            _temp: temp,
            project,
            repo,
            session,
            manager,
        }
    }
    fn message(&self, role: Role, text: &str) -> Uuid {
        let row = Message::text(self.session.id, role, text, 12);
        self.repo.append_message(&row).unwrap();
        row.id
    }
    async fn snapshot(&self, message: Uuid, files: &[&str]) -> SnapshotRecord {
        let paths = files
            .iter()
            .map(|f| self.project.join(f))
            .collect::<Vec<_>>();
        self.manager
            .snapshot(self.session.id, message, &paths)
            .await
            .unwrap()
    }
    fn write(&self, name: &str, value: &str) {
        fs::write(self.project.join(name), value).unwrap();
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.project.join(name)).unwrap()
    }

    fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.manager.db_path()).unwrap()
    }

    fn assert_clean(&self) {
        assert!(fs::read_dir(&self.project).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".truongcode-rewind-")));
    }

    async fn assert_refused(&self, review: RewindReview) {
        let id = self.session.id;
        let session = self.repo.get_session(id).unwrap();
        let messages = self.repo.load_messages(id).unwrap();
        let records = self.repo.list_snapshots(id).unwrap();
        assert!(self.manager.rewind(&self.repo, review).await.is_err());
        assert_eq!(self.repo.get_session(id).unwrap(), session);
        assert_eq!(self.repo.load_messages(id).unwrap(), messages);
        assert_eq!(self.repo.list_snapshots(id).unwrap(), records);
        self.assert_clean();
    }

    fn review(&self, selected: Uuid) -> RewindReview {
        let row = self.repo.get_session(self.session.id).unwrap().unwrap();
        self.repo.review_rewind(&row, selected).unwrap()
    }

    async fn restore(&self, selected: Uuid) -> RewindOutcome {
        self.manager
            .rewind(&self.repo, self.review(selected))
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn rewind_spans_distinct_files_repeated_names_deletions_and_multiple_turns() {
    let case = Case::new();
    case.write("first.txt", "before first");
    case.write("second.txt", "unrelated old seed");
    case.write("deleted.txt", "before deletion");
    case.write("outside.txt", "untouched");
    let prior = case.message(Role::User, "keep this turn");
    let kept = case.snapshot(prior, &["outside.txt"]).await;
    let selected = case.message(Role::User, "edit the files");
    let edit = case.message(Role::Assistant, "first changes");
    let first = case.snapshot(edit, &["first.txt"]).await;
    case.write("second.txt", "before second");
    case.write("first.txt", "intermediate");
    case.snapshot(edit, &["second.txt", "deleted.txt"]).await;
    case.write("second.txt", "new value");
    fs::remove_file(case.project.join("deleted.txt")).unwrap();
    case.message(Role::User, "edit again");
    let later = case.message(Role::Assistant, "later changes");
    let last = case.snapshot(later, &["first.txt", "added.txt"]).await;
    // A wall clock adjustment must not let a later turn win.
    case.sql()
        .execute(
            "UPDATE snapshots SET created_at=1 WHERE id=?1",
            [last.id.to_string()],
        )
        .unwrap();
    case.write("first.txt", "final");
    case.write("added.txt", "new file");
    case.write("outside.txt", "unrelated later change");
    let outcome = case.restore(selected).await;
    assert_eq!(
        outcome.restored_files,
        ["first.txt", "second.txt", "deleted.txt", "added.txt"]
    );
    assert_eq!(outcome.removed_snapshots, 3);
    assert_eq!(outcome.restored_snapshot_id, Some(first.id));
    case.assert_clean();
    assert_eq!(
        case.repo
            .load_messages(case.session.id)
            .unwrap()
            .iter()
            .map(|m| m.id)
            .collect::<Vec<_>>(),
        [prior]
    );
    assert_eq!(case.repo.list_snapshots(case.session.id).unwrap(), [kept]);
    assert_eq!(case.read("outside.txt"), "unrelated later change");
    assert_eq!(case.read("first.txt"), "before first");
    assert_eq!(case.read("second.txt"), "before second");
    assert_eq!(case.read("deleted.txt"), "before deletion");
    assert!(!case.project.join("added.txt").exists());
    assert!(!case.project.join(".git").exists());
}

#[tokio::test]
async fn rewind_prunes_an_orphan_only_on_success_and_never_applies_its_files() {
    let case = Case::new();
    case.write("orphan.txt", "must not come back");
    case.write("linked.txt", "initial");
    case.snapshot(Uuid::new_v4(), &["orphan.txt"]).await;
    case.write("orphan.txt", "manual change");
    let selected = case.message(Role::User, "turn");
    let edit = case.message(Role::Assistant, "action");
    case.snapshot(edit, &["linked.txt"]).await;
    case.write("linked.txt", "intermediate");
    case.snapshot(edit, &["linked.txt"]).await;
    case.write("linked.txt", "current");
    // All records tie within the same millisecond. The first insertion wins.
    case.sql()
        .execute("UPDATE snapshots SET created_at=1", [])
        .unwrap();
    let result = case.restore(selected).await;
    assert_eq!(result.removed_snapshots, 3);
    assert_eq!(result.restored_files, ["linked.txt"]);
    assert_eq!(case.read("linked.txt"), "initial");
    assert_eq!(case.read("orphan.txt"), "manual change");
    assert!(case
        .repo
        .list_snapshots(case.session.id)
        .unwrap()
        .is_empty());
    case.assert_clean();
}

#[tokio::test]
async fn rewind_rolls_back_replacements_deletions_and_parent_creation_on_sql_commit_error() {
    let case = Case::new();
    case.write("first.txt", "original");
    case.write("orphan.txt", "previous");
    fs::create_dir_all(case.project.join("gone/sub")).unwrap();
    case.write("gone/sub/leaf", "recreated by rewind");
    let selected = case.message(Role::User, "turn");
    case.snapshot(Uuid::new_v4(), &["orphan.txt"]).await;
    case.snapshot(selected, &["first.txt", "gone/sub/leaf", "created.txt"])
        .await;
    case.write("orphan.txt", "do not touch");
    case.write("first.txt", "current");
    case.write("created.txt", "new file");
    fs::remove_dir_all(case.project.join("gone")).unwrap();

    // A deferred foreign-key violation fails COMMIT after every install,
    // unlike a rejection from a BEFORE DELETE trigger.
    case.sql()
        .execute_batch(
            "
        CREATE TABLE force_abort(id TEXT REFERENCES sessions(id) DEFERRABLE INITIALLY DEFERRED);
        CREATE TRIGGER fail_rewind AFTER DELETE ON messages BEGIN
            INSERT INTO force_abort VALUES ('no such session');
        END;
    ",
        )
        .unwrap();
    let review = case.review(selected);
    let history = case.repo.load_messages(case.session.id).unwrap();
    let records = case.repo.list_snapshots(case.session.id).unwrap();
    let row = case.repo.get_session(case.session.id).unwrap();
    let err = case.manager.rewind(&case.repo, review).await.unwrap_err();
    assert!(
        err.to_string().contains("FOREIGN KEY constraint failed"),
        "{err}"
    );
    assert_eq!(case.repo.load_messages(case.session.id).unwrap(), history);
    assert_eq!(case.repo.list_snapshots(case.session.id).unwrap(), records);
    assert_eq!(case.repo.get_session(case.session.id).unwrap(), row);
    assert_eq!(case.read("first.txt"), "current");
    assert_eq!(case.read("created.txt"), "new file");
    assert_eq!(case.read("orphan.txt"), "do not touch");
    assert!(!case.project.join("gone").exists());
    case.assert_clean();

    // A retry can still use every snapshot and remove only linked paths.
    case.sql()
        .execute_batch("DROP TRIGGER fail_rewind;")
        .unwrap();
    case.restore(selected).await;
    assert_eq!(case.read("first.txt"), "original");
    assert_eq!(case.read("gone/sub/leaf"), "recreated by rewind");
    assert!(!case.project.join("created.txt").exists());
    assert_eq!(case.read("orphan.txt"), "do not touch");
    case.assert_clean();
}

#[tokio::test]
async fn rewind_binds_retained_and_discarded_message_bodies_even_when_ids_and_clocks_match() {
    let case = Case::new();
    case.write("edit.txt", "old");
    let kept = case.message(Role::User, "earlier");
    let retained = case.snapshot(kept, &["edit.txt"]).await;
    let selected = case.message(Role::User, "selected");
    case.snapshot(selected, &["edit.txt"]).await;
    case.write("edit.txt", "current");
    let row = case.repo.get_session(case.session.id).unwrap().unwrap();
    for id in [kept, selected] {
        let review = case.review(selected);
        let mut edited = Message::text(case.session.id, Role::User, "different body", 12);
        edited.id = id;
        case.repo.save_message(&edited).unwrap();
        assert_eq!(
            case.repo.get_session(case.session.id).unwrap().unwrap(),
            row
        );
        case.assert_refused(review).await;
    }
    let review = case.review(selected);
    case.sql()
        .execute(
            "UPDATE snapshots SET files_json='[\"other.txt\"]' WHERE id=?1",
            [retained.id.to_string()],
        )
        .unwrap();
    case.assert_refused(review).await;
    let review = case.review(selected);
    case.snapshot(selected, &["edit.txt"]).await;
    case.assert_refused(review).await;
    let review = case.review(selected);
    case.repo
        .set_session_agent(case.session.id, Some("planner"))
        .unwrap();
    case.assert_refused(review).await;
    let review = case.review(selected);
    assert!(case
        .repo
        .set_workspace_session_archived(case.session.id, &case.session.workspace_path, true)
        .unwrap());
    case.assert_refused(review).await;
    assert_eq!(case.read("edit.txt"), "current");
}

#[tokio::test]
async fn rewind_needs_the_reviewed_database_primary_session_and_checkout() {
    let case = Case::new();
    case.write("edit.txt", "original");
    let selected = case.message(Role::User, "turn");
    case.snapshot(selected, &["edit.txt"]).await;
    case.write("edit.txt", "manual change");
    let other = Case::new();
    assert!(other
        .manager
        .rewind(&case.repo, case.review(selected))
        .await
        .is_err());
    let foreign = GitSnapshotManager::new(
        case.project.clone(),
        case._temp.path().join("state"),
        other.manager.db_path().to_owned(),
    )
    .unwrap();
    assert!(foreign
        .rewind(&case.repo, case.review(selected))
        .await
        .is_err());

    let review = case.review(selected);
    let moved = case._temp.path().join("previous workspace");
    fs::rename(&case.project, &moved).unwrap();
    fs::create_dir(&case.project).unwrap();
    case.write("edit.txt", "replacement checkout");
    case.assert_refused(review).await;
    assert_eq!(case.read("edit.txt"), "replacement checkout");
    assert_eq!(
        fs::read_to_string(moved.join("edit.txt")).unwrap(),
        "manual change"
    );
    fs::remove_file(case.project.join("edit.txt")).unwrap();
    fs::remove_dir(&case.project).unwrap();
    fs::rename(moved, &case.project).unwrap();

    let review = case.review(selected);
    let new_parent = case
        .repo
        .create_session(&NewSession::new(&case.session.workspace_path, "test"))
        .unwrap();
    case.sql()
        .execute(
            "UPDATE sessions SET parent_id=?1 WHERE id=?2",
            [new_parent.id.to_string(), case.session.id.to_string()],
        )
        .unwrap();
    case.assert_refused(review).await;
    let child = case.repo.get_session(case.session.id).unwrap().unwrap();
    assert!(case.repo.review_rewind(&child, selected).is_err());
    assert_eq!(case.read("edit.txt"), "manual change");
}

#[tokio::test]
async fn rewind_rechecks_a_delegated_edit_without_changing_the_worker_transcript() {
    use opencode_core::agent::WorkerSnapshots;
    let case = Case::new();
    let selected = case.message(Role::User, "delegate");
    let caller = case.message(Role::Assistant, "worker");
    let worker = case
        .repo
        .create_session(
            &NewSession::new(&case.session.workspace_path, "worker")
                .with_parent_id(case.session.id),
        )
        .unwrap();
    let message = Message::text(worker.id, Role::User, "delegated edit", 9);
    case.repo.append_message(&message).unwrap();
    case.write("worker.txt", "old");
    let manager = WorkerSnapshots::new(
        std::sync::Arc::new(case.manager.clone()),
        case.session.id,
        caller,
    );
    manager
        .snapshot(worker.id, message.id, &[case.project.join("worker.txt")])
        .await
        .unwrap();
    case.write("worker.txt", "changed");
    let stale = case.review(selected);
    case.sql()
        .execute(
            "UPDATE sessions SET parent_id=NULL WHERE id=?1",
            [worker.id.to_string()],
        )
        .unwrap();
    case.assert_refused(stale).await;
    assert_eq!(case.read("worker.txt"), "changed");
    case.sql()
        .execute(
            "UPDATE sessions SET parent_id=?1 WHERE id=?2",
            [case.session.id.to_string(), worker.id.to_string()],
        )
        .unwrap();
    let stale = case.review(selected);
    case.sql()
        .execute(
            "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
            [worker.id.to_string()],
        )
        .unwrap();
    case.assert_refused(stale).await;
    let outcome = case.restore(selected).await;
    assert_eq!(outcome.restored_files, ["worker.txt"]);
    assert_eq!(case.read("worker.txt"), "old");
    assert_eq!(case.repo.load_messages(worker.id).unwrap(), [message]);
}

#[tokio::test]
async fn rewind_preflights_broken_and_protected_late_records_before_touching_the_first() {
    let case = Case::new();
    let selected = case.message(Role::User, "turn");
    case.write("first.txt", "original");
    case.snapshot(selected, &["first.txt"]).await;
    case.write("first.txt", "current");
    let later = case.message(Role::Assistant, "later");
    let point = case.snapshot(later, &["other.txt"]).await;
    fs::create_dir(case.project.join(".git")).unwrap();
    case.write(".git/HEAD", "unrelated checkout");
    for path in [
        ".git/HEAD",
        "../escape",
        "other//duplicate",
        "first.txt/sub",
        "sub/../other",
    ] {
        case.sql()
            .execute(
                "UPDATE snapshots SET files_json=?1 WHERE id=?2",
                [
                    serde_json::to_string(&[path]).unwrap(),
                    point.id.to_string(),
                ],
            )
            .unwrap();
        case.assert_refused(case.review(selected)).await;
        assert_eq!(case.read("first.txt"), "current");
        assert_eq!(case.read(".git/HEAD"), "unrelated checkout");
    }
    case.sql()
        .execute(
            "UPDATE snapshots SET files_json='[\"other.txt\"]',git_tree_oid=?1 WHERE id=?2",
            ["0".repeat(40), point.id.to_string()],
        )
        .unwrap();
    case.assert_refused(case.review(selected)).await;
    assert_eq!(case.read("first.txt"), "current");
}

#[cfg(unix)]
#[tokio::test]
async fn rewind_refuses_parent_and_leaf_symlinks_even_with_inside_destinations() {
    use std::os::unix::fs::symlink;
    let case = Case::new();
    let selected = case.message(Role::User, "turn");
    fs::create_dir(case.project.join("nested")).unwrap();
    case.write("first.txt", "original");
    case.write("nested/file", "old");
    case.snapshot(selected, &["first.txt"]).await;
    case.snapshot(selected, &["nested/file"]).await;
    case.write("first.txt", "current");
    case.write("target", "manual contents");
    fs::remove_file(case.project.join("nested/file")).unwrap();
    symlink("../target", case.project.join("nested/file")).unwrap();
    case.assert_refused(case.review(selected)).await;
    assert_eq!(case.read("target"), "manual contents");
    fs::remove_file(case.project.join("nested/file")).unwrap();
    fs::remove_dir(case.project.join("nested")).unwrap();
    let outside = case._temp.path().join("elsewhere");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("file"), "outside").unwrap();
    symlink(&outside, case.project.join("nested")).unwrap();
    case.assert_refused(case.review(selected)).await;
    assert_eq!(fs::read_to_string(outside.join("file")).unwrap(), "outside");
    assert_eq!(case.read("first.txt"), "current");
}

#[tokio::test]
async fn rewind_combines_verified_case_aliases_but_preserves_distinct_files() {
    let case = Case::new();
    let selected = case.message(Role::User, "turn");
    case.write("Alpha.txt", "before");
    let same = case.project.join("alpha.txt").exists();
    if !same {
        case.write("alpha.txt", "independent");
    }
    case.snapshot(selected, &["Alpha.txt"]).await;
    case.write("Alpha.txt", "middle");
    let later = case.message(Role::Assistant, "later");
    let point = case.snapshot(later, &["alpha.txt"]).await;
    // Simulate an older database which retained the supplied spelling.
    case.sql()
        .execute(
            "UPDATE snapshots SET files_json='[\"alpha.txt\"]' WHERE id=?1",
            [point.id.to_string()],
        )
        .unwrap();
    case.write("alpha.txt", "last");
    let result = case.restore(selected).await;
    assert_eq!(case.read("Alpha.txt"), "before");
    assert_eq!(
        case.read("alpha.txt"),
        if same { "before" } else { "independent" }
    );
    assert_eq!(result.restored_files.len(), if same { 1 } else { 2 });
}

#[tokio::test]
async fn rewind_protects_in_workspace_storage_and_keeps_a_skipped_delete_recoverable() {
    let case = Case::with_storage_inside(true);
    let selected = case.message(Role::User, "turn");
    case.write("note.txt", "before");
    let point = case.snapshot(selected, &["note.txt"]).await;
    case.write("note.txt", "edited");
    for path in [
        ".runtime.db",
        ".runtime.db-wal",
        ".runtime.db-shm",
        ".runtime.db-journal",
    ] {
        case.sql()
            .execute(
                "UPDATE snapshots SET files_json=?1 WHERE id=?2",
                [
                    serde_json::to_string(&[path]).unwrap(),
                    point.id.to_string(),
                ],
            )
            .unwrap();
        case.assert_refused(case.review(selected)).await;
        assert_eq!(case.read("note.txt"), "edited");
    }
    case.sql()
        .execute_batch(
            "UPDATE snapshots SET files_json='[\"note.txt\"]';
        CREATE TRIGGER skip_delete BEFORE DELETE ON snapshots BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    case.assert_refused(case.review(selected)).await;
    assert_eq!(case.read("note.txt"), "edited");
    case.sql()
        .execute_batch("DROP TRIGGER skip_delete;")
        .unwrap();
    case.restore(selected).await;
    assert_eq!(case.read("note.txt"), "before");
}

#[tokio::test]
async fn reviewed_window_matches_only_exact_saved_prompt_and_retains_no_hidden_older_rows() {
    use opencode_storage::history::RewindWindow;
    let case = Case::new();
    case.message(Role::User, "hidden");
    case.message(Role::Assistant, "retained, visible");
    let selected = case.message(Role::User, "selected");
    let assistant = case.message(Role::Assistant, "later");
    let old = case.repo.load_messages(case.session.id).unwrap();
    let owner = case.repo.get_session(case.session.id).unwrap().unwrap();
    let mut window = RewindWindow::default();
    window.include(&old[1..3]);
    window.include(&old[3..]);
    let read = |id, text| case.repo.review_prompt_rewind(&owner, id, text, &window);
    let (review, visible) = read(selected, "selected").unwrap();
    assert_eq!(review.removed_messages(), 2);
    assert_eq!(visible, &old[1..2]);
    assert!(read(selected, "selected ").is_err());
    assert!(read(assistant, "later").is_err());
    assert!(read(old[0].id, "hidden").is_err());
    let mut changed = Message::text(
        owner.id,
        Role::Assistant,
        "changed externally",
        old[3].created_at,
    );
    changed.id = assistant;
    case.repo.save_message(&changed).unwrap();
    assert!(read(selected, "selected").is_err());
    case.repo.save_message(&old[3]).unwrap();
    case.message(Role::User, "unseen append");
    assert!(read(selected, "selected").is_err());
    assert_eq!(case.repo.load_messages(owner.id).unwrap().len(), 5);
}

#[tokio::test]
async fn preview_rejects_file_rewrites_even_with_identical_length_time_and_inode() {
    use opencode_storage::snapshots::RewindAction;
    let case = Case::new();
    let selected = case.message(Role::User, "turn");
    case.write("first.txt", "initial");
    case.write("second.txt", "old");
    case.snapshot(
        selected,
        &["first.txt", "second.txt", "new.txt", "absent.txt"],
    )
    .await;
    case.write("first.txt", "current");
    fs::remove_file(case.project.join("second.txt")).unwrap();
    case.write("new.txt", "created");
    let plan = case.review(selected);
    assert_eq!(plan.recorded_paths().count(), 4);
    let preview = case.manager.preview_rewind(&case.repo, plan).await.unwrap();
    assert_eq!(
        preview.files().collect::<Vec<_>>(),
        [
            ("first.txt", RewindAction::Restore),
            ("second.txt", RewindAction::Recreate),
            ("new.txt", RewindAction::Remove),
            ("absent.txt", RewindAction::AlreadyAbsent),
        ]
    );
    let path = case.project.join("first.txt");
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    case.write("first.txt", "changed");
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    assert!(case
        .manager
        .confirm_rewind(&case.repo, preview.into(), || true)
        .await
        .is_err());
    assert_eq!(case.read("first.txt"), "changed");
    assert_eq!(case.read("new.txt"), "created");
    assert!(!case.project.join("second.txt").exists());
    assert_eq!(case.repo.load_messages(case.session.id).unwrap().len(), 1);
    assert_eq!(case.repo.list_snapshots(case.session.id).unwrap().len(), 1);
    case.assert_clean();
    let preview = case
        .manager
        .preview_rewind(&case.repo, case.review(selected))
        .await
        .unwrap();
    case.manager
        .confirm_rewind(&case.repo, preview.into(), || true)
        .await
        .unwrap();
    assert_eq!(case.read("first.txt"), "initial");
    assert_eq!(case.read("second.txt"), "old");
    assert!(!case.project.join("new.txt").exists());
    case.assert_clean();
}

#[tokio::test]
async fn rewind_review_refuses_a_new_parent_or_a_late_snapshot_under_the_same_prompt() {
    let case = Case::new();
    let selected = case.message(Role::User, "turn");
    let dir = case.project.join("old");
    fs::create_dir(&dir).unwrap();
    case.write("old/file", "past");
    case.snapshot(selected, &["old/file"]).await;
    fs::remove_file(dir.join("file")).unwrap();
    let preview = case
        .manager
        .preview_rewind(&case.repo, case.review(selected))
        .await
        .unwrap();
    fs::rename(&dir, case.project.join("moved")).unwrap();
    fs::create_dir(&dir).unwrap();
    assert!(case
        .manager
        .confirm_rewind(&case.repo, preview.into(), || true)
        .await
        .is_err());
    assert!(!dir.join("file").exists());
    let preview = case
        .manager
        .preview_rewind(&case.repo, case.review(selected))
        .await
        .unwrap();
    case.snapshot(selected, &["new"]).await;
    assert!(case
        .manager
        .confirm_rewind(&case.repo, preview.into(), || true)
        .await
        .is_err());
    assert!(!dir.join("file").exists());
    assert_eq!(case.repo.list_snapshots(case.session.id).unwrap().len(), 2);
    case.assert_clean();
}

#[tokio::test]
async fn final_rewind_guard_refuses_policy_drift_and_a_swap_after_preflight() {
    let case = Case::new();
    let selected = case.message(Role::User, "turn");
    let dir = case.project.join("docs");
    fs::create_dir(&dir).unwrap();
    case.write("first", "old");
    case.write("docs/gone", "original");
    case.snapshot(selected, &["first", "docs/gone"]).await;
    case.write("first", "current");
    fs::remove_file(dir.join("gone")).unwrap();
    let before = case.repo.load_messages(case.session.id).unwrap();
    let records = case.repo.list_snapshots(case.session.id).unwrap();
    for moved in [false, true] {
        let preview = case
            .manager
            .preview_rewind(&case.repo, case.review(selected))
            .await
            .unwrap();
        let reviewed = dir.clone();
        let replacement = case.project.join("moved");
        let result = case
            .manager
            .confirm_rewind(&case.repo, preview.into(), move || {
                if moved {
                    // Change the second target's parent just after preflight.
                    fs::rename(&reviewed, replacement).unwrap();
                    fs::create_dir(&reviewed).unwrap();
                }
                moved
            })
            .await;
        assert!(result.is_err());
        assert_eq!(case.project.join("moved").exists(), moved);
        assert!(!dir.join("gone").exists());
        assert_eq!(case.read("first"), "current");
        assert_eq!(case.repo.load_messages(case.session.id).unwrap(), before);
        assert_eq!(case.repo.list_snapshots(case.session.id).unwrap(), records);
        case.assert_clean();
    }
    fs::remove_dir(dir).unwrap();
    let preview = case
        .manager
        .preview_rewind(&case.repo, case.review(selected))
        .await
        .unwrap();
    case.manager
        .confirm_rewind(&case.repo, preview.into(), || true)
        .await
        .unwrap();
    assert_eq!(case.read("docs/gone"), "original");
    assert_eq!(case.read("first"), "old");
    case.assert_clean();
}

#[tokio::test]
async fn text_only_rewind_still_needs_the_final_policy_check() {
    let case = Case::new();
    let selected = case.message(Role::User, "text only");
    let preview = case
        .manager
        .preview_rewind(&case.repo, case.review(selected))
        .await
        .unwrap();
    assert!(case
        .manager
        .confirm_rewind(&case.repo, preview.into(), || false)
        .await
        .is_err());
    assert_eq!(case.repo.load_messages(case.session.id).unwrap().len(), 1);
    case.assert_clean();
}

#[tokio::test]
async fn rewind_with_only_orphans_never_resolves_their_git_trees_or_paths() {
    let case = Case::new();
    let selected = case.message(Role::User, "text only");
    case.write("manual.txt", "manual");
    case.snapshot(Uuid::new_v4(), &["manual.txt"]).await;
    case.sql()
        .execute_batch(
            "UPDATE snapshots SET git_tree_oid='unavailable', files_json='[\"../unused\"]';",
        )
        .unwrap();
    let outcome = case.restore(selected).await;
    assert!(outcome.restored_files.is_empty());
    assert_eq!(outcome.restored_snapshot_id, None);
    assert_eq!(outcome.removed_snapshots, 1);
    assert_eq!(case.read("manual.txt"), "manual");
    case.assert_clean();
}

#[cfg(unix)]
#[tokio::test]
async fn rewind_never_turns_historical_symlink_text_into_file_contents() {
    let case = Case::new();
    let selected = case.message(Role::User, "turn");
    case.write("original.txt", "private");
    std::os::unix::fs::symlink("original.txt", case.project.join("alias")).unwrap();
    case.snapshot(selected, &["alias"]).await;
    fs::remove_file(case.project.join("alias")).unwrap();
    case.write("alias", "plain file");
    case.assert_refused(case.review(selected)).await;
    assert_eq!(case.read("alias"), "plain file");
    assert_eq!(case.read("original.txt"), "private");
}

#[cfg(unix)]
#[tokio::test]
async fn rewind_deleted_script_recovers_owner_execute_without_changing_live_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new();
    let selected = case.message(Role::User, "retire scripts");
    let edit = case.message(Role::Assistant, "removing old scripts");
    case.write("run.sh", "#!/bin/sh\n");
    case.write("settings", "private");
    case.write("also.sh", "keep explicitly set modes");
    let set = |name: &str, mode| {
        fs::set_permissions(case.project.join(name), fs::Permissions::from_mode(mode)).unwrap()
    };
    set("run.sh", 0o750);
    set("settings", 0o600);
    set("also.sh", 0o750);
    case.snapshot(edit, &["run.sh", "settings", "also.sh"])
        .await;
    fs::remove_file(case.project.join("run.sh")).unwrap();
    fs::remove_file(case.project.join("settings")).unwrap();
    set("also.sh", 0o2640);
    case.restore(selected).await;
    assert_eq!(case.read("run.sh"), "#!/bin/sh\n");
    for (name, want) in [("run.sh", 0o700), ("settings", 0o600), ("also.sh", 0o640)] {
        assert_eq!(
            fs::metadata(case.project.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777,
            want,
            "{name}"
        );
    }
    case.assert_clean();
}

mod turn_undo {
    use super::*;
    use opencode_storage::snapshots::{RewindAction, RewindPreview, TurnRedo};
    use std::sync::Arc;

    #[tokio::test]
    async fn message_only_undo_and_redo_preserve_edits_and_restore_exact_snapshot_history() {
        let case = Case::new();
        let id = case.session.id;
        let earlier = case.message(Role::User, "keep");
        case.snapshot(earlier, &["prior"]).await;
        let before = case.repo.list_snapshots(id).unwrap();
        let selected = case.message(Role::User, "change source");
        case.write("existing", "before");
        case.write("deleted", "removed later");
        case.snapshot(selected, &["existing", "new", "deleted"])
            .await;
        case.message(Role::Assistant, "done");
        let messages = case.repo.load_messages(id).unwrap();
        let snapshots = case.repo.list_snapshots(id).unwrap();
        let preview = Arc::new(RewindPreview::messages_only(case.review(selected)));
        assert!(preview.keeps_files());
        assert_eq!(preview.files().len(), 0);
        case.write("new", "created");
        case.write("existing", "local edits after review");
        fs::remove_file(case.project.join("deleted")).unwrap();
        let (outcome, redo) = case
            .manager
            .undo_turn(&case.repo, preview, || true)
            .await
            .unwrap();
        assert_eq!(outcome.removed_messages, 2);
        assert!(outcome.restored_files.is_empty());
        assert_eq!(redo.files().len(), 0);
        assert_eq!(case.repo.list_snapshots(id).unwrap(), before);
        assert_eq!(case.repo.load_messages(id).unwrap(), messages[..1]);
        assert_eq!(case.read("existing"), "local edits after review");
        assert_eq!(case.read("new"), "created");
        assert!(!case.project.join("deleted").exists());
        case.write("existing", "newer edit");
        case.write("deleted", "recreated");
        fs::remove_file(case.project.join("new")).unwrap();
        let point = Arc::new(redo);
        assert!(case
            .manager
            .redo_turn(&case.repo, point.clone(), || false)
            .await
            .is_err());
        assert_eq!(case.repo.load_messages(id).unwrap(), messages[..1]);
        case.manager
            .redo_turn(&case.repo, point, || true)
            .await
            .unwrap();
        assert_eq!(case.repo.load_messages(id).unwrap(), messages);
        assert_eq!(case.repo.list_snapshots(id).unwrap(), snapshots);
        assert_eq!(case.read("existing"), "newer edit");
        assert_eq!(case.read("deleted"), "recreated");
        assert!(!case.project.join("new").exists());
        case.assert_clean();
    }

    #[tokio::test]
    async fn message_only_turn_undo_still_requires_the_reviewed_database_policy_and_fresh_history()
    {
        let case = Case::new();
        let other = Case::new();
        let id = case.session.id;
        let selected = case.message(Role::User, "only");
        let preview = Arc::new(RewindPreview::messages_only(case.review(selected)));
        let normal = case
            .manager
            .preview_rewind(&case.repo, case.review(selected))
            .await
            .unwrap();
        assert!(!normal.keeps_files());
        assert_eq!(normal.files().len(), 0);
        assert!(normal != *preview);
        assert!(case
            .manager
            .confirm_rewind(&case.repo, preview.clone(), || true)
            .await
            .is_err());
        assert!(other
            .manager
            .undo_turn(&case.repo, preview.clone(), || true)
            .await
            .is_err());
        assert!(case
            .manager
            .undo_turn(&other.repo, preview.clone(), || true)
            .await
            .is_err());
        assert!(case
            .manager
            .undo_turn(&case.repo, preview.clone(), || false)
            .await
            .is_err());
        assert_eq!(case.repo.load_messages(id).unwrap()[0].id, selected);
        case.snapshot(selected, &["file"]).await;
        assert!(case
            .manager
            .undo_turn(&case.repo, preview, || true)
            .await
            .is_err());
        let preview = Arc::new(RewindPreview::messages_only(case.review(selected)));
        case.message(Role::Assistant, "new answer");
        assert!(case
            .manager
            .undo_turn(&case.repo, preview, || true)
            .await
            .is_err());
        assert_eq!(case.repo.load_messages(id).unwrap().len(), 2);
        assert_eq!(case.repo.list_snapshots(id).unwrap().len(), 1);
        case.assert_clean();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn message_only_undo_never_follows_or_replaces_a_recorded_link() {
        let case = Case::new();
        let selected = case.message(Role::User, "edit");
        case.snapshot(selected, &["linked"]).await;
        let outside = case._temp.path().join("other");
        fs::write(&outside, "outside").unwrap();
        let path = case.project.join("linked");
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(case
            .manager
            .preview_rewind(&case.repo, case.review(selected))
            .await
            .is_err());
        let preview = Arc::new(RewindPreview::messages_only(case.review(selected)));
        let (_, redo) = case
            .manager
            .undo_turn(&case.repo, preview, || true)
            .await
            .unwrap();
        assert_eq!(fs::read_link(&path).unwrap(), outside);
        case.manager
            .redo_turn(&case.repo, Arc::new(redo), || true)
            .await
            .unwrap();
        assert_eq!(fs::read_link(&path).unwrap(), outside);
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside");
        case.assert_clean();
    }

    #[tokio::test]
    async fn oversize_git_blobs_are_refused_before_any_restore_or_transaction() {
        let case = Case::new();
        let selected = case.message(Role::User, "prompt");
        // One highly compressible Git blob would be extracted twice.
        for name in ["first", "second"] {
            fs::File::create_new(case.project.join(name))
                .unwrap()
                .set_len(32 * 1024 * 1024 + 1)
                .unwrap();
        }
        case.snapshot(selected, &["first", "second"]).await;
        for name in ["first", "second"] {
            case.write(name, "edited")
        }
        let preview = case
            .manager
            .preview_rewind(&case.repo, case.review(selected))
            .await
            .unwrap();
        let result = case
            .manager
            .undo_turn(&case.repo, Arc::new(preview), || {
                panic!("must not reach final approval")
            })
            .await;
        assert!(opencode_storage::snapshots::turn_undo_too_large(
            &result.err().unwrap()
        ));
        assert_eq!(case.read("first"), "edited");
        assert_eq!(case.read("second"), "edited");
        assert_eq!(case.repo.load_messages(case.session.id).unwrap().len(), 1);
        assert_eq!(case.repo.list_snapshots(case.session.id).unwrap().len(), 1);
        case.assert_clean();
    }

    async fn stage(case: &Case, selected: Uuid) -> Arc<TurnRedo> {
        let preview = case
            .manager
            .preview_rewind(&case.repo, case.review(selected))
            .await
            .unwrap();
        let (outcome, redo) = case
            .manager
            .undo_turn(&case.repo, Arc::new(preview), || true)
            .await
            .unwrap();
        assert_eq!(redo.session(), &outcome.session);
        assert_eq!(redo.restored_messages(), outcome.removed_messages);
        case.assert_clean();
        Arc::new(redo)
    }

    #[tokio::test]
    async fn blocked_deletion_round_trips_a_turn_without_touching_the_blocker() {
        let case = Case::new();
        let selected = case.message(Role::User, "work");
        case.write("sibling", "before");
        case.snapshot(selected, &["sibling", "slot/path/gone", "slot/direct"])
            .await;
        case.write("sibling", "after");
        case.write("slot", "keep me");
        let preview = case
            .manager
            .preview_rewind(&case.repo, case.review(selected))
            .await
            .unwrap();
        assert_eq!(
            preview
                .files()
                .filter(|(_, action)| *action == RewindAction::AlreadyAbsent)
                .count(),
            2
        );
        let redo = stage(&case, selected).await;
        assert_eq!(case.read("slot"), "keep me");
        assert_eq!(case.read("sibling"), "before");
        assert_eq!(
            redo.files()
                .filter(|(_, action)| *action == RewindAction::AlreadyAbsent)
                .count(),
            2
        );
        case.manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .unwrap();
        assert_eq!(case.read("slot"), "keep me");
        assert_eq!(case.read("sibling"), "after");
        assert_eq!(case.repo.load_messages(case.session.id).unwrap().len(), 1);
        case.assert_clean();
    }

    #[tokio::test]
    async fn blocked_deletion_rejects_late_parent_replacement_and_compensates_siblings() {
        let case = Case::new();
        let selected = case.message(Role::User, "task");
        case.write("sibling", "before");
        case.snapshot(selected, &["sibling", "slot/direct"]).await;
        case.write("sibling", "after");
        case.write("slot", "independent");
        let preview = case
            .manager
            .preview_rewind(&case.repo, case.review(selected))
            .await
            .unwrap();
        let root = case.project.clone();
        let changed = case
            .manager
            .confirm_rewind(&case.repo, preview.into(), move || {
                fs::rename(root.join("slot"), root.join("previous")).unwrap();
                fs::create_dir(root.join("slot")).unwrap();
                fs::write(root.join("slot/direct"), "new file").unwrap();
                true
            })
            .await;
        assert!(changed.is_err());
        assert_eq!(case.read("slot/direct"), "new file");
        assert_eq!(case.read("previous"), "independent");
        assert_eq!(case.read("sibling"), "after");
        assert_eq!(case.repo.load_messages(case.session.id).unwrap().len(), 1);
        case.assert_clean();
    }

    #[tokio::test]
    async fn blocked_deletion_cannot_reuse_a_redo_for_a_new_identical_file() {
        let case = Case::new();
        let selected = case.message(Role::User, "task");
        case.write("sibling", "before");
        case.snapshot(selected, &["sibling", "slot/path/gone"])
            .await;
        case.write("sibling", "after");
        case.write("slot", "independent");
        let redo = stage(&case, selected).await;
        fs::rename(case.project.join("slot"), case.project.join("previous")).unwrap();
        case.write("slot", "independent");
        assert!(case
            .manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .is_err());
        assert_eq!(case.read("slot"), "independent");
        assert_eq!(case.read("sibling"), "before");
        assert!(case.repo.load_messages(case.session.id).unwrap().is_empty());
        case.assert_clean();
    }

    #[tokio::test]
    async fn exact_turn_redo_includes_current_user_edits_new_deleted_and_missing_files_once() {
        let case = Case::new();
        case.message(Role::User, "previous");
        let selected = case.message(Role::User, "prompt");
        case.write("one", "old");
        case.write("two", "deleted");
        case.snapshot(selected, &["one", "two", "new", "missing"])
            .await;
        case.write("one", "first edit");
        fs::remove_file(case.project.join("two")).unwrap();
        fs::write(case.project.join("new"), [0, 234, 45, 127]).unwrap();
        let assistant = case.message(Role::Assistant, "second");
        case.snapshot(assistant, &["one"]).await;
        case.write("one", "latest user edit");
        case.write("unrelated", "preserve me");
        let messages = case.repo.load_messages(case.session.id).unwrap();
        let snapshots = case.repo.list_snapshots(case.session.id).unwrap();
        let redo = stage(&case, selected).await;
        assert_eq!(case.read("one"), "old");
        assert_eq!(case.read("two"), "deleted");
        assert!(!case.project.join("new").exists());
        assert_eq!(redo.restored_messages(), 2);
        assert_eq!(
            redo.files().collect::<Vec<_>>(),
            [
                ("one", RewindAction::Restore),
                ("two", RewindAction::Remove),
                ("new", RewindAction::Recreate),
                ("missing", RewindAction::AlreadyAbsent),
            ]
        );
        assert_eq!(
            case.repo.load_messages(case.session.id).unwrap(),
            messages[..1]
        );
        case.write("unrelated", "changed independently");
        let restored = case
            .manager
            .redo_turn(&case.repo, redo.clone(), || true)
            .await
            .unwrap();
        assert_eq!(restored.id, case.session.id);
        assert!(restored.updated_at > redo.session().updated_at);
        assert_eq!(case.read("one"), "latest user edit");
        assert!(!case.project.join("two").exists());
        assert_eq!(
            fs::read(case.project.join("new")).unwrap(),
            [0, 234, 45, 127]
        );
        assert!(!case.project.join("missing").exists());
        assert_eq!(case.read("unrelated"), "changed independently");
        assert_eq!(case.repo.load_messages(case.session.id).unwrap(), messages);
        assert_eq!(
            case.repo.list_snapshots(case.session.id).unwrap(),
            snapshots
        );
        assert!(case
            .manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .is_err());
        assert_eq!(case.manager.ephemeral_count(), 0);
        case.assert_clean();
    }

    #[tokio::test]
    async fn changed_bytes_even_under_the_same_stamp_prevent_partial_file_or_message_redo() {
        let case = Case::new();
        let selected = case.message(Role::User, "prompt");
        case.write("first", "before");
        case.write("last", "initial");
        case.snapshot(selected, &["first", "last"]).await;
        case.write("first", "after");
        case.write("last", "after");
        let redo = stage(&case, selected).await;
        let path = case.project.join("last");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        case.write("last", "changed");
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert!(case
            .manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .is_err());
        assert_eq!(case.read("first"), "before");
        assert_eq!(case.read("last"), "changed");
        assert!(case.repo.load_messages(case.session.id).unwrap().is_empty());
        case.assert_clean();
    }

    #[tokio::test]
    async fn a_late_redo_target_replacement_never_removes_unreviewed_bytes() {
        let case = Case::new();
        let selected = case.message(Role::User, "prompt");
        case.write("first", "before");
        case.snapshot(selected, &["first", "new"]).await;
        case.write("first", "after");
        case.write("new", "created");
        let redo = stage(&case, selected).await;
        let path = case.project.join("new");
        assert!(case
            .manager
            .redo_turn(&case.repo, redo, move || {
                fs::write(path, "external").unwrap();
                true
            })
            .await
            .is_err());
        assert_eq!(case.read("first"), "before");
        assert_eq!(case.read("new"), "external");
        assert!(case.repo.load_messages(case.session.id).unwrap().is_empty());
        case.assert_clean();
    }

    #[tokio::test]
    async fn redo_does_not_cross_database_manager_archive_or_an_intervening_send() {
        let case = Case::new();
        let selected = case.message(Role::User, "prompt");
        let review = Arc::new(
            case.manager
                .preview_rewind(&case.repo, case.review(selected))
                .await
                .unwrap(),
        );
        assert!(case
            .manager
            .undo_turn(&case.repo, review, || false)
            .await
            .is_err());
        assert_eq!(case.repo.load_messages(case.session.id).unwrap().len(), 1);
        let redo = stage(&case, selected).await;
        assert_eq!(redo.files().len(), 0);
        let other = SqliteRepository::open(case.manager.db_path()).unwrap();
        assert!(case
            .manager
            .redo_turn(&other, redo.clone(), || true)
            .await
            .is_err());
        let manager = GitSnapshotManager::new(
            case.project.clone(),
            case._temp.path().join("state"),
            case.manager.db_path().to_path_buf(),
        )
        .unwrap();
        assert!(manager
            .redo_turn(&case.repo, redo.clone(), || true)
            .await
            .is_err());
        assert!(case
            .manager
            .redo_turn(&case.repo, redo.clone(), || false)
            .await
            .is_err());
        assert!(case.repo.load_messages(case.session.id).unwrap().is_empty());
        case.repo
            .set_session_archived(case.session.id, true)
            .unwrap();
        case.repo
            .set_session_archived(case.session.id, false)
            .unwrap();
        assert!(case
            .manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .is_err());
        let second = case.message(Role::User, "later");
        let redo = stage(&case, second).await;
        let latest = case.message(Role::User, "new history");
        assert!(case
            .manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .is_err());
        let messages = case.repo.load_messages(case.session.id).unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].id, latest);
        case.assert_clean();
    }

    #[tokio::test]
    async fn deferred_commit_error_reverses_redo_and_the_original_receipt_remains_retryable() {
        let case = Case::new();
        let selected = case.message(Role::User, "prompt");
        case.write("first", "before");
        case.snapshot(selected, &["first", "new"]).await;
        case.write("first", "after");
        case.write("new", "added");
        let redo = stage(&case, selected).await;
        case.sql()
            .execute_batch(
                "
            CREATE TABLE force_abort(id TEXT REFERENCES sessions(id) DEFERRABLE INITIALLY DEFERRED);
            CREATE TRIGGER fail_redo AFTER INSERT ON messages BEGIN
                INSERT INTO force_abort VALUES('not a session');
            END;",
            )
            .unwrap();
        let result = case
            .manager
            .redo_turn(&case.repo, redo.clone(), || true)
            .await;
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("FOREIGN KEY constraint failed"));
        assert_eq!(case.read("first"), "before");
        assert!(!case.project.join("new").exists());
        assert!(case.repo.load_messages(case.session.id).unwrap().is_empty());
        case.assert_clean();
        case.sql().execute_batch("DROP TRIGGER fail_redo;").unwrap();
        case.manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .unwrap();
        assert_eq!(case.read("first"), "after");
        assert_eq!(case.read("new"), "added");
        case.assert_clean();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn undo_redo_rejects_link_retargeting_and_recovers_the_original_executable_mode() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let case = Case::new();
        let selected = case.message(Role::User, "prompt");
        fs::create_dir(case.project.join("dir")).unwrap();
        case.snapshot(selected, &["dir/entry"]).await;
        let path = case.project.join("dir/entry");
        case.write("dir/entry", "script");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        let redo = stage(&case, selected).await;
        fs::rename(case.project.join("dir"), case.project.join("held")).unwrap();
        let outside = case._temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, case.project.join("dir")).unwrap();
        assert!(case
            .manager
            .redo_turn(&case.repo, redo.clone(), || true)
            .await
            .is_err());
        assert!(!outside.join("entry").exists());
        fs::remove_file(case.project.join("dir")).unwrap();
        fs::rename(case.project.join("held"), case.project.join("dir")).unwrap();
        symlink(outside.join("entry"), &path).unwrap();
        assert!(case
            .manager
            .redo_turn(&case.repo, redo.clone(), || true)
            .await
            .is_err());
        assert!(!outside.join("entry").exists());
        fs::remove_file(&path).unwrap();
        case.manager
            .redo_turn(&case.repo, redo, || true)
            .await
            .unwrap();
        assert_eq!(case.read("dir/entry"), "script");
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o7777,
            0o750
        );
        case.assert_clean();
    }
}
