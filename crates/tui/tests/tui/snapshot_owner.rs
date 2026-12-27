//! Real live-history ownership through the same helpers used by both hosts.
use super::*;
use opencode_core::{normalize_path, SnapshotRecord};
use opencode_storage::{repository::NewSession, snapshots::GitSnapshotManager};
use opencode_tui::{runtime::canonicalize_workspace, tui::redo_last_snapshot};
use std::{fs, path::PathBuf};

async fn edited() -> (TempDir, Runtime, SnapshotRecord, PathBuf) {
    let (dir, runtime) = temp_runtime().await;
    let id = runtime.create_session().unwrap().id;
    let path = runtime.workspace_root.join("note.txt");
    fs::write(&path, "before\n").unwrap();
    let row = runtime
        .snapshot_manager
        .snapshot(id, Uuid::new_v4(), std::slice::from_ref(&path))
        .await
        .unwrap();
    fs::write(&path, "after\n").unwrap();
    runtime.file_tracker.record(&path, "live");
    (dir, runtime, row, path)
}

#[tokio::test]
async fn live_undo_requires_the_actual_project_even_when_both_git_trees_exist() {
    let (dir, runtime, local, path) = edited().await;
    let other = dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let other = canonicalize_workspace(&other).unwrap();
    let other_file = other.join("note.txt");
    fs::write(&other_file, "before\n").unwrap();
    fs::copy(
        runtime.workspace_root.join("opencode.toml"),
        other.join("opencode.toml"),
    )
    .unwrap();
    let foreign = runtime
        .repository
        .create_session(
            &NewSession::new(normalize_path(&other), "test-model")
                .with_title("private foreign session"),
        )
        .unwrap();
    let manager = GitSnapshotManager::new(
        other.clone(),
        dir.path().join("state-home"),
        runtime.db_path.clone(),
    )
    .unwrap();
    let foreign_row = manager
        .snapshot(
            foreign.id,
            Uuid::new_v4(),
            std::slice::from_ref(&other_file),
        )
        .await
        .unwrap();
    assert_eq!(local.git_tree_oid, foreign_row.git_tree_oid);
    fs::write(&other_file, "another workspace\n").unwrap();

    let err = undo_last_snapshot(&runtime, foreign.id).await;
    assert_eq!(fs::read_to_string(&path).unwrap(), "after\n");
    let detail = err.unwrap_err().to_string();
    assert!(!detail.contains("private") && !detail.contains(&foreign.workspace_path));
    assert!(runtime.file_tracker.get(&path).is_some());
    assert_eq!(runtime.snapshot_manager.ephemeral_count(), 0);
    assert_eq!(
        fs::read_to_string(&other_file).unwrap(),
        "another workspace\n"
    );
    assert_eq!(
        runtime.repository.list_snapshots(foreign.id).unwrap(),
        [foreign_row]
    );

    undo_last_snapshot(&runtime, local.session_id)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
    assert!(runtime.file_tracker.get(&path).is_none());
    assert!(redo_last_snapshot(&runtime, foreign.id).await.is_err());
    assert_eq!(runtime.snapshot_history.redo_len(local.session_id), 1);
    runtime.file_tracker.record(&path, "edited");
    redo_last_snapshot(&runtime, local.session_id)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "after\n");
    assert!(runtime.file_tracker.get(&path).is_none());
    assert_eq!(runtime.snapshot_manager.ephemeral_count(), 0);
    assert_eq!(
        runtime.repository.list_snapshots(local.session_id).unwrap(),
        [local]
    );
    runtime.shutdown().await;
}

#[tokio::test]
async fn live_redo_does_not_follow_a_reused_session_or_snapshot_id() {
    for replace_owner in [false, true] {
        let (_dir, runtime, saved, path) = edited().await;
        undo_last_snapshot(&runtime, saved.session_id)
            .await
            .unwrap();
        assert_eq!(runtime.snapshot_manager.ephemeral_count(), 1);
        let db = rusqlite::Connection::open(&runtime.db_path).unwrap();
        if replace_owner {
            assert_eq!(
                db.execute("UPDATE sessions SET created_at=created_at+1", [])
                    .unwrap(),
                1
            );
        } else {
            assert_eq!(
                db.execute(
                    "UPDATE snapshots SET message_id=?1",
                    [Uuid::new_v4().to_string()]
                )
                .unwrap(),
                1
            );
        }
        runtime.file_tracker.record(&path, "changed");
        let result = redo_last_snapshot(&runtime, saved.session_id).await;
        assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
        assert!(result.is_err());
        assert!(runtime.file_tracker.get(&path).is_some());
        assert_eq!(runtime.snapshot_manager.ephemeral_count(), 0);
        assert_eq!(runtime.snapshot_history.redo_len(saved.session_id), 0);
        runtime.shutdown().await;
    }
}

