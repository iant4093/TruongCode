//! Phase 0 schema smoke tests.

use opencode_storage::migrations::{LATEST_SCHEMA_VERSION, MIGRATIONS};

fn table_names() -> Vec<String> {
    let connection = rusqlite::Connection::open_in_memory().expect("open in-memory sqlite");
    for migration in MIGRATIONS {
        connection
            .execute_batch(migration.sql)
            .expect("apply migration");
    }
    let mut statement = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .expect("prepare table query");
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query tables");
    rows.map(|row| row.expect("table row")).collect()
}

#[test]
fn init_migration_creates_every_contract_table() {
    let names = table_names();
    for expected in [
        "sessions",
        "messages",
        "message_parts",
        "permission_approvals",
        "snapshots",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing table {expected}"
        );
    }
}

#[test]
fn init_migration_sets_user_version_and_is_idempotent() {
    let connection = rusqlite::Connection::open_in_memory().expect("open in-memory sqlite");
    for migration in MIGRATIONS {
        connection
            .execute_batch(migration.sql)
            .expect("apply migration");
        connection
            .execute_batch(migration.sql)
            .expect("re-apply migration");
    }
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version");
    assert_eq!(
        u32::try_from(version).expect("non-negative schema version"),
        LATEST_SCHEMA_VERSION
    );
    assert_eq!(MIGRATIONS[0].version, LATEST_SCHEMA_VERSION);
}

#[test]
fn deleting_a_session_cascades_to_messages_parts_and_snapshots() {
    let connection = rusqlite::Connection::open_in_memory().expect("open in-memory sqlite");
    connection
        .execute_batch(MIGRATIONS[0].sql)
        .expect("apply migration");
    connection
        .execute_batch(
            "INSERT INTO sessions (id, title, workspace_path, mode, model_id, created_at, updated_at) \
                 VALUES ('s1', 'demo', '/tmp/work', 'build', 'm1', 1, 1); \
             INSERT INTO messages (id, session_id, seq, role, created_at) \
                 VALUES ('m1', 's1', 0, 'user', 1); \
             INSERT INTO message_parts (id, message_id, seq, kind, payload_json) \
                 VALUES ('p1', 'm1', 0, 'text', '{\"type\":\"text\",\"text\":\"hi\"}'); \
             INSERT INTO snapshots (id, session_id, message_id, git_tree_oid, files_json, created_at) \
                 VALUES ('snap1', 's1', 'm1', 'deadbeef', '[]', 1); \
             DELETE FROM sessions WHERE id = 's1';",
        )
        .expect("insert and delete session graph");

    for table in ["messages", "message_parts", "snapshots"] {
        let count: i64 = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count rows");
        assert_eq!(count, 0, "{table} rows should cascade-delete");
    }
}
