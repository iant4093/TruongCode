//! Separate histories use a managed native directory. Never stamp, open
//! for writing or export a different database found under a selected name.
use opencode_core::{normalize_path, SnapshotManager};
use opencode_storage::{
    fork_origin::read_session_lineage,
    repository::{NewSession, SqliteRepository},
    snapshots::GitSnapshotManager,
    stats::read_stats,
};
use std::{
    fs,
    path::{Path, PathBuf},
};
use uuid::Uuid;

fn file(root: &Path, name: &str) -> PathBuf {
    root.join("opencode-rs")
        .join("history")
        .join(format!("{name}.db"))
}

const WORKSPACE: &str = "/project";

fn refused(path: &Path) {
    assert!(SqliteRepository::open_existing(path).is_err());
    assert!(SqliteRepository::open_history(path).is_err());
    assert!(SqliteRepository::open(path).is_err());
    assert!(SqliteRepository::diagnostic_history_counts(path).is_err());
    assert!(SqliteRepository::verified_export_candidates(path, WORKSPACE).is_err());
    assert!(SqliteRepository::export_candidates(path, WORKSPACE).is_err());
    assert!(read_session_lineage(path, Uuid::new_v4(), WORKSPACE).is_err());
    assert!(read_stats(path, None, 0, i64::MAX).is_err());
}

#[test]
fn named_histories_are_created_explicitly_and_read_consistently_across_live_and_quiet_stores() {
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "work");
    let default = tmp.path().join("opencode-rs/opencode.db");
    assert!(SqliteRepository::open_existing(&path).unwrap().is_none());
    assert!(read_session_lineage(&path, Uuid::new_v4(), WORKSPACE)
        .unwrap()
        .is_none());
    assert!(
        SqliteRepository::verified_export_candidates(&path, WORKSPACE)
            .unwrap()
            .is_empty()
    );
    assert!(!path.parent().unwrap().exists());
    let live = SqliteRepository::open_history(&path).unwrap();
    let row = live
        .create_session(&NewSession::new(WORKSPACE, "model"))
        .unwrap();
    let check = || {
        assert_eq!(
            SqliteRepository::diagnostic_history_counts(&path).unwrap(),
            Some((1, 0))
        );
        assert_eq!(
            SqliteRepository::export_candidates(&path, WORKSPACE).unwrap()[0].id,
            row.id
        );
        assert!(read_session_lineage(&path, row.id, WORKSPACE)
            .unwrap()
            .is_some());
        assert!(read_stats(&path, None, 0, i64::MAX).is_ok());
        assert!(!default.exists());
    };
    check();
    let other = SqliteRepository::open_existing(&path).unwrap().unwrap();
    assert!(other.get_session(row.id).unwrap().is_some());
    drop(other);
    drop(live);
    check();
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    let another = SqliteRepository::open_history(file(tmp.path(), "other")).unwrap();
    assert!(another.get_session(row.id).unwrap().is_none());
    assert!(!default.exists());
}

#[test]
fn named_history_refuses_cross_profile_copies_legacy_files_and_unrelated_sqlite_without_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let source = file(tmp.path(), "one");
    drop(SqliteRepository::open_history(&source).unwrap());
    let legacy = tmp.path().join("plain.db");
    drop(SqliteRepository::open_history(&legacy).unwrap());
    let unrelated = tmp.path().join("other.db");
    let raw = rusqlite::Connection::open(&unrelated).unwrap();
    raw.execute_batch("CREATE TABLE unrelated(value TEXT);INSERT INTO unrelated VALUES('private');PRAGMA user_version=1;").unwrap();
    drop(raw);
    let target = file(tmp.path(), "two");
    for input in [source, legacy, unrelated] {
        fs::copy(input, &target).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let prior = fs::read(&target).unwrap();
        refused(&target);
        assert_eq!(fs::read(&target).unwrap(), prior);
        for suffix in ["wal", "shm", "journal"] {
            assert!(!target.with_file_name(format!("two.db-{suffix}")).exists());
        }
    }
}

#[test]
fn named_history_detects_missing_indexes_and_changed_profile_markers() {
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "work");
    drop(SqliteRepository::open_history(&path).unwrap());
    let log = path.with_file_name("work.db-wal");
    fs::write(&log, []).unwrap();
    refused(&path);
    assert!(!path.with_file_name("work.db-shm").exists());
    assert!(log.exists());
    fs::remove_file(&log).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("UPDATE local_history_profile SET name='foreign'")
        .unwrap();
    drop(db);
    refused(&path);
}

