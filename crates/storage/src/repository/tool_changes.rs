//! Optional native change previews. Both message parts own the entry: a
//! rewrite or deletion of either side invalidates it, even with a reused
//! provider call ID. Imports, copied history and bare stores cannot mint one.
use super::{select_session, SessionRecord, SqliteRepository, StorageError};
use opencode_core::{now_millis, Message, MessagePart, Role};
use rusqlite::{params, Connection, Transaction};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

mod paths;
mod read;
#[cfg(test)]
mod tests;

const MAX_PER_SESSION: i64 = 8 * 1024 * 1024;
const MAX_TOTAL: i64 = 128 * 1024 * 1024;
const TTL: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_CHANGES: usize = 128;

/// A local preview, bound to a single assistant message and adjacent result.
/// Only for display after checking every path and the body against current
/// policies and protected values. Never use the patch as an edit instruction.
pub struct SavedToolChange {
    /// Assistant message containing the call.
    pub message_id: Uuid,
    /// Immediately following tool message.
    pub result_id: Uuid,
    /// Call ID, unique within this pair only.
    pub call_id: String,
    /// Native mutating tool name.
    pub name: String,
    /// Literal, workspace-relative subjects of the complete patch.
    pub paths: Vec<String>,
    /// Redacted unified patch emitted by the original tool.
    pub diff: String,
}

pub(super) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(());
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS tool_changes(
            call_part TEXT PRIMARY KEY NOT NULL REFERENCES message_parts(id) ON DELETE CASCADE,
            result_part TEXT NOT NULL UNIQUE REFERENCES message_parts(id) ON DELETE CASCADE,
            owner TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            call_id TEXT NOT NULL, created_at INTEGER NOT NULL, bytes INTEGER NOT NULL,
            body TEXT NOT NULL, proof BLOB NOT NULL
         ) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS tool_changes_session ON tool_changes(owner,created_at);
         CREATE INDEX IF NOT EXISTS tool_changes_time ON tool_changes(created_at);
         CREATE TRIGGER IF NOT EXISTS tool_changes_forget_on_move
          AFTER UPDATE OF workspace_path,created_at,parent_id ON sessions
          WHEN NEW.workspace_path IS NOT OLD.workspace_path OR NEW.created_at IS NOT OLD.created_at
            OR NEW.parent_id IS NOT OLD.parent_id
          BEGIN DELETE FROM tool_changes WHERE owner=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS tool_changes_forget_on_edit
          AFTER UPDATE ON message_parts BEGIN
            DELETE FROM tool_changes WHERE call_part=OLD.id OR result_part=OLD.id;
          END;",
    )?;
    // Even a DELETE that matches nothing reserves SQLite's only writer.
    // Keep opening an up-to-date history read-only when no rows expired.
    let cutoff = now_millis() - TTL;
    let expired: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM tool_changes WHERE created_at<=?1)",
        [cutoff],
        |row| row.get(0),
    )?;
    if expired {
        db.execute("DELETE FROM tool_changes WHERE created_at<=?1", [cutoff])?;
    }
    Ok(())
}

fn prune(db: &Connection, now: i64) -> Result<(), StorageError> {
    db.execute(
        "DELETE FROM tool_changes WHERE created_at<=?1 OR created_at>?2",
        [now - TTL, now],
    )?;
    db.execute(
        "DELETE FROM tool_changes WHERE call_part IN (
            SELECT call_part FROM (
                SELECT call_part,
                  sum(bytes) OVER (PARTITION BY owner ORDER BY created_at DESC,call_part) AS local,
                  row_number() OVER (PARTITION BY owner ORDER BY created_at DESC,call_part) AS position,
                  sum(bytes) OVER (ORDER BY created_at DESC,call_part) AS total,
                  row_number() OVER (ORDER BY created_at DESC,call_part) AS overall
                FROM tool_changes
            ) WHERE local>?1 OR position>?2 OR total>?3 OR overall>4096)",
        params![MAX_PER_SESSION,MAX_CHANGES as i64,MAX_TOTAL])?;
    Ok(())
}

pub(super) fn filter<'a>(
    check: &super::ChangeGuard,
    diffs: &[(usize, &'a str)],
) -> Vec<(usize, &'a str)> {
    if diffs.len() > MAX_CHANGES {
        return Vec::new();
    }
    let mut budget = MAX_PER_SESSION as usize;
    diffs
        .iter()
        .copied()
        .filter(|(_, body)| {
            let Some(left) = budget.checked_sub(body.len()) else {
                return false;
            };
            budget = left;
            paths::parse(body).is_some_and(|names| check(&names, body))
        })
        .collect()
}

fn active(db: &Connection, id: Uuid) -> Result<bool, StorageError> {
    Ok(!db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
        [id.to_string()],
        |row| row.get::<_, bool>(0),
    )?)
}

