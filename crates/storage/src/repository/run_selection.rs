//! Bind launch settings to the original chat across service startup.
use super::{raw_session, select_session, SessionRecord, SqliteRepository, StorageError};
use opencode_core::{now_millis, AgentMode};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::sync::{Arc, Mutex, Weak};
use uuid::Uuid;

/// Initial lookup for an implicit continuation. The caller must still review
/// the selected row with [SqliteRepository::review_run_selection].
#[derive(Debug, PartialEq, Eq)]
pub enum RunContinuation {
    /// Most recently updated active primary for this exact workspace.
    Found(SessionRecord),
    /// The workspace has primary sessions, all archived.
    Archived,
    /// No primary session belongs to this workspace.
    Empty,
}

/// A reviewed primary, including the saved choice that an override replaces.
/// Kept on the connection that supplied the selection. No transcript is read.
pub struct RunSelection {
    pub(crate) session: SessionRecord,
    agent: Option<String>,
    archived: bool,
    source: Weak<Mutex<Connection>>,
    // Only a foreground picker tolerates an independently generated title.
    // A CLI continuation still reviews the exact displayed session record.
    live_revision: Option<Uuid>,
}

fn archived(db: &Connection, id: Uuid) -> Result<bool, StorageError> {
    let flag: Option<i64> = db
        .query_row(
            "SELECT archived FROM session_archives WHERE session_id=?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    match flag {
        Some(0) | None => Ok(false),
        Some(1) => Ok(true),
        _ => Err(invalid_archive()),
    }
}

