//! Named chat histories must not bring their own project approvals.
use opencode_core::{
    PermissionAction::{Edit, Read},
    PermissionEffect::{Allow, Deny},
};
use opencode_storage::repository::{NewSession, SqliteRepository as Repo, StorageError};
use rusqlite::{Connection, ErrorCode, OpenFlags};
use std::{fs, path::Path, time::Duration};

const WORK: &str = "/work";

fn bind(chat: &Path, authority: &Path) -> Repo {
    Repo::open_history(chat)
        .unwrap()
        .with_approval_authority(authority)
        .unwrap()
}

fn private(error: StorageError) {
    let diagnostic = format!("{error} {error:?}");
    assert!(!diagnostic.contains("private-"), "{diagnostic}");
    assert!(error.to_string().contains("approval store"));
}

#[test]
fn copied_grants_and_denials_never_supply_policy_or_authorize_revocation() {
    let root = tempfile::tempdir().unwrap();
    let authority = root.path().join("default.db");
    let chat = root.path().join("chat.db");
    let original = Repo::open_history(&authority).unwrap();
    let grant = original
        .upsert_approval(WORK, Edit, "copied", Allow)
        .unwrap();
    drop(original);
    fs::copy(&authority, &chat).unwrap();

    let local = Repo::open_history(&chat).unwrap();
    let copied_review = local.review_approvals(WORK).unwrap();
    let repo = bind(&chat, &authority);
    let other = repo.clone();
    assert!(other.approval_authority_matches(&authority));
    assert!(!repo.approval_authority_matches(&chat));
    assert_eq!(
        other
            .forget_approvals(WORK, &copied_review, "edit")
            .unwrap(),
        None
    );
    assert_eq!(repo.list_approvals(WORK).unwrap(), [grant]);

    let local_allow = local.upsert_approval(WORK, Read, "local", Allow).unwrap();
    local.upsert_approval(WORK, Edit, "copied", Deny).unwrap();
    let unchanged = local.list_approvals(WORK).unwrap();
    assert_eq!(other.approval_effect(WORK, Read, "local").unwrap(), None);
    assert_eq!(
        other.approval_effect(WORK, Edit, "copied").unwrap(),
        Some(Allow)
    );
    assert!(!other.delete_approval_by_id(local_allow.id).unwrap());
    assert!(!other.delete_approval(WORK, Read, "local").unwrap());

    let trusted = Repo::open_history(&authority).unwrap();
    let review = repo.review_approvals(WORK).unwrap();
    assert_eq!(review.counts().get("edit"), Some(&1));
    trusted.upsert_approval(WORK, Read, "local", Deny).unwrap();
    assert_eq!(
        other.approval_effect(WORK, Read, "local").unwrap(),
        Some(Deny)
    );
    assert_eq!(other.forget_approvals(WORK, &review, "edit").unwrap(), None);
    let saved = repo.upsert_approval(WORK, Edit, "new", Allow).unwrap();
    let foreign = repo
        .upsert_approval("/other", Edit, "elsewhere", Allow)
        .unwrap();
    assert_eq!(trusted.list_approvals("/other").unwrap(), [foreign]);
    assert_eq!(
        trusted.list_approvals(WORK).unwrap(),
        other.list_approvals(WORK).unwrap()
    );
    assert!(repo.delete_approval_by_id(saved.id).unwrap());
    let review = repo.review_approvals(WORK).unwrap();
    assert_eq!(
        other
            .forget_approvals_if(WORK, &review, "edit", || None::<()>)
            .unwrap(),
        None
    );
    assert_eq!(
        other.forget_approvals(WORK, &review, "edit").unwrap(),
        Some(1)
    );
    assert_eq!(trusted.approval_effect(WORK, Edit, "copied").unwrap(), None);
    assert!(repo.delete_approval(WORK, Read, "local").unwrap());
    assert!(trusted.list_approvals(WORK).unwrap().is_empty());
    assert_eq!(local.list_approvals(WORK).unwrap(), unchanged);
}

