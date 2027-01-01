//! Independent forks and worker sessions have different ownership rules.
use opencode_core::{now_millis, Message, MessagePart, Role};
use opencode_storage::{
    fork_origin::{
        read_named_session_lineage, read_session_lineage, ForkBoundary, ForkCopy, ForkOrigin,
    },
    repository::{NewSession, SessionRecord, SqliteRepository, StorageError},
};
use rusqlite::{Connection, OpenFlags};
use uuid::Uuid;

const HERE: &str = "/one";
const OTHER: &str = "/two";

fn source(repo: &SqliteRepository, parent: Option<Uuid>) -> (SessionRecord, [Uuid; 3]) {
    let mut new = NewSession::new(HERE, "demo").with_title("private source");
    if let Some(id) = parent {
        new = new.with_parent_id(id);
    }
    let session = repo.create_session(&new).unwrap();
    let ids = [Role::User, Role::Assistant, Role::User].map(|role| {
        let message = Message::new(
            session.id,
            role,
            vec![MessagePart::text("private message")],
            now_millis(),
        );
        repo.append_message(&message).unwrap();
        message.id
    });
    (repo.get_session(session.id).unwrap().unwrap(), ids)
}

#[test]
fn all_fork_paths_persist_the_original_before_or_through_boundary() {
    use ForkBoundary::{Before, Through};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("db.sqlite");
    let db = SqliteRepository::open(&path).unwrap();
    let (src, [first, reply, last]) = source(&db, None);
    let (review, _) = db.review_fork(&src, None).unwrap();
    let full = Through { message_id: last };
    let prefix = Through { message_id: reply };
    let forks = [
        (
            db.fork_session_from_message(src.id, first, "local")
                .unwrap(),
            prefix,
            2,
        ),
        (
            db.fork_session_copy_through(&src, reply, "partial", None, false)
                .unwrap(),
            prefix,
            2,
        ),
        (
            db.fork_session_copy(&src, "desktop", None, false).unwrap(),
            full,
            3,
        ),
        (
            db.fork_session_for_run(&src, NewSession::new(HERE, "other"), None, None)
                .unwrap(),
            full,
            3,
        ),
        (
            db.fork_session_copy_before(&review, Some(first), "before first")
                .unwrap()
                .0,
            Before { message_id: first },
            0,
        ),
        (
            db.fork_session_copy_before(&review, Some(last), "before final")
                .unwrap()
                .0,
            Before { message_id: last },
            2,
        ),
        (
            db.fork_session_copy_before(&review, None, "review")
                .unwrap()
                .0,
            full,
            3,
        ),
    ];
    drop(db);
    let db = SqliteRepository::open(&path).unwrap();
    let map = db.workspace_fork_origins(HERE).unwrap();
    assert_eq!(map.len(), forks.len());
    let src_links = db.session_lineage(src.id, HERE).unwrap().unwrap();
    assert_eq!(src_links.origin, None);
    assert_eq!(src_links.forks.len(), forks.len());
    for (fork, boundary, copied_messages) in forks {
        let id = fork.session.id;
        assert_eq!(fork.session.parent_id, None);
        assert_eq!(fork.message_ids.len() as u64, copied_messages);
        assert_eq!(
            db.has_inherited_history(&fork.session).unwrap(),
            copied_messages > 0
        );
        assert!(fork
            .message_ids
            .iter()
            .all(|id| ![first, reply, last].contains(id)));
        let origin = ForkOrigin {
            session_id: src.id,
            boundary,
            copied_messages,
        };
        assert_eq!(db.session_fork_origin(id, HERE).unwrap(), Some(origin));
        assert_eq!(map[&id], origin);
        assert!(src_links.forks.contains(&ForkCopy {
            session_id: id,
            boundary,
            copied_messages
        }));
        let local = read_session_lineage(&path, id, HERE).unwrap().unwrap();
        assert_eq!(local.origin, Some(origin));
        assert!(local.forks.is_empty());
    }
    // Rewinding the source changes neither the recorded cut nor the fork.
    let plan = db.plan_rewind_to_message(src.id, first).unwrap();
    db.apply_rewind(&plan).unwrap();
    assert!(db.load_messages(src.id).unwrap().is_empty());
    assert_eq!(db.workspace_fork_origins(HERE).unwrap(), map);
}

