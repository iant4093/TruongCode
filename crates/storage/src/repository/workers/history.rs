//! Private snapshot of an explicitly selected worker. The inventory can
//! change while a child runs. Check every edge and read text in the same
//! transaction. Never project a title, tool payload, reasoning or media.
use super::{inventory, SqliteRepository, StorageError, Transaction, Uuid, WorkerInventory};

const MESSAGES: i64 = 48;
const PARTS: i64 = 128;
const MAX_PART: i64 = 16 * 1024;
const MAX_TEXT: usize = 64 * 1024;

/// Display-only excerpt in ascending message order. Deliberately no Debug
/// implementation. The caller still needs to apply local privacy filters.
pub struct WorkerHistory {
    pub lines: Vec<WorkerLine>,
    /// An older portion or an incomplete message was left out.
    pub limited: bool,
}

/// A saved message or a fixed label. Tool arguments and results stay in SQLite.
pub enum WorkerLine {
    Request(String),
    Reply(String),
    ToolCall,
    ToolResult,
    Withheld,
}

impl WorkerInventory {
    /// Match the local root and every ancestor, allowing new siblings and
    /// updated costs. Cycles and missing rows always fail.
    pub fn same_worker(&self, current: &Self, root: Uuid, mut target: Uuid) -> bool {
        if self.root_created_at != current.root_created_at || root == target {
            return false;
        }
        for _ in 0..self.rows.len() {
            let Some(first) = self.rows.iter().find(|row| row.id == target) else {
                return false;
            };
            if !current.rows.iter().any(|next| {
                next.id == first.id
                    && next.parent_id == first.parent_id
                    && next.created_at == first.created_at
                    && next.mode == first.mode
            }) {
                return false;
            }
            target = first.parent_id;
            if target == root {
                return true;
            }
        }
        false
    }
}

impl SqliteRepository {
    /// Read a bounded tail only if the selection from the worker picker
    /// still belongs to this live project and unarchived primary chat.
    pub fn worker_history(
        &self,
        root: Uuid,
        workspace: &str,
        reviewed: &WorkerInventory,
        target: Uuid,
    ) -> Result<Option<WorkerHistory>, StorageError> {
        if workspace.trim().is_empty() || target == root {
            return Ok(None);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let Some(current) = inventory(&tx, root, workspace)? else {
            return Ok(None);
        };
        if !reviewed.same_worker(&current, root, target) {
            return Ok(None);
        }
        let result = tail(&tx, target)?;
        tx.commit()?;
        Ok(Some(result))
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields, tag = "type", rename_all = "snake_case")]
enum Prose {
    Text { text: String },
}

// Bound the number of messages and the number of parts separately. A
// batch of empty messages or a single enormous tool result must stay cheap.
fn tail(tx: &Transaction<'_>, target: Uuid) -> Result<WorkerHistory, StorageError> {
    let mut messages = tx.prepare_cached(
        "SELECT id,role,EXISTS(SELECT 1 FROM session_fork_copies WHERE message_id=m.id)
         FROM messages m WHERE session_id=?1 ORDER BY seq DESC LIMIT ?2",
    )?;
    let mut parts = tx.prepare_cached(
        "SELECT kind,
                CASE WHEN kind='text' AND typeof(payload_json)='text'
                      AND octet_length(payload_json) BETWEEN 1 AND ?2
                     THEN payload_json END
         FROM message_parts WHERE message_id=?1 ORDER BY seq LIMIT ?3",
    )?;
    let mut rows = messages.query((target.to_string(), MESSAGES + 1))?;
    let mut groups = Vec::new();
    let mut limited = false;
    let mut left = PARTS;
    let mut remaining = MAX_TEXT;
    let mut count = 0;
    'messages: while let Some(row) = rows.next()? {
        count += 1;
        if count > MESSAGES || left == 0 {
            limited = true;
            break;
        }
        if row.get::<_, bool>(2)? {
            continue;
        }
        let role = row.get::<_, String>(1)?;
        match role.as_str() {
            "tool" => {
                groups.push(vec![WorkerLine::ToolResult]);
                continue;
            }
            "user" | "assistant" => {}
            _ => continue,
        }
        let mut events = Vec::new();
        let mut text = String::new();
        let mut withheld = false;
        let mut fields = parts.query((row.get::<_, String>(0)?, MAX_PART, left + 1))?;
        while let Some(field) = fields.next()? {
            if left == 0 {
                limited = true;
                break 'messages;
            }
            left -= 1;
            match field.get::<_, String>(0)?.as_str() {
                "text" => {
                    let Some(Prose::Text { text: fragment }) = field
                        .get::<_, Option<String>>(1)?
                        .and_then(|raw| serde_json::from_str::<Prose>(&raw).ok())
                    else {
                        withheld = true;
                        continue;
                    };
                    if fragment.len() > remaining {
                        limited = true;
                        break 'messages;
                    }
                    remaining -= fragment.len();
                    text.push_str(&fragment);
                }
                "tool_call" if role == "assistant" => events.push(WorkerLine::ToolCall),
                "tool_result" => events.push(WorkerLine::ToolResult),
                "image" | "recording" | "document" => events.push(WorkerLine::Withheld),
                _ => {}
            }
        }
        // Never emit half a message. Combine text parts before any client
        // redaction, even if a provider interleaved other part kinds.
        if withheld {
            events.insert(0, WorkerLine::Withheld);
        } else if !text.trim().is_empty() {
            let line = if role == "user" {
                WorkerLine::Request(text)
            } else {
                WorkerLine::Reply(text)
            };
            events.insert(0, line);
        }
        groups.push(events);
    }
    Ok(WorkerHistory {
        lines: groups.into_iter().rev().flatten().collect(),
        limited,
    })
}
