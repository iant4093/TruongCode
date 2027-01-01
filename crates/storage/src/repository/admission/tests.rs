use super::*;
use crate::repository::{NewSession, SqliteRepository};
use std::{fs, io::Write, path::PathBuf};
use tempfile::TempDir;

fn target(root: &TempDir, named: bool) -> PathBuf {
    let base = root.path().canonicalize().unwrap().join("opencode-rs");
    base.join(if named {
        "history/alpha.db"
    } else {
        "opencode.db"
    })
}

fn quiet(root: &TempDir, named: bool) -> PathBuf {
    let path = target(root, named);
    drop(SqliteRepository::open_history(&path).unwrap());
    let files = Files::read(&path).unwrap();
    assert!(files.database.is_some() && files.shm.is_none() && files.wal.is_none());
    path
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn seed(path: &Path, len: usize) {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(path)
        .unwrap()
        .write_all(&vec![0; len])
        .unwrap();
}

#[test]
fn missing_history_is_not_created_and_a_native_winner_can_finish_publication() {
    for named in [false, true] {
        let tmp = TempDir::new().unwrap();
        let path = target(&tmp, named);
        let empty = Files::read(&path).unwrap();
        assert!(SqliteRepository::open_existing(&path).unwrap().is_none());
        assert!(!path.parent().unwrap().exists());
        let owner = SqliteRepository::open_history(&path).unwrap();
        let row = owner
            .create_session(&NewSession::new("/scope", "native"))
            .unwrap();
        let mut waits = Vec::new();
        let permit = settle(&path, None, empty, |delay| waits.push(delay))
            .unwrap()
            .unwrap();
        assert_eq!(waits, [Duration::from_millis(1)]);
        permit.verify(&path).unwrap();
        let second = SqliteRepository::open_existing(&path).unwrap().unwrap();
        assert_eq!(second.list_sessions().unwrap(), [row]);
    }
}

#[test]
fn existing_quiet_profile_can_transition_to_a_live_wal_while_being_checked() {
    for named in [false, true] {
        let tmp = TempDir::new().unwrap();
        let path = quiet(&tmp, named);
        let closed = Files::read(&path).unwrap();
        let owner = SqliteRepository::open_existing(&path).unwrap().unwrap();
        let row = owner
            .create_session(&NewSession::new("/scope", "model"))
            .unwrap();
        let mut waits = Vec::new();
        let permit = settle(&path, None, closed, |delay| waits.push(delay))
            .unwrap()
            .unwrap();
        assert_eq!(waits, [Duration::from_millis(1)]);
        assert!(permit.wal.is_some() && permit.shm.is_some());
        let stable = settle(
            &path,
            Some(permit.database),
            Files::read(&path).unwrap(),
            |_| panic!("live WAL is ready"),
        )
        .unwrap()
        .unwrap();
        stable.verify(&path).unwrap();
        assert_eq!(owner.list_sessions().unwrap(), [row]);
    }
}

#[test]
fn same_wal_and_index_can_finish_in_stages_before_the_reader_opens() {
    let tmp = TempDir::new().unwrap();
    let path = quiet(&tmp, false);
    let source = tmp.path().join("source.db");
    fs::copy(&path, &source).unwrap();
    let writer = SqliteRepository::open(&source).unwrap();
    let row = writer
        .create_session(&NewSession::new("/scope", "stored"))
        .unwrap();
    // As in the existing missing-index recovery test, copy only the
    // committed WAL from the idle writer. Never reopen its DB or SHM.
    let bytes = fs::read(sibling(&source, "-wal")).unwrap();
    assert!(bytes.len() > 32);
    let wal = sibling(&path, "-wal");
    let shm = sibling(&path, "-shm");
    fs::write(&wal, &bytes[..7]).unwrap();
    seed(&shm, 3);
    let first = Files::read(&path).unwrap();
    let original = first.wal.unwrap().id;
    let mut steps = Vec::new();
    let permit = settle(&path, None, first, |delay| {
        steps.push(delay.as_millis());
        match steps.len() {
            1 => fs::write(&wal, &bytes).unwrap(),
            2 => fs::write(&shm, vec![0; 32768]).unwrap(),
            _ => panic!("pair should be complete"),
        }
    })
    .unwrap()
    .unwrap();
    assert_eq!(steps, [1, 2]);
    assert_eq!(permit.wal, Some(original));
    permit.verify(&path).unwrap();
    let reader = SqliteRepository::open_existing(&path).unwrap().unwrap();
    assert_eq!(reader.list_sessions().unwrap(), [row]);
}

#[test]
fn rollback_journal_is_not_recovered_and_only_a_complete_wal_handoff_can_resume() {
    for handoff in [false, true] {
        let tmp = TempDir::new().unwrap();
        let path = quiet(&tmp, true);
        let journal = sibling(&path, "-journal");
        seed(&journal, 4616);
        let mut writer = None;
        let mut step = 0;
        let result = settle(&path, None, Files::read(&path).unwrap(), |_| {
            step += 1;
            if step == 1 {
                fs::remove_file(&journal).unwrap();
            } else if step == 2 && handoff {
                writer = Some(SqliteRepository::open_existing(&path).unwrap().unwrap());
            }
        });
        if handoff {
            assert!(writer.is_some());
            result.unwrap().unwrap().verify(&path).unwrap();
            assert_eq!(step, 2);
        } else {
            assert!(result.is_err());
            assert_eq!(step, 6);
        }
    }
}

#[test]
fn damaged_partial_and_detached_files_remain_untouched_and_wait_is_bounded() {
    for (suffix, len, waits) in [
        ("-wal", 12, true),
        ("-wal", 48, false),
        ("-shm", 4096, true),
        ("-journal", 4616, true),
    ] {
        let tmp = TempDir::new().unwrap();
        let path = quiet(&tmp, false);
        let side = sibling(&path, suffix);
        if suffix == "-shm" {
            seed(&sibling(&path, "-wal"), 0);
        }
        seed(&side, len);
        let initial = fs::read(&path).unwrap();
        let mut delays = Vec::new();
        assert!(settle(&path, None, Files::read(&path).unwrap(), |d| delays
            .push(d.as_millis()))
        .is_err());
        if waits {
            assert_eq!(delays, [1, 2, 4, 8, 16, 32]);
        } else {
            assert!(delays.is_empty());
        }
        assert!(
            SqliteRepository::admit_history::<()>(&path, None, |_, _| panic!("must not configure"))
                .is_err()
        );
        assert_eq!(fs::read(&side).unwrap(), vec![0; len]);
        assert_eq!(fs::read(&path).unwrap(), initial);
        fs::remove_file(&path).unwrap();
        assert!(settle(&path, None, Files::read(&path).unwrap(), |_| panic!(
            "detached"
        ))
        .is_err());
        assert!(!path.exists());
    }
}

#[test]
fn no_retry_can_follow_a_replaced_owner_or_file_even_if_the_new_pair_is_complete() {
    for change in ["parent", "database", "wal", "shm", "link", "journal"] {
        let tmp = TempDir::new().unwrap();
        let path = quiet(&tmp, false);
        let wal = sibling(&path, "-wal");
        let shm = sibling(&path, "-shm");
        let journal = sibling(&path, "-journal");
        if change == "journal" {
            seed(&journal, 4616);
        } else {
            seed(&wal, 0);
            seed(&shm, 4096);
        }
        let first = Files::read(&path).unwrap();
        let id = first.database.unwrap().id;
        let mut waits = 0;
        let result = settle(&path, Some(id), first, |_| {
            waits += 1;
            assert_eq!(waits, 1);
            let old = tmp.path().join("old");
            if change == "parent" {
                let parent = path.parent().unwrap();
                fs::rename(parent, &old).unwrap();
                fs::create_dir(parent).unwrap();
                for f in [&path, &wal, &shm] {
                    fs::rename(old.join(f.file_name().unwrap()), f).unwrap();
                }
            } else if change == "link" {
                fs::hard_link(&wal, &old).unwrap();
            } else {
                let original = match change {
                    "database" => &path,
                    "wal" => &wal,
                    "shm" => &shm,
                    "journal" => &journal,
                    _ => unreachable!(),
                };
                fs::rename(original, &old).unwrap();
                fs::copy(&old, original).unwrap();
            }
            if change != "journal" {
                fs::write(&shm, vec![0; 32768]).unwrap();
            }
        });
        assert!(result.is_err(), "{change}");
        assert_eq!(waits, 1);
    }
}

#[cfg(unix)]
#[test]
fn existing_history_stays_available_during_an_exclusive_removal_lease_but_publication_cannot_start()
{
    let tmp = TempDir::new().unwrap();
    let path = quiet(&tmp, false);
    let named = target(&tmp, true);
    let lock = fs::File::open(path.parent().unwrap()).unwrap();
    lock.try_lock().unwrap();
    let existing = SqliteRepository::open_existing(&path).unwrap().unwrap();
    assert!(existing.list_sessions().unwrap().is_empty());
    assert!(SqliteRepository::open_history(&named).is_err());
    assert!(!named.exists());
    lock.unlock().unwrap();
    assert!(SqliteRepository::open_history(&named).is_ok());
}

#[test]
fn stale_profile_wrong_name_and_configuration_failure_cannot_restart_admission() {
    let tmp = TempDir::new().unwrap();
    let path = quiet(&tmp, true);
    let id = Files::read(&path).unwrap().database.unwrap().id;
    let stale = path.with_file_name("beta.db");
    fs::rename(&path, &stale).unwrap();
    assert!(check(&path, Some(id)).is_err());
    assert!(!path.exists());
    assert!(
        settle(&stale, None, Files::read(&stale).unwrap(), |_| panic!(
            "wrong profile"
        ))
        .is_err()
    );
    assert!(!sibling(&stale, "-wal").exists());
    assert!(!sibling(&stale, "-shm").exists());
    let replacement = quiet(&tmp, true);
    assert!(settle(
        &replacement,
        Some(id),
        Files::read(&replacement).unwrap(),
        |_| panic!("different owner")
    )
    .is_err());
    let mut calls = 0;
    assert!(
        SqliteRepository::admit_history::<()>(&replacement, None, |_, _| {
            calls += 1;
            Err(invalid_history())
        })
        .is_err()
    );
    assert_eq!(calls, 1);
}

#[test]
fn shrinking_or_removing_a_partial_sidecar_does_not_make_it_safe() {
    for action in ["truncate", "remove", "detached"] {
        let tmp = TempDir::new().unwrap();
        let path = quiet(&tmp, false);
        let wal = sibling(&path, "-wal");
        let shm = sibling(&path, "-shm");
        if action != "detached" {
            seed(&wal, 8);
        }
        seed(&shm, 4096);
        let mut delays = Vec::new();
        assert!(settle(&path, None, Files::read(&path).unwrap(), |d| {
            delays.push(d.as_millis());
            match action {
                "truncate" => fs::write(&wal, []).unwrap(),
                "remove" => fs::remove_file(&shm).unwrap(),
                _ => panic!("detached index"),
            }
        })
        .is_err());
        assert_eq!(delays.len(), usize::from(action != "detached"));
    }
}

#[cfg(unix)]
#[test]
fn symlink_appearing_during_startup_never_redirects_an_admission() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new().unwrap();
    let path = quiet(&tmp, true);
    let wal = sibling(&path, "-wal");
    let shm = sibling(&path, "-shm");
    seed(&wal, 0);
    seed(&shm, 3);
    let other = tmp.path().join("other");
    seed(&other, 32768);
    assert!(settle(&path, None, Files::read(&path).unwrap(), |_| {
        fs::remove_file(&shm).unwrap();
        symlink(&other, &shm).unwrap();
    })
    .is_err());
    assert_eq!(fs::read(&other).unwrap(), vec![0; 32768]);
    assert!(shm.is_symlink());
}

#[test]
fn two_quiet_observations_can_straddle_the_initial_journal_switch() {
    for handoff in [false, true] {
        let tmp = TempDir::new().unwrap();
        let path = quiet(&tmp, true);
        let first = Files::read(&path).unwrap();
        // Model the narrow gap with no sidecars before or after the
        // snapshot, but the original DB updated under the quiet reader.
        // No SQLite handles are open while adjusting the synthetic stamp.
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .unwrap();
        assert_eq!(first.shape(), Files::read(&path).unwrap().shape());
        let mut writer = None;
        let mut pauses = Vec::new();
        let admitted = settle(&path, None, first, |delay| {
            pauses.push(delay.as_millis());
            if handoff && writer.is_none() {
                writer = Some(SqliteRepository::open_existing(&path).unwrap().unwrap());
            }
        });
        if handoff {
            admitted.unwrap().unwrap().verify(&path).unwrap();
            assert_eq!(pauses, [1]);
        } else {
            assert!(admitted.is_err());
            assert_eq!(pauses, [1, 2, 4, 8, 16, 32]);
            assert!(!sibling(&path, "-wal").exists());
        }
    }
}
