//! A short-lived copy of just the rows a reviewed rewind will delete.
//! Only column names and predicates from this fixed list enter SQL. No
//! database content, SQL dumps, trigger definitions or external filenames
//! are evaluated when restoring the rows.
use crate::history::HistoryError;
use rusqlite::{
    params, params_from_iter,
    types::{Value, ValueRef},
    Connection,
};
use zeroize::Zeroize;

const MAX_ROWS: i64 = 32 * 1024;
const MAX_BYTES: i64 = 64 * 1024 * 1024;
const SCOPE: &str = "WITH gone AS (
   SELECT id FROM messages WHERE session_id=?1 AND seq>=?2
), lost AS (
   SELECT id FROM snapshots AS s WHERE s.session_id=?1 AND NOT EXISTS (
     SELECT 1 FROM messages m WHERE m.id=s.message_id AND m.session_id=?1 AND m.seq<?2
   )
)";

struct Spec {
    table: &'static str,
    columns: &'static str,
    filter: &'static str,
}

// Parents first. Inserting session_cwd clears session_manual_cwd, so
// reapply an existing manual choice last, only when a tool row was lost.
const SPECS: &[Spec] = &[
    Spec {
        table: "messages",
        columns: "id,session_id,seq,role,created_at",
        filter: "id IN gone",
    },
    Spec {
        table: "message_parts",
        columns: "id,message_id,seq,kind,payload_json",
        filter: "message_id IN gone",
    },
    Spec {
        table: "tool_changes",
        columns: "call_part,result_part,owner,call_id,created_at,bytes,body,proof",
        filter: "call_part IN (SELECT id FROM message_parts WHERE message_id IN gone)
              OR result_part IN (SELECT id FROM message_parts WHERE message_id IN gone)",
    },
    Spec {
        table: "snapshots",
        columns: "rowid,id,session_id,message_id,git_tree_oid,files_json,created_at",
        filter: "id IN lost",
    },
    Spec {
        table: "session_fork_copies",
        columns: "message_id",
        filter: "message_id IN gone",
    },
    Spec {
        table: "session_cwd",
        columns: "session_id,caller,workspace,directory",
        filter: "caller IN gone",
    },
    Spec {
        table: "session_manual_cwd",
        columns: "session_id,workspace,directory",
        filter: "session_id=?1 AND EXISTS(SELECT 1 FROM session_cwd WHERE caller IN gone)",
    },
    Spec {
        table: "session_native_context",
        columns: "session_id,generation,cutoff,tail,checkpoint",
        filter: "cutoff IN gone OR tail IN gone",
    },
    Spec {
        table: "tool_output_cache",
        columns: "id,owner,workspace,created_at,bytes,body",
        filter: "owner IN gone",
    },
    Spec {
        table: "child_threads",
        columns:
            "parent,label,agent,model,route_key,workspace,caller,child,answer,lease,updated_at",
        filter: "caller IN gone OR answer IN gone",
    },
    Spec {
        table: "worker_edits",
        columns: "snapshot_id,child",
        filter: "snapshot_id IN lost",
    },
];

// These values may contain user prompts, cached output or a private
// provider checkpoint. Don't derive Debug, Clone or serialization.
struct Record(Vec<Value>);
impl Drop for Record {
    fn drop(&mut self) {
        for value in &mut self.0 {
            match value {
                Value::Text(s) => s.zeroize(),
                Value::Blob(b) => b.zeroize(),
                _ => {}
            }
        }
    }
}