#[test]
fn inherited_context_is_bound_to_the_current_root_and_retained_prefix() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let (src, _) = source(&db, None);
    let (worker, _) = source(&db, Some(src.id));
    assert!(!db.has_inherited_history(&src).unwrap());
    assert!(!db.has_inherited_history(&worker).unwrap());
    let fork = db
        .fork_session_copy(&worker, "independent", None, false)
        .unwrap();
    let copy = &fork.session;
    assert!(db.has_inherited_history(copy).unwrap());
    let mut stale = copy.clone();
    stale.parent_id = Some(src.id);
    assert!(!db.has_inherited_history(&stale).unwrap());
    stale.parent_id = None;
    stale.created_at += 1;
    assert!(!db.has_inherited_history(&stale).unwrap());
    db.move_session_to_workspace(copy.id, OTHER).unwrap();
    assert!(!db.has_inherited_history(copy).unwrap());
    let moved = db.get_session(copy.id).unwrap().unwrap();
    assert!(db.has_inherited_history(&moved).unwrap());
    db.delete_workspace_session_tree(src.id, HERE).unwrap();
    assert!(db.has_inherited_history(&moved).unwrap());

    let new = Message::text(moved.id, Role::User, "independent turn", now_millis());
    db.append_message(&new).unwrap();
    assert!(db.has_inherited_history(&moved).unwrap());
    let plan = db
        .plan_rewind_to_message(moved.id, fork.message_ids[0])
        .unwrap();
    db.apply_rewind(&plan).unwrap();
    assert!(!db.has_inherited_history(&moved).unwrap());
    db.append_message(&Message::text(
        moved.id,
        Role::User,
        "start fresh",
        now_millis(),
    ))
    .unwrap();
    assert!(!db.has_inherited_history(&moved).unwrap());
}

#[test]
fn moved_or_deleted_links_never_reveal_foreign_ids_or_own_other_chats() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let (src, _) = source(&db, None);
    let fork = db.fork_session_copy(&src, "copy", None, false).unwrap();
    let leaf = db
        .fork_session_copy(&fork.session, "leaf", None, false)
        .unwrap()
        .session
        .id;
    let middle = fork.session.id;
    let (child, ids) = source(&db, Some(src.id));
    let child_copy = db
        .fork_session_copy(&child, "detached", None, false)
        .unwrap();
    let child_partial = db
        .fork_session_from_message(child.id, ids[0], "detached partial")
        .unwrap();
    assert_eq!(db.session_lineage(child.id, HERE).unwrap(), None);
    for copy in [child_copy, child_partial] {
        assert!(copy.session.parent_id.is_none());
        assert_eq!(db.session_fork_origin(copy.session.id, HERE).unwrap(), None);
    }
    let links = db.session_lineage(middle, HERE).unwrap().unwrap();
    assert_eq!(links.origin.unwrap().session_id, src.id);
    assert_eq!(links.forks.len(), 1);
    assert_eq!(links.forks[0].session_id, leaf);
    assert!(matches!(
        db.workspace_fork_origins(" "),
        Err(StorageError::InvalidWorkspacePath)
    ));
    assert!(matches!(
        db.session_lineage(src.id, ""),
        Err(StorageError::InvalidWorkspacePath)
    ));
    db.move_session_to_workspace(middle, OTHER).unwrap();
    assert!(db.workspace_fork_origins(HERE).unwrap().is_empty());
    assert!(db.workspace_fork_origins(OTHER).unwrap().is_empty());
    assert!(db.session_lineage(middle, HERE).unwrap().is_none());
    for (id, root) in [(middle, OTHER), (src.id, HERE), (leaf, HERE)] {
        assert_eq!(db.session_fork_origin(id, root).unwrap(), None);
        let view = db.session_lineage(id, root).unwrap().unwrap();
        assert!(view.origin.is_none() && view.forks.is_empty());
    }
    db.move_session_to_workspace(middle, HERE).unwrap();
    assert_eq!(db.session_lineage(middle, HERE).unwrap(), Some(links));
    assert_eq!(
        db.delete_workspace_session_tree(src.id, HERE).unwrap(),
        Some(2)
    );
    assert!(db.session_fork_origin(middle, HERE).unwrap().is_none());
    assert_eq!(db.load_messages(middle).unwrap().len(), 3);
    assert_eq!(
        db.session_fork_origin(leaf, HERE)
            .unwrap()
            .unwrap()
            .session_id,
        middle
    );
    db.delete_session(leaf).unwrap();
    assert!(db
        .session_lineage(middle, HERE)
        .unwrap()
        .unwrap()
        .forks
        .is_empty());
}

