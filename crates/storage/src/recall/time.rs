use super::*;
use crate::repository::NewSession;
use opencode_core::{Message, MessagePart, Role};

const RANGE: RecallRange = RecallRange {
    since: Some(100),
    until: Some(200),
};

fn root(db: &SqliteRepository, title: &str, created: i64, updated: i64) -> Uuid {
    let id = db
        .create_session(&NewSession::new("w", "m").with_title(title))
        .unwrap()
        .id;
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET created_at=?1, updated_at=?2 WHERE id=?3",
            params![created, updated, id.to_string()],
        )
        .unwrap();
    id
}

#[test]
fn range_membership_and_sql_agree_for_optional_inclusive_and_inverted_bounds() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 0, 0);
    let target = root(&db, "target", 1, 2);
    let times = [i64::MIN, 99, 100, 101, 200, 201, i64::MAX];
    for timestamp in times {
        db.save_message(&Message::text(
            target,
            Role::Assistant,
            "visible",
            timestamp,
        ))
        .unwrap();
    }
    for (since, until, expected) in [
        (None, None, 7),
        (Some(100), None, 5),
        (None, Some(200), 5),
        (Some(100), Some(200), 3),
        (Some(100), Some(100), 1),
        (Some(200), Some(100), 0),
    ] {
        let range = RecallRange { since, until };
        let rows = db
            .recall_matches("w", caller, target, range, 1000, false)
            .unwrap();
        assert_eq!(rows.len(), expected, "{range:?}");
        assert_eq!(
            rows.iter().map(|row| row.created_at).collect::<Vec<_>>(),
            times
                .into_iter()
                .rev()
                .filter(|&t| range.contains(t))
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn candidates_use_the_right_clock_before_applying_the_catalog_limit() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 100, 200);
    let title = root(&db, "title\0suffix", 100, 900);
    let text = root(&db, "message only", 1, 800);
    let activity = root(&db, "activity only", 1, 200);
    let summary = root(&db, "summary only", 1, 800);
    let hidden = root(&db, "private", 1, 300);
    db.save_message(&Message::text(text, Role::User, "needle", 200))
        .unwrap();
    db.save_message(&Message::new(
        summary,
        Role::Assistant,
        vec![MessagePart::compaction("summary", Uuid::new_v4())],
        100,
    ))
    .unwrap();
    for role in [Role::System, Role::Tool] {
        db.save_message(&Message::text(hidden, role, "private", 150))
            .unwrap();
    }
    db.save_message(&Message::new(
        hidden,
        Role::Assistant,
        vec![
            MessagePart::reasoning("private", None),
            MessagePart::tool_call("id", "read", serde_json::json!({"path":"private"})),
        ],
        150,
    ))
    .unwrap();
    db.save_message(&Message::text(hidden, Role::Assistant, "outside", 201))
        .unwrap();
    let mut later = Vec::new();
    for _ in 0..260 {
        later.push(root(&db, "later", 901, 1000));
    }
    let defaulted = db
        .recall_candidates("w", caller, false, RecallRange::default(), false)
        .unwrap();
    assert_eq!(defaulted.len(), 256);
    assert!(defaulted
        .iter()
        .map(|s| s.id)
        .eq(later.into_iter().rev().take(256)));
    let listed = db
        .recall_candidates("w", caller, false, RANGE, true)
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, activity);
    assert_eq!(listed[0].updated_at, 200);
    let matches = db
        .recall_candidates("w", caller, false, RANGE, false)
        .unwrap();
    assert!(matches.iter().map(|s| s.id).eq([title, summary, text]));
    assert_eq!(matches[0].title, "title\0suffix");
    assert_eq!((matches[0].created_at, matches[0].updated_at), (100, 900));
    assert!(!RANGE.contains(matches[2].created_at));
    assert!(matches.iter().all(|s| !s.subagent));
    let row = db
        .recall_matches("w", caller, summary, RANGE, 100, false)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        (row.role.as_str(), row.text.as_str(), row.created_at),
        ("summary", "summary", 100)
    );
}

#[test]
fn catalog_pages_cross_ties_without_repeating_a_shifted_or_missing_boundary() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 100, 100);
    let ids: Vec<_> = (0..513).map(|_| root(&db, "tied", 100, 100)).collect();
    let batch = |before| db.recall_batch("w", caller, false, RANGE, true, before);
    let mut before = None;
    let mut received = Vec::new();
    for (count, more) in [(256, true), (256, true), (1, false)] {
        let page = batch(before).unwrap();
        assert_eq!(page.candidates.len(), count);
        assert_eq!(page.more, more);
        let last = page.candidates.last().unwrap();
        before = Some(RecallCursor {
            id: last.id,
            updated_at: last.updated_at,
        });
        received.extend(page.candidates.iter().map(|r| r.id));
        root(&db, "newer tie", 100, 100);
    }
    assert!(received.into_iter().eq(ids.into_iter().rev()));
    assert!(batch(before).unwrap().candidates.is_empty());
    let old = before.unwrap();
    db.lock()
        .unwrap()
        .execute(
            "UPDATE sessions SET updated_at=110 WHERE id=?1",
            [old.id.to_string()],
        )
        .unwrap();
    assert!(matches!(batch(before),Err(StorageError::SessionNotFound(id)) if id==old.id));
    assert!(db.delete_session(old.id).unwrap());
    assert!(
        matches!(batch(Some(RecallCursor {id:old.id,updated_at:110})),Err(StorageError::SessionNotFound(id)) if id==old.id)
    );
}

