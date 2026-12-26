use super::*;
use crate::stats::{read_stats, StatsScan};
use std::fs;
use tempfile::tempdir;

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

fn ordinary(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.execute_batch(include_str!("../../../migrations/001_init.sql"))
        .unwrap();
    db.execute_batch(
        "
        INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
        VALUES('11111111-1111-1111-1111-111111111111','/scope','model',1,1);
        INSERT INTO messages(id,session_id,seq,role,created_at)
        SELECT 'one',id,1,'assistant',10 FROM sessions;
    ",
    )
    .unwrap();
    db
}

fn count(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
        .unwrap()
}

#[test]
fn live_wal_uses_committed_frames_and_preserves_readers_and_zero_length_checkpoints() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("live.db");
    let writer = ordinary(&path);
    writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
    let reader = Connection::open(&path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(count(&reader), 1);
    assert_eq!(fs::metadata(sidecar(&path, "-wal")).unwrap().len(), 0);
    assert_eq!(
        read_stats(&path, None, 0, 20).unwrap().assistant_messages,
        1
    );
    writer
        .execute_batch(
            "
        INSERT INTO messages SELECT 'two',id,2,'assistant',11 FROM sessions;
        BEGIN IMMEDIATE;
        INSERT INTO messages SELECT 'three',id,3,'assistant',12 FROM sessions;
    ",
        )
        .unwrap();
    assert_eq!(count(&reader), 1);
    assert_eq!(count(&writer), 3);
    let (report, checks) = StatsScan::default()
        .read_checked(&path, Some("/scope"), None, 0, 20)
        .unwrap();
    assert_eq!((report.assistant_messages, checks.missing_steps), (2, 2));
    assert_eq!(count(&reader), 1);
    writer.execute_batch("COMMIT").unwrap();
    assert_eq!(count(&reader), 1);
    reader.execute_batch("ROLLBACK").unwrap();
    assert_eq!(count(&reader), 3);
}

#[test]
fn quiet_snapshot_rejects_replacements_new_journals_and_updates() {
    for change in ["replace", "journal", "update", "wal"] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("quiet.db");
        drop(ordinary(&path));
        let (snapshot, mut db) = Snapshot::open(&path).unwrap().unwrap();
        let tx = db.transaction().unwrap();
        snapshot.verify(&tx).unwrap();
        assert_eq!(count(&tx), 1);
        match change {
            "replace" => {
                let replacement = dir.path().join("new.db");
                drop(ordinary(&replacement));
                #[cfg(windows)]
                {
                    // A Windows VFS may deny renaming a database while it
                    // has an open handle. Verify identity even after close.
                    drop(tx);
                    drop(db);
                    fs::rename(&replacement, &path).unwrap();
                    assert!(Snapshot::inspect(&path).unwrap().as_ref() != Some(&snapshot));
                    continue;
                }
                #[cfg(not(windows))]
                fs::rename(&replacement, &path).unwrap();
            }
            "journal" => fs::write(sidecar(&path, "-journal"), b"pending").unwrap(),
            "wal" => fs::write(sidecar(&path, "-wal"), []).unwrap(),
            _ => {
                let writer = Connection::open(&path).unwrap();
                writer
                    .execute_batch(
                        "INSERT INTO messages SELECT 'two',id,2,'assistant',11 FROM sessions;
                  CREATE TABLE more AS SELECT zeroblob(16384) payload;",
                    )
                    .unwrap();
            }
        }
        assert!(snapshot.verify(&tx).is_err(), "{change}");
    }
}

#[test]
fn orphaned_or_ambiguous_companions_do_not_trigger_recovery_or_empty_reports() {
    for (main, wal, shm, journal) in [
        (false, Some(0), None, false),
        (false, None, Some(32768), false),
        (false, None, None, true),
        (true, None, Some(32768), false),
        (true, Some(32), None, false),
        (true, Some(31), Some(32768), false),
        (true, Some(32), Some(10), false),
        (true, Some(0), Some(0), false),
        (true, None, None, true),
    ] {
        let dir = tempdir().unwrap();
        let path = dir.path().join("store.db");
        if main {
            drop(ordinary(&path));
        }
        let mut files = vec![];
        for (suffix, size) in [
            ("-wal", wal),
            ("-shm", shm),
            ("-journal", journal.then_some(10)),
        ] {
            if let Some(size) = size {
                let file = sidecar(&path, suffix);
                let data = vec![1; size];
                fs::write(&file, &data).unwrap();
                files.push((file, data));
            }
        }
        assert!(read_stats(&path, None, 0, 20).is_err());
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            files.len() + usize::from(main)
        );
        for (file, data) in files {
            assert_eq!(fs::read(file).unwrap(), data);
        }
    }
}

#[test]
fn quiet_file_names_do_not_supply_sqlite_uri_options() {
    let dir = tempdir().unwrap();
    #[cfg(unix)]
    let name = "usage?mode=rwc&immutable=0#%2f.db";
    #[cfg(not(unix))]
    let name = "usage#%2f.db";
    let path = dir.path().join(name);
    drop(ordinary(&path));
    assert_eq!(
        read_stats(&path, None, 0, 20).unwrap().assistant_messages,
        1
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn windows_paths_require_a_local_disk_and_a_single_unambiguous_file() {
    for path in [
        r"C:\data\stats.db:extra",
        r"\\server\share\stats.db",
        r"C:\stats.db.",
        r"C:\stats.db ",
    ] {
        assert!(local_path(Path::new(path)).is_err(), "{path}");
    }
    for path in [r"C:\data\usage#%2f.db", r"\\?\C:\data\usage#%2f.db"] {
        let local = local_path(Path::new(path)).unwrap();
        assert_eq!(
            quiet_uri(&local).unwrap(),
            "file:/C:/data/usage%23%252f.db?mode=ro&immutable=1"
        );
    }
}

#[cfg(unix)]
#[test]
fn linked_databases_and_companions_are_refused_without_touching_the_target() {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let dir = tempdir().unwrap();
        let actual = dir.path().join("actual.db");
        drop(ordinary(&actual));
        let before = fs::read(&actual).unwrap();
        let path = dir.path().join("store.db");
        if !suffix.is_empty() {
            drop(ordinary(&path));
        }
        std::os::unix::fs::symlink(&actual, sidecar(&path, suffix)).unwrap();
        assert!(read_stats(&path, None, 0, 20).is_err());
        assert_eq!(fs::read(&actual).unwrap(), before);
        assert!(!sidecar(&actual, "-wal").exists());
    }
}

#[cfg(unix)]
#[test]
fn report_does_not_drop_another_connections_process_lock() {
    const CHILD: &str = "TRUONGCODE_TEST_STATS_LOCK";
    if std::env::var_os(CHILD).is_some() {
        let db =
            Connection::open_with_flags("locks.db", OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        db.busy_timeout(std::time::Duration::ZERO).unwrap();
        let err = db.execute_batch("BEGIN EXCLUSIVE").unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        return;
    }
    let dir = tempdir().unwrap();
    let path = dir.path().join("locks.db");
    let reader = ordinary(&path);
    reader.execute_batch("BEGIN").unwrap();
    assert_eq!(count(&reader), 1);
    assert_eq!(
        read_stats(&path, None, 0, 20).unwrap().assistant_messages,
        1
    );
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .current_dir(dir.path())
        .env(CHILD, "1")
        .args([
            "--exact",
            "stats::snapshot::tests::report_does_not_drop_another_connections_process_lock",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stdout)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
    reader.execute_batch("ROLLBACK").unwrap();
}
