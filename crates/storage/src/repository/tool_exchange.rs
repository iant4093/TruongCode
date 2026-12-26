//! A small local projection used to verify a previously observed tool
//! invocation. A chat can contain years of history and binary attachments.
//! Do not fetch any of that just to open a live preview.
use super::{
    append_message_row, decode_message_rows, select_session, Message, MessagePart, Role,
    SqliteRepository, StorageError,
};
use uuid::Uuid;

impl SqliteRepository {
    /// Record an already finished command subtask in its parent. A reader
    /// must never see a synthetic call without its receipt, and a competing
    /// writer must never be able to insert another turn between the two.
    pub fn append_subtask_exchange(
        &self,
        call: &Message,
        result: &Message,
    ) -> Result<(), StorageError> {
        let invalid = || StorageError::InvalidData {
            column: "messages.session_id",
            value: "inconsistent subtask exchange".to_owned(),
        };
        let (
            [MessagePart::ToolCall {
                name,
                call_id,
                arguments,
            }],
            [MessagePart::ToolResult {
                name: tool,
                call_id: receipt,
                ..
            }],
        ) = (call.parts.as_slice(), result.parts.as_slice())
        else {
            return Err(invalid());
        };
        // Command subtasks use the child UUID as the parent delegation
        // message UUID. This is also the owner of its undo snapshots.
        let child_id = call.id;
        if call.session_id != result.session_id
            || call.session_id == child_id
            || call.role != Role::Assistant
            || result.role != Role::Tool
            || name != "subtask"
            || tool != name
            || call_id != receipt
            || *call_id != format!("subtask-{child_id}")
            || arguments
                .get("session_id")
                .and_then(serde_json::Value::as_str)
                != Some(child_id.to_string().as_str())
        {
            return Err(invalid());
        }

        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let parent = select_session(&tx, call.session_id)?
            .ok_or(StorageError::SessionNotFound(call.session_id))?;
        let child =
            select_session(&tx, child_id)?.ok_or(StorageError::SessionNotFound(child_id))?;
        if child.parent_id != Some(parent.id) || child.workspace_path != parent.workspace_path {
            return Err(invalid());
        }
        append_message_row(&tx, call)?;
        append_message_row(&tx, result)?;
        tx.commit()?;
        Ok(())
    }