#[tokio::test]
async fn live_history_rejects_a_moved_owner_and_a_different_database() {
    let (dir, runtime, saved, path) = edited().await;
    let missing = dir.path().join("elsewhere").join("foreign.db");
    let detached = GitSnapshotManager::new(
        runtime.workspace_root.clone(),
        dir.path().join("state-home"),
        missing.clone(),
    )
    .unwrap();
    assert!(runtime
        .snapshot_history
        .undo(&runtime.repository, &detached, saved.session_id)
        .await
        .is_err());
    assert!(!missing.parent().unwrap().exists());
    assert_eq!(detached.ephemeral_count(), 0);
    assert_eq!(fs::read_to_string(&path).unwrap(), "after\n");
    undo_last_snapshot(&runtime, saved.session_id)
        .await
        .unwrap();
    let other = dir.path().join("new-owner");
    fs::create_dir(&other).unwrap();
    runtime
        .repository
        .move_session_to_workspace(
            saved.session_id,
            normalize_path(&canonicalize_workspace(&other).unwrap()),
        )
        .unwrap();
    assert!(redo_last_snapshot(&runtime, saved.session_id)
        .await
        .is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
    assert!(!other.join("note.txt").exists());
    assert_eq!(runtime.snapshot_manager.ephemeral_count(), 0);
    runtime.shutdown().await;
}

#[tokio::test]
async fn live_repeated_undo_never_switches_to_a_replacement_row() {
    let (_dir, runtime, mut saved, path) = edited().await;
    undo_last_snapshot(&runtime, saved.session_id)
        .await
        .unwrap();
    let extra = runtime.workspace_root.join("extra.txt");
    fs::write(&extra, "keep me\n").unwrap();
    assert!(runtime.repository.delete_snapshot(saved.id).unwrap());
    saved.files = vec!["extra.txt".to_owned()];
    runtime.repository.insert_snapshot(&saved).unwrap();
    let result = undo_last_snapshot(&runtime, saved.session_id).await;
    assert_eq!(
        fs::read_to_string(&extra).ok().as_deref(),
        Some("keep me\n")
    );
    assert!(result.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "before\n");
    assert_eq!(runtime.snapshot_manager.ephemeral_count(), 0);
    runtime.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn live_history_never_reopens_a_detached_or_replaced_database() {
    let (dir, runtime, saved, path) = edited().await;
    let old = dir.path().join("offline.db");
    fs::rename(&runtime.db_path, &old).unwrap();
    assert!(undo_last_snapshot(&runtime, saved.session_id)
        .await
        .is_err());
    assert!(!runtime.db_path.exists());
    fs::write(&runtime.db_path, "unrelated").unwrap();
    assert!(undo_last_snapshot(&runtime, saved.session_id)
        .await
        .is_err());
    assert_eq!(fs::read_to_string(&runtime.db_path).unwrap(), "unrelated");
    assert_eq!(fs::read_to_string(path).unwrap(), "after\n");
    assert_eq!(runtime.snapshot_manager.ephemeral_count(), 0);
    fs::rename(old, &runtime.db_path).unwrap();
    runtime.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn live_redo_refuses_a_replaced_directory_and_can_retry_after_restoration() {
    let (dir, runtime, saved, path) = edited().await;
    undo_last_snapshot(&runtime, saved.session_id)
        .await
        .unwrap();
    let original = dir.path().join("original");
    fs::rename(&runtime.workspace_root, &original).unwrap();
    fs::create_dir(&runtime.workspace_root).unwrap();
    fs::write(&path, "different project\n").unwrap();
    assert!(redo_last_snapshot(&runtime, saved.session_id)
        .await
        .is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "different project\n");
    assert_eq!(runtime.snapshot_history.redo_len(saved.session_id), 1);
    fs::rename(&runtime.workspace_root, dir.path().join("replacement")).unwrap();
    fs::rename(original, &runtime.workspace_root).unwrap();
    redo_last_snapshot(&runtime, saved.session_id)
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "after\n");
    assert_eq!(runtime.snapshot_manager.ephemeral_count(), 0);
    runtime.shutdown().await;
}