#[test]
fn intentional_empty_forks_are_protected_from_racing_automatic_cleanup() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let src = db
        .create_session(&NewSession::new(HERE, "demo").with_title("Untitled"))
        .unwrap();
    let candidates = db.empty_session_candidates().unwrap();
    assert_eq!(candidates, [(src.id, "Untitled".into())]);
    let copy = db.fork_session_copy(&src, "", None, false).unwrap().session;
    assert_eq!(
        db.session_fork_origin(copy.id, HERE).unwrap(),
        Some(ForkOrigin {
            session_id: src.id,
            boundary: ForkBoundary::Empty,
            copied_messages: 0
        })
    );
    assert!(db.empty_session_candidates().unwrap().is_empty());
    assert!(!db.prune_empty_session(src.id, &src.title).unwrap());
    assert!(!db.prune_empty_session(copy.id, "").unwrap());
    assert!(db.delete_session(copy.id).unwrap());
    assert_eq!(db.empty_session_candidates().unwrap(), candidates);
}

#[test]
fn legacy_and_read_only_stores_need_no_backfill_or_transcript_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.sqlite");
    assert!(read_session_lineage(&path, Uuid::new_v4(), HERE)
        .unwrap()
        .is_none());
    assert!(!path.exists());
    let db = SqliteRepository::open(&path).unwrap();
    let (src, _) = source(&db, None);
    let copy = db
        .fork_session_copy(&src, "private source (fork #1)", None, false)
        .unwrap();
    drop(db);
    let raw = Connection::open(&path).unwrap();
    raw.execute_batch("UPDATE message_parts SET payload_json = 'invalid JSON';")
        .unwrap();
    let id = copy.session.id;
    let links = read_session_lineage(&path, id, HERE).unwrap().unwrap();
    assert_eq!(links.origin.unwrap().session_id, src.id);
    raw.execute_batch("DROP TABLE session_fork_origins;")
        .unwrap();
    let readonly = SqliteRepository::from_connection(
        Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(),
    )
    .unwrap();
    assert!(readonly.workspace_fork_origins(HERE).unwrap().is_empty());
    assert_eq!(readonly.session_fork_origin(id, HERE).unwrap(), None);
    assert!(readonly.empty_session_candidates().unwrap().is_empty());
    let old = read_session_lineage(&path, id, HERE).unwrap().unwrap();
    assert!(old.origin.is_none() && old.forks.is_empty());
    assert!(!raw.table_exists(None, "session_fork_origins").unwrap());
    let reopened = SqliteRepository::open(&path).unwrap();
    // Read the live schema, not a column cache from before the DDL.
    assert_eq!(
        raw.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='session_fork_origins'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert!(raw.table_exists(None, "session_fork_origins").unwrap());
    assert_eq!(reopened.session_lineage(id, HERE).unwrap(), Some(old));
    let fresh = reopened
        .create_session(&NewSession::new(HERE, "demo"))
        .unwrap();
    let copy = reopened.fork_session_copy(&fresh, "", None, false).unwrap();
    let observed = readonly.workspace_fork_origins(HERE).unwrap();
    assert_eq!(observed.len(), 1);
    assert_eq!(observed[&copy.session.id].session_id, fresh.id);
    assert!(readonly.empty_session_candidates().unwrap().is_empty());
}

