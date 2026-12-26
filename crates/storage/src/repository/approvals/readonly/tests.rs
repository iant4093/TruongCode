use super::*;
use opencode_core::{
    PermissionAction::Shell,
    PermissionEffect::{Allow, Deny},
};
use tempfile::TempDir;

const PROJECT: &str = "/project";
const PATTERN: &str = r"list \[safe\]";

#[test]
fn mcp_replacement_detects_namespace_rules_in_other_projects_without_creating_files() {
    use PermissionAction::{Mcp, Read};
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("approvals.db");
    let check = || ReadOnlyApprovals::has_mcp_allow(&path, "reports").unwrap();
    assert!(!check() && !path.exists());
    let repo = seed(&path);
    repo.upsert_approval(PROJECT, Mcp, "reports_*", Deny)
        .unwrap();
    repo.upsert_approval(PROJECT, Mcp, "reports2_*", Allow)
        .unwrap();
    assert!(!check());
    for (action, pattern) in [
        (Mcp, "reports_tool"),
        (Mcp, "reports_*"),
        (Mcp, "reports_2_call"),
        (Mcp, "re?orts_*"),
        (Mcp, "{reports,other}_show"),
        (Mcp, "mcp events: reports"),
        (Mcp, "mcp poll: reports:stream:*"),
        (Mcp, "mcp subscribe: reports:*"),
        (Mcp, "mcp unsubscribe: reports:doc"),
        (Mcp, "mcp header retry: reports_row"),
        (Read, "mcp resources: reports"),
        (Read, "mcp resource: reports:doc"),
        (Read, "*"),
    ] {
        repo.upsert_approval("/other", action, pattern, Allow)
            .unwrap();
        assert!(check(), "{pattern}");
        repo.delete_approval("/other", action, pattern).unwrap();
    }
    assert!(!check());
    drop(repo);
    assert!(!check());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn mcp_replacement_refuses_invalid_or_partial_approval_data_with_a_generic_message() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("approvals.db");
    let check = || {
        let reason = ReadOnlyApprovals::has_mcp_allow(&path, "reports")
            .unwrap_err()
            .to_string();
        assert!(!reason.contains("secret") && !reason.contains("approvals.db"));
    };
    fs::write(&path, "secret malformed").unwrap();
    check();
    fs::remove_file(&path).unwrap();
    let repo = seed(&path);
    repo.upsert_approval("/secret", PermissionAction::Mcp, "other_[", Allow)
        .unwrap();
    check();
    assert!(repo
        .delete_approval("/secret", PermissionAction::Mcp, "other_[")
        .unwrap());
    repo.upsert_approval("/secret", Shell, &"x".repeat(8193), Allow)
        .unwrap();
    check();
    repo.lock().unwrap().execute_batch("DELETE FROM permission_approvals;
        WITH RECURSIVE n(v) AS (VALUES(1) UNION ALL SELECT v+1 FROM n WHERE v<16385)
        INSERT INTO permission_approvals SELECT printf('00000000-0000-4000-8000-%012d',v), '/secret', 'mcp', 'other_'||v, 'allow', v FROM n;").unwrap();
    check();
}

fn open(path: &Path) -> (ReadOnlyApprovals, Vec<ApprovalRecord>) {
    ReadOnlyApprovals::open(path, PROJECT).unwrap()
}

fn seed(path: &Path) -> SqliteRepository {
    let repo = SqliteRepository::open(path).unwrap();
    repo.upsert_approval(PROJECT, Shell, "*", Deny).unwrap();
    repo.upsert_approval(PROJECT, Shell, PATTERN, Allow)
        .unwrap();
    repo.upsert_approval("/elsewhere", Shell, PATTERN, Deny)
        .unwrap();
    repo
}

#[test]
fn absent_approval_database_stays_absent_and_appearing_data_is_not_inherited() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("missing/history.db");
    let (source, rows) = open(&path);
    assert!(rows.is_empty());
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), None);
    assert!(!path.parent().unwrap().exists());
    drop(seed(&path));
    assert!(source.effect(Shell, PATTERN).is_err());
    assert!(ReadOnlyApprovals::open(&path, " ").is_err());
}

#[test]
fn closed_database_is_read_without_sidecars_or_uri_injection() {
    let dir = TempDir::new().unwrap();
    #[cfg(unix)]
    let path = dir.path().join("my #1?mode=rwc&vfs=x%2f.db");
    #[cfg(not(unix))]
    let path = dir.path().join("my #1%2f.db");
    let repo = seed(&path);
    let expected = repo.list_approvals(PROJECT).unwrap();
    drop(repo);
    let bytes = fs::read(&path).unwrap();
    let (source, rows) = open(&path);
    assert_eq!(rows, expected);
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Allow));
    assert_eq!(source.effect(Shell, "list [safe]").unwrap(), None);
    assert_eq!(source.effect(Shell, "*").unwrap(), Some(Deny));
    assert_eq!(bytes, fs::read(&path).unwrap());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn existing_wal_rules_recheck_updates_and_deletions_between_reads() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("data.db");
    let writer = seed(&path);
    let wal = dir.path().join("data.db-wal");
    assert!(wal.is_file());
    let (source, rows) = open(&path);
    assert_eq!(rows, writer.list_approvals(PROJECT).unwrap());
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Allow));
    writer
        .upsert_approval(PROJECT, Shell, PATTERN, Deny)
        .unwrap();
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Deny));
    assert!(writer.delete_approval(PROJECT, Shell, PATTERN).unwrap());
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), None);
    drop(writer);
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), None);
}