// Cache failure is not permission to lose the tool result. Keep the
// authoritative save outside this savepoint, but in the same transaction.
pub(super) fn capture(
    tx: &Transaction<'_>,
    owner: &SessionRecord,
    assistant: &Message,
    result: &Message,
    changes: &[(usize, &str)],
    identity: (u64, u64),
) -> Result<(), StorageError> {
    if changes.is_empty()
        || changes.len() > MAX_CHANGES
        || owner.parent_id.is_some()
        || owner.id != assistant.session_id
        || owner.id != result.session_id
        || assistant.role != Role::Assistant
        || result.role != Role::Tool
        || owner.workspace_path.trim().is_empty()
    {
        return Ok(());
    }
    tx.execute_batch("SAVEPOINT tool_change_cache")?;
    if write(tx, owner, assistant, result, changes, identity).is_err() {
        tx.execute_batch("ROLLBACK TO tool_change_cache")?;
    }
    tx.execute_batch("RELEASE tool_change_cache")?;
    Ok(())
}

struct Pair<'a> {
    assistant: &'a Message,
    result: &'a Message,
    call_index: usize,
    result_index: usize,
    name: &'a str,
    call_id: &'a str,
}

impl<'a> Pair<'a> {
    fn match_parts(assistant: &'a Message, result: &'a Message, id: &str) -> Option<Self> {
        if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
            return None;
        }
        let mut calls =
            assistant.parts.iter().enumerate().filter(
                |(_, part)| matches!(part,MessagePart::ToolCall{call_id,..} if call_id==id),
            );
        let mut replies =
            result.parts.iter().enumerate().filter(
                |(_, part)| matches!(part,MessagePart::ToolResult{call_id,..} if call_id==id),
            );
        let (call_index, MessagePart::ToolCall { name, call_id, .. }) = calls.next()? else {
            return None;
        };
        let (
            result_index,
            MessagePart::ToolResult {
                name: tool,
                is_error: false,
                truncated: false,
                images,
                ..
            },
        ) = replies.next()?
        else {
            return None;
        };
        if name != tool
            || !matches!(name.as_str(), "write" | "edit" | "apply_patch")
            || !images.is_empty()
            || calls.next().is_some()
            || replies.next().is_some()
        {
            return None;
        }
        Some(Self {
            assistant,
            result,
            call_index,
            result_index,
            name,
            call_id,
        })
    }

    fn key(&self) -> Result<SavedChangeKey, StorageError> {
        let mut digest = blake3::Hasher::new();
        serde_json::to_writer(
            &mut digest,
            &(
                self.assistant.session_id,
                self.assistant.id,
                self.assistant.created_at,
                &self.assistant.parts[self.call_index],
                self.result.id,
                self.result.created_at,
                &self.result.parts[self.result_index],
            ),
        )?;
        Ok(SavedChangeKey {
            session: self.assistant.session_id,
            message: self.assistant.id,
            result: self.result.id,
            call: self.call_id.to_owned(),
            name: self.name.to_owned(),
            parts: digest.finalize(),
        })
    }
}

/// Identity of an adjacent, successful native call/result pair in a
/// replayed window. Contains no arguments, outputs or file contents.
/// The local cache and current read policy must still match at display.
#[derive(Clone, PartialEq, Eq)]
pub struct SavedChangeKey {
    session: Uuid,
    message: Uuid,
    result: Uuid,
    call: String,
    name: String,
    parts: blake3::Hash,
}

impl SavedChangeKey {
    /// Capture only the newest eligible pairs for an explicit later review.
    /// An imported message can describe a call but cannot create its proof.
    pub fn visible(rows: &[Message]) -> Vec<Self> {
        let mut keys = Vec::new();
        for window in rows.windows(2).rev() {
            let (a, r) = (&window[0], &window[1]);
            if a.role != Role::Assistant
                || r.role != Role::Tool
                || a.session_id != r.session_id
                || a.parts.len() > 256
                || r.parts.len() > 256
            {
                continue;
            }
            for part in r.parts.iter().rev() {
                let MessagePart::ToolResult { call_id, name, .. } = part else {
                    continue;
                };
                if !matches!(name.as_str(), "write" | "edit" | "apply_patch") {
                    continue;
                }
                if let Some(key) = Pair::match_parts(a, r, call_id).and_then(|p| p.key().ok()) {
                    keys.push(key);
                    if keys.len() >= MAX_CHANGES {
                        return keys;
                    }
                }
            }
        }
        keys
    }