#[test]
fn a_failure_writing_either_the_link_or_the_copy_rolls_back_both() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("forks.sqlite");
    let db = SqliteRepository::open(&path).unwrap();
    let (src, _) = source(&db, None);
    let messages = db.load_messages(src.id).unwrap();
    let raw = Connection::open(&path).unwrap();
    for (target, action) in [
        ("session_fork_origins", "RAISE(IGNORE)"),
        ("session_fork_origins", "RAISE(ABORT,'denied')"),
        ("message_parts", "RAISE(ABORT,'denied')"),
        ("session_agents", "RAISE(ABORT,'denied')"),
    ] {
        raw.execute_batch(&format!(
            "CREATE TRIGGER fail BEFORE INSERT ON {target}
            BEGIN SELECT {action}; END;"
        ))
        .unwrap();
        let result =
            db.fork_session_for_run(&src, NewSession::new(HERE, "demo"), None, Some("guide"));
        assert!(result.is_err(), "{target}");
        raw.execute_batch("DROP TRIGGER fail").unwrap();
        assert_eq!(db.list_sessions().unwrap(), std::slice::from_ref(&src));
        assert_eq!(db.load_messages(src.id).unwrap(), messages);
        let count: i64 = raw
            .query_row("SELECT COUNT(*) FROM session_fork_origins", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
}

#[test]
fn named_lineage_uses_one_local_snapshot_and_never_reads_transcript_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lineage.db");
    let name = "ses_root".parse().unwrap();
    let lookup = |workspace: &str| read_named_session_lineage(&path, &name, workspace).unwrap();
    assert!(lookup(HERE).is_none() && !path.exists());
    let db = SqliteRepository::open(&path).unwrap();
    let src = db
        .create_named_session(&NewSession::new(HERE, "model"), None, &name)
        .unwrap();
    db.append_message(&Message::text(src.id, Role::User, "private", now_millis()))
        .unwrap();
    let source = db.get_session(src.id).unwrap().unwrap();
    let child = db
        .create_session(&NewSession::new(HERE, "model").with_parent_id(src.id))
        .unwrap();
    let fork = db
        .fork_session_copy(&source, "private title", None, false)
        .unwrap()
        .session;
    db.set_session_archived(src.id, true).unwrap();
    let raw = Connection::open(&path).unwrap();
    raw.execute("UPDATE message_parts SET payload_json='invalid JSON'", [])
        .unwrap();
    let result = lookup(HERE).unwrap();
    assert_eq!(result.session_id, src.id);
    assert_eq!(result.forks.len(), 1);
    assert_eq!(result.forks[0].session_id, fork.id);
    assert!(lookup(OTHER).is_none());
    assert_eq!(
        result,
        read_session_lineage(&path, src.id, HERE).unwrap().unwrap()
    );
    raw.execute(
        "UPDATE session_names SET session_id=?1",
        [child.id.to_string()],
    )
    .unwrap();
    assert!(lookup(HERE).is_none());
    raw.execute_batch("PRAGMA foreign_keys=OFF; UPDATE session_names SET session_id='invalid';")
        .unwrap();
    assert!(lookup(HERE).is_none());
    raw.execute_batch("DROP TABLE session_names").unwrap();
    assert!(lookup(HERE).is_none());
    assert!(!raw.table_exists(None, "session_names").unwrap());
    assert_eq!(
        result,
        read_session_lineage(&path, src.id, HERE).unwrap().unwrap()
    );
}

#[test]
fn prompt_cache_group_uses_only_the_immediate_local_source_or_worker_parent() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let (root, _) = source(&db, None);
    let (other, _) = source(&db, None);
    let copy = db
        .fork_session_copy(&root, "copy", None, false)
        .unwrap()
        .session;
    let leaf = db
        .fork_session_copy(&copy, "leaf", None, false)
        .unwrap()
        .session;
    let (child, _) = source(&db, Some(copy.id));
    let (worker, _) = source(&db, Some(child.id));
    for (id, owner) in [
        (root.id, root.id),
        (other.id, other.id),
        (copy.id, root.id),
        (leaf.id, copy.id),
        (child.id, copy.id),
        (worker.id, child.id),
    ] {
        assert_eq!(db.prompt_cache_group(id, HERE), Some(owner));
        assert_eq!(db.prompt_cache_group(id, OTHER), None);
        assert_eq!(db.prompt_cache_group(id, " "), None);
    }
    assert_eq!(db.prompt_cache_group(Uuid::nil(), HERE), None);
    assert_eq!(db.prompt_cache_group(Uuid::new_v4(), HERE), None);
    db.move_session_to_workspace(root.id, OTHER).unwrap();
    assert_eq!(db.prompt_cache_group(copy.id, HERE), Some(copy.id));
    assert_eq!(db.prompt_cache_group(root.id, HERE), None);
    assert_eq!(db.prompt_cache_group(root.id, OTHER), Some(root.id));
    db.move_session_to_workspace(root.id, HERE).unwrap();
    assert_eq!(db.prompt_cache_group(copy.id, HERE), Some(root.id));
    db.delete_workspace_session_tree(root.id, HERE).unwrap();
    assert_eq!(db.prompt_cache_group(copy.id, HERE), Some(copy.id));
    assert_eq!(db.prompt_cache_group(leaf.id, HERE), Some(copy.id));
}

#[test]
fn prompt_cache_group_refuses_missing_and_invalid_worker_owners() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.db");
    let db = SqliteRepository::open(&path).unwrap();
    let (root, _) = source(&db, None);
    let (child, _) = source(&db, Some(root.id));
    let sql = Connection::open(&path).unwrap();
    sql.execute(
        "UPDATE sessions SET workspace_path=?1 WHERE id=?2",
        [OTHER, &root.id.to_string()],
    )
    .unwrap();
    assert_eq!(db.prompt_cache_group(child.id, HERE), None);
    sql.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    for value in [
        child.id.to_string(),
        Uuid::new_v4().to_string(),
        "invalid".into(),
    ] {
        sql.execute(
            "UPDATE sessions SET parent_id=?1 WHERE id=?2",
            [value, child.id.to_string()],
        )
        .unwrap();
        assert_eq!(db.prompt_cache_group(child.id, HERE), None);
    }
}
