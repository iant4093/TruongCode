//! Commit one reviewed prompt before handing any context to a model.
use super::{revision, select_session, SessionRecord, SqliteRepository, StorageError};
use crate::repository::{append_message_row, goals, SessionGoal};
use opencode_core::{Message, MessagePart, Role};
use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

fn primary(db: &Connection, expected: &SessionRecord) -> Result<bool, StorageError> {
    if expected.parent_id.is_some() || select_session(db, expected.id)?.as_ref() != Some(expected) {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
        [expected.id.to_string()],
        |row| row.get(0),
    )?)
}

impl SqliteRepository {
    /// Bind a proposed send to the exact primary conversation, without
    /// reading any of its messages into the proposing chat. An existing
    /// review from another window can share this revision until a write.
    pub fn review_prompt(&self, expected: &SessionRecord) -> Result<Option<Uuid>, StorageError> {
        self.review_primary_prompt(expected, false)
    }

    /// Bind an initial send only while a newly created chat is still empty.
    /// A named chat is eligible. Hidden and non-text messages count as history.
    pub fn review_empty_prompt(
        &self,
        expected: &SessionRecord,
    ) -> Result<Option<Uuid>, StorageError> {
        self.review_primary_prompt(expected, true)
    }

    /// Release an unused first-goal review. Only an unchanged, untitled
    /// primary created for the review is eligible. Recheck its exact stamp
    /// and every relationship under the same writer as the deletion.
    pub fn discard_empty_goal_review(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
    ) -> Result<bool, StorageError> {
        if !expected.title.is_empty() || expected.parent_id.is_some() {
            return Ok(false);
        }
        let mut db = self.lock()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(false);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !primary(&tx, expected)? || revision::current(&tx, expected.id)? != Some(stamp) {
            return Ok(false);
        }
        let deleted=tx.execute(
            "DELETE FROM sessions WHERE id=?1
                AND NOT EXISTS(SELECT 1 FROM sessions WHERE parent_id=?1)
                AND NOT EXISTS(SELECT 1 FROM messages WHERE session_id=?1)
                AND NOT EXISTS(SELECT 1 FROM session_goals WHERE session_id=?1)
                AND NOT EXISTS(SELECT 1 FROM session_fork_origins WHERE session_id=?1 OR source_session_id=?1)",
            [expected.id.to_string()],
        )?;
        tx.commit()?;
        Ok(deleted == 1)
    }

