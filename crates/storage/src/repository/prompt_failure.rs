//! A failed request is display metadata, never another conversation row.
//! A part gets a fresh local ID on every rewrite. Binding to that ID avoids
//! carrying a failure into edits, rewinds, copies, forks or imports.
use super::{select_session, SessionRecord, SqliteRepository, StorageError};
use opencode_core::{agent::PromptFailure, Message, Role};
use rusqlite::{params, Transaction};
use std::collections::HashMap;
use uuid::Uuid;

fn code(kind: PromptFailure) -> i64 {
    match kind {
        PromptFailure::AccessDenied => 1,
        PromptFailure::RateLimited => 2,
        PromptFailure::Rejected => 3,
        PromptFailure::Connection => 4,
        PromptFailure::Failed => 5,
    }
}

fn category(value: i64) -> Option<PromptFailure> {
    Some(match value {
        1 => PromptFailure::AccessDenied,
        2 => PromptFailure::RateLimited,
        3 => PromptFailure::Rejected,
        4 => PromptFailure::Connection,
        5 => PromptFailure::Failed,
        _ => return None,
    })
}

// Check every part before writing. The user may have changed this row
// under the same message ID while the provider was working.
fn current_part(tx: &Transaction<'_>, prompt: &Message) -> Result<Option<String>, StorageError> {
    let mut stmt = tx.prepare(
        "SELECT p.id,p.seq,p.kind,p.payload_json FROM messages m
        JOIN message_parts p ON p.message_id=m.id
        WHERE m.session_id=?1 AND m.id=?2 AND m.role='user' AND m.created_at=?3
        AND NOT EXISTS(SELECT 1 FROM messages newer
            WHERE newer.session_id=m.session_id AND newer.seq>m.seq)
        ORDER BY p.seq",
    )?;
    let mut rows = stmt.query(params![
        prompt.session_id.to_string(),
        prompt.id.to_string(),
        prompt.created_at
    ])?;
    let mut first = None;
    for (index, part) in prompt.parts.iter().enumerate() {
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        if usize::try_from(row.get::<_, i64>(1)?).ok() != Some(index)
            || row.get::<_, String>(2)? != part.kind()
            || row.get_ref(3)?.as_bytes().ok() != Some(serde_json::to_vec(part)?.as_slice())
        {
            return Ok(None);
        }
        if index == 0 {
            first = Some(row.get(0)?);
        }
    }
    Ok(if rows.next()?.is_some() { None } else { first })
}

pub(super) fn record(
    tx: &Transaction<'_>,
    session: &SessionRecord,
    prompt: &Message,
    failure: PromptFailure,
) -> Result<(), StorageError> {
    if session.parent_id.is_some()
        || prompt.session_id != session.id
        || prompt.role != Role::User
        || prompt.id.is_nil()
    {
        return Ok(());
    }
    let Some(part) = current_part(tx, prompt)? else {
        return Ok(());
    };
    // Install lazily, in the same transaction as the verified write.
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS prompt_failures (
        message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        part_id TEXT NOT NULL UNIQUE REFERENCES message_parts(id) ON DELETE CASCADE,
        session_created INTEGER NOT NULL,
        prompt_created INTEGER NOT NULL,
        kind INTEGER NOT NULL CHECK(kind BETWEEN 1 AND 5)
    );",
    )?;
    tx.execute(
        "INSERT INTO prompt_failures (message_id,part_id,session_created,prompt_created,kind)
            VALUES(?1,?2,?3,?4,?5) ON CONFLICT(message_id) DO NOTHING",
        params![
            prompt.id.to_string(),
            part,
            session.created_at,
            prompt.created_at,
            code(failure)
        ],
    )?;
    Ok(())
}

impl SqliteRepository {
    /// Private display annotations for the specified primary chat and visible
    /// user messages only. This read never creates the optional table.
    pub fn prompt_failures(
        &self,
        session: &SessionRecord,
        messages: &[Message],
    ) -> Result<HashMap<Uuid, PromptFailure>, StorageError> {
        let mut found = HashMap::new();
        if session.parent_id.is_some()
            || !messages.iter().any(|m| m.role == Role::User)
            || messages.iter().any(|m| m.session_id != session.id)
        {
            return Ok(found);
        }
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;
        if !tx.query_row("SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='prompt_failures')",[],|row|row.get::<_,bool>(0))? {
            return Ok(found);
        }
        let Some(current) = select_session(&tx, session.id)? else {
            return Ok(found);
        };
        if current.workspace_path != session.workspace_path
            || current.created_at != session.created_at
            || current.parent_id.is_some()
        {
            return Ok(found);
        }
        // Use bounded lookups even if the rest of this chat is very large.
        let mut stmt = tx.prepare(
            "SELECT f.message_id,f.kind,m.created_at FROM prompt_failures f
             JOIN messages m ON m.id=f.message_id AND m.created_at=f.prompt_created
             JOIN message_parts p ON p.id=f.part_id AND p.message_id=m.id AND p.seq=0
             WHERE m.session_id=?1 AND m.role='user' AND f.session_created=?2
             AND f.message_id IN (SELECT value FROM json_each(?3))",
        )?;
        let id = session.id.to_string();
        for chunk in messages.chunks(256) {
            let users = chunk
                .iter()
                .filter(|m| m.role == Role::User && !m.id.is_nil())
                .map(|m| (m.id, m.created_at))
                .collect::<HashMap<_, _>>();
            if users.is_empty() {
                continue;
            }
            let ids = serde_json::to_string(&users.keys().collect::<Vec<_>>())?;
            let mut rows = stmt.query(params![id, session.created_at, ids])?;
            while let Some(row) = rows.next()? {
                let Ok(message) = Uuid::parse_str(&row.get::<_, String>(0)?) else {
                    continue;
                };
                if let Some(kind) = category(row.get(1)?) {
                    if users.get(&message) == Some(&row.get(2)?) {
                        found.insert(message, kind);
                    }
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests;
