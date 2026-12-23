//! Read a structural summary without touching any message payload. Even a
//! session containing recordings too large to transfer can be summarized.
use super::{parse_role, Connection, Role, SessionRecord, SqliteRepository, StorageError};
use rusqlite::params;

// Each output row contributes at most one message wrapper and one part.
// Even the largest supported shape stays under the 32 MiB transfer limit.
// Empty messages also consume a row; never present a partial summary.
const MAX_ROWS: i64 = 100_000;
const PUBLIC_KINDS: [&str; 9] = [
    "text",
    "reasoning",
    "tool_call",
    "tool_result",
    "image",
    "document",
    "recording",
    "compaction",
    "step_meta",
];

/// One message's public structure, containing no text, identifiers, times,
/// filenames, lengths, signatures, tool names, arguments, or media data.
#[derive(Debug, PartialEq, Eq)]
pub struct SessionShapeMessage {
    /// Stored conversation role.
    pub role: Role,
    /// Ordered public kind labels from a fixed allowlist.
    pub kinds: Vec<&'static str>,
}

impl SqliteRepository {
    /// Only the exact session selected by the caller may supply the shape.
    /// A stale owner, invalid role or kind, or excessive output returns
    /// Ok(None). A session without messages has a valid empty shape.
    pub fn session_export_shape(
        &self,
        expected: &SessionRecord,
    ) -> Result<Option<Vec<SessionShapeMessage>>, StorageError> {
        let mut connection = self.lock()?;
        // Reuse the CLI picker's immutable read snapshot when present.
        let tx;
        let db = if connection.is_autocommit() {
            tx = connection.transaction()?;
            &*tx
        } else {
            &*connection
        };
        let owned: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND parent_id IS ?2
             AND workspace_path=?3 AND created_at=?4 AND updated_at=?5
             AND mode=?6 AND model_id=?7 AND title=?8)",
            params![
                expected.id.to_string(),
                expected.parent_id.map(|id| id.to_string()),
                expected.workspace_path,
                expected.created_at,
                expected.updated_at,
                expected.mode.as_str(),
                expected.model_id,
                expected.title
            ],
            |row| row.get(0),
        )?;
        if !owned || expected.workspace_path.trim().is_empty() {
            return Ok(None);
        }
        ordered_shape(db, expected.id, MAX_ROWS)
    }
}

fn ordered_shape(
    db: &Connection,
    id: uuid::Uuid,
    limit: i64,
) -> Result<Option<Vec<SessionShapeMessage>>, StorageError> {
    // Keep replay-only messages as empty rows by filtering on the LEFT
    // JOIN rather than after it. Select neither payload_json nor part IDs.
    let mut statement = db.prepare_cached(
        "SELECT m.seq, m.role, p.kind FROM messages m
         LEFT JOIN message_parts p ON p.message_id=m.id AND p.kind!='provider_replay'
         WHERE m.session_id=?1 ORDER BY m.seq, p.seq LIMIT ?2",
    )?;
    let mut rows = statement.query(params![id.to_string(), limit + 1])?;
    let mut messages = Vec::new();
    let mut previous = None;
    let mut count = 0;
    while let Some(row) = rows.next()? {
        if count == limit {
            return Ok(None);
        }
        count += 1;
        let sequence: i64 = row.get(0)?;
        if previous != Some(sequence) {
            let Some(role) = row
                .get_ref(1)?
                .as_str()
                .ok()
                .filter(|raw| raw.len() <= 9)
                .and_then(|raw| parse_role(raw).ok())
            else {
                return Ok(None);
            };
            messages.push(SessionShapeMessage {
                role,
                kinds: Vec::new(),
            });
            previous = Some(sequence);
        }
        match row.get_ref(2)? {
            rusqlite::types::ValueRef::Null => {}
            rusqlite::types::ValueRef::Text(raw) => {
                let Some(kind) = PUBLIC_KINDS.into_iter().find(|kind| kind.as_bytes() == raw)
                else {
                    return Ok(None);
                };
                if let Some(message) = messages.last_mut() {
                    message.kinds.push(kind);
                }
            }
            _ => return Ok(None),
        }
    }
    Ok(Some(messages))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, MessagePart};

    #[test]
    fn projection_requires_no_payload_column_and_bounds_empty_and_private_rows() {
        // A minimal read fixture with no content column at all. Accidentally
        // requesting the body, even to discard it, makes the query fail.
        let db = Connection::open_in_memory().unwrap();
        let id = uuid::Uuid::new_v4();
        db.execute_batch(
            "CREATE TABLE messages(id INTEGER,session_id TEXT,seq INTEGER,role TEXT);
            CREATE TABLE message_parts(message_id INTEGER,seq INTEGER,kind TEXT NOT NULL);
            INSERT INTO message_parts VALUES
            (1,3,'recording'),(1,2,'provider_replay'),(1,1,'text'),(2,1,'provider_replay');",
        )
        .unwrap();
        db.execute(
            "INSERT INTO messages VALUES
            (3,?1,2,'tool'),(2,?1,1,'assistant'),(1,?1,0,'user')",
            [id.to_string()],
        )
        .unwrap();
        assert!(ordered_shape(&db, id, 3).unwrap().is_none());
        assert_eq!(
            ordered_shape(&db, id, 4).unwrap().unwrap(),
            [
                SessionShapeMessage {
                    role: Role::User,
                    kinds: vec!["text", "recording"]
                },
                SessionShapeMessage {
                    role: Role::Assistant,
                    kinds: vec![]
                },
                SessionShapeMessage {
                    role: Role::Tool,
                    kinds: vec![]
                },
            ]
        );
        for invalid in ["private-kind", "", "Text", "recording\0hidden"] {
            db.execute(
                "UPDATE message_parts SET kind=?1 WHERE message_id=1 AND seq=1",
                [invalid],
            )
            .unwrap();
            assert!(ordered_shape(&db, id, 4).unwrap().is_none());
        }
        db.execute("DELETE FROM message_parts", []).unwrap();
        db.execute("UPDATE messages SET role='private-role' WHERE id=3", [])
            .unwrap();
        assert!(ordered_shape(&db, id, 4).unwrap().is_none());
    }

    #[test]
    fn picker_shape_uses_its_original_snapshot_and_refuses_a_replaced_owner() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("local.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let row = repo
            .create_session(&NewSession::new("here", "local"))
            .unwrap();
        repo.append_message(&Message::new(
            row.id,
            Role::User,
            vec![MessagePart::recording(
                "audio/wav",
                "opaque",
                Some("private.wav".into()),
            )],
            1,
        ))
        .unwrap();
        let selected = repo.get_session(row.id).unwrap().unwrap();
        let snapshot = SqliteRepository::reviewed_export(&path, "here", &selected)
            .unwrap()
            .unwrap();
        repo.delete_session(row.id).unwrap();
        assert!(repo.session_export_shape(&selected).unwrap().is_none());
        assert_eq!(
            snapshot.session_export_shape(&selected).unwrap().unwrap(),
            [SessionShapeMessage {
                role: Role::User,
                kinds: vec!["recording"]
            }]
        );
    }
}
