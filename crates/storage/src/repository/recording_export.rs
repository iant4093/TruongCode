//! Resolve the reviewed row and its recording disclosure in one read snapshot.
//! Ordinary clipboard export must never retrieve the recording payload. A
//! separate native file save opts in with its own maximum input size.
use super::{
    load_messages_on, select_session, Message, SessionRecord, SqliteRepository, StorageError,
};

/// Result of an owner-bound export check. Avoid deriving Debug or Serialize
/// on a result that can carry an entire conversation.
pub enum SessionExportHistory {
    /// Complete history or selected text in sequence order for the requested mode.
    Messages(Vec<Message>),
    /// Recording-bearing sessions require explicit native file export.
    NeedsRecordingSave,
    /// A recording-specific export was requested for an ordinary session.
    NoRecordings,
    /// Too large for the selected transfer format.
    TooLarge,
}

enum Scope {
    Ordinary,
    WithRecordings(usize),
    VisibleText(usize),
}

impl SqliteRepository {
    /// Check the exact saved row and load only a matching kind of export.
    /// None as the limit permits ordinary sessions only. A byte limit
    /// requires recordings and applies to all part JSON, including private
    /// provider data materialized during decode. The caller must still bound
    /// its own encoded file, which adds metadata, framing and indentation.
    /// A missing or changed row returns Ok(None) in either mode.
    pub fn session_export_history(
        &self,
        expected: &SessionRecord,
        recording_limit: Option<usize>,
    ) -> Result<Option<SessionExportHistory>, StorageError> {
        let scope = recording_limit.map_or(Scope::Ordinary, Scope::WithRecordings);
        self.read_export(expected, scope)
    }

    /// Read only user and assistant text for a text-only transfer. The
    /// limit covers the stored text JSON. Recordings still require a
    /// separate, explicit local save. No other part payload is decoded.
    pub fn session_export_text(
        &self,
        expected: &SessionRecord,
        limit: usize,
    ) -> Result<Option<SessionExportHistory>, StorageError> {
        self.read_export(expected, Scope::VisibleText(limit))
    }

    fn read_export(
        &self,
        expected: &SessionRecord,
        scope: Scope,
    ) -> Result<Option<SessionExportHistory>, StorageError> {
        let mut connection = self.lock()?;
        // CLI export pickers may already own a read-only snapshot.
        let tx;
        let db = if connection.is_autocommit() {
            tx = connection.transaction()?;
            &*tx
        } else {
            &*connection
        };
        if expected.workspace_path.trim().is_empty()
            || select_session(db, expected.id)?.as_ref() != Some(expected)
        {
            return Ok(None);
        }
        let id = expected.id.to_string();
        let recorded: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM messages m JOIN message_parts p ON m.id = p.message_id
                WHERE m.session_id = ?1 AND p.kind = 'recording')",
            [&id],
            |row| row.get(0),
        )?;
        match (scope, recorded) {
            (Scope::Ordinary | Scope::VisibleText(_), true) => {
                return Ok(Some(SessionExportHistory::NeedsRecordingSave))
            }
            (Scope::WithRecordings(_), false) => {
                return Ok(Some(SessionExportHistory::NoRecordings))
            }
            (Scope::VisibleText(limit), false) => {
                return visible_text(db, expected.id, limit).map(Some)
            }
            (Scope::WithRecordings(limit), true) => {
                // Bound row counts too. Empty messages and tiny part payloads
                // still allocate in the full decoder. Use the import ceilings.
                let (messages, parts, largest, bytes): (i64, i64, i64, i64) = db.query_row(
                    "SELECT count(*), sum(parts), max(parts), sum(bytes)
                     FROM (
                        SELECT count(p.id) AS parts, sum(length(CAST(p.payload_json AS BLOB))) AS bytes
                        FROM messages m LEFT JOIN message_parts p ON m.id = p.message_id
                        WHERE m.session_id = ?1 GROUP BY m.seq
                     )",
                    [&id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)),
                )?;
                if messages > 10_000
                    || parts > 100_000
                    || largest > 2_000
                    || bytes > i64::try_from(limit).unwrap_or(i64::MAX)
                {
                    return Ok(Some(SessionExportHistory::TooLarge));
                }
            }
            (Scope::Ordinary, false) => {}
        }
        let messages = load_messages_on(db, expected.id)?;
        Ok(Some(SessionExportHistory::Messages(messages)))
    }
}

