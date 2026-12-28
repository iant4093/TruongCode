use opencode_core::normalize_path;
use opencode_storage::repository::{NewSession, SqliteRepository as Repo};
use rusqlite::{Connection, ErrorCode};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

struct Fixture {
    _tmp: tempfile::TempDir,
    checkout: PathBuf,
    default: PathBuf,
    work: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let checkout = tmp.path().join("checkout");
        fs::create_dir_all(checkout.join("src")).unwrap();
        let root = tmp.path().join("opencode-rs");
        Self {
            _tmp: tmp,
            checkout,
            default: root.join("opencode.db"),
            work: root.join("history/work.db"),
            home: root.join("history/home.db"),
        }
    }

    fn bound(&self) -> Repo {
        Repo::open_history(&self.work)
            .unwrap()
            .with_approval_authority(&self.default)
            .unwrap()
    }

    fn protected(&self, repo: &Repo) {
        assert!(repo.worktree_has_sessions(&self.checkout).unwrap());
        assert!(repo
            .with_unused_worktree(&self.checkout, || panic!("owned"))
            .unwrap()
            .is_none());
    }

    fn refused(&self, repo: &Repo) {
        assert!(repo.worktree_has_sessions(&self.checkout).is_err());
        assert!(repo
            .with_unused_worktree(&self.checkout, || panic!("unsafe"))
            .is_err());
    }
}

#[test]
fn archived_siblings_and_default_manual_locations_protect_each_other() {
    let f = Fixture::new();
    let default = Repo::open_history(&f.default).unwrap();
    let work = f.bound();
    let owner = default
        .create_session(&NewSession::new(
            normalize_path(f.checkout.parent().unwrap()),
            "model",
        ))
        .unwrap();
    assert!(!work.worktree_has_sessions(&f.checkout).unwrap());
    assert!(default
        .set_manual_directory(owner.id, &owner.workspace_path, "checkout/src")
        .unwrap());
    f.protected(&work);
    assert!(default
        .set_manual_directory(owner.id, &owner.workspace_path, ".")
        .unwrap());
    assert!(!work.worktree_has_sessions(&f.checkout).unwrap());
    let home = Repo::open_history(&f.home).unwrap();
    let nested = home
        .create_session(&NewSession::new(
            normalize_path(&f.checkout.join("src")),
            "model",
        ))
        .unwrap();
    home.set_workspace_session_archived(nested.id, &nested.workspace_path, true)
        .unwrap();
    drop(home);
    f.protected(&default);
    f.protected(&work);
    assert!(!f.home.with_extension("db-wal").exists());
    assert!(!f.home.with_extension("db-shm").exists());
}

fn peer(path: &Path) -> Connection {
    let db = Connection::open(path).unwrap();
    db.busy_timeout(Duration::ZERO).unwrap();
    db
}

#[test]
fn removal_reserves_all_profiles_and_excludes_publication_only_while_held() {
    let f = Fixture::new();
    let default = Repo::open(&f.default).unwrap();
    assert!(!default.worktree_has_sessions(&f.checkout).unwrap());
    let root = f.home.parent().unwrap();
    assert!(!root.exists());
    assert_eq!(
        default
            .with_unused_worktree(&f.checkout, || {
                assert!(Repo::open_history(&f.home).is_err());
                12
            })
            .unwrap(),
        Some(12)
    );
    assert!(!root.exists());
    let work = f.bound();
    drop(Repo::open_history(&f.home).unwrap());
    let peers = [&f.default, &f.work, &f.home].map(|p| peer(p));
    peers[2].execute_batch("BEGIN IMMEDIATE").unwrap();
    assert!(work
        .with_unused_worktree(&f.checkout, || panic!("busy"))
        .is_err());
    peers[2].execute_batch("ROLLBACK").unwrap();
    let new_profile = root.join("new.db");
    let result = work
        .with_unused_worktree(&f.checkout, || {
            for db in &peers {
                assert_eq!(
                    db.execute_batch("BEGIN IMMEDIATE")
                        .unwrap_err()
                        .sqlite_error_code(),
                    Some(ErrorCode::DatabaseBusy)
                );
            }
            assert!(Repo::open(&new_profile).is_err());
            assert!(!new_profile.exists());
            Err::<(), _>("Git failure")
        })
        .unwrap();
    assert_eq!(result, Some(Err("Git failure")));
    for db in &peers {
        db.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
    }
    drop(Repo::open(&new_profile).unwrap());
}