#[test]
fn catalog_cursor_rechecks_both_sides_child_lineage_and_the_active_date_field() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 1, 1);
    let parent = root(&db, "parent", 1, 1);
    let child = db
        .create_session(&NewSession::new("w", "m").with_parent_id(parent))
        .unwrap();
    let cursor = RecallCursor {
        id: child.id,
        updated_at: child.updated_at,
    };
    let page = |caller, workers, listing| {
        db.recall_batch("w", caller, workers, RANGE, listing, Some(cursor))
    };
    db.save_message(&Message::text(child.id, Role::User, "eligible", 150))
        .unwrap();
    assert!(page(caller, true, false).is_ok());
    assert!(page(caller, true, true).is_err());
    assert!(page(caller, false, false).is_err());
    assert!(page(child.id, true, false).is_err());
    let move_to = |id: Uuid, workspace: &str| {
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET workspace_path=?2 WHERE id=?1",
                params![id.to_string(), workspace],
            )
            .unwrap();
    };
    for id in [caller, child.id, parent] {
        move_to(id, "another");
        assert!(
            matches!(page(caller,true,false),Err(StorageError::SessionNotFound(id)) if id==child.id)
        );
        move_to(id, "w");
        assert!(page(caller, true, false).is_ok());
    }
}

#[test]
fn range_dates_apply_before_scan_skip_limits_and_never_reorder_the_transcript() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 0, 1);
    let target = root(&db, "target", 2, 3);
    db.save_message(&Message::new(
        target,
        Role::User,
        (0..503).map(|i| MessagePart::text(i.to_string())).collect(),
        200,
    ))
    .unwrap();
    db.save_message(&Message::text(target, Role::Assistant, "last", 100))
        .unwrap();
    db.save_message(&Message::new(
        target,
        Role::User,
        vec![MessagePart::text("too recent"); 501],
        201,
    ))
    .unwrap();
    let hits = db
        .recall_matches("w", caller, target, RANGE, usize::MAX, false)
        .unwrap();
    assert_eq!(hits.len(), 150);
    assert_eq!((hits[0].text.as_str(), hits[0].created_at), ("last", 100));
    assert_eq!(hits[149].text, "354");
    let read = |start| {
        db.recall_view(
            "w",
            caller,
            target,
            start,
            RecallView::SearchRange(RANGE),
            false,
        )
        .unwrap()
    };
    let page = read(RecallStart::Newest { skip: 1 }).older;
    assert_eq!(page.entries.len(), 500);
    assert!(page.more);
    assert_eq!(page.entries[0].text, "502");
    let prior = read(RecallStart::Before(page.entries[499].anchor)).older;
    assert!(!prior.more);
    assert!(prior
        .entries
        .iter()
        .map(|row| row.text.as_str())
        .eq(["2", "1", "0"]));
    let page = read(RecallStart::Oldest).newer;
    assert_eq!(page.entries.len(), 500);
    assert!(page.more);
    let next = read(RecallStart::After(page.entries[499].anchor)).newer;
    assert!(!next.more);
    assert!(next
        .entries
        .iter()
        .map(|row| row.text.as_str())
        .eq(["500", "501", "502", "last"]));
    let legacy = db
        .recall_view(
            "w",
            caller,
            target,
            RecallStart::Newest { skip: 0 },
            RecallView::Search,
            false,
        )
        .unwrap();
    assert_eq!(legacy.older.entries.len(), 500);
    assert!(legacy
        .older
        .entries
        .iter()
        .all(|row| row.text == "too recent"));
}

#[test]
fn matching_obeys_byte_budget_with_embedded_nuls_and_preserves_redaction() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 1, 2);
    let target = root(&db, "target", 1, 2);
    let text = "before\0after🦀";
    db.save_message(&Message::text(
        target,
        Role::User,
        "<background-result>PRIVATE",
        150,
    ))
    .unwrap();
    db.save_message(&Message::text(target, Role::Assistant, text, 100))
        .unwrap();
    let read = |budget| {
        db.recall_matches("w", caller, target, RANGE, budget, false)
            .unwrap()
    };
    assert!(read(text.len() - 1).is_empty());
    let exact = read(text.len());
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].text, text);
    let both = read(usize::MAX);
    assert_eq!(both[1].text, "[background tool result omitted]");
}

