//! Append-only usage of provider requests that do not have a chat step.
//! Identifiers are independent of messages so forks cannot repeat a charge.

use crate::repository::StorageError;
use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage};
use rusqlite::{params, Connection, TransactionBehavior};

const TABLE: &str = "CREATE TABLE IF NOT EXISTS session_auxiliary_usage (
             id TEXT PRIMARY KEY,
             session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
             created_at INTEGER NOT NULL,
             kind TEXT NOT NULL CHECK(kind IN ('title','compaction','aside','goal')),
             model_id TEXT NOT NULL,
             input_tokens INTEGER NOT NULL CHECK(input_tokens >= 0),
             output_tokens INTEGER NOT NULL CHECK(output_tokens >= 0),
             cache_read_tokens INTEGER NOT NULL CHECK(cache_read_tokens >= 0),
             cache_write_tokens INTEGER NOT NULL CHECK(cache_write_tokens >= 0),
             cost_usd REAL NOT NULL CHECK(cost_usd >= 0)
         ) WITHOUT ROWID;";

const INDEXES: &str = "CREATE INDEX IF NOT EXISTS auxiliary_usage_by_session
             ON session_auxiliary_usage(session_id,created_at);
         CREATE INDEX IF NOT EXISTS auxiliary_usage_by_time
             ON session_auxiliary_usage(created_at);";

fn legacy(db: &Connection) -> Result<bool, StorageError> {
    // Upgrade only previously shipped constraints. Unknown, newer
    // purposes must not be discarded by an older client.
    Ok(db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM (
                SELECT replace(lower(sql),' ','') AS definition FROM sqlite_master
                WHERE type='table' AND name='session_auxiliary_usage'
            ) WHERE instr(definition,?1)>0 OR instr(definition,?2)>0
        )",
        [
            "check(kindin('title','compaction'))",
            "check(kindin('title','compaction','aside'))",
        ],
        |row| row.get(0),
    )?)
}

pub(crate) fn ensure_table(db: &mut Connection) -> Result<(), StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(());
    }
    if !legacy(db)? {
        db.execute_batch(TABLE)?;
        db.execute_batch(INDEXES)?;
        return Ok(());
    }
    // SQLite cannot broaden a CHECK constraint in place. Recheck under
    // the write lock, then replace the table and its indexes atomically.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if legacy(&tx)? {
        tx.execute_batch(
            "ALTER TABLE session_auxiliary_usage RENAME TO session_auxiliary_usage_previous;",
        )?;
        tx.execute_batch(TABLE)?;
        tx.execute_batch(
            "INSERT INTO session_auxiliary_usage
               SELECT id,session_id,created_at,kind,model_id,input_tokens,output_tokens,
                      cache_read_tokens,cache_write_tokens,cost_usd
               FROM session_auxiliary_usage_previous;
             DROP TABLE session_auxiliary_usage_previous;",
        )?;
        tx.execute_batch(INDEXES)?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn record(db: &Connection, row: &AuxiliaryUsage) -> Result<(), StorageError> {
    record_new(db, row).map(|_| ())
}