#[test]
fn missing_authority_is_initialized_only_by_binding_and_survives_wal_checkpoints() {
    let root = tempfile::tempdir().unwrap();
    let authority = root.path().join("config/default.db");
    let chat = root.path().join("chat.db");
    let plain = Repo::open_history(&chat).unwrap();
    assert!(!plain.approval_authority_matches(&authority));
    assert!(!authority.parent().unwrap().exists());
    let repo = plain.with_approval_authority(&authority).unwrap();
    let owner = repo
        .create_session(&NewSession::new(WORK, "local"))
        .unwrap();
    let saved = repo.upsert_approval(WORK, Read, "saved", Allow).unwrap();
    for file in [&authority, &chat] {
        let peer = Connection::open(file).unwrap();
        let busy: i32 = peer
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy, 0);
    }
    assert!(repo.approval_authority_matches(&authority));
    assert_eq!(
        repo.list_approvals(WORK).unwrap(),
        std::slice::from_ref(&saved)
    );
    assert_eq!(
        repo.upsert_approval(WORK, Read, "saved", Deny).unwrap().id,
        saved.id
    );
    drop(repo);
    let primary = Repo::open_history(&authority).unwrap();
    assert!(primary.get_session(owner.id).unwrap().is_none());
    assert_eq!(
        primary.approval_effect(WORK, Read, "saved").unwrap(),
        Some(Deny)
    );
    let alternate = Repo::open_history(&chat).unwrap();
    assert!(alternate.list_approvals(WORK).unwrap().is_empty());
    assert_eq!(alternate.get_session(owner.id).unwrap(), Some(owner));
    let repo = alternate.with_approval_authority(&authority).unwrap();
    assert_eq!(
        repo.approval_effect(WORK, Read, "saved").unwrap(),
        Some(Deny)
    );
}

#[test]
fn binding_rejects_shared_repeated_wrong_or_alias_destinations() {
    let root = tempfile::tempdir().unwrap();
    let chat = root.path().join("chat.db");
    let authority = root.path().join("private-default.db");
    let open = || Repo::open_history(&chat).unwrap();
    private(
        Repo::open_in_memory()
            .unwrap()
            .with_approval_authority(&authority)
            .unwrap_err(),
    );
    let shared = open();
    private(
        shared
            .clone()
            .with_approval_authority(&authority)
            .unwrap_err(),
    );
    drop(shared);
    private(open().with_approval_authority(&chat).unwrap_err());
    for suffix in ["db-wal", "db-shm"] {
        private(
            open()
                .with_approval_authority(&chat.with_extension(suffix))
                .unwrap_err(),
        );
    }
    private(
        open()
            .with_approval_authority(Path::new("private-relative.db"))
            .unwrap_err(),
    );
    let reader = Connection::open_with_flags(&chat, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let reader = Repo::from_connection(reader).unwrap();
    private(reader.with_approval_authority(&authority).unwrap_err());
    assert!(!authority.exists());

    let detached = authority.with_extension("db-wal");
    fs::write(&detached, "private-detached").unwrap();
    private(open().with_approval_authority(&authority).unwrap_err());
    assert!(!authority.exists());
    assert_eq!(fs::read_to_string(&detached).unwrap(), "private-detached");
    fs::remove_file(detached).unwrap();
    Connection::open(&authority)
        .unwrap()
        .execute_batch("CREATE TABLE unrelated(id)")
        .unwrap();
    let before = fs::read(&authority).unwrap();
    private(open().with_approval_authority(&authority).unwrap_err());
    assert_eq!(fs::read(&authority).unwrap(), before);
    fs::remove_file(&authority).unwrap();

    let bound = bind(&chat, &authority);
    let wrong = root.path().join("private-wrong.db");
    assert!(!bound.approval_authority_matches(&wrong));
    private(bound.with_approval_authority(&wrong).unwrap_err());
    assert!(!wrong.exists());
}

#[test]
fn named_histories_require_both_paths_even_when_they_share_the_same_rules() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("opencode-rs");
    let first = data.join("history/private-first.db");
    let second = data.join("history/private-second.db");
    let rules = data.join("opencode.db");
    let a = bind(&first, &rules);
    let b = bind(&second, &rules);
    let plain = Repo::open_history(&rules).unwrap();
    assert!(plain.uses_own_approvals());
    assert!(Repo::open_in_memory().unwrap().uses_own_approvals());
    assert!(!Repo::open_history(&first).unwrap().uses_own_approvals());
    let invalid = Connection::open(data.join("history/INVALID.db")).unwrap();
    assert!(!Repo::from_connection(invalid).unwrap().uses_own_approvals());
    assert!(!plain.history_authority_matches(&first, &rules));
    assert!(!a.uses_own_approvals());
    assert!(a.clone().history_authority_matches(&first, &rules));
    assert!(b.history_authority_matches(&second, &rules));
    assert!(!a.history_authority_matches(&second, &rules));
    assert!(!b.history_authority_matches(&first, &rules));
    assert!(!a.history_authority_matches(&first, &second));
    assert!(!a.history_authority_matches(Path::new("private-first.db"), &rules));
    assert!(!a.history_authority_matches(&first, Path::new("opencode.db")));
    assert!(!a.history_authority_matches(&data.join("history/../history/private-first.db"), &rules));
}