#[test]
fn search_checks_the_range_on_every_anchor_and_never_loads_excluded_text() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 1, 2);
    let target = root(&db, "target", 1, 2);
    let expired = Message::text(target, Role::Assistant, "expired", 99);
    let current = Message::text(target, Role::Assistant, "focus", 180);
    for message in [
        Message::text(target, Role::User, "first", 200),
        expired.clone(),
        current.clone(),
        Message::text(target, Role::User, "future", 201),
        Message::text(target, Role::User, "last", 100),
    ] {
        db.save_message(&message).unwrap();
    }
    let all = db.recall_entries("w", caller, target, 0, 5, 1000).unwrap();
    let focus = all[2].anchor;
    // A projection that decodes before checking message time will fail on
    // this row. It is never eligible, even when supplied as an anchor.
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET payload_json='not json' WHERE message_id=?1",
            [expired.id.to_string()],
        )
        .unwrap();
    let read = |start| {
        db.recall_view(
            "w",
            caller,
            target,
            start,
            RecallView::SearchRange(RANGE),
            false,
        )
    };
    for excluded in [all[1].anchor, all[3].anchor] {
        for start in [
            RecallStart::Around(excluded),
            RecallStart::Before(excluded),
            RecallStart::After(excluded),
        ] {
            assert!(matches!(read(start), Err(StorageError::SessionNotFound(id)) if id == target));
        }
    }
    let window = read(RecallStart::Around(focus)).unwrap();
    assert_eq!(window.focus.unwrap().created_at, 180);
    assert_eq!(window.older.entries.len(), 1);
    assert_eq!(window.older.entries[0].text, "first");
    assert_eq!(window.newer.entries.len(), 1);
    assert_eq!(window.newer.entries[0].text, "last");
    assert!(!window.older.more && !window.newer.more);
    db.save_message(&current).unwrap();
    assert!(read(RecallStart::Around(focus)).is_err());
}

#[test]
fn range_search_reauthorizes_caller_target_and_parent_after_candidate_selection() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 1, 2);
    let parent = root(&db, "parent", 1, 2);
    let create = |workspace: &str, owner| {
        db.create_session(&NewSession::new(workspace, "m").with_parent_id(owner))
            .unwrap()
            .id
    };
    let child = create("w", parent);
    let grandchild = create("w", child);
    let foreign = db
        .create_session(&NewSession::new("other", "m"))
        .unwrap()
        .id;
    let mismatch = create("w", foreign);
    for id in [caller, child, grandchild, foreign, mismatch] {
        db.save_message(&Message::text(
            id,
            Role::Assistant,
            "visible only in scope",
            100,
        ))
        .unwrap();
    }
    let candidates = |who, children| {
        db.recall_candidates("w", who, children, RANGE, false)
            .unwrap()
    };
    let rows = |who, id, children| {
        db.recall_matches("w", who, id, RANGE, 4096, children)
            .unwrap()
    };
    assert!(candidates(caller, false).is_empty());
    let initial = candidates(caller, true);
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].id, child);
    assert!(initial[0].subagent);
    assert!(candidates(child, true).is_empty());
    assert!(rows(caller, child, false).is_empty());
    assert!(rows(child, caller, true).is_empty());
    for blocked in [caller, grandchild, foreign, mismatch] {
        assert!(rows(caller, blocked, true).is_empty());
    }
    let anchor = rows(caller, child, true)[0].anchor;
    let anchored = |children| {
        db.recall_view(
            "w",
            caller,
            child,
            RecallStart::Around(anchor),
            RecallView::SearchRange(RANGE),
            children,
        )
    };
    assert!(anchored(true).is_ok());
    assert!(anchored(false).is_err());
    let move_only = |id: Uuid, workspace: &str| {
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET workspace_path=?1 WHERE id=?2",
                params![workspace, id.to_string()],
            )
            .unwrap();
    };
    for changed in [caller, child, parent] {
        move_only(changed, "other");
        assert!(candidates(caller, true).is_empty());
        assert!(rows(caller, child, true).is_empty());
        assert!(anchored(true).is_err());
        move_only(changed, "w");
        assert!(anchored(true).is_ok());
    }
    db.lock()
        .unwrap()
        .execute(
            "UPDATE message_parts SET payload_json='not json' WHERE message_id IN
         (SELECT id FROM messages WHERE session_id=?1)",
            [child.to_string()],
        )
        .unwrap();
    assert_eq!(
        candidates(caller, true).len(),
        1,
        "membership reads no payload"
    );
    move_only(caller, "other");
    assert!(rows(caller, child, true).is_empty());
    assert!(anchored(true).is_err());
}