#[test]
fn malformed_foreign_linked_or_detached_siblings_never_authorize_removal() {
    let f = Fixture::new();
    let default = Repo::open_history(&f.default).unwrap();
    drop(Repo::open_history(&f.work).unwrap());
    for path in [
        f.home.with_extension("db-wal"),
        f.home.with_extension("db-shm"),
        f.home.with_extension("txt"),
        f.home.clone(),
    ] {
        fs::write(&path, b"invalid-history").unwrap();
        f.refused(&default);
        assert_eq!(fs::read(&path).unwrap(), b"invalid-history");
        fs::remove_file(path).unwrap();
    }
    fs::copy(&f.work, &f.home).unwrap();
    f.refused(&default);
    fs::remove_file(&f.home).unwrap();
    fs::hard_link(&f.work, &f.home).unwrap();
    f.refused(&default);
    fs::remove_file(&f.home).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&f.work, &f.home).unwrap();
        f.refused(&default);
        fs::remove_file(&f.home).unwrap();
    }
    assert!(!default.worktree_has_sessions(&f.checkout).unwrap());
}

#[test]
fn wrong_approval_root_and_orphaned_default_refuse_admission() {
    let f = Fixture::new();
    let wrong = f.checkout.join("other.db");
    let repo = Repo::open_history(&f.work)
        .unwrap()
        .with_approval_authority(&wrong)
        .unwrap();
    f.refused(&repo);
    drop(repo);
    let repo = Repo::open_history(&f.work).unwrap();
    let orphan = f.default.with_extension("db-wal");
    fs::write(&orphan, b"orphan").unwrap();
    f.refused(&repo);
    assert_eq!(fs::read(&orphan).unwrap(), b"orphan");
    fs::remove_file(orphan).unwrap();
    assert_eq!(
        repo.with_unused_worktree(&f.checkout, || {
            assert!(Repo::open(&f.default).is_err());
        })
        .unwrap(),
        Some(())
    );
    assert!(!f.default.exists());
}

#[cfg(unix)]
#[test]
fn replacing_an_open_default_does_not_release_its_chats() {
    let f = Fixture::new();
    let repo = Repo::open_history(&f.default).unwrap();
    repo.create_session(&NewSession::new(normalize_path(&f.checkout), "model"))
        .unwrap();
    f.protected(&repo);
    let old = f.default.parent().unwrap().with_file_name("old");
    fs::rename(f.default.parent().unwrap(), old).unwrap();
    let fresh = Repo::open_history(&f.default).unwrap();
    f.refused(&repo);
    assert!(!fresh.worktree_has_sessions(&f.checkout).unwrap());
}

#[test]
fn a_quiet_legacy_sibling_stays_unmigrated_across_successful_removal() {
    let f = Fixture::new();
    let default = Repo::open_history(&f.default).unwrap();
    drop(Repo::open_history(&f.work).unwrap());
    peer(&f.work)
        .execute_batch("DROP TABLE session_cwd; DROP TABLE session_manual_cwd")
        .unwrap();
    let before = fs::read(&f.work).unwrap();
    assert!(!default.worktree_has_sessions(&f.checkout).unwrap());
    assert!(!f.work.with_extension("db-wal").exists());
    assert!(!f.work.with_extension("db-shm").exists());
    assert_eq!(
        default.with_unused_worktree(&f.checkout, || 42).unwrap(),
        Some(42)
    );
    assert_eq!(fs::read(&f.work).unwrap(), before);
    for name in ["session_cwd", "session_manual_cwd"] {
        assert!(!peer(&f.work).table_exists(None, name).unwrap());
    }
}
