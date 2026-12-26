//! Imported messages and their new parent become visible in one commit.
use super::{
    insert_message_row, insert_session_row, session_record, Message, NewSession,
    SessionDeleteReview, SessionRecord, SqliteRepository, StorageError, Transaction, Uuid,
};

mod duplicate;

/// A duplicate check never returns an existing chat or its identity.
pub enum CheckedImport {
    /// A current local conversation already has the requested content.
    Skipped,
    /// A fresh chat was committed. Its review refers only to the new row.
    Created {
        /// The same owner-bound review as an unconditional import.
        review: Box<SessionDeleteReview>,
        /// The input or local history could not be fully compared.
        incomplete: bool,
    },
}

fn prepare(
    new: &NewSession,
    build: impl FnOnce(Uuid) -> Vec<Message>,
) -> Result<(SessionRecord, Vec<Message>), StorageError> {
    if new.parent_id.is_some() {
        return Err(StorageError::InvalidData {
            column: "parent_id",
            value: "primary chat required".into(),
        });
    }
    let session = session_record(new);
    let messages = build(session.id);
    Ok((session, messages))
}

impl SqliteRepository {
    /// Install validated history as a new top-level chat. Build messages
    /// with the new owner before locking SQLite. The returned review was
    /// captured before commit so a desktop activation failure can only
    /// roll back a chat that another client has left untouched.
    pub fn import_session_history(
        &self,
        new: &NewSession,
        build: impl FnOnce(Uuid) -> Vec<Message>,
    ) -> Result<SessionDeleteReview, StorageError> {
        let (session, messages) = prepare(new, build)?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let review = stage(&tx, &session, &messages)?;
        tx.commit()?;
        Ok(review)
    }

    /// Skip only an exact nonempty conversation in this workspace. Supply a
    /// flag per message indicating whether the file specified its timestamp.
    /// Generated timestamps, session IDs and message IDs are not evidence of
    /// equality. Compare and insert under a single writer transaction.
    pub fn import_session_unless_identical(
        &self,
        new: &NewSession,
        supplied_times: &[bool],
        build: impl FnOnce(Uuid) -> Vec<Message>,
    ) -> Result<CheckedImport, StorageError> {
        let (session, messages) = prepare(new, build)?;
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let result = match duplicate::check(&tx, &session, &messages, supplied_times)? {
            duplicate::Check::Identical => CheckedImport::Skipped,
            check => CheckedImport::Created {
                review: Box::new(stage(&tx, &session, &messages)?),
                incomplete: check == duplicate::Check::Incomplete,
            },
        };
        tx.commit()?;
        Ok(result)
    }
}

fn stage(
    tx: &Transaction<'_>,
    session: &SessionRecord,
    messages: &[Message],
) -> Result<SessionDeleteReview, StorageError> {
    insert_session_row(tx, session)?;
    for (index, message) in messages.iter().enumerate() {
        if message.session_id != session.id {
            return Err(StorageError::MessageSessionMismatch {
                id: message.id,
                expected: session.id,
                actual: message.session_id,
            });
        }
        let seq = i64::try_from(index).map_err(|_| StorageError::InvalidData {
            column: "messages.seq",
            value: index.to_string(),
        })?;
        insert_message_row(tx, message, seq)?;
    }
    SessionDeleteReview::read(tx, session.id, &session.workspace_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::{MessagePart, Role};

    fn chat() -> NewSession {
        NewSession::new("/workspace", "test").with_title("Reviewed")
    }

    fn messages(id: Uuid) -> Vec<Message> {
        vec![
            Message::new(id, Role::User, vec![MessagePart::text("one")], 40),
            Message::new(
                id,
                Role::Assistant,
                vec![MessagePart::text("two"), MessagePart::text("three")],
                16,
            ),
        ]
    }

    #[test]
    fn another_connection_sees_only_committed_history_in_export_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("import.db");
        let writer = SqliteRepository::open(&path).unwrap();
        let reader = SqliteRepository::open(&path).unwrap();
        let session = session_record(&chat());
        let history = messages(session.id);
        let mut db = writer.lock().unwrap();
        let tx = db.transaction().unwrap();
        stage(&tx, &session, &history).unwrap();
        assert!(reader.list_sessions().unwrap().is_empty());
        tx.commit().unwrap();
        assert_eq!(reader.get_session(session.id).unwrap().unwrap(), session);
        assert_eq!(reader.load_messages(session.id).unwrap(), history);
    }

    #[test]
    fn a_late_owner_or_part_failure_rolls_back_the_whole_import() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let existing = repo.create_session(&chat()).unwrap();
        let result = repo.import_session_history(&chat(), |id| {
            let mut rows = messages(id);
            rows[1].session_id = existing.id;
            rows
        });
        assert!(matches!(
            result,
            Err(StorageError::MessageSessionMismatch { .. })
        ));
        repo.lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_last BEFORE INSERT ON message_parts WHEN NEW.seq=1
             BEGIN SELECT RAISE(FAIL, 'simulated write error'); END;",
            )
            .unwrap();
        assert!(repo.import_session_history(&chat(), messages).is_err());
        assert_eq!(repo.list_sessions().unwrap(), vec![existing]);
        let db = repo.lock().unwrap();
        for table in ["messages", "message_parts"] {
            assert_eq!(
                db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }

    #[test]
    fn failed_open_can_discard_an_unchanged_import_but_never_a_second_clients_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("restore.db");
        let writer = SqliteRepository::open(&path).unwrap();
        let editor = SqliteRepository::open(&path).unwrap();
        let first = writer.import_session_history(&chat(), messages).unwrap();
        writer.delete_session_if_current(&first, None).unwrap();
        assert!(editor.list_sessions().unwrap().is_empty());
        let second = writer.import_session_history(&chat(), messages).unwrap();
        let id = second.root().id;
        let mut changed = editor.load_messages(id).unwrap().remove(1);
        changed.parts = vec![MessagePart::text("edited")];
        editor.save_message(&changed).unwrap();
        assert!(matches!(
            writer.delete_session_if_current(&second, None),
            Err(StorageError::SessionDeleteChanged(_))
        ));
        assert_eq!(writer.load_messages(id).unwrap()[1], changed);
    }
}
