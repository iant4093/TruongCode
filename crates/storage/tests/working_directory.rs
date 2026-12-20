use opencode_core::normalize_path;
use opencode_storage::repository::{NewSession, SqliteRepository};
use std::{fs, time::Duration};

#[test]
fn unused_checkout_blocks_competing_inserts_until_the_operation_returns() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("checkout");
    fs::create_dir(&root).unwrap();
    let path = tmp.path().join("db.sqlite");
    let repo = SqliteRepository::open(&path).unwrap();
    let peer = rusqlite::Connection::open(&path).unwrap();
    peer.busy_timeout(Duration::ZERO).unwrap();
    let insert = || {
        peer.execute("INSERT INTO sessions(id,title,workspace_path,mode,model_id,created_at,updated_at) VALUES(?1,'',?2,'build','test',1,1)",
        rusqlite::params![uuid::Uuid::new_v4().to_string(),normalize_path(&root)])
    };
    let operation = repo
        .with_unused_worktree(&root, || {
            let err = insert().unwrap_err();
            assert_eq!(
                err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy)
            );
            Err::<(), _>("Git refused")
        })
        .unwrap();
    assert_eq!(operation, Some(Err("Git refused")));
    assert_eq!(insert().unwrap(), 1);
    assert!(repo.worktree_has_sessions(&root).unwrap());
    assert!(repo
        .with_unused_worktree(&root, || panic!("used"))
        .unwrap()
        .is_none());
}

#[test]
fn archived_nested_and_manual_session_directories_prevent_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("checkout");
    fs::create_dir_all(root.join("src")).unwrap();
    let other = tmp.path().join("checkout-two");
    fs::create_dir(&other).unwrap();
    let repo = SqliteRepository::open_in_memory().unwrap();
    let row = repo
        .create_session(&NewSession::new(normalize_path(tmp.path()), "test"))
        .unwrap();
    assert!(!repo.worktree_has_sessions(&root).unwrap());
    assert!(repo
        .set_manual_directory(row.id, &row.workspace_path, "checkout/src")
        .unwrap());
    assert!(repo.worktree_has_sessions(&root).unwrap());
    assert!(!repo.worktree_has_sessions(&other).unwrap());
    assert!(repo
        .set_manual_directory(row.id, &row.workspace_path, ".")
        .unwrap());
    assert!(!repo.worktree_has_sessions(&root).unwrap());
    let nested = repo
        .create_session(&NewSession::new(normalize_path(&root.join("src")), "test"))
        .unwrap();
    repo.set_workspace_session_archived(nested.id, &nested.workspace_path, true)
        .unwrap();
    assert!(repo.worktree_has_sessions(&root).unwrap());
    assert_eq!(repo.with_unused_worktree(&other, || 7).unwrap(), Some(7));
}

#[cfg(unix)]
#[test]
fn a_saved_alias_with_a_missing_descendant_still_belongs_to_the_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("checkout");
    fs::create_dir(&root).unwrap();
    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    let repo = SqliteRepository::open_in_memory().unwrap();
    repo.create_session(&NewSession::new(
        normalize_path(&alias.join("missing")),
        "test",
    ))
    .unwrap();
    assert!(repo.worktree_has_sessions(&root).unwrap());
}
