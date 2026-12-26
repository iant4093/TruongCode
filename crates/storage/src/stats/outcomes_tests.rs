use super::ToolCounts;
use crate::{
    repository::{NewSession, SqliteRepository},
    stats::{read_stats, StatsScan},
};
use opencode_core::{Message, MessagePart, Role};
use rusqlite::Connection;
use serde_json::json;
use uuid::Uuid;

fn call(id: &str, name: &str) -> MessagePart {
    MessagePart::tool_call(id, name, json!({"input":"private-argument"}))
}

fn result(id: &str, name: &str, failed: bool) -> MessagePart {
    MessagePart::tool_result(id, name, "private-result", failed, false)
}

fn append(
    db: &SqliteRepository,
    session: Uuid,
    role: Role,
    parts: Vec<MessagePart>,
    time: i64,
) -> Uuid {
    let message = Message::new(session, role, parts, time);
    db.append_message(&message).unwrap();
    message.id
}

fn counts(succeeded: u64, failed: u64, unfinished: u64) -> ToolCounts {
    ToolCounts {
        succeeded,
        failed,
        cancelled: 0,
        unfinished,
    }
}

#[test]
fn typed_cancellations_follow_the_call_without_reclassifying_tool_text_or_invalid_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stats.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = db.create_session(&NewSession::new("/p", "m")).unwrap().id;
    let raw = Connection::open(&path).unwrap();
    for (id, error, changes) in [
        ("native", true, json!({"cancelled":true})),
        ("success", false, json!({"cancelled":false})),
        ("spoof", true, json!({})),
        ("wrong", false, json!({"cancelled":true})),
        ("string", true, json!({"cancelled":"true"})),
        ("partial", true, json!({"cancelled":true, "truncated":true})),
        ("media", true, json!({"cancelled":true, "images":[{}]})),
    ] {
        append(&db, owner, Role::Assistant, vec![call(id, "bash")], 7);
        let message = append(
            &db,
            owner,
            Role::Tool,
            vec![MessagePart::tool_result(
                id,
                "bash",
                "Cancelled by user",
                error,
                false,
            )],
            9,
        );
        raw.execute(
            "UPDATE message_parts SET payload_json=json_patch(payload_json,?1) WHERE message_id=?2",
            [changes.to_string(), message.to_string()],
        )
        .unwrap();
    }
    let report = read_stats(&path, None, 7, 8).unwrap();
    let expected = ToolCounts {
        cancelled: 1,
        ..counts(1, 1, 4)
    };
    assert_eq!(report.tool_calls, 7);
    assert_eq!(report.tool_outcomes.totals, expected);
    assert_eq!(report.tool_outcomes.by_tool["bash"], expected);
    assert_eq!(json!(report.tool_outcomes.totals)["cancelled"], 1);
    assert_eq!(read_stats(&path, None, 8, 10).unwrap().tool_calls, 0);
}

#[test]
fn parallel_calls_match_by_original_step_across_split_results_workers_and_window_edges() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stats.db");
    let db = SqliteRepository::open(&path).unwrap();
    let top = db.create_session(&NewSession::new("/p", "m")).unwrap();
    let leaf = db
        .create_session(&NewSession::new("/p", "m").with_parent_id(top.id))
        .unwrap();
    let other = db.create_session(&NewSession::new("/other", "m")).unwrap();
    append(
        &db,
        top.id,
        Role::Assistant,
        vec![
            call("private-a", "read"),
            call("private-b", "read"),
            call("private-c", "grep"),
            call("private-d", "list"),
        ],
        10,
    );
    append(
        &db,
        top.id,
        Role::Tool,
        vec![
            result("private-b", "read", true),
            result("private-a", "read", false),
        ],
        11,
    );
    append(
        &db,
        top.id,
        Role::Tool,
        vec![result("private-c", "grep", false)],
        12,
    );
    for (session, time, failed) in [
        (top.id, 13, true),
        (leaf.id, 10, false),
        (other.id, 10, true),
    ] {
        append(
            &db,
            session,
            Role::Assistant,
            vec![call("private-a", "read")],
            time,
        );
        append(
            &db,
            session,
            Role::Tool,
            vec![result("private-a", "read", failed)],
            time + 1,
        );
    }
    let report = StatsScan::default()
        .read_workspace(&path, "/p", 10, 11)
        .unwrap();
    assert_eq!(report.tool_calls, 5);
    assert_eq!(report.tool_outcomes.totals, counts(3, 1, 1));
    assert_eq!(report.tool_outcomes.by_tool["read"], counts(2, 1, 0));
    assert_eq!(report.tool_outcomes.by_tool["grep"], counts(1, 0, 0));
    assert_eq!(report.tool_outcomes.by_tool["list"], counts(0, 0, 1));
    assert!(!serde_json::to_string(&report).unwrap().contains("private-"));
    let later = read_stats(&path, Some("/p"), 11, 14).unwrap();
    assert_eq!(later.tool_outcomes.totals, counts(0, 1, 0));
    assert_eq!(
        read_stats(&path, None, 10, 15)
            .unwrap()
            .tool_outcomes
            .totals,
        counts(3, 3, 1)
    );
}