    /// Return only the tool parts of one assistant message and its immediately
    /// following result in an unarchived primary chat's current user turn.
    /// Resolve ownership and both sides together, prior to filtering parts.
    /// Never pair across an intervening message, even one with no parts.
    pub fn current_tool_exchange(
        &self,
        workspace: &str,
        session_id: Uuid,
        session_created_at: i64,
        message_id: Uuid,
    ) -> Result<Option<(Message, Message)>, StorageError> {
        let connection = self.lock()?;
        let mut statement=connection.prepare_cached(
            "WITH pair AS (
                SELECT id,role,created_at,seq FROM messages
                WHERE session_id=?1 AND seq >= (
                    SELECT a.seq FROM messages a
                    JOIN sessions s ON a.session_id=s.id
                    WHERE s.id=?1 AND a.id=?2 AND s.workspace_path=?3
                        AND s.created_at=?4 AND s.parent_id IS NULL AND a.role='assistant'
                        AND NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)
                        AND NOT EXISTS(SELECT 1 FROM messages later
                            WHERE later.session_id=?1 AND later.seq>a.seq AND later.role='user')
                ) ORDER BY seq LIMIT 2
            )
            SELECT m.id,m.role,m.created_at,p.kind,p.payload_json
            FROM pair m LEFT JOIN message_parts p ON p.message_id=m.id
                AND p.kind IN ('tool_call','tool_result')
            ORDER BY m.seq,p.seq"
        )?;
        let rows = decode_message_rows(
            session_id,
            &mut statement,
            rusqlite::params![
                session_id.to_string(),
                message_id.to_string(),
                workspace,
                session_created_at
            ],
        )?;
        let mut iter = rows.into_iter();
        Ok(match (iter.next(), iter.next()) {
            (Some(call), Some(result))
                if call.id == message_id
                    && call.role == Role::Assistant
                    && result.role == Role::Tool
                    && !call.parts.is_empty()
                    && !result.parts.is_empty() =>
            {
                Some((call, result))
            }
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    fn fixture() -> (SqliteRepository, Uuid, Uuid) {
        let db = SqliteRepository::open_in_memory().unwrap();
        let parent = db.create_session(&NewSession::new("/work", "m")).unwrap();
        let child = db
            .create_session(&NewSession::new("/work", "m").with_parent_id(parent.id))
            .unwrap();
        (db, parent.id, child.id)
    }

    fn exchange(parent: Uuid, child: Uuid) -> (Message, Message) {
        let id = format!("subtask-{child}");
        let mut call = Message::new(
            parent,
            Role::Assistant,
            vec![MessagePart::tool_call(
                &id,
                "subtask",
                serde_json::json!({"session_id":child}),
            )],
            4,
        );
        call.id = child;
        let result = Message::new(
            parent,
            Role::Tool,
            vec![MessagePart::cancelled_tool_result(
                &id,
                "subtask",
                "The subtask was cancelled.",
            )],
            5,
        );
        (call, result)
    }

    #[test]
    fn a_conflict_on_the_receipt_rolls_back_the_call_and_permits_an_exact_retry() {
        let (db, parent, child) = fixture();
        let (call, result) = exchange(parent, child);
        let prior = Message::text(parent, Role::User, "earlier prompt", 3);
        db.append_message(&prior).unwrap();
        let mut duplicate = result.clone();
        duplicate.id = prior.id;
        assert!(matches!(db.append_subtask_exchange(&call,&duplicate),
            Err(StorageError::MessageAlreadyExists(id)) if id==prior.id));
        assert_eq!(
            db.load_messages(parent).unwrap(),
            std::slice::from_ref(&prior)
        );
        db.append_subtask_exchange(&call, &result).unwrap();
        assert!(matches!(db.append_subtask_exchange(&call,&result),
            Err(StorageError::MessageAlreadyExists(id)) if id==child));
        let next = Message::text(parent, Role::User, "after", 6);
        assert_eq!(db.append_message(&next).unwrap(), 3);
        assert_eq!(
            db.load_messages(parent).unwrap(),
            [prior, call, result, next]
        );
        assert!(db.load_messages(child).unwrap().is_empty());
    }

    #[test]
    fn subtask_pairs_reject_mismatched_owners_ids_and_results_before_publishing() {
        let (db, parent, child) = fixture();
        let other = db
            .create_session(&NewSession::new("/work", "m"))
            .unwrap()
            .id;
        let (call, result) = exchange(parent, child);
        let (foreign, foreign_result) = exchange(other, child);
        assert!(db
            .append_subtask_exchange(&foreign, &foreign_result)
            .is_err());
        assert!(db.append_subtask_exchange(&call, &foreign_result).is_err());
        let mut wrong = call.clone();
        wrong.id = other;
        assert!(db.append_subtask_exchange(&wrong, &result).is_err());
        let mut wrong = result.clone();
        wrong.parts = vec![MessagePart::tool_result(
            "foreign", "subtask", "ok", false, false,
        )];
        assert!(db.append_subtask_exchange(&call, &wrong).is_err());
        wrong.parts = vec![MessagePart::tool_result(
            format!("subtask-{child}"),
            "read",
            "ok",
            false,
            false,
        )];
        assert!(db.append_subtask_exchange(&call, &wrong).is_err());
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET workspace_path='/moved' WHERE id=?1",
                [child.to_string()],
            )
            .unwrap();
        assert!(db.append_subtask_exchange(&call, &result).is_err());
        for id in [parent, child, other] {
            assert!(db.load_messages(id).unwrap().is_empty());
        }
    }
}