#[cfg(unix)]
#[test]
fn previously_cached_chat_reads_and_writes_recheck_both_stores_at_checkout() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("opencode-rs");
    let chat = data.join("history/private-one.db");
    let rules = data.join("opencode.db");
    let repo = bind(&chat, &rules);
    let cached = repo.clone();
    let owner = repo
        .create_session(&NewSession::new(WORK, "local"))
        .unwrap();
    let revision = cached.saved_search_revision().unwrap();
    assert_eq!(
        cached.recent_primary_chats(1).unwrap(),
        std::slice::from_ref(&owner)
    );
    let moved = data.join("private-moved.db");
    for file in [&rules, &chat] {
        fs::rename(file, &moved).unwrap();
        assert!(!cached.uses_own_approvals());
        assert!(!cached.history_authority_matches(&chat, &rules));
        private(cached.get_session(owner.id).unwrap_err());
        private(
            cached
                .create_session(&NewSession::new(WORK, "local"))
                .unwrap_err(),
        );
        assert!(!file.exists());
        fs::File::create_new(file).unwrap();
        assert!(!cached.history_authority_matches(&chat, &rules));
        private(cached.saved_search_revision().unwrap_err());
        private(cached.recent_primary_chats(1).unwrap_err());
        private(
            cached
                .rename_reviewed_session(&owner, "private-attempt")
                .unwrap_err(),
        );
        assert_eq!(file.metadata().unwrap().len(), 0);
        fs::rename(&moved, file).unwrap();
        assert!(repo.history_authority_matches(&chat, &rules));
        assert_eq!(repo.saved_search_revision().unwrap(), revision);
        assert_eq!(
            repo.recent_primary_chats(2).unwrap(),
            std::slice::from_ref(&owner)
        );
    }
}

#[test]
fn malformed_authority_rows_fail_privately_without_falling_back_to_the_chat() {
    let root = tempfile::tempdir().unwrap();
    let chat = root.path().join("chat.db");
    let authority = root.path().join("private-default.db");
    let local = Repo::open_history(&chat).unwrap();
    local.upsert_approval(WORK, Read, "key", Allow).unwrap();
    let repo = bind(&chat, &authority);
    repo.upsert_approval(WORK, Read, "key", Deny).unwrap();
    let peer = Connection::open(&authority).unwrap();
    peer.execute(
        "UPDATE permission_approvals SET effect = 'private-invalid-effect'",
        [],
    )
    .unwrap();
    private(repo.list_approvals(WORK).unwrap_err());
    private(repo.approval_effect(WORK, Read, "key").unwrap_err());
    private(repo.review_approvals(WORK).err().unwrap());
    assert_eq!(
        local.approval_effect(WORK, Read, "key").unwrap(),
        Some(Allow)
    );
}

#[cfg(unix)]
#[test]
fn missing_replaced_or_linked_files_in_either_store_prevent_using_the_authority() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let chat = root.path().join("chat.db");
    let authority = root.path().join("private-default.db");
    let repo = bind(&chat, &authority);
    let saved = repo.upsert_approval(WORK, Read, "key", Allow).unwrap();
    let spare = root.path().join("spare");
    for file in [&chat, &authority] {
        for suffix in ["", "-wal", "-shm"] {
            let target = file.with_extension(format!("db{suffix}"));
            let len = fs::symlink_metadata(&target).unwrap().len();
            fs::rename(&target, &spare).unwrap();
            assert!(!repo.approval_authority_matches(&authority));
            private(repo.delete_approval_by_id(saved.id).unwrap_err());
            assert!(!target.exists());
            symlink(&spare, &target).unwrap();
            private(repo.approval_effect(WORK, Read, "key").unwrap_err());
            fs::remove_file(&target).unwrap();
            // A same-size replacement must not be accepted on metadata alone.
            fs::File::create_new(&target).unwrap().set_len(len).unwrap();
            assert!(!repo.approval_authority_matches(&authority));
            private(repo.upsert_approval(WORK, Edit, "new", Allow).unwrap_err());
            fs::rename(&spare, &target).unwrap();
            assert!(repo.approval_authority_matches(&authority));
        }
    }
    fs::hard_link(&authority, &spare).unwrap();
    private(repo.list_approvals(WORK).unwrap_err());
    fs::remove_file(&spare).unwrap();
    symlink(&authority, &spare).unwrap();
    private(
        Repo::open_history(&chat)
            .unwrap()
            .with_approval_authority(&spare)
            .unwrap_err(),
    );
    assert_eq!(repo.list_approvals(WORK).unwrap(), [saved]);
}