// Check the limits before deserializing even the first text payload.
// Include only roles and parts that will actually be transferred. In
// particular, neither pass reads a hidden tool result or media body.
fn visible_text(
    db: &super::Connection,
    session: uuid::Uuid,
    limit: usize,
) -> Result<SessionExportHistory, StorageError> {
    let id = session.to_string();
    let (messages, parts, largest, bytes): (i64, i64, i64, i64) = db.query_row(
        "SELECT count(*), coalesce(sum(parts),0), coalesce(max(parts),0), coalesce(sum(bytes),0)
         FROM (
            SELECT count(*) AS parts, sum(length(CAST(p.payload_json AS BLOB))) AS bytes
            FROM messages m JOIN message_parts p ON p.message_id=m.id
            WHERE m.session_id=?1 AND m.role IN ('user','assistant') AND p.kind='text'
            GROUP BY m.seq
         )",
        [&id],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    if messages > 10_000
        || parts > 100_000
        || largest > 2_000
        || bytes > i64::try_from(limit).unwrap_or(i64::MAX)
    {
        return Ok(SessionExportHistory::TooLarge);
    }
    let mut statement = db.prepare(
        "SELECT m.id,m.role,m.created_at,p.kind,p.payload_json
         FROM messages m JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1 AND m.role IN ('user','assistant') AND p.kind='text'
         ORDER BY m.seq,p.seq",
    )?;
    let selected = super::decode_message_rows(session, &mut statement, [&id])?;
    Ok(SessionExportHistory::Messages(selected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{MessagePart, Role};
    use SessionExportHistory::*;

    #[test]
    fn visible_text_checks_owner_disclosure_and_size_before_loading_only_selected_parts() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let owner = repo
            .create_session(&NewSession::new("project", "local"))
            .unwrap();
        let id = owner.id;
        assert!(
            matches!(repo.session_export_text(&owner,0).unwrap(),Some(Messages(rows)) if rows.is_empty())
        );
        let text = MessagePart::text("hello α");
        let limit = serde_json::to_vec(&text).unwrap().len();
        let user = Message::new(
            id,
            Role::User,
            vec![MessagePart::image("image/png", "AAAA", None), text.clone()],
            3,
        );
        for message in [
            Message::text(id, Role::System, "do not send", 1),
            Message::text(id, Role::Tool, "private", 2),
            user.clone(),
        ] {
            repo.append_message(&message).unwrap();
        }
        let current = repo.get_session(id).unwrap().unwrap();
        let mut stale = current.clone();
        stale.title.push_str("changed");
        assert!(repo.session_export_text(&stale, limit).unwrap().is_none());
        let damage = |kind: &str| {
            repo.lock()
                .unwrap()
                .execute(
                    "UPDATE message_parts SET payload_json='invalid payload' WHERE kind=?1",
                    [kind],
                )
                .unwrap();
        };
        damage("image");
        assert!(matches!(
            repo.session_export_text(&current, limit - 1).unwrap(),
            Some(TooLarge)
        ));
        let Some(Messages(rows)) = repo.session_export_text(&current, limit).unwrap() else {
            panic!("text missing")
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, user.id);
        assert_eq!(rows[0].parts, vec![text]);
        damage("text");
        assert!(matches!(
            repo.session_export_text(&current, 0).unwrap(),
            Some(TooLarge)
        ));
        assert!(repo.session_export_text(&current, limit).is_err());
        let clip = MessagePart::recording("audio/wav", "AQ==", None);
        repo.append_message(&Message::new(id, Role::User, vec![clip], 4))
            .unwrap();
        let recorded = repo.get_session(id).unwrap().unwrap();
        assert!(matches!(
            repo.session_export_text(&recorded, 0).unwrap(),
            Some(NeedsRecordingSave)
        ));
    }

    #[test]
    fn exact_export_scope_and_byte_budget_precede_decode_even_for_damaged_rows() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let owner = repo
            .create_session(&NewSession::new("project", "local"))
            .unwrap();
        assert!(matches!(
            repo.session_export_history(&owner, Some(1000)).unwrap(),
            Some(NoRecordings)
        ));
        assert!(
            matches!(repo.session_export_history(&owner,None).unwrap(),Some(Messages(ref rows)) if rows.is_empty())
        );
        let note = MessagePart::text("東京");
        let clip = MessagePart::recording("audio/wav", "AQ==", Some("a.wav".into()));
        let limit =
            serde_json::to_vec(&note).unwrap().len() + serde_json::to_vec(&clip).unwrap().len();
        let item = Message::new(owner.id, Role::User, vec![note, clip], 1);
        repo.append_message(&item).unwrap();
        let row = repo.get_session(owner.id).unwrap().unwrap();
        for stale in [
            SessionRecord {
                workspace_path: "other".into(),
                ..row.clone()
            },
            SessionRecord {
                created_at: row.created_at + 1,
                ..row.clone()
            },
            SessionRecord {
                title: "stale".into(),
                ..row.clone()
            },
        ] {
            assert!(repo
                .session_export_history(&stale, Some(limit))
                .unwrap()
                .is_none());
        }
        assert!(matches!(
            repo.session_export_history(&row, None).unwrap(),
            Some(NeedsRecordingSave)
        ));
        assert!(matches!(
            repo.session_export_history(&row, Some(limit - 1)).unwrap(),
            Some(TooLarge)
        ));
        assert!(
            matches!(repo.session_export_history(&row,Some(limit)).unwrap(),Some(Messages(rows)) if rows==[item])
        );
        repo.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json = 'broken' WHERE kind = 'recording'",
                [],
            )
            .unwrap();
        assert!(matches!(
            repo.session_export_history(&row, None).unwrap(),
            Some(NeedsRecordingSave)
        ));
        assert!(matches!(
            repo.session_export_history(&row, Some(0)).unwrap(),
            Some(TooLarge)
        ));
        assert!(repo.session_export_history(&row, Some(limit)).is_err());
    }

    #[test]
    fn picker_snapshot_never_reopens_a_later_message_as_an_ordinary_export() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("local.db");
        let repo = SqliteRepository::open(&file).unwrap();
        let row = repo
            .create_session(&NewSession::new("here", "local"))
            .unwrap();
        let snapshot = SqliteRepository::reviewed_export(&file, "here", &row)
            .unwrap()
            .unwrap();
        repo.append_message(&Message::new(
            row.id,
            Role::User,
            vec![MessagePart::recording("audio/wav", "AQ==", None)],
            2,
        ))
        .unwrap();
        assert!(
            matches!(snapshot.session_export_history(&row,None).unwrap(),Some(Messages(rows)) if rows.is_empty())
        );
        let after = repo.get_session(row.id).unwrap().unwrap();
        assert!(matches!(
            repo.session_export_history(&after, None).unwrap(),
            Some(NeedsRecordingSave)
        ));
    }
}