fn invalid_archive() -> StorageError {
    StorageError::InvalidData {
        column: "session_archives.archived",
        value: "invalid archive flag".into(),
    }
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
    /// Resolve only the newest eligible local parent. As with
    /// [Self::list_sessions_for_workspace], insertion order breaks timestamp ties.
    /// Never skip a corrupt winner in favor of a different conversation.
    pub fn latest_run_continuation(
        &self,
        workspace: &str,
    ) -> Result<RunContinuation, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let active = crate::archive::unarchived_filter(&tx)?;
        let row = tx.query_row(
            &format!(
                "SELECT s.id,s.parent_id,s.title,s.workspace_path,s.mode,s.model_id,s.created_at,s.updated_at
                 FROM sessions s WHERE s.workspace_path=?1 AND s.parent_id IS NULL {active}
                 ORDER BY s.updated_at DESC,s.rowid DESC LIMIT 1"
            ),
            [workspace],
            raw_session,
        ).optional()?;
        let result = if let Some(row) = row {
            let session = row.into_record()?;
            // The SQL filter excludes 1. Reject damaged flags too, including
            // during the subsequent launch and commit rechecks.
            if !active.is_empty() && archived(&tx, session.id)? {
                return Err(invalid_archive());
            }
            RunContinuation::Found(session)
        } else if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE workspace_path=?1 AND parent_id IS NULL)",
            [workspace],
            |row| row.get::<_, bool>(0),
        )? {
            RunContinuation::Archived
        } else {
            RunContinuation::Empty
        };
        tx.commit()?;
        Ok(result)
    }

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
            live_revision: None,
        }))
    }

    /// Pin an already active primary before checking the model and agent files.
    /// A title can finish asynchronously, even after the first answer has
    /// been displayed. Preserve it while rejecting any change of conversation.
    pub fn review_active_selection(
        &self,
        expected: &SessionRecord,
        workspace: &str,
        current_agent: Option<&str>,
    ) -> Result<Option<RunSelection>, StorageError> {
        if workspace.trim().is_empty() || expected.workspace_path != workspace {
            return Ok(None);
        }
        let Some(revision) = self.review_submission(expected, current_agent)? else {
            return Ok(None);
        };
        Ok(Some(RunSelection {
            session: expected.clone(),
            agent: current_agent.map(str::to_owned),
            archived: false,
            source: Arc::downgrade(&self.connection),
            live_revision: Some(revision),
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
        let mut row = review.session.clone();
        if let Some(stamp) = review.live_revision {
            if super::chat_window::revision::current(&tx, id)? != Some(stamp) {
                return Ok(None);
            }
            let Some(current) = select_session(&tx, id)? else {
                return Ok(None);
            };
            if current.title != row.title {
                row.title = current.title;
                row.updated_at = current.updated_at;
            }
        }
        if !matches(&row, review.agent())? {
            return Ok(None);
        }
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
    fn active_selection_preserves_a_late_title_without_relaxing_cli_review() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("history.db");
        let db = SqliteRepository::open(&file).unwrap();
        let writer = SqliteRepository::open(&file).unwrap();
        for early in [false, true] {
            let row = db
                .create_session_with_settings(
                    &NewSession::new("/project", "old"),
                    Some("reader"),
                    None,
                )
                .unwrap();
            let launch = db
                .review_run_selection(&row, "/project", false)
                .unwrap()
                .unwrap();
            if early {
                writer.update_session_title(row.id, "Generated").unwrap();
            }
            let active = db
                .review_active_selection(&row, "/project", Some("reader"))
                .unwrap()
                .unwrap();
            if !early {
                writer.update_session_title(row.id, "Generated").unwrap();
            }
            let switch = |repo: &SqliteRepository, review: &RunSelection| {
                repo.apply_run_selection(review, AgentMode::Plan, &row.model_id, Some("asker"))
                    .unwrap()
            };
            assert!(switch(&db, &launch).is_none());
            assert!(switch(&writer, &active).is_none());
            let result = switch(&db, &active).unwrap();
            assert_eq!(result.title, "Generated");
            assert_eq!(result.mode, AgentMode::Plan);
            assert_eq!(writer.get_session(row.id).unwrap().as_ref(), Some(&result));
            assert_eq!(
                writer.get_session_agent(row.id).unwrap().as_deref(),
                Some("asker")
            );
            assert!(switch(&db, &active).is_none());
        }
    }

    #[test]
    fn title_change_does_not_hide_reverted_route_or_history_changes_during_a_pick() {
        use opencode_core::{Message, Role};
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("history.db");
        let db = SqliteRepository::open(&file).unwrap();
        let writer = SqliteRepository::open(&file).unwrap();
        for change in ["agent", "model", "mode", "archive", "history"] {
            let row = db
                .create_session_with_settings(
                    &NewSession::new("/project", "old"),
                    Some("reader"),
                    None,
                )
                .unwrap();
            let id = row.id;
            assert!(db
                .review_active_selection(&row, "/elsewhere", Some("reader"))
                .unwrap()
                .is_none());
            assert!(db
                .review_active_selection(&row, "/project", None)
                .unwrap()
                .is_none());
            let pick = db
                .review_active_selection(&row, "/project", Some("reader"))
                .unwrap()
                .unwrap();
            match change {
                "agent" => {
                    writer.set_session_agent(id, Some("other")).unwrap();
                    writer.set_session_agent(id, Some("reader")).unwrap();
                }
                "model" => {
                    writer.update_session_model(id, "changed").unwrap();
                    writer.update_session_model(id, &row.model_id).unwrap();
                }
                "mode" => {
                    writer.update_session_mode(id, AgentMode::Plan).unwrap();
                    writer.update_session_mode(id, row.mode).unwrap();
                }
                "archive" => {
                    writer.set_session_archived(id, true).unwrap();
                    writer.set_session_archived(id, false).unwrap();
                }
                _ => {
                    writer
                        .append_message(&Message::text(id, Role::User, "another turn", 123))
                        .unwrap();
                }
            }
            writer.update_session_title(id, "New title").unwrap();
            assert!(
                db.apply_run_selection(&pick, row.mode, &row.model_id, Some("asker"))
                    .unwrap()
                    .is_none(),
                "{change}"
            );
            assert_eq!(
                writer.get_session_agent(id).unwrap().as_deref(),
                Some("reader")
            );
            assert_eq!(writer.get_session(id).unwrap().unwrap().title, "New title");
        }
    }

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