/// Return true only for a newly inserted request. Do not infer ownership
/// from the session's time range: another terminal may use it concurrently.
pub(crate) fn record_new(db: &Connection, row: &AuxiliaryUsage) -> Result<bool, StorageError> {
    if !row.cost_usd.is_finite() || row.cost_usd < 0.0 {
        return Err(StorageError::InvalidData {
            column: "cost_usd",
            value: "invalid charge".into(),
        });
    }
    let kind = match row.kind {
        AuxiliaryKind::Title => "title",
        AuxiliaryKind::Compaction => "compaction",
        AuxiliaryKind::Aside => "aside",
        AuxiliaryKind::Goal => "goal",
    };
    // A detached request may outlive deletion. Never recreate the session,
    // update its recency, or write orphaned counts.
    let inserted = db.execute(
        "INSERT INTO session_auxiliary_usage
            (id,session_id,created_at,kind,model_id,input_tokens,output_tokens,
             cache_read_tokens,cache_write_tokens,cost_usd)
         SELECT ?1,id,?3,?4,?5,?6,?7,?8,?9,?10 FROM sessions WHERE id=?2
         ON CONFLICT(id) DO NOTHING",
        params![
            row.id.to_string(),
            row.session_id.to_string(),
            row.created_at,
            kind,
            row.model_id,
            row.usage.input_tokens,
            row.usage.output_tokens,
            row.usage.cache_read_tokens,
            row.usage.cache_write_tokens,
            row.cost_usd
        ],
    )?;
    Ok(inserted == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::TokenUsage;
    use uuid::Uuid;

    fn legacy_db() -> (Connection, Uuid) {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE sessions (id TEXT PRIMARY KEY);")
            .unwrap();
        db.execute_batch(&TABLE.replace(",'aside','goal'", ""))
            .unwrap();
        db.execute_batch(INDEXES).unwrap();
        let id = Uuid::new_v4();
        db.execute("INSERT INTO sessions VALUES(?1)", [id.to_string()])
            .unwrap();
        db.execute("INSERT INTO session_auxiliary_usage VALUES('first',?1,7,'title','model',3,4,5,6,0.27),('second',?1,8,'compaction','summary',8,9,10,11,0.82)",[id.to_string()]).unwrap();
        assert!(legacy(&db).unwrap());
        (db, id)
    }

    #[test]
    fn auxiliary_upgrade_preserves_durable_counts_indexes_and_cascades() {
        let (mut db, id) = legacy_db();
        ensure_table(&mut db).unwrap();
        assert!(!legacy(&db).unwrap());
        let row = AuxiliaryUsage {
            id: Uuid::new_v4(),
            session_id: id,
            created_at: 99,
            kind: AuxiliaryKind::Aside,
            model_id: "side".into(),
            usage: TokenUsage {
                input_tokens: 42,
                ..TokenUsage::default()
            },
            cost_usd: 0.11,
        };
        record(&db, &row).unwrap();
        ensure_table(&mut db).unwrap();
        record(&db, &row).unwrap();
        let totals:(i64,i64,i64,i64,i64,i64)=db.query_row("SELECT count(*),sum(input_tokens),sum(output_tokens),sum(cache_read_tokens),sum(cache_write_tokens),cast(round(total(cost_usd)*100) as integer) FROM session_auxiliary_usage",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).unwrap();
        assert_eq!(totals, (3, 53, 13, 15, 17, 120));
        assert_eq!(db.query_row("SELECT count(*) FROM sqlite_master WHERE tbl_name='session_auxiliary_usage' AND type='index' AND name IN ('auxiliary_usage_by_session','auxiliary_usage_by_time')",[],|r|r.get::<_,i64>(0)).unwrap(),2);
        db.execute("DELETE FROM sessions WHERE id=?1", [id.to_string()])
            .unwrap();
        record(&db, &row).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM session_auxiliary_usage", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn auxiliary_upgrade_rolls_back_on_corrupt_old_data_without_dropping_history() {
        let (mut db, _) = legacy_db();
        db.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE session_auxiliary_usage SET input_tokens=-1 WHERE id='first'; PRAGMA ignore_check_constraints=OFF;").unwrap();
        assert!(ensure_table(&mut db).is_err());
        assert!(legacy(&db).unwrap());
        assert!(!db
            .table_exists(None, "session_auxiliary_usage_previous")
            .unwrap());
        assert_eq!(
            db.query_row("SELECT count(*) FROM session_auxiliary_usage", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        db.execute(
            "UPDATE session_auxiliary_usage SET input_tokens=1 WHERE id='first'",
            [],
        )
        .unwrap();
        ensure_table(&mut db).unwrap();
        assert!(!legacy(&db).unwrap());
    }

    #[test]
    fn read_only_aside_databases_upgrade_only_on_writable_open_preserving_counts() {
        use crate::repository::{NewSession, SqliteRepository};
        use opencode_core::agent::MessageStore;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("prior.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let owner = repo
            .create_session(&NewSession::new("/project", "primary"))
            .unwrap();
        drop(repo);
        let db = Connection::open(&path).unwrap();
        db.execute_batch("DROP TABLE session_auxiliary_usage")
            .unwrap();
        db.execute_batch(&TABLE.replace(",'goal'", "")).unwrap();
        db.execute_batch(INDEXES).unwrap();
        db.execute("INSERT INTO session_auxiliary_usage VALUES('saved',?1,10,'aside','helper',20,5,2,1,0.25)",[owner.id.to_string()]).unwrap();
        drop(db);

        let mut old =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        ensure_table(&mut old).unwrap();
        let before = crate::stats::read_stats(&path, None, 0, 100).unwrap();
        assert_eq!((before.usage.asides, before.usage.goal_checks), (1, 0));
        assert!(legacy(&old).unwrap());
        drop(old);

        let repo = SqliteRepository::open(&path).unwrap();
        let check = AuxiliaryUsage {
            id: Uuid::new_v4(),
            session_id: owner.id,
            created_at: 18,
            kind: AuxiliaryKind::Goal,
            model_id: "helper".into(),
            usage: TokenUsage {
                input_tokens: 12,
                output_tokens: 4,
                cache_read_tokens: 3,
                cache_write_tokens: 6,
            },
            cost_usd: 0.125,
        };
        repo.record_auxiliary_usage(&check).unwrap();
        drop(repo);
        let repo = SqliteRepository::open(&path).unwrap();
        repo.record_auxiliary_usage(&check).unwrap();
        let after = crate::stats::read_stats(&path, Some("/project"), 0, 100).unwrap();
        assert_eq!(
            (
                after.usage.asides,
                after.usage.goal_checks,
                after.usage.steps
            ),
            (1, 1, 0)
        );
        assert_eq!(
            (
                after.usage.input_tokens,
                after.usage.output_tokens,
                after.usage.cache_read_tokens,
                after.usage.cache_write_tokens
            ),
            (32, 9, 5, 7)
        );
        assert_eq!(after.usage.cost_usd, 0.375);
        assert_eq!(after.models.len(), 1);
        assert_eq!(after.models[0].usage.goal_checks, 1);
        assert!(after.activity.is_empty());
        assert_eq!(
            crate::stats::read_stats(&path, Some("/other"), 0, 100)
                .unwrap()
                .usage
                .goal_checks,
            0
        );
        assert_eq!(
            crate::stats::read_stats(&path, None, 0, 18)
                .unwrap()
                .usage
                .goal_checks,
            0
        );
        assert_eq!(repo.get_session(owner.id).unwrap().unwrap(), owner);
        assert!(repo.load_messages(owner.id).unwrap().is_empty());
        repo.delete_session(owner.id).unwrap();
        repo.record_auxiliary_usage(&check).unwrap();
        assert!(crate::stats::read_stats(&path, None, 0, 100)
            .unwrap()
            .models
            .is_empty());
    }

    #[test]
    fn aside_migration_rolls_back_invalid_values_and_leaves_future_kinds_intact() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE sessions(id TEXT PRIMARY KEY); INSERT INTO sessions VALUES('owner');",
        )
        .unwrap();
        db.execute_batch(&TABLE.replace(",'goal'", "")).unwrap();
        db.execute_batch(INDEXES).unwrap();
        db.execute_batch(
            "PRAGMA ignore_check_constraints=ON;
          INSERT INTO session_auxiliary_usage VALUES('bad','owner',10,'aside','m',1,-3,0,0,0.1);
          PRAGMA ignore_check_constraints=OFF;",
        )
        .unwrap();
        assert!(ensure_table(&mut db).is_err());
        assert!(legacy(&db).unwrap());
        assert!(!db
            .table_exists(None, "session_auxiliary_usage_previous")
            .unwrap());
        assert_eq!(
            db.query_row(
                "SELECT output_tokens FROM session_auxiliary_usage WHERE kind='aside'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            -3
        );
        db.execute("UPDATE session_auxiliary_usage SET output_tokens=3", [])
            .unwrap();
        ensure_table(&mut db).unwrap();
        assert!(!legacy(&db).unwrap());
        let mut future = Connection::open_in_memory().unwrap();
        future
            .execute_batch(
                "CREATE TABLE sessions(id TEXT PRIMARY KEY); INSERT INTO sessions VALUES('owner');",
            )
            .unwrap();
        future
            .execute_batch(&TABLE.replace("'goal'", "'goal','future'"))
            .unwrap();
        future.execute("INSERT INTO session_auxiliary_usage VALUES('new','owner',1,'future','m',1,2,0,0,0.2)",[]).unwrap();
        ensure_table(&mut future).unwrap();
        assert_eq!(
            future
                .query_row("SELECT kind FROM session_auxiliary_usage", [], |row| row
                    .get::<_, String>(
                    0
                ))
                .unwrap(),
            "future"
        );
    }
}