#[test]
fn filtered_recall_keeps_largest_read_and_payload_limits() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 0, 0);
    let target = root(&db, &"t".repeat(16385), 100, 200);
    let catalog = db
        .recall_candidates("w", caller, false, RANGE, true)
        .unwrap();
    assert_eq!(catalog[0].title, "[oversized title omitted]");
    let size = 240_000;
    let mut parts = vec![MessagePart::text("a".repeat(size)); 19];
    parts.push(MessagePart::text("b".repeat(262145)));
    db.save_message(&Message::new(target, Role::Assistant, parts, 150))
        .unwrap();
    let rows = db
        .recall_matches("w", caller, target, RANGE, usize::MAX, false)
        .unwrap();
    assert_eq!(rows[0].text, "[oversized message omitted]");
    let bytes: usize = rows.iter().map(|row| row.text.len()).sum();
    assert!(bytes <= READ_BUDGET && bytes + size > READ_BUDGET);
}

#[test]
fn deep_cursor_seeks_past_newer_sessions_and_timestamp_ties() {
    use rusqlite::StatementStatus;
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 0, 0);
    let oldest = root(&db, "oldest", 100, 100);
    let tied = root(&db, "last in tie", 150, 150);
    let boundary = root(&db, "boundary", 150, 150);
    db.lock()
        .unwrap()
        .execute_batch(
            "WITH RECURSIVE fixture(i) AS (
             SELECT 1 UNION ALL SELECT i+1 FROM fixture WHERE i<16384
         )
         INSERT INTO sessions(id, workspace_path, title, model_id, created_at, updated_at)
         SELECT printf('00000000-0000-0000-0000-%012d',i),
                'w','newer','m',200,CASE WHEN i%2=0 THEN 150 ELSE 200 END FROM fixture;",
        )
        .unwrap();
    let page = db
        .recall_batch(
            "w",
            caller,
            false,
            RANGE,
            true,
            Some(RecallCursor {
                id: boundary,
                updated_at: 150,
            }),
        )
        .unwrap();
    assert!(!page.more);
    assert!(page.candidates.iter().map(|row| row.id).eq([tied, oldest]));
    let conn = db.lock().unwrap();
    for window in [SAME_TIME, OLDER] {
        let statement = conn
            .prepare_cached(&candidate_sql(ACTIVITY_FROM, window))
            .unwrap();
        assert_eq!(statement.get_status(StatementStatus::Run), 1);
        assert_eq!(statement.get_status(StatementStatus::Sort), 0);
        let steps = statement.get_status(StatementStatus::VmStep);
        assert!(steps < 2_000, "{window} used {steps} VM steps");
    }
}

#[test]
fn fill_across_the_time_boundary_and_probe_for_one_more_without_duplicate_sessions() {
    for ties in [0, 1, 255, 256] {
        let db = SqliteRepository::open_in_memory().unwrap();
        let caller = root(&db, "caller", 0, 0);
        let extra = root(&db, "more", 1, 100);
        let mut expected = Vec::new();
        for index in 0..256 {
            let updated = if index < 256 - ties { 110 } else { 150 };
            expected.push(root(&db, "match", 1, updated));
        }
        expected.reverse();
        let id = root(&db, "boundary", 1, 150);
        let before = Some(RecallCursor {
            id,
            updated_at: 150,
        });
        root(&db, "newer", 1, 150);
        root(&db, "outside", 1, 99);
        let load = || {
            db.recall_batch("w", caller, false, RANGE, true, before)
                .unwrap()
        };
        for more in [true, false] {
            let page = load();
            assert_eq!(page.more, more, "{ties} ties");
            assert!(page
                .candidates
                .iter()
                .map(|s| s.id)
                .eq(expected.iter().copied()));
            if more {
                assert!(db.delete_session(extra).unwrap());
            }
        }
    }
}

#[test]
fn continuation_search_uses_message_date_even_when_activity_is_outside_the_range() {
    let db = SqliteRepository::open_in_memory().unwrap();
    let caller = root(&db, "caller", 0, 0);
    let older = root(&db, "older", 1, 1);
    let tied = root(&db, "tied", 2, 2);
    let id = root(&db, "boundary", 100, 900);
    for (target, at) in [(older, 80), (tied, 900)] {
        db.save_message(&Message::text(target, Role::Assistant, "match", 150))
            .unwrap();
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET updated_at=?1 WHERE id=?2",
                params![at, target.to_string()],
            )
            .unwrap();
    }
    root(&db, "ineligible", 0, 900);
    let page = db
        .recall_batch(
            "w",
            caller,
            false,
            RANGE,
            false,
            Some(RecallCursor {
                id,
                updated_at: 900,
            }),
        )
        .unwrap();
    assert!(!page.more);
    assert!(page.candidates.iter().map(|s| s.id).eq([tied, older]));
}
