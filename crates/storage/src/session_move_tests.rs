//! T89 storage-level tests for [`SqliteRepository::move_session_to_workspace`]:
//! workspace update + timestamp bump, same-old-workspace descendant cascade,
//! foreign-workspace isolation, message preservation, snapshot-row detaching,
//! same-location no-op and typed validation errors.
//!
//! Kept inline under `src/` because the frozen `crates/storage/tests/` files are
//! outside the T89 allowed-file list.

use opencode_core::{Message, MessagePart, Role, SnapshotRecord};
use uuid::Uuid;

use crate::repository::{NewSession, SessionMoveOutcome, SqliteRepository, StorageError};

const OLD: &str = "/work/old-project";
const TARGET: &str = "/work/old-project-worktree";
const OTHER: &str = "/work/other-project";

fn snapshot(session_id: Uuid, tree: &str, created_at: i64) -> SnapshotRecord {
    SnapshotRecord {
        id: Uuid::new_v4(),
        session_id,
        message_id: Uuid::new_v4(),
        git_tree_oid: tree.to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        created_at,
    }
}

fn open() -> SqliteRepository {
    SqliteRepository::open_in_memory().expect("open in-memory repository")
}

fn create(repository: &SqliteRepository, workspace: &str, title: &str) -> Uuid {
    repository
        .create_session(&NewSession::new(workspace, "model-a").with_title(title))
        .expect("create session")
        .id
}

fn child(repository: &SqliteRepository, parent: Uuid, workspace: &str, title: &str) -> Uuid {
    repository
        .create_session(
            &NewSession::new(workspace, "model-a")
                .with_title(title)
                .with_parent_id(parent),
        )
        .expect("create child session")
        .id
}

fn add_snapshot(repository: &SqliteRepository, session_id: Uuid, tree: &str, at: i64) {
    repository
        .insert_snapshot(&snapshot(session_id, tree, at))
        .expect("insert snapshot row");
}

fn snapshot_ids(repository: &SqliteRepository, session_id: Uuid) -> Vec<Uuid> {
    repository
        .list_snapshots(session_id)
        .expect("list snapshot rows")
        .into_iter()
        .map(|record| record.id)
        .collect()
}

fn workspace_of(repository: &SqliteRepository, session_id: Uuid) -> String {
    repository
        .get_session(session_id)
        .expect("read session")
        .expect("session exists")
        .workspace_path
}

fn append_text(repository: &SqliteRepository, session_id: Uuid, text: &str) {
    repository
        .append_message(&Message {
            id: Uuid::new_v4(),
            session_id,
            role: Role::User,
            parts: vec![MessagePart::Text {
                text: text.to_owned(),
            }],
            created_at: 100,
        })
        .expect("append message");
}