#[test]
fn ambiguous_malformed_or_unrelated_results_do_not_credit_any_invocation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stats.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = db.create_session(&NewSession::new("/p", "m")).unwrap().id;
    let other = db.create_session(&NewSession::new("/p", "m")).unwrap().id;
    append(
        &db,
        owner,
        Role::Assistant,
        vec![
            call("dup", "read"),
            call("dup", "edit"),
            call("conflict", "read"),
            call("mismatch", "read"),
            call("hidden-id", "read"),
            call("", "read"),
        ],
        1,
    );
    append(
        &db,
        owner,
        Role::Tool,
        vec![
            result("dup", "read", false),
            result("conflict", "read", true),
            result("mismatch", "edit", false),
            result("", "read", false),
        ],
        2,
    );
    append(
        &db,
        owner,
        Role::Tool,
        vec![result("conflict", "read", false)],
        3,
    );
    append(
        &db,
        other,
        Role::Tool,
        vec![result("hidden-id", "read", false)],
        4,
    );
    append(
        &db,
        owner,
        Role::User,
        vec![result("hidden-id", "read", false)],
        5,
    );
    append(
        &db,
        owner,
        Role::Tool,
        vec![result("hidden-id", "read", false)],
        6,
    );
    let raw = Connection::open(&path).unwrap();
    for data in ["null", "1", r#""false""#, "{}", "[]"] {
        append(&db, owner, Role::Assistant, vec![call("bad", "read")], 7);
        let id = append(
            &db,
            owner,
            Role::Tool,
            vec![result("bad", "read", false)],
            8,
        );
        raw.execute(
            "UPDATE message_parts SET payload_json=json_set(payload_json,'$.is_error',json(?1)) WHERE message_id=?2",
            [data,&id.to_string()],
        ).unwrap();
    }
    let report = read_stats(&path, None, 1, 9).unwrap();
    assert_eq!(report.tool_calls, 11);
    assert_eq!(report.tool_outcomes.totals, counts(0, 0, 11));
    assert_eq!(report.tool_outcomes.by_tool["edit"], counts(0, 0, 1));
    assert_eq!(report.tool_outcomes.by_tool["read"], counts(0, 0, 10));
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("hidden-id"));
}

#[test]
fn copied_exchanges_and_results_are_excluded_without_migrating_older_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stats.db");
    let db = SqliteRepository::open(&path).unwrap();
    let root = db.create_session(&NewSession::new("/p", "m")).unwrap().id;
    append(&db, root, Role::User, vec![MessagePart::text("private")], 1);
    append(&db, root, Role::Assistant, vec![call("id", "read")], 2);
    let result_id = append(&db, root, Role::Tool, vec![result("id", "read", false)], 3);
    let source = db.get_session(root).unwrap().unwrap();
    let fork = db
        .fork_session_for_run(&source, NewSession::new("/p", "m"), None, None)
        .unwrap()
        .session
        .id;
    append(&db, fork, Role::Assistant, vec![call("id", "read")], 4);
    append(&db, fork, Role::Tool, vec![result("id", "read", true)], 5);
    let totals = || read_stats(&path, None, 0, 6).unwrap().tool_outcomes.totals;
    assert_eq!(totals(), counts(1, 1, 0));
    let raw = Connection::open(&path).unwrap();
    raw.execute(
        "INSERT INTO session_fork_copies(message_id) VALUES(?1)",
        [result_id.to_string()],
    )
    .unwrap();
    assert_eq!(totals(), counts(0, 1, 1));
    raw.execute("DROP TABLE session_fork_copies", []).unwrap();
    assert_eq!(totals(), counts(2, 1, 0));
    assert_eq!(
        raw.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='session_fork_copies'",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn rejected_labels_share_one_bucket_and_a_damaged_result_stays_unverified() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stats.db");
    let db = SqliteRepository::open(&path).unwrap();
    let root = db.create_session(&NewSession::new("/p", "m")).unwrap().id;
    for (name, failed) in [("unsafe label", false), ("\u{1b}[2J", true)] {
        append(&db, root, Role::Assistant, vec![call("reuse", name)], 1);
        append(
            &db,
            root,
            Role::Tool,
            vec![result("reuse", name, failed)],
            1,
        );
    }
    append(&db, root, Role::Assistant, vec![call("reuse", "read")], 2);
    let id = append(
        &db,
        root,
        Role::Tool,
        vec![result("reuse", "read", false)],
        3,
    );
    let raw = Connection::open(&path).unwrap();
    raw.execute(
        "UPDATE message_parts SET payload_json='invalid' WHERE message_id=?1",
        [id.to_string()],
    )
    .unwrap();
    let report = read_stats(&path, None, 0, 4).unwrap();
    assert_eq!(report.tool_calls, 3);
    assert_eq!(report.tools.len(), 2);
    assert_eq!(report.tools[0].name, "[other]");
    assert_eq!(report.tools[0].calls, 2);
    assert_eq!(report.tool_outcomes.by_tool["[other]"], counts(1, 1, 0));
    assert_eq!(report.tool_outcomes.by_tool["read"], counts(0, 0, 1));
    assert_eq!(report.tool_outcomes.totals, counts(1, 1, 1));
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("unsafe") && !json.contains("[2J") && !json.contains("reuse"));
}

