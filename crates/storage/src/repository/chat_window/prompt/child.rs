//! Bind the first request of a command subtask to both sides of its launch.
//! A pending child is visible to other database clients during runner setup.
use super::{
    append_message_row, matches_primary, prompt_written, revision, select_session,
    valid_submission, Connection, Message, Role, SessionRecord, SqliteRepository, StorageError,
    TransactionBehavior, Uuid,
};
use crate::repository::{insert_session_row, session_record, NewSession};

fn active_parent(
    db: &Connection,
    parent: &SessionRecord,
    stamp: Uuid,
) -> Result<bool, StorageError> {
    Ok(matches_primary(db, parent, true)? && revision::current(db, parent.id)? == Some(stamp))
}

fn pending_child(
    db: &Connection,
    child: &SessionRecord,
    stamp: Uuid,
) -> Result<bool, StorageError> {
    if child.parent_id.is_none()
        || revision::current(db, child.id)? != Some(stamp)
        || select_session(db, child.id)?.as_ref() != Some(child)
    {
        return Ok(false);
    }
    // A revision may be shared with other readers. An existing conversation
    // or a restored worker is never eligible for a first prompt or rollback.
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM messages WHERE session_id=?1)
            AND NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1)
            AND NOT EXISTS(SELECT 1 FROM sessions WHERE parent_id=?1)",
        [child.id.to_string()],
        |row| row.get(0),
    )?)
}