    /// Identify the owning card without exporting its payload.
    pub fn call(&self) -> (Uuid, Uuid, &str, &str) {
        (self.message, self.result, &self.call, &self.name)
    }

    /// Check that a restored body belongs to this card and its exact response.
    pub fn matches(&self, change: &SavedToolChange) -> bool {
        self.message == change.message_id
            && self.result == change.result_id
            && self.call == change.call_id
            && self.name == change.name
    }

    fn proof(
        &self,
        owner: &SessionRecord,
        body: &str,
        identity: (u64, u64),
    ) -> Result<blake3::Hash, StorageError> {
        let mut digest = blake3::Hasher::new();
        serde_json::to_writer(
            &mut digest,
            &(identity, &owner.workspace_path, owner.id, owner.created_at),
        )?;
        digest.update(self.parts.as_bytes());
        digest.update(body.as_bytes());
        Ok(digest.finalize())
    }
}

fn write(
    db: &Connection,
    owner: &SessionRecord,
    assistant: &Message,
    result: &Message,
    changes: &[(usize, &str)],
    identity: (u64, u64),
) -> Result<(), StorageError> {
    if !active(db, owner.id)? {
        return Ok(());
    }
    // The file tools snapshot before committing. Do not accept an arbitrary
    // command's diff, a symlink alias, or a redacted label as the subject.
    let mut subjects = HashSet::new();
    let mut statement = db.prepare_cached(
        "SELECT files_json FROM snapshots WHERE session_id=?1 AND message_id=?2
          AND octet_length(files_json)<=65536 LIMIT 129",
    )?;
    let mut rows = statement.query(params![owner.id.to_string(), assistant.id.to_string()])?;
    let mut remaining = 65536usize;
    while let Some(row) = rows.next()? {
        let json: String = row.get(0)?;
        let Some(left) = remaining.checked_sub(json.len()) else {
            return Ok(());
        };
        remaining = left;
        subjects.extend(serde_json::from_str::<Vec<String>>(&json)?);
        if subjects.len() > 512 {
            return Ok(());
        }
    }
    drop(rows);
    if subjects.is_empty() {
        return Ok(());
    }
    let now = now_millis();
    let mut retained = 0;
    let mut insert = db.prepare_cached(
        "INSERT INTO tool_changes(call_part,result_part,owner,call_id,created_at,bytes,body,proof)
         SELECT p.id,q.id,a.session_id,?1,?2,?3,?4,?5
           FROM messages a JOIN messages r ON r.session_id=a.session_id
           JOIN message_parts p ON p.message_id=a.id JOIN message_parts q ON q.message_id=r.id
          WHERE a.id=?6 AND r.id=?7 AND a.session_id=?8 AND a.role='assistant' AND r.role='tool'
            AND a.created_at=?9 AND r.created_at=?10
            AND p.seq=?11 AND p.kind='tool_call' AND p.payload_json=?12
            AND q.seq=?13 AND q.kind='tool_result' AND q.payload_json=?14
            AND r.seq=(SELECT min(seq) FROM messages WHERE session_id=a.session_id AND seq>a.seq)",
    )?;
    for &(index, body) in changes {
        let Some(MessagePart::ToolResult { call_id, .. }) = result.parts.get(index) else {
            continue;
        };
        let Some(pair) = Pair::match_parts(assistant, result, call_id) else {
            continue;
        };
        let Some(names) = paths::parse(body) else {
            continue;
        };
        if pair.result_index != index || !names.iter().all(|name| subjects.contains(*name)) {
            continue;
        }
        retained += insert.execute(params![
            pair.call_id,
            now,
            body.len() as i64,
            body,
            pair.key()?
                .proof(owner, body, identity)?
                .as_bytes()
                .as_slice(),
            assistant.id.to_string(),
            result.id.to_string(),
            owner.id.to_string(),
            assistant.created_at,
            result.created_at,
            pair.call_index as i64,
            serde_json::to_string(&assistant.parts[pair.call_index])?,
            index as i64,
            serde_json::to_string(&result.parts[index])?
        ])?;
    }
    if retained > 0 {
        prune(db, now)?;
    }
    Ok(())
}
