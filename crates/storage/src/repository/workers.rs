//! Bounded metadata for the active chat's worker picker. No titles, tool
//! details, prompts, replies, attachments or thread names leave the inventory.
//! Inspecting a worker's saved transcript requires a separate verified read.

mod history;
use super::{parse_uuid, AgentMode, OptionalExtension, SqliteRepository, StorageError};
pub use history::{WorkerHistory, WorkerLine};
use rusqlite::Transaction;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const MAX_WORKERS: usize = 128;
const MAX_COST_ROWS: usize = 4096;
const PER_WORKER: usize = 256;

/// A read snapshot of one primary session and its visible descendants.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerInventory {
    pub root_created_at: i64,
    /// Parents precede children. Siblings appear newest first.
    pub rows: Vec<WorkerRecord>,
    /// A bounded prefix is shown when the family is very large.
    pub truncated: bool,
}

/// Evidence for one direct edge. Live state is owned by the running agent.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerRecord {
    pub id: Uuid,
    pub parent_id: Uuid,
    pub created_at: i64,
    pub mode: AgentMode,
    /// Strictly positive recorded cost when all original assistant steps
    /// have unambiguous metadata within the bounded read. Includes estimates.
    pub recorded_usd: Option<f64>,
}

impl SqliteRepository {
    /// The root must be an unarchived primary session in this workspace.
    /// Ignore cross-project links, including their subtrees, even if a
    /// later descendant appears to belong to this project again.
    pub fn worker_inventory(
        &self,
        root: Uuid,
        workspace: &str,
    ) -> Result<Option<WorkerInventory>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let Some(mut view) = inventory(&tx, root, workspace)? else {
            return Ok(None);
        };
        let mut budget = MAX_COST_ROWS;
        for row in &mut view.rows {
            if budget == 0 {
                break;
            }
            row.recorded_usd = recorded_cost(&tx, row.id, &mut budget)?;
        }
        tx.commit()?;
        Ok(Some(view))
    }
}

fn inventory(
    tx: &Transaction<'_>,
    root: Uuid,
    workspace: &str,
) -> Result<Option<WorkerInventory>, StorageError> {
    let Some(root_created_at) = tx
        .query_row(
            "SELECT created_at FROM sessions WHERE id=?1 AND workspace_path=?2
             AND parent_id IS NULL AND NOT EXISTS(SELECT 1 FROM session_archives
             WHERE session_id=?1 AND archived=1)",
            (root.to_string(), workspace),
            |row| row.get(0),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let mut rows = Vec::new();
    let mut seen = HashSet::from([root]);
    let mut truncated = false;
    {
        let mut children = tx.prepare_cached(
                "SELECT id,created_at,mode FROM sessions WHERE parent_id=?1 AND workspace_path=?2
                 AND NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=sessions.id AND archived=1)
                 ORDER BY rowid DESC LIMIT ?3",
            )?;
        let mut parent = root;
        let mut next = 0;
        'family: loop {
            let mut result = children.query((
                parent.to_string(),
                workspace,
                (MAX_WORKERS + 1 - rows.len()) as i64,
            ))?;
            while let Some(row) = result.next()? {
                if rows.len() == MAX_WORKERS {
                    truncated = true;
                    break 'family;
                }
                let raw = row.get::<_, String>(0)?;
                let id = parse_uuid("sessions.id", &raw)?;
                if raw != id.to_string() || !seen.insert(id) {
                    return Err(StorageError::InvalidData {
                        column: "sessions.id",
                        value: raw,
                    });
                }
                let mode = row.get::<_, String>(2)?;
                rows.push(WorkerRecord {
                    id,
                    parent_id: parent,
                    created_at: row.get(1)?,
                    mode: mode.parse().map_err(|_| StorageError::InvalidData {
                        column: "sessions.mode",
                        value: mode,
                    })?,
                    recorded_usd: None,
                });
            }
            let Some(row) = rows.get(next) else {
                break;
            };
            parent = row.id;
            next += 1;
        }
    }
    Ok(Some(WorkerInventory {
        root_created_at,
        rows,
        truncated,
    }))
}

#[derive(serde::Deserialize)]
struct Charge {
    #[serde(rename = "type")]
    kind: String,
    model_id: String,
    cost_usd: f64,
}

fn recorded_cost(
    tx: &Transaction<'_>,
    id: Uuid,
    budget: &mut usize,
) -> Result<Option<f64>, StorageError> {
    // Bound even sessions full of user messages or huge non-metadata parts.
    // Keep an assistant step only once and exclude every fork copy, as in
    // the workspace stats report. Never parse arbitrary message payloads.
    let limit = PER_WORKER.min(budget.saturating_sub(1));
    let mut query = tx.prepare_cached(
        "SELECT CASE WHEN m.role='assistant' AND NOT EXISTS(
                   SELECT 1 FROM session_fork_copies c WHERE c.message_id=m.id
                 ) THEN m.rowid END,
                p.kind='step_meta',
                CASE WHEN p.kind='step_meta' AND octet_length(p.payload_json) BETWEEN 1 AND 1024
                     THEN p.payload_json END
         FROM messages m LEFT JOIN message_parts p ON p.message_id=m.id AND m.role='assistant'
         WHERE m.session_id=?1 LIMIT ?2",
    )?;
    let mut rows = query.query((id.to_string(), (limit + 1) as i64))?;
    let mut steps = HashMap::new();
    let mut total = 0.0;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        *budget -= 1;
        count += 1;
        if count > limit {
            return Ok(None);
        }
        let Some(message) = row.get::<_, Option<i64>>(0)? else {
            continue;
        };
        let charged = steps.entry(message).or_insert(false);
        if row.get::<_, Option<bool>>(1)? != Some(true) {
            continue;
        }
        let Some(charge) = row
            .get::<_, Option<String>>(2)?
            .and_then(|raw| serde_json::from_str::<Charge>(&raw).ok())
        else {
            return Ok(None);
        };
        if *charged
            || charge.kind != "step_meta"
            || charge.model_id.trim().is_empty()
            || charge.cost_usd <= 0.0
            || !charge.cost_usd.is_finite()
        {
            return Ok(None);
        }
        *charged = true;
        total += charge.cost_usd;
    }
    Ok((total > 0.0 && total.is_finite() && steps.values().all(|x| *x)).then_some(total))
}