#[test]
fn move_cascades_same_workspace_descendants_bumps_timestamps_and_detaches_snapshots() {
    let repository = open();
    let root = create(&repository, OLD, "Root");
    let child_one = child(&repository, root, OLD, "Child one");
    let grandchild = child(&repository, child_one, OLD, "Grandchild");
    let child_two = child(&repository, root, OLD, "Child two");
    // A descendant that already lives in another workspace must stay put; its
    // own child that still belongs to the old workspace moves (the walk visits
    // every descendant and filters by the old workspace).
    let foreign_child = child(&repository, root, OTHER, "Foreign child");
    let adopted_grandchild = child(&repository, foreign_child, OLD, "Old-workspace grandchild");
    let unrelated_old = create(&repository, OLD, "Unrelated old");
    let unrelated_other = create(&repository, OTHER, "Unrelated other");

    append_text(&repository, root, "kept history");
    append_text(&repository, child_one, "kept child history");

    add_snapshot(&repository, root, "tree-root-a", 10);
    add_snapshot(&repository, root, "tree-root-b", 20);
    add_snapshot(&repository, child_one, "tree-child-one", 30);
    add_snapshot(&repository, grandchild, "tree-grandchild", 40);
    add_snapshot(&repository, child_two, "tree-child-two", 50);
    add_snapshot(&repository, foreign_child, "tree-foreign-child", 60);
    add_snapshot(
        &repository,
        adopted_grandchild,
        "tree-adopted-grandchild",
        70,
    );
    add_snapshot(&repository, unrelated_old, "tree-unrelated-old", 80);
    add_snapshot(&repository, unrelated_other, "tree-unrelated-other", 90);

    let before = repository.list_sessions().expect("list before");
    let before_of = |id: Uuid| {
        before
            .iter()
            .find(|record| record.id == id)
            .expect("session before")
            .clone()
    };
    let root_before = before_of(root);
    let unrelated_old_before = before_of(unrelated_old);
    let foreign_child_before = before_of(foreign_child);

    let outcome: SessionMoveOutcome = repository
        .move_session_to_workspace(root, TARGET)
        .expect("move session");

    assert!(outcome.changed, "the workspace really changed");
    assert_eq!(outcome.previous_workspace_path, OLD);
    assert_eq!(outcome.session.id, root);
    assert_eq!(outcome.session.workspace_path, TARGET);
    assert_eq!(outcome.session.title, "Root");
    assert_eq!(outcome.session.model_id, "model-a");
    assert_eq!(outcome.session.created_at, root_before.created_at);
    assert!(
        outcome.session.updated_at > root_before.updated_at,
        "updated_at must strictly advance"
    );
    let moved_set: std::collections::BTreeSet<Uuid> =
        outcome.moved_session_ids.iter().copied().collect();
    let expected_set: std::collections::BTreeSet<Uuid> =
        [root, child_one, child_two, grandchild, adopted_grandchild]
            .into_iter()
            .collect();
    assert_eq!(
        moved_set, expected_set,
        "exactly the old-workspace subtree moves"
    );
    assert_eq!(
        outcome.moved_session_ids[0], root,
        "the target is listed first"
    );
    assert_eq!(outcome.moved_session_ids.len(), 5);

    // Every same-old-workspace descendant moved; foreign and unrelated rows
    // were not rewritten.
    for id in [root, child_one, child_two, grandchild, adopted_grandchild] {
        assert_eq!(workspace_of(&repository, id), TARGET, "moved {id}");
    }
    assert_eq!(workspace_of(&repository, foreign_child), OTHER);
    assert_eq!(workspace_of(&repository, unrelated_old), OLD);
    assert_eq!(workspace_of(&repository, unrelated_other), OTHER);

    // Parent links survive the move.
    let after = repository.list_sessions().expect("list after");
    let after_of = |id: Uuid| {
        after
            .iter()
            .find(|record| record.id == id)
            .expect("session after")
            .clone()
    };
    assert_eq!(after_of(child_one).parent_id, Some(root));
    assert_eq!(after_of(grandchild).parent_id, Some(child_one));
    assert_eq!(after_of(child_two).parent_id, Some(root));
    assert_eq!(after_of(foreign_child).parent_id, Some(root));
    assert_eq!(after_of(adopted_grandchild).parent_id, Some(foreign_child));

    // Bumped timestamps for moved rows; untouched rows keep theirs verbatim.
    for id in [root, child_one, child_two, grandchild, adopted_grandchild] {
        assert!(
            after_of(id).updated_at > before_of(id).updated_at,
            "updated_at must advance for moved row {id}"
        );
    }
    assert_eq!(
        after_of(unrelated_old).updated_at,
        unrelated_old_before.updated_at
    );
    assert_eq!(
        after_of(foreign_child).updated_at,
        foreign_child_before.updated_at
    );
    assert_eq!(
        after_of(unrelated_other).updated_at,
        before_of(unrelated_other).updated_at
    );

    // Snapshot rows of moved sessions are detached; foreign/unrelated rows
    // (whose trees live in workspaces that still own them) survive.
    assert_eq!(
        outcome.detached_snapshots, 6,
        "root(2) + child_one + grandchild + child_two + adopted_grandchild"
    );
    for id in [root, child_one, child_two, grandchild, adopted_grandchild] {
        assert!(
            snapshot_ids(&repository, id).is_empty(),
            "moved session {id} keeps no old-workspace snapshot rows"
        );
    }
    assert_eq!(snapshot_ids(&repository, foreign_child).len(), 1);
    assert_eq!(snapshot_ids(&repository, unrelated_old).len(), 1);
    assert_eq!(snapshot_ids(&repository, unrelated_other).len(), 1);

    // Messages stay attached to the moved thread.
    let root_messages = repository.load_messages(root).expect("load root messages");
    assert_eq!(root_messages.len(), 1);
    assert_eq!(
        root_messages[0].parts,
        vec![MessagePart::Text {
            text: "kept history".to_owned(),
        }]
    );
    let child_messages = repository
        .load_messages(child_one)
        .expect("load child messages");
    assert_eq!(child_messages.len(), 1);
}

