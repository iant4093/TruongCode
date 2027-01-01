//! A text checkpoint authorizes omitting covered content only for the
//! current provider request. Leave all row identities in place so step
//! accounting, task pairing and the next compaction see the original order.

use super::{load_messages_on, title_review};
use crate::repository::{decode_message_rows, StorageError};
use opencode_core::{Message, MessagePart};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

/// Use only an unambiguous, single-part user summary with a real, earlier
/// cutoff in the same session. In particular never skip an invalid latest
/// summary to use an older one. The full history handles legacy shapes.
fn cutoff(db: &Connection, session: &str) -> Result<Option<i64>, StorageError> {
    // Most sessions have no checkpoint. Probe only user rows before
    // joining parts so a long series of tool calls costs no second read
    // of its payload pages. Verify there is no later non-user marker
    // before trusting a match (imported or legacy transcripts).
    let latest = db
        .query_row(
            "SELECT m.seq, p.payload_json,
            (SELECT count(*) FROM message_parts WHERE message_id=m.id)
         FROM messages m CROSS JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1 AND m.role='user' AND p.kind='compaction'
         ORDER BY m.seq DESC LIMIT 1",
            [session],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((seq, payload, 1)) = latest else {
        return Ok(None);
    };
    let MessagePart::Compaction {
        compacted_up_to_message_id,
        ..
    } = serde_json::from_str(&payload)?
    else {
        return Ok(None);
    };
    Ok(db
        .query_row(
            "SELECT seq FROM messages m
         WHERE m.id=?1 AND m.session_id=?2 AND m.seq<?3
           AND NOT EXISTS(SELECT 1 FROM message_parts p
                          WHERE p.message_id=m.id AND p.kind='compaction')
           AND NOT EXISTS(
               SELECT 1 FROM messages n CROSS JOIN message_parts p ON p.message_id=n.id
               WHERE n.session_id=?2 AND n.seq>?3 AND n.role<>'user' AND p.kind='compaction'
           )",
            params![compacted_up_to_message_id.to_string(), session, seq],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn load(db: &Connection, id: Uuid) -> Result<Vec<Message>, StorageError> {
    let session = id.to_string();
    let Some(end) = cutoff(db, &session)? else {
        return load_messages_on(db, id);
    };
    let source = title_review::source_seq(db, &session)?;
    // The runner restores the latest successful task list by inspecting
    // adjacent assistant/tool pairs. Preserve complete batches, including
    // duplicate call IDs, errors and later malformed replacements. Use
    // the next actual row, not seq+1, since history can contain gaps.
    let mut statement = db.prepare(
        "WITH task_calls AS MATERIALIZED (
           SELECT DISTINCT m.seq FROM messages m
           CROSS JOIN message_parts p ON p.message_id=m.id
           WHERE m.session_id=?1 AND m.seq<=?2 AND m.role='assistant'
             AND CASE WHEN p.kind='tool_call'
                      THEN json_extract(p.payload_json,'$.name')='todowrite' ELSE 0 END
         ), keep AS (
           SELECT seq FROM task_calls
           UNION ALL
           SELECT n.seq FROM task_calls c JOIN messages n
             ON n.session_id=?1 AND n.role='tool' AND n.seq=(
               SELECT seq FROM messages WHERE session_id=?1 AND seq>c.seq ORDER BY seq LIMIT 1
             )
         )
         SELECT m.id,m.role,m.created_at,p.kind,p.payload_json FROM messages m
         LEFT JOIN message_parts p ON p.message_id=m.id AND
            (m.seq>?2 OR m.seq=?3 OR m.seq IN (SELECT seq FROM keep))
         WHERE m.session_id=?1 ORDER BY m.seq,p.seq",
    )?;
    decode_message_rows(id, &mut statement, params![session, end, source])
}
