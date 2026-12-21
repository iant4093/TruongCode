//! Append-only usage of provider requests that do not have a chat step.
//! Identifiers are independent of messages so forks cannot repeat a charge.

use crate::repository::StorageError;
use opencode_core::agent::{AuxiliaryKind, AuxiliaryUsage};
use rusqlite::{params, Connection, TransactionBehavior};

const TABLE: &str = "CREATE TABLE IF NOT EXISTS session_auxiliary_usage (
             id TEXT PRIMARY KEY,
             session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
             created_at INTEGER NOT NULL,
             kind TEXT NOT NULL CHECK(kind IN ('title','compaction','aside')),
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
    // Match only the old two-purpose constraint. A newer database may
    // already support additional kinds and must not be downgraded.
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table'
            AND name='session_auxiliary_usage' AND instr(replace(lower(sql),' ',''), ?1)>0)",
        ["check(kindin('title','compaction'))"],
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
    };
    // A detached request may outlive deletion. Never recreate the session,
    // update its recency, or write orphaned counts.
    db.execute(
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
    Ok(())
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
        db.execute_batch(&TABLE.replace(",'aside'", "")).unwrap();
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
}