#[cfg(unix)]
#[test]
fn replacing_the_authority_parent_inside_a_final_guard_rolls_back_directory_and_revocation() {
    let root = tempfile::tempdir().unwrap();
    let chat = root.path().join("chat.db");
    let parent = root.path().join("trusted");
    let authority = parent.join("private-default.db");
    let moved = root.path().join("moved");
    let replacement = root.path().join("replacement");
    let repo = bind(&chat, &authority);
    let incoming = Repo::open_history(replacement.join("private-default.db")).unwrap();
    let saved = repo.upsert_approval(WORK, Read, "folder", Allow).unwrap();
    let denied = incoming
        .upsert_approval(WORK, Read, "folder", Deny)
        .unwrap();
    let review = repo.review_approvals(WORK).unwrap();
    let owner = repo
        .create_session(&NewSession::new(WORK, "local"))
        .unwrap();
    let swap = || {
        fs::rename(&parent, &moved).unwrap();
        fs::rename(&replacement, &parent).unwrap();
    };
    let restore = || {
        fs::rename(&parent, &replacement).unwrap();
        fs::rename(&moved, &parent).unwrap();
    };
    private(
        repo.forget_approvals_if(WORK, &review, "read", || {
            swap();
            Some(())
        })
        .unwrap_err(),
    );
    restore();
    private(
        repo.set_manual_directory_if_current(&owner, None, None, "folder", |rules| {
            assert_eq!(rules, std::slice::from_ref(&saved));
            swap();
            true
        })
        .unwrap_err(),
    );
    restore();
    assert_eq!(repo.session_directory(owner.id, WORK).unwrap(), None);
    assert_eq!(repo.list_approvals(WORK).unwrap(), [saved]);
    assert_eq!(incoming.list_approvals(WORK).unwrap(), [denied]);
}

#[test]
#[cfg(unix)]
fn checking_authority_identity_keeps_both_sqlite_process_locks() {
    const CHILD: &str = "TRUONGCODE_TEST_APPROVAL_LOCK";
    if std::env::var_os(CHILD).is_some() {
        for name in ["chat.db", "authority.db"] {
            let peer =
                Connection::open_with_flags(name, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
            peer.busy_timeout(Duration::ZERO).unwrap();
            let error = peer.execute_batch("BEGIN IMMEDIATE").unwrap_err();
            assert_eq!(error.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
        }
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let authority = root.path().join("authority.db");
    let repo = bind(&root.path().join("chat.db"), &authority);
    let owner = repo
        .create_session(&NewSession::new(WORK, "local"))
        .unwrap();
    assert!(repo
        .set_manual_directory_if_current(&owner, None, None, "folder", |_| {
            assert!(repo.approval_authority_matches(&authority));
            let probe = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(root.path())
                .env(CHILD, "yes")
                .args([
                    "--exact",
                    "checking_authority_identity_keeps_both_sqlite_process_locks",
                ])
                .output()
                .unwrap();
            assert!(probe.status.success(), "{probe:?}");
            assert!(String::from_utf8_lossy(&probe.stdout).contains("1 passed"));
            true
        })
        .unwrap());
}

#[test]
fn directory_commit_checks_current_default_rules_under_both_writer_reservations() {
    let root = tempfile::tempdir().unwrap();
    let chat = root.path().join("chat.db");
    let authority = root.path().join("default.db");
    let local = Repo::open_history(&chat).unwrap();
    local.upsert_approval(WORK, Read, "folder", Allow).unwrap();
    let repo = bind(&chat, &authority);
    let owner = repo
        .create_session(&NewSession::new(WORK, "local"))
        .unwrap();
    let trusted = Repo::open_history(&authority).unwrap();
    let denied = trusted.upsert_approval(WORK, Read, "folder", Deny).unwrap();
    assert!(!repo
        .set_manual_directory_if_current(&owner, None, None, "folder", |rules| {
            assert_eq!(rules, std::slice::from_ref(&denied));
            false
        })
        .unwrap());
    assert_eq!(local.session_directory(owner.id, WORK).unwrap(), None);

    let current = trusted
        .upsert_approval(WORK, Read, "folder", Allow)
        .unwrap();
    let peers = [
        Connection::open(&chat).unwrap(),
        Connection::open(&authority).unwrap(),
    ];
    assert!(repo
        .set_manual_directory_if_current(&owner, None, None, "folder", |rules| {
            assert_eq!(rules, std::slice::from_ref(&current));
            for peer in &peers {
                peer.busy_timeout(Duration::ZERO).unwrap();
                let error = peer.execute_batch("BEGIN IMMEDIATE").unwrap_err();
                assert_eq!(error.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
            }
            true
        })
        .unwrap());
    assert_eq!(
        local.session_directory(owner.id, WORK).unwrap().as_deref(),
        Some("folder")
    );
    for peer in &peers {
        peer.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
    }
    assert!(!repo
        .set_manual_directory_if_current(&owner, None, None, ".", |_| panic!("stale owner"))
        .unwrap());
    assert!(trusted.get_session(owner.id).unwrap().is_none());
}