#[test]
fn move_updates_only_the_target_subtree_when_a_child_session_is_moved() {
    let repository = open();
    let root = create(&repository, OLD, "Root");
    let child_one = child(&repository, root, OLD, "Child one");
    let grandchild = child(&repository, child_one, OLD, "Grandchild");
    let child_two = child(&repository, root, OLD, "Child two");
    for (id, tree) in [
        (root, "tree-root"),
        (child_one, "tree-child-one"),
        (grandchild, "tree-grandchild"),
        (child_two, "tree-child-two"),
    ] {
        add_snapshot(&repository, id, tree, 10);
    }

    let outcome = repository
        .move_session_to_workspace(child_one, TARGET)
        .expect("move child subtree");
    assert_eq!(outcome.moved_session_ids.len(), 2);
    assert_eq!(outcome.moved_session_ids[0], child_one);
    assert!(outcome.moved_session_ids.contains(&grandchild));
    assert_eq!(outcome.detached_snapshots, 2);

    assert_eq!(workspace_of(&repository, child_one), TARGET);
    assert_eq!(workspace_of(&repository, grandchild), TARGET);
    assert_eq!(workspace_of(&repository, root), OLD);
    assert_eq!(workspace_of(&repository, child_two), OLD);
    assert!(
        snapshot_ids(&repository, child_one).is_empty()
            && snapshot_ids(&repository, grandchild).is_empty()
    );
    assert_eq!(snapshot_ids(&repository, root).len(), 1);
    assert_eq!(snapshot_ids(&repository, child_two).len(), 1);
    // The moved child keeps its parent link (the parent was not part of the move).
    assert_eq!(
        repository
            .get_session(child_one)
            .expect("read child")
            .expect("child exists")
            .parent_id,
        Some(root)
    );
}

#[test]
fn move_to_the_same_workspace_is_a_noop_and_keeps_snapshots() {
    let repository = open();
    let root = create(&repository, OLD, "Root");
    add_snapshot(&repository, root, "tree-root", 10);
    let before = repository
        .get_session(root)
        .expect("read root")
        .expect("root exists");

    let outcome = repository
        .move_session_to_workspace(root, OLD)
        .expect("same-workspace no-op");
    assert!(!outcome.changed);
    assert!(outcome.moved_session_ids.is_empty());
    assert_eq!(outcome.detached_snapshots, 0);
    assert_eq!(outcome.previous_workspace_path, OLD);
    assert_eq!(outcome.session, before);
    assert_eq!(
        repository
            .get_session(root)
            .expect("read root after")
            .expect("root exists"),
        before,
        "neither workspace_path nor updated_at may change"
    );
    assert_eq!(snapshot_ids(&repository, root).len(), 1);
}

#[test]
fn move_rejects_unknown_sessions_and_blank_targets_without_side_effects() {
    let repository = open();
    let unknown = Uuid::new_v4();
    let missing = repository
        .move_session_to_workspace(unknown, TARGET)
        .expect_err("unknown session");
    assert!(matches!(missing, StorageError::SessionNotFound(id) if id == unknown));

    let root = create(&repository, OLD, "Root");
    add_snapshot(&repository, root, "tree-root", 10);
    for blank in ["", "   ", "\t\n"] {
        let error = repository
            .move_session_to_workspace(root, blank)
            .expect_err("blank target");
        assert!(
            matches!(error, StorageError::InvalidWorkspacePath),
            "unexpected error for {blank:?}: {error}"
        );
        assert_eq!(workspace_of(&repository, root), OLD);
        assert_eq!(snapshot_ids(&repository, root).len(), 1);
    }
}