#[test]
fn process_status_counts_only_paired_shell_receipts_and_survives_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stats.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = db.create_session(&NewSession::new("/p", "m")).unwrap().id;
    let mut parts = vec![];
    for (id, code, failed) in [
        ("legacy", None, false),
        ("ok", Some(0), false),
        ("status", Some(23), false),
        ("nt", Some(0xc000_013a), false),
        ("max", Some(u32::MAX), false),
        ("tool", Some(0), true),
    ] {
        let mut part =
            MessagePart::tool_result(id, "bash", "Exit code: 99", failed, id == "status");
        let MessagePart::ToolResult { exit_code, .. } = &mut part else {
            unreachable!()
        };
        *exit_code = code;
        parts.push((call(id, "bash"), part));
    }
    let (calls, mut results): (Vec<_>, Vec<_>) = parts.into_iter().unzip();
    results.reverse();
    append(&db, owner, Role::Assistant, calls, 11);
    append(&db, owner, Role::Tool, results.clone(), 13);
    drop(db);
    let db = SqliteRepository::open(&path).unwrap();
    assert_eq!(db.load_messages(owner).unwrap()[1].parts, results);
    let report = read_stats(&path, None, 11, 12).unwrap();
    assert_eq!(report.tool_outcomes.by_tool["bash"], counts(2, 4, 0));
    assert_eq!(report.tool_outcomes.totals, counts(2, 4, 0));
    assert_eq!(read_stats(&path, None, 12, 15).unwrap().tool_calls, 0);
}

#[test]
fn invalid_foreign_or_cancelled_codes_never_invent_a_failed_process() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stats.db");
    let db = SqliteRepository::open(&path).unwrap();
    let owner = db.create_session(&NewSession::new("/p", "m")).unwrap().id;
    let raw = Connection::open(&path).unwrap();
    for (id, name, code, cancelled) in [
        ("negative", "bash", json!(-1), false),
        ("large", "bash", json!(4294967296u64), false),
        ("text", "bash", json!("23"), false),
        ("real", "bash", json!(0.5), false),
        ("bool", "bash", json!(true), false),
        ("read", "read", json!(23), false),
        ("stopped", "bash", json!(23), true),
    ] {
        append(&db, owner, Role::Assistant, vec![call(id, name)], 7);
        let part = if cancelled {
            MessagePart::cancelled_tool_result(id, name, "stopped")
        } else {
            result(id, name, false)
        };
        let msg = append(&db, owner, Role::Tool, vec![part], 9);
        raw.execute(
            "UPDATE message_parts SET payload_json=json_patch(payload_json,?1) WHERE message_id=?2",
            [json!({"exit_code":code}).to_string(), msg.to_string()],
        )
        .unwrap();
    }
    let report = read_stats(&path, None, 7, 8).unwrap();
    assert_eq!(report.tool_outcomes.by_tool["read"], counts(1, 0, 0));
    assert_eq!(
        report.tool_outcomes.by_tool["bash"],
        ToolCounts {
            cancelled: 1,
            ..counts(0, 0, 5)
        }
    );
}