#[test]
fn closed_reader_observes_new_wal_then_new_checkpoint() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("data.db");
    drop(seed(&path));
    let (source, _) = open(&path);
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Allow));
    let writer = SqliteRepository::open(&path).unwrap();
    writer
        .upsert_approval(PROJECT, Shell, PATTERN, Deny)
        .unwrap();
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Deny));
    drop(writer);
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Deny));
}

#[test]
fn missing_or_replaced_database_or_directory_cannot_inherit_grants() {
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("active");
    let path = folder.join("data.db");
    drop(seed(&path));
    let (source, _) = open(&path);
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Allow));
    let renamed = dir.path().join("moved");
    // Windows refuses to move a directory containing a pinned child.
    // Move that child separately while keeping both original handles live.
    // The replacement parent must fail even with the original database.
    let parked = dir.path().join("parked.db");
    if cfg!(windows) {
        fs::rename(&path, &parked).unwrap();
        assert!(source.effect(Shell, PATTERN).is_err());
    }
    fs::rename(&folder, &renamed).unwrap();
    assert!(source.effect(Shell, PATTERN).is_err());
    fs::create_dir(&folder).unwrap();
    assert!(source.effect(Shell, PATTERN).is_err());
    let original = if cfg!(windows) {
        parked
    } else {
        renamed.join("data.db")
    };
    fs::rename(original, &path).unwrap();
    assert!(source.effect(Shell, PATTERN).is_err());
    let (source, _) = open(&path);
    assert_eq!(source.effect(Shell, PATTERN).unwrap(), Some(Allow));
    let other = folder.join("copy.db");
    fs::rename(&path, &other).unwrap();
    assert!(source.effect(Shell, PATTERN).is_err());
    fs::copy(&other, &path).unwrap();
    assert!(source.effect(Shell, PATTERN).is_err());
}

#[test]
fn corrupt_rows_unsupported_schemas_and_incomplete_journals_fail_closed() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("data.db");
    let repo = seed(&path);
    repo.lock()
        .unwrap()
        .execute(
            "UPDATE permission_approvals SET effect='private-malformed-effect'",
            [],
        )
        .unwrap();
    drop(repo);
    let err = ReadOnlyApprovals::open(&path, PROJECT)
        .err()
        .unwrap()
        .to_string();
    assert!(!err.contains("private"));
    let path = dir.path().join("unknown.db");
    let sql = Connection::open(&path).unwrap();
    sql.execute_batch("PRAGMA user_version = 234").unwrap();
    drop(sql);
    let before = fs::read(&path).unwrap();
    assert!(ReadOnlyApprovals::open(&path, PROJECT).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    let corrupt = dir.path().join("corrupt.db");
    fs::write(&corrupt, b"not a database").unwrap();
    assert!(ReadOnlyApprovals::open(&corrupt, PROJECT).is_err());
    for suffix in ["-journal", "-shm", "-wal"] {
        let path = dir.path().join(format!("{suffix}.db"));
        drop(seed(&path));
        let (source, _) = open(&path);
        fs::write(dir.path().join(format!("{suffix}.db{suffix}")), b"partial").unwrap();
        assert!(ReadOnlyApprovals::open(&path, PROJECT).is_err());
        assert!(source.effect(Shell, PATTERN).is_err());
    }
}

#[cfg(unix)]
#[test]
fn reject_linked_directories_leaf_files_and_journal_files() {
    use std::os::unix::fs::symlink;
    let dir = TempDir::new().unwrap();
    let real = dir.path().join("real");
    let path = real.join("data.db");
    drop(seed(&path));
    let linked = dir.path().join("linked");
    symlink(&real, &linked).unwrap();
    assert!(ReadOnlyApprovals::open(&linked.join("data.db"), PROJECT).is_err());
    let leaf = real.join("link");
    symlink(&path, &leaf).unwrap();
    assert!(ReadOnlyApprovals::open(&leaf, PROJECT).is_err());
    let dangling = real.join("unavailable");
    symlink("missing", &dangling).unwrap();
    assert!(ReadOnlyApprovals::open(&dangling, PROJECT).is_err());
    let (source, _) = open(&path);
    symlink("other", real.join("data.db-wal")).unwrap();
    assert!(source.effect(Shell, PATTERN).is_err());
    let extra = dir.path().join("hard_link");
    fs::hard_link(&path, &extra).unwrap();
    assert!(ReadOnlyApprovals::open(&extra, PROJECT).is_err());
}