impl SqliteRepository {
    /// Create a worker only for the reviewed, current primary. Record its
    /// agent and revision together so there is no unowned setup interval.
    pub fn create_reviewed_child(
        &self,
        parent: &SessionRecord,
        parent_stamp: Uuid,
        new: &NewSession,
        agent: Option<&str>,
    ) -> Result<Option<(SessionRecord, Uuid)>, StorageError> {
        if new.parent_id != Some(parent.id) || new.workspace_path != parent.workspace_path {
            return Ok(None);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !active_parent(&tx, parent, parent_stamp)? {
            return Ok(None);
        }
        let child = session_record(new);
        insert_session_row(&tx, &child)?;
        if let Some(agent) = agent {
            crate::session_agents::set_on(&tx, child.id, Some(agent))?;
        }
        let Some(stamp) = revision::review(&tx, child.id)? else {
            return Ok(None);
        };
        if !pending_child(&tx, &child, stamp)?
            || crate::session_agents::get_agent(&tx, child.id)?.as_deref() != agent
        {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some((child, stamp)))
    }

    /// Save the first user request before the worker contacts a provider.
    /// Parent and worker receipts are checked under the same SQLite writer.
    pub fn append_reviewed_child_submission(
        &self,
        parent: &SessionRecord,
        parent_stamp: Uuid,
        child: &SessionRecord,
        child_stamp: Uuid,
        message: &Message,
    ) -> Result<bool, StorageError> {
        if child.parent_id != Some(parent.id)
            || child.workspace_path != parent.workspace_path
            || message.session_id != child.id
            || message.role != Role::User
            || !valid_submission(&message.parts)
        {
            return Ok(false);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !active_parent(&tx, parent, parent_stamp)? || !pending_child(&tx, child, child_stamp)? {
            return Ok(false);
        }
        let seq = append_message_row(&tx, message)?;
        if !prompt_written(&tx, message, seq)? {
            return Err(StorageError::InvalidData {
                column: "reviewed_child_prompt",
                value: "incomplete write".into(),
            });
        }
        tx.commit()?;
        Ok(true)
    }

    /// A failed launch may release only its own untouched, empty worker.
    /// Keep a child adopted or edited by a second client.
    pub fn discard_unstarted_child(
        &self,
        child: &SessionRecord,
        child_stamp: Uuid,
    ) -> Result<bool, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !pending_child(&tx, child, child_stamp)? {
            return Ok(false);
        }
        let removed=tx.execute(
            "DELETE FROM sessions WHERE id=?1
                AND NOT EXISTS(SELECT 1 FROM session_goals WHERE session_id=?1)
                AND NOT EXISTS(SELECT 1 FROM session_fork_origins WHERE session_id=?1 OR source_session_id=?1)",
            [child.id.to_string()],
        )?;
        tx.commit()?;
        Ok(removed == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reviewed_child_runs_only_for_the_same_parent_and_empty_worker() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chats.sqlite");
        let one = SqliteRepository::open(&path).unwrap();
        let two = SqliteRepository::open(&path).unwrap();
        for change in [
            "agent",
            "mode",
            "archived",
            "message",
            "late_child",
            "child_agent",
            "child_model",
            "child_message",
            "renamed",
            "success",
        ] {
            let parent = one
                .create_session(&NewSession::new("/chat", "base"))
                .unwrap();
            let parent_stamp = one.review_submission(&parent, None).unwrap().unwrap();
            let worker = NewSession::new("/chat", "child").with_parent_id(parent.id);
            let (child, stamp) = one
                .create_reviewed_child(&parent, parent_stamp, &worker, Some("coach"))
                .unwrap()
                .unwrap();
            assert_eq!(
                two.get_session_agent(child.id).unwrap().as_deref(),
                Some("coach")
            );
            let ask = Message::text(child.id, Role::User, "work", 44);
            let send = || {
                one.append_reviewed_child_submission(&parent, parent_stamp, &child, stamp, &ask)
                    .unwrap()
            };
            match change {
                "agent" => {
                    two.set_session_agent(parent.id, Some("another")).unwrap();
                }
                "mode" => {
                    two.update_session_mode(parent.id, opencode_core::AgentMode::Plan)
                        .unwrap();
                }
                "archived" => {
                    two.set_session_archived(parent.id, true).unwrap();
                    two.set_session_archived(parent.id, false).unwrap();
                }
                "message" => {
                    two.append_message(&Message::text(parent.id, Role::User, "other", 32))
                        .unwrap();
                }
                "late_child" => {
                    two.create_session(&NewSession::new("/chat", "other").with_parent_id(child.id))
                        .unwrap();
                }
                "child_agent" => {
                    two.set_session_agent(child.id, None).unwrap();
                }
                "child_model" => {
                    two.update_session_model(child.id, "second").unwrap();
                }
                "child_message" => {
                    two.append_message(&Message::text(child.id, Role::User, "earlier", 27))
                        .unwrap();
                }
                "renamed" => {
                    two.update_session_title(parent.id, "new title").unwrap();
                }
                "success" => {}
                _ => unreachable!(),
            }
            let before = two.load_messages(child.id).unwrap();
            let accept = matches!(change, "renamed" | "success");
            assert_eq!(send(), accept, "{change}");
            assert!(!send(), "{change}");
            assert_eq!(
                two.load_messages(child.id).unwrap(),
                if accept { vec![ask] } else { before }
            );
            let discarded = one.discard_unstarted_child(&child, stamp).unwrap();
            assert_eq!(
                discarded,
                matches!(change, "agent" | "mode" | "archived" | "message"),
                "{change}"
            );
            assert_eq!(two.get_session(child.id).unwrap().is_none(), discarded);
            assert!(two.get_session(parent.id).unwrap().is_some());
        }
    }

    #[test]
    fn child_creation_rejects_archived_or_foreign_parents_and_mismatched_messages() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let parent = db
            .create_session(&NewSession::new("/chat", "base"))
            .unwrap();
        let review = db.review_submission(&parent, None).unwrap().unwrap();
        let create = |new: &NewSession| {
            db.create_reviewed_child(&parent, review, new, None)
                .unwrap()
        };
        let worker = NewSession::new("/chat", "child").with_parent_id(parent.id);
        assert!(create(&NewSession::new("/other", "child").with_parent_id(parent.id)).is_none());
        assert!(create(&NewSession::new("/chat", "child")).is_none());
        assert!(
            create(&NewSession::new("/chat", "child").with_parent_id(Uuid::new_v4())).is_none()
        );
        assert_eq!(db.list_sessions().unwrap(), std::slice::from_ref(&parent));
        let (child, stamp) = create(&worker).unwrap();
        for message in [
            Message::text(parent.id, Role::User, "worker", 44),
            Message::text(child.id, Role::Assistant, "worker", 44),
            Message::text(child.id, Role::User, " ", 44),
        ] {
            assert!(!db
                .append_reviewed_child_submission(&parent, review, &child, stamp, &message)
                .unwrap());
        }
        assert!(db.load_messages(child.id).unwrap().is_empty());
        assert!(!db.discard_unstarted_child(&parent, review).unwrap());
        assert!(!db.discard_unstarted_child(&child, Uuid::new_v4()).unwrap());
        db.set_session_archived(parent.id, true).unwrap();
        assert!(create(&worker).is_none());
        assert!(db.discard_unstarted_child(&child, stamp).unwrap());
        assert!(!db.discard_unstarted_child(&child, stamp).unwrap());
        assert_eq!(db.list_sessions().unwrap(), [parent]);
    }
}