    fn review_primary_prompt(
        &self,
        expected: &SessionRecord,
        require_empty: bool,
    ) -> Result<Option<Uuid>, StorageError> {
        let mut db = self.lock()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(None);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !primary(&tx, expected)?
            || (require_empty
                && !tx.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM messages WHERE session_id=?1)",
                    [expected.id.to_string()],
                    |row| row.get::<_, bool>(0),
                )?)
        {
            return Ok(None);
        }
        let stamp = revision::review(&tx, expected.id)?;
        tx.commit()?;
        Ok(stamp)
    }

    /// Append a single new text prompt while its review still matches.
    /// Unlike a separate check followed by save_message, no other SQLite
    /// connection can insert a turn between validation and persistence.
    /// The append itself consumes the revision, including copies held by
    /// other clients. A false return leaves the conversation untouched.
    pub fn append_reviewed_prompt(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
        message: &Message,
    ) -> Result<bool, StorageError> {
        self.append_checked_prompt(expected, stamp, message, None)
    }

    /// Start or replace a goal and append its exact user-authored objective
    /// in one commit. A stale goal, prompt review or primary chat changes
    /// neither the transcript nor the saved goal.
    pub fn append_goal_prompt(
        &self,
        owner: &SessionRecord,
        reviewed: Uuid,
        expected_goal: Option<Uuid>,
        next: &SessionGoal,
        message: &Message,
    ) -> Result<bool, StorageError> {
        self.append_checked_prompt(owner, reviewed, message, Some((expected_goal, next)))
    }

    fn append_checked_prompt(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
        message: &Message,
        goal: Option<(Option<Uuid>, &SessionGoal)>,
    ) -> Result<bool, StorageError> {
        let [MessagePart::Text { text }] = message.parts.as_slice() else {
            return Ok(false);
        };
        if message.session_id != expected.id
            || message.role != Role::User
            || text.trim().is_empty()
            || goal.is_some_and(|(_, next)| &next.objective != text)
        {
            return Ok(false);
        }
        let mut db = self.lock()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(false);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !primary(&tx, expected)? || revision::current(&tx, expected.id)? != Some(stamp) {
            return Ok(false);
        }
        if let Some((previous, next)) = goal {
            if !goals::exchange(&tx, expected, previous, Some(next))? {
                return Ok(false);
            }
        }
        append_message_row(&tx, message)?;
        // A trigger can silently ignore a write. Verify the single text
        // part was stored and the review consumed before committing.
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM message_parts WHERE message_id=?1 AND seq=0 AND kind='text')
                AND NOT EXISTS(SELECT 1 FROM chat_window_reviews WHERE session_id=?2)",
            [message.id.to_string(), expected.id.to_string()],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(StorageError::InvalidData {
                column: "reviewed_prompt",
                value: "incomplete write".into(),
            });
        }
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    fn prompt(id: Uuid) -> Message {
        Message::text(id, Role::User, "approved", 22)
    }

    #[test]
    fn first_goal_cleanup_only_releases_the_unchanged_empty_primary_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let review = || {
            let row = repo
                .create_session(&NewSession::new("/work", "model"))
                .unwrap();
            let stamp = repo.review_empty_prompt(&row).unwrap().unwrap();
            (row, stamp)
        };
        for change in [
            "unmodified",
            "agent",
            "child",
            "title",
            "message",
            "archived",
        ] {
            let (row, stamp) = review();
            assert!(!repo
                .discard_empty_goal_review(&row, Uuid::new_v4())
                .unwrap());
            match change {
                "agent" => {
                    other.set_session_agent(row.id, Some("coach")).unwrap();
                    other.set_session_agent(row.id, None).unwrap();
                }
                "child" => {
                    other
                        .create_session(&NewSession::new("/work", "model").with_parent_id(row.id))
                        .unwrap();
                }
                "title" => {
                    other.update_session_title(row.id, "Keep this").unwrap();
                }
                "message" => {
                    other.append_message(&prompt(row.id)).unwrap();
                }
                "archived" => {
                    other.set_session_archived(row.id, true).unwrap();
                }
                _ => {}
            }
            assert_eq!(
                repo.discard_empty_goal_review(&row, stamp).unwrap(),
                change == "unmodified"
            );
            assert!(!repo.discard_empty_goal_review(&row, stamp).unwrap());
            assert_eq!(
                other.get_session(row.id).unwrap().is_none(),
                change == "unmodified"
            );
        }
    }

    #[test]
    fn empty_prompt_accepts_named_chats_and_rejects_intervening_nontext_messages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = repo
            .create_session(&NewSession::new("/work", "model").with_title("Named"))
            .unwrap();
        let stamp = repo.review_empty_prompt(&row).unwrap().unwrap();
        let hidden = Message::new(
            row.id,
            Role::Assistant,
            vec![MessagePart::reasoning("private", None)],
            row.created_at,
        );
        other.append_message(&hidden).unwrap();
        let current = other.get_session(row.id).unwrap().unwrap();
        assert_eq!(repo.review_empty_prompt(&current).unwrap(), None);
        assert!(!repo
            .append_reviewed_prompt(&current, stamp, &prompt(row.id))
            .unwrap());
        assert!(repo.review_prompt(&current).unwrap().is_some());
        assert_eq!(repo.load_messages(row.id).unwrap(), vec![hidden]);
    }

    #[test]
    fn reviewed_prompt_consumed_once_across_connections_without_partial_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = repo
            .create_session(&NewSession::new("/work", "model"))
            .unwrap();
        let child = repo
            .create_session(&NewSession::new("/work", "model").with_parent_id(row.id))
            .unwrap();
        assert!(repo.review_prompt(&child).unwrap().is_none());
        let stamp = repo.review_prompt(&row).unwrap().unwrap();
        let window = other
            .review_chat_window(row.id, "/work", row.created_at)
            .unwrap()
            .unwrap();
        assert_eq!(window.revision, Some(stamp));
        for invalid in [
            Message::text(row.id, Role::Assistant, "not a user", 1),
            Message::text(row.id, Role::User, "  ", 1),
            Message::new(
                row.id,
                Role::User,
                vec![
                    MessagePart::Text { text: "a".into() },
                    MessagePart::Text { text: "b".into() },
                ],
                1,
            ),
            prompt(child.id),
        ] {
            assert!(!other.append_reviewed_prompt(&row, stamp, &invalid).unwrap());
        }
        assert!(repo.load_messages(row.id).unwrap().is_empty());
        let first = prompt(row.id);
        assert!(other.append_reviewed_prompt(&row, stamp, &first).unwrap());
        assert!(!repo
            .append_reviewed_prompt(&row, stamp, &prompt(row.id))
            .unwrap());
        let fresh = repo.review_prompt(&row).unwrap().unwrap();
        assert_ne!(fresh, stamp);
        assert!(repo.append_reviewed_prompt(&row, fresh, &first).is_err());
        assert!(repo.chat_window_review_matches(row.id, fresh).unwrap());
        assert_eq!(repo.load_messages(row.id).unwrap().len(), 1);
    }

    #[test]
    fn reviewed_prompt_rechecks_the_owner_history_route_and_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        for change in [
            "history",
            "agent",
            "effort",
            "directory",
            "archive",
            "rename",
            "remove",
        ] {
            let row = repo
                .create_session(&NewSession::new("/work", "model"))
                .unwrap();
            let id = row.id;
            let mut message = Message::text(id, Role::Assistant, "original", 42);
            repo.append_message(&message).unwrap();
            let stamp = repo.review_prompt(&row).unwrap().unwrap();
            match change {
                "history" => {
                    message.parts = vec![MessagePart::Text {
                        text: "changed".into(),
                    }];
                    other.save_message(&message).unwrap();
                }
                "agent" => {
                    other.set_session_agent(id, Some("helper")).unwrap();
                    other.set_session_agent(id, None).unwrap();
                }
                "effort" => other
                    .set_session_effort(&row, "build", "model", None)
                    .unwrap(),
                "directory" => assert!(other.set_manual_directory(id, "/work", "src").unwrap()),
                "archive" => {
                    other.set_session_archived(id, true).unwrap();
                    assert!(repo.review_prompt(&row).unwrap().is_none());
                    other.set_session_archived(id, false).unwrap();
                }
                "rename" => {
                    other.update_session_title(id, "later").unwrap();
                }
                _ => assert!(other.delete_session(id).unwrap()),
            }
            assert!(
                !repo
                    .append_reviewed_prompt(&row, stamp, &prompt(id))
                    .unwrap(),
                "{change}"
            );
            assert!(
                repo.load_messages(id)
                    .unwrap()
                    .iter()
                    .all(|m| m.role != Role::User),
                "{change}"
            );
        }
    }
}
