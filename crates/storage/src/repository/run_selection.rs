//! Bind launch settings to the original chat across service startup.
use super::{select_session, SessionRecord, SqliteRepository, StorageError};
use opencode_core::{now_millis, AgentMode};
use rusqlite::{params, Connection, TransactionBehavior};
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;

/// A reviewed primary, including the saved choice that an override replaces.
/// Kept on the connection that supplied the selection. No transcript is read.
pub struct RunSelection {
    pub(crate) session: SessionRecord,
    agent: Option<String>,
    archived: bool,
    source: Weak<Mutex<Connection>>,
}

fn archived(db: &Connection, id: Uuid) -> Result<bool, StorageError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
        [id.to_string()],
        |row| row.get(0),
    )?)
}

impl RunSelection {
    /// The saved agent. An absent choice represents the default.
    pub fn agent(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    pub(crate) fn belongs_to(&self, repo: &SqliteRepository) -> bool {
        self.source.ptr_eq(&Arc::downgrade(&repo.connection))
    }

    pub(crate) fn archive_current(&self, db: &Connection) -> Result<bool, StorageError> {
        Ok(self.archived == archived(db, self.session.id)?)
    }
}

impl SqliteRepository {
    /// Recheck a workspace-scoped primary and collect its current agent. Only
    /// an explicit UUID is allowed to open an already archived conversation.
    pub fn review_run_selection(
        &self,
        expected: &SessionRecord,
        workspace: &str,
        explicit: bool,
    ) -> Result<Option<RunSelection>, StorageError> {
        if expected.parent_id.is_some()
            || workspace.trim().is_empty()
            || expected.workspace_path != workspace
        {
            return Ok(None);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if select_session(&tx, expected.id)?.as_ref() != Some(expected) {
            return Ok(None);
        }
        let archived = archived(&tx, expected.id)?;
        if archived && !explicit {
            return Ok(None);
        }
        let agent = crate::session_agents::get_agent(&tx, expected.id)?;
        tx.commit()?;
        Ok(Some(RunSelection {
            session: expected.clone(),
            agent,
            archived,
            source: Arc::downgrade(&self.connection),
        }))
    }

    /// Verify the entire selection under the same writer lease as any
    /// changes. A no-op launch must pass this check before it is announced.
    pub fn apply_run_selection(
        &self,
        review: &RunSelection,
        mode: AgentMode,
        model: &str,
        agent: Option<&str>,
    ) -> Result<Option<SessionRecord>, StorageError> {
        if !review.belongs_to(self) {
            return Ok(None);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = review.session.id;
        let matches =
            |row: &SessionRecord, expected_agent: Option<&str>| -> Result<bool, StorageError> {
                Ok(select_session(&tx, id)?.as_ref() == Some(row)
                    && review.archive_current(&tx)?
                    && crate::session_agents::get_agent(&tx, id)?.as_deref() == expected_agent)
            };
        if !matches(&review.session, review.agent())? {
            return Ok(None);
        }
        let mut row = review.session.clone();
        let update = row.mode != mode || row.model_id != model;
        if update {
            row = Self::update_fields_on(&tx, row, None, Some(mode), Some(model.to_owned()))?;
        }
        if review.agent() != agent {
            crate::session_agents::set_on(&tx, id, agent)?;
        }
        if (update || review.agent() != agent) && !matches(&row, agent)? {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(row))
    }

    /// Advance recency after an attempted parent turn, including a provider
    /// failure. Never restore a superseded mode or write to a different owner.
    pub fn touch_run_session(&self, session: &SessionRecord) -> Result<bool, StorageError> {
        if session.parent_id.is_some() {
            return Ok(false);
        }
        let rows = self.lock()?.execute(
            "UPDATE sessions SET updated_at=MAX(?1, CASE WHEN updated_at=?2 THEN updated_at ELSE updated_at+1 END)
             WHERE id=?3 AND parent_id IS NULL AND workspace_path=?4 AND created_at=?5
             AND mode=?6 AND model_id=?7",
            params![
                now_millis(),
                i64::MAX,
                session.id.to_string(),
                session.workspace_path,
                session.created_at,
                session.mode.as_str(),
                session.model_id
            ],
        )?;
        Ok(rows == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    #[test]
    fn run_selection_checks_the_agent_archive_and_connection_even_without_an_override() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("history.db");
        let db = SqliteRepository::open(&file).unwrap();
        let second = SqliteRepository::open(&file).unwrap();
        let spec = NewSession::new("/project", "old");
        let row = db
            .create_session_with_settings(&spec, Some("old_agent"), None)
            .unwrap();
        let child = db
            .create_session(&spec.clone().with_parent_id(row.id))
            .unwrap();
        assert!(db
            .review_run_selection(&row, "/other", true)
            .unwrap()
            .is_none());
        assert!(db
            .review_run_selection(&child, "/project", true)
            .unwrap()
            .is_none());
        let review = db
            .review_run_selection(&row, "/project", false)
            .unwrap()
            .unwrap();
        assert_eq!(review.agent(), Some("old_agent"));
        let unchanged = |repository: &SqliteRepository| {
            repository
                .apply_run_selection(&review, row.mode, &row.model_id, review.agent())
                .unwrap()
        };
        assert_eq!(unchanged(&db.clone()).as_ref(), Some(&row));
        assert!(unchanged(&second).is_none());
        second.set_session_agent(row.id, Some("new_agent")).unwrap();
        assert!(unchanged(&db).is_none());
        assert_eq!(
            db.get_session_agent(row.id).unwrap().as_deref(),
            Some("new_agent")
        );
        second.set_session_agent(row.id, Some("old_agent")).unwrap();
        second.set_session_archived(row.id, true).unwrap();
        assert!(unchanged(&db).is_none());
        assert!(db
            .review_run_selection(&row, "/project", false)
            .unwrap()
            .is_none());
        let explicit = db
            .review_run_selection(&row, "/project", true)
            .unwrap()
            .unwrap();
        assert!(matches!(
            db.fork_reviewed_run(&review, spec.clone(), None),
            Err(crate::history::HistoryError::StaleFork)
        ));
        second.set_session_archived(row.id, false).unwrap();
        assert!(matches!(
            db.fork_reviewed_run(&explicit, spec, None),
            Err(crate::history::HistoryError::StaleFork)
        ));
        assert_eq!(db.get_session(row.id).unwrap().as_ref(), Some(&row));
        assert_eq!(db.list_sessions().unwrap().len(), 2);
    }

    #[test]
    fn run_selection_rolls_back_route_and_sidecar_together_if_the_last_write_is_refused() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db
            .create_session(&NewSession::new("/project", "old"))
            .unwrap();
        let review = db
            .review_run_selection(&row, "/project", false)
            .unwrap()
            .unwrap();
        db.lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER refuse_choice BEFORE INSERT ON session_agents
             BEGIN SELECT RAISE(IGNORE); END;",
            )
            .unwrap();
        let apply = || db.apply_run_selection(&review, AgentMode::Plan, "new", Some("coach"));
        assert!(apply().is_err());
        assert_eq!(db.get_session(row.id).unwrap().as_ref(), Some(&row));
        assert!(db.get_session_agent(row.id).unwrap().is_none());
        db.lock()
            .unwrap()
            .execute_batch("DROP TRIGGER refuse_choice;")
            .unwrap();
        let changed = apply().unwrap().unwrap();
        assert_eq!(changed.mode, AgentMode::Plan);
        assert_eq!(changed.model_id, "new");
        assert_eq!(
            db.get_session_agent(row.id).unwrap().as_deref(),
            Some("coach")
        );
        assert!(!db.touch_run_session(&row).unwrap());
        assert_eq!(db.get_session(row.id).unwrap().as_ref(), Some(&changed));
        assert!(db.touch_run_session(&changed).unwrap());
        let latest = db.get_session(row.id).unwrap().unwrap();
        assert!(latest.updated_at > changed.updated_at);
        assert_eq!(latest.mode, AgentMode::Plan);
    }
}