#[cfg(unix)]
#[test]
fn permissions_and_redirects_cannot_admit_named_histories() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let tmp = tempfile::tempdir().unwrap();
    let path = file(tmp.path(), "work");
    drop(SqliteRepository::open_history(&path).unwrap());
    let dir = path.parent().unwrap();
    assert_eq!(fs::metadata(dir).unwrap().permissions().mode() & 0o077, 0);
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
    fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    refused(&path);
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    refused(&path);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let other = dir.join("linked.db");
    fs::hard_link(&path, &other).unwrap();
    refused(&path);
    fs::remove_file(&other).unwrap();
    symlink(&path, &other).unwrap();
    refused(&other);
    assert!(SqliteRepository::open_existing(&path).unwrap().is_some());
}

#[tokio::test]
async fn named_snapshot_trees_are_private_and_separate_by_profile_and_data_root() {
    let home = tempfile::tempdir().unwrap();
    let work = home.path().join("work");
    fs::create_dir(&work).unwrap();
    let state = home.path().join("state");
    let make = |root: &str, label: &str| {
        let path = file(&home.path().join(root), label);
        let db = SqliteRepository::open_history(&path).unwrap();
        let manager = GitSnapshotManager::new(work.clone(), state.clone(), path).unwrap();
        (db, manager)
    };
    let (db, a) = make("home", "alpha");
    let (_beta, b) = make("home", "beta");
    let (_moved, c) = make("another", "alpha");
    assert_ne!(a.git_dir(), b.git_dir());
    assert_ne!(a.git_dir(), c.git_dir());
    assert!(a.history_matches(&db));
    assert!(
        !state.exists(),
        "observation alone created persistent state"
    );
    let document = work.join("notes");
    fs::write(&document, "saved").unwrap();
    let row = db
        .create_session(&NewSession::new(normalize_path(&work), "local"))
        .unwrap();
    let point = a
        .snapshot(row.id, Uuid::new_v4(), std::slice::from_ref(&document))
        .await
        .unwrap();
    assert!(a.git_dir().join("HEAD").is_file());
    assert!(!b.git_dir().exists() && !c.git_dir().exists());
    assert!(!work.join(".git").exists());
    fs::write(&document, "changed").unwrap();
    assert!(b.restore(point.id).await.is_err());
    assert_eq!(fs::read(&document).unwrap(), b"changed");
    a.restore(point.id).await.unwrap();
    assert_eq!(fs::read(&document).unwrap(), b"saved");
    let root = a.named_state_directory().unwrap();
    let alternate = root.with_file_name("old-state");
    fs::rename(root, &alternate).unwrap();
    fs::create_dir(root).unwrap();
    assert!(a.verify_history_state().is_err());
    assert!(!a.history_matches(&db));
    assert!(a
        .snapshot(row.id, Uuid::new_v4(), &[document])
        .await
        .is_err());
    assert!(!a.git_dir().exists());
}

#[cfg(unix)]
#[test]
fn a_profile_cannot_use_a_redirected_or_project_owned_state_directory() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("work");
    fs::create_dir(&work).unwrap();
    let db = file(temp.path(), "work");
    let _handle = SqliteRepository::open_history(&db).unwrap();
    assert!(GitSnapshotManager::new(work.clone(), work.join("local"), db.clone()).is_err());
    let state = temp.path().join("state");
    let manager = GitSnapshotManager::new(work.clone(), state.clone(), db.clone()).unwrap();
    let container = state.join("opencode-rs/history-state");
    fs::create_dir_all(container.parent().unwrap()).unwrap();
    symlink(&work, &container).unwrap();
    assert!(manager.prepare_history_state().is_err());
    assert!(GitSnapshotManager::new(work.clone(), state, db).is_err());
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
    fs::remove_file(&container).unwrap();
    manager.prepare_history_state().unwrap();
    let dir = manager.named_state_directory().unwrap();
    assert_eq!(fs::metadata(dir).unwrap().permissions().mode() & 0o077, 0);
    symlink(&work, dir.join("snapshots")).unwrap();
    assert!(manager.verify_history_state().is_err());
}