pub(super) struct Rows(Vec<(&'static Spec, Vec<Record>)>);

impl Rows {
    pub(super) fn capture(
        db: &Connection,
        owner: &str,
        boundary: i64,
    ) -> Result<Self, HistoryError> {
        let mut remaining = MAX_BYTES;
        let mut slots = MAX_ROWS;
        let mut collect = Vec::new();
        // Complete admission *before* reading any payload into the receipt.
        for spec in SPECS {
            let table = spec.table;
            if table == "worker_edits" && !db.table_exists(None, table)? {
                continue;
            }
            let size = spec
                .columns
                .split(',')
                .map(|c| format!("coalesce(octet_length({c}),0)"))
                .collect::<Vec<_>>()
                .join("+");
            let scope = format!("FROM {table} WHERE {}", spec.filter);
            let (count, bytes): (i64, i64) = db.query_row(
                &format!("{SCOPE} SELECT count(*),coalesce(sum({size}),0) {scope}"),
                params![owner, boundary],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if count > slots || bytes > remaining {
                return Err(HistoryError::UndoTooLarge);
            }
            slots -= count;
            remaining -= bytes;
            if count != 0 {
                collect.push((spec, scope));
            }
        }
        let mut result = Vec::with_capacity(collect.len());
        for (spec, scope) in collect {
            // rowid is the tie-breaker on equal snapshot creation times.
            let order = if spec.table == "snapshots" {
                " ORDER BY rowid"
            } else {
                ""
            };
            let mut statement =
                db.prepare(&format!("{SCOPE} SELECT {} {scope}{order}", spec.columns))?;
            let columns = statement.column_count();
            let mut rows = statement.query(params![owner, boundary])?;
            let mut saved = Vec::new();
            while let Some(row) = rows.next()? {
                let mut record = Record(Vec::with_capacity(columns));
                for index in 0..columns {
                    let value = match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(i) => Value::Integer(i),
                        ValueRef::Blob(bytes) => Value::Blob(bytes.to_vec()),
                        ValueRef::Text(bytes) => Value::Text(
                            std::str::from_utf8(bytes)
                                .map_err(|_| HistoryError::StalePlan)?
                                .to_owned(),
                        ),
                        ValueRef::Real(_) => return Err(HistoryError::StalePlan),
                    };
                    record.0.push(value);
                }
                saved.push(record);
            }
            result.push((spec, saved));
        }
        Ok(Self(result))
    }

    /// Never attach sidecars from another session to a restored row.
    pub(super) fn validate(
        db: &Connection,
        owner: &str,
        boundary: i64,
        workspace: &str,
    ) -> Result<Vec<uuid::Uuid>, HistoryError> {
        let sql = format!("{SCOPE} SELECT EXISTS(
            SELECT 1 FROM session_cwd WHERE caller IN gone
                AND (session_id<>?1 OR workspace<>?3)
            UNION ALL SELECT 1 FROM session_manual_cwd WHERE session_id=?1 AND workspace<>?3
            UNION ALL SELECT 1 FROM tool_output_cache WHERE owner IN gone
                AND (workspace<>?3 OR bytes<>octet_length(body) OR bytes<=0 OR bytes>?4)
            UNION ALL SELECT 1 FROM session_native_context n
                WHERE (cutoff IN gone OR tail IN gone) AND
                (session_id<>?1 OR NOT EXISTS (SELECT 1 FROM messages m WHERE m.id=n.cutoff AND m.session_id=?1)
                   OR NOT EXISTS (SELECT 1 FROM messages m WHERE m.id=n.tail AND m.session_id=?1))
            UNION ALL SELECT 1 FROM child_threads c
                WHERE (caller IN gone OR answer IN gone) AND
                (parent<>?1 OR workspace<>?3 OR lease IS NOT NULL OR child IS NULL
                   OR caller NOT IN gone OR NOT EXISTS (
                       SELECT 1 FROM messages m WHERE m.id=c.answer AND m.session_id=c.child AND m.role='assistant'))
        )");
        if db.query_row(
            &sql,
            params![
                owner,
                boundary,
                workspace,
                crate::output_cache::MAX_BYTES as i64
            ],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(HistoryError::StalePlan);
        }
        let linked = if db.table_exists(None, "worker_edits")? {
            "UNION SELECT child FROM worker_edits WHERE snapshot_id IN lost"
        } else {
            ""
        };
        let mut stmt = db.prepare(&format!(
            "{SCOPE} SELECT child FROM child_threads WHERE caller IN gone {linked} LIMIT 513"
        ))?;
        let mut rows = stmt.query(params![owner, boundary])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            if result.len() == 512 {
                return Err(HistoryError::UndoTooLarge);
            }
            let id: String = row.get(0)?;
            result.push(uuid::Uuid::parse_str(&id).map_err(|_| HistoryError::StalePlan)?);
        }
        Ok(result)
    }

    /// A redo must not evict another chat's output or exceed the cache cap.
    fn output_budget(db: &Connection, records: &[Record]) -> Result<(), HistoryError> {
        use crate::output_cache::{MAX_ROWS, TOTAL_BYTES, TTL_MS};
        let (used, bytes): (i64, i64) = db.query_row(
            "SELECT count(*),coalesce(sum(bytes),0) FROM tool_output_cache",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if used > MAX_ROWS - records.len() as i64 {
            return Err(HistoryError::StalePlan);
        }
        let cutoff = opencode_core::now_millis() - TTL_MS;
        let mut total = bytes;
        for r in records {
            let [_, _, _, Value::Integer(created), Value::Integer(size), _] = r.0.as_slice() else {
                return Err(HistoryError::StalePlan);
            };
            total = total.checked_add(*size).ok_or(HistoryError::StalePlan)?;
            if *created <= cutoff || total > TOTAL_BYTES {
                return Err(HistoryError::StalePlan);
            }
        }
        Ok(())
    }

    pub(super) fn restore(&self, db: &Connection) -> Result<(), HistoryError> {
        for (spec, records) in &self.0 {
            let columns = spec.columns;
            if spec.table == "tool_output_cache" {
                Self::output_budget(db, records)?;
            }
            let placeholders = columns.split(',').map(|column| {
                if column == "rowid" {
                    // SQLite can reuse the old high rowid in another chat.
                    // Keep it when free. Recheck the full snapshot order below.
                    "CASE WHEN EXISTS(SELECT 1 FROM snapshots WHERE rowid=?1) THEN NULL ELSE ?1 END"
                } else { "?" }
            }).collect::<Vec<_>>().join(",");
            let mut stmt = db.prepare(&format!(
                "INSERT INTO {}({columns}) VALUES({placeholders})",
                spec.table
            ))?;
            for record in records {
                // No REPLACE or IGNORE. A collision must roll back all rows.
                if stmt.execute(params_from_iter(record.0.iter()))? != 1 {
                    return Err(HistoryError::StalePlan);
                }
            }
        }
        Ok(())
    }
}
