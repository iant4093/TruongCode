//! Explicit local archive choices. No row means the host can still honor a
//! legacy UI preference. A stored false deliberately overrides that preference.
use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::repository::{
    matches_session_key, parse_uuid, select_session, session_key, SessionName, SessionRecord,
    SqliteRepository, StorageError,
};

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_archives (
                session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                archived INTEGER NOT NULL CHECK(archived IN (0,1))
             );",
        )?;
    }
    Ok(())
}

pub(crate) fn unarchived_filter(db: &Connection) -> Result<&'static str, StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? && !db.table_exists(None, "session_archives")? {
        Ok("")
    } else {
        Ok("AND NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=s.id AND archived=1)")
    }
}

impl SqliteRepository {
    /// Resolve only requested primary session identities. Recovery across
    /// projects can omit empty chats without reading message text or parts.
    /// In-workspace tabs may also represent a deliberately empty fork.
    pub fn unarchived_session_owners(
        &self,
        ids: &[Uuid],
        require_messages: bool,
    ) -> Result<Vec<(Uuid, String, i64)>, StorageError> {
        let db = self.lock()?;
        let filter = unarchived_filter(&db)?;
        let mut query = db.prepare_cached(&format!(
            "SELECT s.workspace_path, s.created_at FROM sessions s
             WHERE s.id=?1 AND s.parent_id IS NULL {filter}
             AND (?2=0 OR EXISTS(SELECT 1 FROM messages m WHERE m.session_id=s.id))"
        ))?;
        let mut owners = Vec::new();
        for id in ids {
            let mut rows = query.query(params![id.to_string(), require_messages])?;
            if let Some(row) = rows.next()? {
                owners.push((*id, row.get(0)?, row.get(1)?));
            }
        }
        Ok(owners)
    }

    /// Explicit archive and restore decisions for top-level conversations,
    /// across all local projects. Does not read any transcript.
    pub fn session_archives(&self) -> Result<BTreeMap<Uuid, bool>, StorageError> {
        let db = self.lock()?;
        let mut choices = BTreeMap::new();
        if db.is_readonly(rusqlite::MAIN_DB)? && !db.table_exists(None, "session_archives")? {
            return Ok(choices);
        }
        let mut query = db.prepare(
            "SELECT a.session_id, a.archived FROM session_archives a
             JOIN sessions s ON s.id=a.session_id WHERE s.parent_id IS NULL",
        )?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let parsed = parse_uuid("session_archives.session_id", &id)?;
            // This map spans projects. An alias in a different project must
            // never override a preference on the exact local key.
            if matches_session_key(parsed, &id) {
                choices.insert(parsed, row.get(1)?);
            }
        }
        Ok(choices)
    }

    /// Save an explicit archive preference for a top-level conversation. A
    /// restore persists false so other clients can clear legacy archive flags.
    pub fn set_session_archived(&self, id: Uuid, archived: bool) -> Result<(), StorageError> {
        if !self.record_archive(id, None, archived)? {
            return Err(StorageError::SessionNotFound(id));
        }
        Ok(())
    }

    /// Archive or restore only a top-level conversation belonging to the
    /// requested workspace. False means missing, child, or out of scope.
    pub fn set_workspace_session_archived(
        &self,
        id: Uuid,
        workspace: &str,
        archived: bool,
    ) -> Result<bool, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        self.record_archive(id, Some(workspace), archived)
    }

    /// Resolve an exact launch name and update that root in the same
    /// transaction. An absent or foreign claim does not create anything.
    pub fn set_named_session_archived(
        &self,
        name: &SessionName,
        workspace: &str,
        archived: bool,
    ) -> Result<Option<Uuid>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = match name.lookup(&tx, workspace) {
            Ok(Some(row)) => row,
            Ok(None) | Err(StorageError::SessionNameUnavailable) => return Ok(None),
            Err(e) => return Err(e),
        };
        if !Self::record_archive_on(&tx, row.id, Some(workspace), archived)? {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(row.id))
    }

    /// Change the reviewed picker row only if both chat records and the
    /// previous choice still agree. A missing choice differs from a stored
    /// restore, even though both are shown as unarchived in the terminal.
    pub fn set_picker_session_archived(
        &self,
        owner: &SessionRecord,
        expected: &SessionRecord,
        previous: Option<bool>,
        archived: bool,
    ) -> Result<bool, StorageError> {
        if owner.workspace_path.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        if expected.parent_id.is_some()
            || expected.workspace_path != owner.workspace_path
            || previous.unwrap_or(false) == archived
        {
            return Ok(false);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if select_session(&tx, owner.id)?.as_ref() != Some(owner)
            || select_session(&tx, expected.id)?.as_ref() != Some(expected)
        {
            return Ok(false);
        }
        let current = tx
            .query_row(
                "SELECT archived FROM session_archives WHERE session_id=?1",
                [expected.id.to_string()],
                |row| row.get::<_, bool>(0),
            )
            .optional()?;
        if current != previous
            || !Self::record_archive_on(&tx, expected.id, Some(&owner.workspace_path), archived)?
        {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }

    /// Verify an archived primary chat without loading any messages. A legacy
    /// local-only choice is valid only while there is no explicit decision,
    /// including a restore made by another client.
    pub fn matches_archived_owner(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
        legacy: bool,
    ) -> Result<bool, StorageError> {
        if workspace.trim().is_empty() {
            return Ok(false);
        }
        let db = self.lock()?;
        Ok(db.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM sessions s LEFT JOIN session_archives a ON a.session_id=s.id
                WHERE s.id=?1 AND s.workspace_path=?2 AND s.created_at=?3
                  AND s.parent_id IS NULL
                  AND ((?4=1 AND a.session_id IS NULL) OR (?4=0 AND a.archived=1))
            )",
            params![id.to_string(), workspace, created_at, legacy],
            |row| row.get(0),
        )?)
    }

    /// Record a restore for an older local-only archive. Never overwrite a
    /// newer native choice, even if the new choice is also an archive.
    pub fn restore_legacy_archive(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
    ) -> Result<bool, StorageError> {
        if workspace.trim().is_empty() {
            return Ok(false);
        }
        let db = self.lock()?;
        let count = db.execute(
            "INSERT INTO session_archives(session_id, archived)
             SELECT id,0 FROM sessions
             WHERE id=?1 AND workspace_path=?2 AND created_at=?3 AND parent_id IS NULL
             ON CONFLICT(session_id) DO NOTHING",
            params![id.to_string(), workspace, created_at],
        )?;
        Ok(count == 1)
    }

    /// Undo or redo one user archive group across Home or Search. Only the
    /// exact top-level rows with the opposite explicit decision are eligible.
    /// The first mismatch (including a duplicate ID) rolls back the whole group.
    pub fn replay_session_archives(
        &self,
        owners: &[(Uuid, String, i64)],
        archived: bool,
    ) -> Result<bool, StorageError> {
        if !(1..=50).contains(&owners.len()) {
            return Ok(false);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut update = tx.prepare(
                "UPDATE session_archives SET archived=?4
                 WHERE session_id=?1 AND archived=?5
                   AND EXISTS (SELECT 1 FROM sessions
                               WHERE id=?1 AND workspace_path=?2 AND created_at=?3
                                 AND parent_id IS NULL)",
            )?;
            for (id, workspace, created_at) in owners {
                if workspace.trim().is_empty()
                    || update.execute(params![
                        id.to_string(),
                        workspace,
                        created_at,
                        archived,
                        !archived
                    ])? != 1
                {
                    return Ok(false);
                }
            }
        }
        tx.commit()?;
        Ok(true)
    }

    fn record_archive(
        &self,
        id: Uuid,
        workspace: Option<&str>,
        archived: bool,
    ) -> Result<bool, StorageError> {
        let db = self.lock()?;
        Self::record_archive_on(&db, id, workspace, archived)
    }

    fn record_archive_on(
        db: &Connection,
        id: Uuid,
        workspace: Option<&str>,
        archived: bool,
    ) -> Result<bool, StorageError> {
        // The workspace constraint and write share one SQLite statement,
        // so moving a session cannot race the check in another client.
        let rows = db.execute(
            "INSERT INTO session_archives(session_id, archived)
             SELECT id,?3 FROM sessions WHERE id=?1 AND parent_id IS NULL
               AND (?2 IS NULL OR workspace_path=?2)
             ON CONFLICT(session_id) DO UPDATE SET archived=excluded.archived",
            params![id.to_string(), workspace, archived],
        )?;
        Ok(rows == 1)
    }

    /// Empty, unarchived root sessions eligible for the desktop's startup
    /// cleanup. Avoid reading message content or decoding any media.
    pub fn empty_session_candidates(&self) -> Result<Vec<(Uuid, String)>, StorageError> {
        self.empty_candidates(None)
    }

    /// Startup cleanup can only act on the project that launched it. Other
    /// projects may still be visible in Home, but have different owners.
    pub fn workspace_empty_session_candidates(
        &self,
        workspace: &str,
    ) -> Result<Vec<(Uuid, String)>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        self.empty_candidates(Some(workspace))
    }

    fn empty_candidates(
        &self,
        workspace: Option<&str>,
    ) -> Result<Vec<(Uuid, String)>, StorageError> {
        let db = self.lock()?;
        let filter = unarchived_filter(&db)?;
        // A deliberate branch before the first prompt may have no messages.
        // Protect both ends of that relationship from automatic cleanup.
        let forks = if !crate::fork_origin::available(&db)? {
            ""
        } else {
            "AND NOT EXISTS(SELECT 1 FROM session_fork_origins WHERE session_id=s.id OR source_session_id=s.id)"
        };
        // A user can save a side answer before the first main turn.
        let threads = if db.table_exists(None, "session_side_threads")? {
            "AND NOT EXISTS(SELECT 1 FROM session_side_threads WHERE session_id=s.id)"
        } else {
            ""
        };
        // A named launch can be waiting for its first message in a
        // different client. Older read-only histories have no alias table.
        let names = if db.table_exists(None, "session_names")? {
            "AND NOT EXISTS(SELECT 1 FROM session_names WHERE session_id=s.id)"
        } else {
            ""
        };
        let mut query = db.prepare(&format!(
            "SELECT s.id, s.title FROM sessions s
             WHERE s.parent_id IS NULL AND (?1 IS NULL OR s.workspace_path=?1)
               AND NOT EXISTS(SELECT 1 FROM sessions WHERE parent_id=s.id)
               AND NOT EXISTS(SELECT 1 FROM messages WHERE session_id=s.id)
               {filter} {forks} {names} {threads}
             ORDER BY s.updated_at DESC, s.rowid DESC"
        ))?;
        let mut rows = query.query([workspace])?;
        let mut candidates = Vec::new();
        while let Some(row) = rows.next()? {
            let title: String = row.get(1)?;
            if is_default_title(&title) {
                let id: String = row.get(0)?;
                candidates.push((session_key("sessions.id", &id)?, title));
            }
        }
        Ok(candidates)
    }

    /// Delete an abandoned conversation only if it still matches the empty
    /// candidate inspected by the host. Another client may have archived,
    /// renamed or started filling it since the candidate list was built.
    pub fn prune_empty_session(&self, id: Uuid, title: &str) -> Result<bool, StorageError> {
        self.prune_empty(id, title, None)
    }

    /// Recheck the exact workspace inside the deletion so a concurrent move
    /// cannot turn a local cleanup into a write in a different project.
    pub fn prune_workspace_empty_session(
        &self,
        workspace: &str,
        id: Uuid,
        title: &str,
    ) -> Result<bool, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        self.prune_empty(id, title, Some(workspace))
    }

    fn prune_empty(
        &self,
        id: Uuid,
        title: &str,
        workspace: Option<&str>,
    ) -> Result<bool, StorageError> {
        if !is_default_title(title) {
            return Ok(false);
        }
        let db = self.lock()?;
        let deleted = db.execute(
            "DELETE FROM sessions
             WHERE id=?1 AND parent_id IS NULL AND title=?2
               AND (?3 IS NULL OR workspace_path=?3)
               AND NOT EXISTS(SELECT 1 FROM sessions WHERE parent_id=?1)
               AND NOT EXISTS(SELECT 1 FROM messages WHERE session_id=?1)
               AND NOT EXISTS(SELECT 1 FROM session_names WHERE session_id=?1)
               AND NOT EXISTS(SELECT 1 FROM session_side_threads WHERE session_id=?1)
               AND NOT EXISTS(SELECT 1 FROM session_fork_origins WHERE session_id=?1 OR source_session_id=?1)
               AND NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
            params![id.to_string(), title, workspace],
        )?;
        Ok(deleted == 1)
    }
}

fn is_default_title(title: &str) -> bool {
    title.trim().is_empty() || title.trim().eq_ignore_ascii_case("untitled")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, Role};
    use rusqlite::OpenFlags;

    #[test]
    fn picker_archive_only_one_client_can_change_the_same_reviewed_decision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let one = SqliteRepository::open(&path).unwrap();
        let two = SqliteRepository::open(&path).unwrap();
        let owner = one
            .create_session(&NewSession::new("/workspace", "model").with_title("Live"))
            .unwrap();
        let target = one
            .create_session(&NewSession::new("/workspace", "model").with_title("Other"))
            .unwrap();
        let message = Message::text(target.id, Role::Assistant, "preserved", target.updated_at);
        one.append_message(&message).unwrap();
        let target = one.get_session(target.id).unwrap().unwrap();
        for (previous, archived) in [(None, true), (Some(true), false), (Some(false), true)] {
            let barrier = std::sync::Barrier::new(2);
            let change = |db: &SqliteRepository| {
                barrier.wait();
                db.set_picker_session_archived(&owner, &target, previous, archived)
                    .unwrap()
            };
            let (first, second) = std::thread::scope(|scope| {
                let first = scope.spawn(|| change(&one));
                let second = scope.spawn(|| change(&two));
                (first.join().unwrap(), second.join().unwrap())
            });
            assert_ne!(first, second);
            assert_eq!(
                one.session_archives().unwrap(),
                BTreeMap::from([(target.id, archived)])
            );
            assert_eq!(two.get_session(owner.id).unwrap().as_ref(), Some(&owner));
            assert_eq!(two.get_session(target.id).unwrap().as_ref(), Some(&target));
        }
        assert_eq!(two.load_messages(target.id).unwrap(), [message]);
    }

    #[test]
    fn picker_archive_compares_the_original_owner_row_and_explicit_restore() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let owner = db
            .create_session(&NewSession::new("/a", "model").with_title("Live"))
            .unwrap();
        let target = db
            .create_session(&NewSession::new("/a", "model").with_title("Chosen"))
            .unwrap();
        let child = db
            .create_session(&NewSession::new("/a", "model").with_parent_id(target.id))
            .unwrap();
        let foreign = db.create_session(&NewSession::new("/b", "model")).unwrap();
        for row in [&child, &foreign] {
            assert!(!db
                .set_picker_session_archived(&owner, row, None, true)
                .unwrap());
        }
        assert!(!db
            .set_picker_session_archived(&owner, &target, None, false)
            .unwrap());
        assert!(!db
            .set_picker_session_archived(&owner, &target, Some(false), true)
            .unwrap());
        assert!(other.session_archives().unwrap().is_empty());
        other.set_session_archived(target.id, false).unwrap();
        assert!(!db
            .set_picker_session_archived(&owner, &target, None, true)
            .unwrap());
        let recent = other
            .update_session_title(target.id, "Unseen name")
            .unwrap();
        assert!(!db
            .set_picker_session_archived(&owner, &target, Some(false), true)
            .unwrap());
        let current = other
            .update_session_title(owner.id, "New owner title")
            .unwrap();
        assert!(!db
            .set_picker_session_archived(&owner, &recent, Some(false), true)
            .unwrap());
        assert_eq!(
            db.session_archives().unwrap(),
            BTreeMap::from([(target.id, false)])
        );
        assert!(db
            .set_picker_session_archived(&current, &current, None, true)
            .unwrap());
        assert!(db
            .set_picker_session_archived(&current, &current, Some(true), false)
            .unwrap());
        assert!(db
            .set_picker_session_archived(&current, &recent, Some(false), true)
            .unwrap());
        assert_eq!(
            other.session_archives().unwrap(),
            BTreeMap::from([(owner.id, false), (target.id, true)])
        );
    }

    #[test]
    fn archive_replay_fails_closed_on_cli_changes_without_partial_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let db = SqliteRepository::open(&path).unwrap();
        let cli = SqliteRepository::open(&path).unwrap();
        let first = db.create_session(&NewSession::new("/a", "model")).unwrap();
        let second = db.create_session(&NewSession::new("/b", "model")).unwrap();
        let mut owners = [
            (first.id, first.workspace_path.clone(), first.created_at),
            (second.id, second.workspace_path.clone(), second.created_at),
        ];
        let replay = |value| db.replay_session_archives(&owners, value).unwrap();
        let both = |value| BTreeMap::from([(first.id, value), (second.id, value)]);
        db.set_session_archived(first.id, true).unwrap();
        // An absent archive record is never an explicit restore decision.
        assert!(!replay(false));
        assert_eq!(
            cli.session_archives().unwrap(),
            BTreeMap::from([(first.id, true)])
        );
        db.set_session_archived(second.id, true).unwrap();
        assert!(replay(false));
        assert_eq!(cli.session_archives().unwrap(), both(false));
        assert!(!replay(false));
        assert!(replay(true));
        assert_eq!(cli.session_archives().unwrap(), both(true));

        cli.set_workspace_session_archived(second.id, "/b", false)
            .unwrap();
        assert!(!replay(false));
        assert_eq!(
            cli.session_archives().unwrap(),
            BTreeMap::from([(first.id, true), (second.id, false)])
        );
        cli.set_session_archived(second.id, true).unwrap();
        cli.move_session_to_workspace(second.id, "/new").unwrap();
        assert!(!replay(false));
        assert_eq!(cli.session_archives().unwrap(), both(true));
        owners[1].1 = "/new".into();
        owners[1].2 += 1;
        assert!(!db.replay_session_archives(&owners, false).unwrap());
        assert_eq!(cli.session_archives().unwrap(), both(true));

        owners[1].2 = second.created_at;
        assert!(cli.delete_session(second.id).unwrap());
        assert!(!db.replay_session_archives(&owners, false).unwrap());
        assert_eq!(
            cli.session_archives().unwrap(),
            BTreeMap::from([(first.id, true)])
        );
    }

    #[test]
    fn archive_replay_rejects_children_duplicates_and_out_of_bounds_groups() {
        let dir = tempfile::tempdir().unwrap();
        let db = SqliteRepository::open(dir.path().join("sessions.db")).unwrap();
        let spec = NewSession::new("/a", "model");
        let mut owners = Vec::new();
        for _ in 0..51 {
            let row = db.create_session(&spec).unwrap();
            db.set_session_archived(row.id, true).unwrap();
            owners.push((row.id, row.workspace_path, row.created_at));
        }
        let child = db
            .create_session(&spec.with_parent_id(owners[0].0))
            .unwrap();
        // Simulate a stale explicit decision surviving a parent change.
        db.lock()
            .unwrap()
            .execute(
                "INSERT INTO session_archives VALUES (?1,1)",
                [child.id.to_string()],
            )
            .unwrap();
        let before = db.session_archives().unwrap();
        assert!(!db.replay_session_archives(&[], false).unwrap());
        assert!(!db.replay_session_archives(&owners, false).unwrap());
        assert!(!db
            .replay_session_archives(&[owners[0].clone(), owners[0].clone()], false)
            .unwrap());
        assert!(!db
            .replay_session_archives(
                &[
                    owners[0].clone(),
                    (child.id, child.workspace_path, child.created_at)
                ],
                false
            )
            .unwrap());
        assert_eq!(db.session_archives().unwrap(), before);
        assert!(db.replay_session_archives(&owners[..50], false).unwrap());
        assert_eq!(
            db.session_archives()
                .unwrap()
                .values()
                .filter(|&&v| v)
                .count(),
            1
        );
    }

    #[test]
    fn archive_decisions_survive_reopen_without_touching_metadata_or_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let db = SqliteRepository::open(&path).unwrap();
        let spec = NewSession::new("/workspace", "test");
        let id = db.create_session(&spec).unwrap().id;
        let other = db.create_session(&spec).unwrap().id;
        db.append_message(&Message::text(id, Role::User, "hello", 50))
            .unwrap();
        db.set_session_agent(id, Some("author")).unwrap();
        let before = db.list_sessions().unwrap();
        let history = db.load_messages(id).unwrap();
        assert!(db.session_archives().unwrap().is_empty());
        db.set_session_archived(id, true).unwrap();
        db.set_session_archived(other, false).unwrap();
        drop(db);
        let db = SqliteRepository::open(&path).unwrap();
        assert_eq!(
            db.session_archives().unwrap(),
            BTreeMap::from([(id, true), (other, false)])
        );
        assert!(db
            .set_workspace_session_archived(id, "/workspace", true)
            .unwrap());
        db.set_session_archived(id, false).unwrap();
        assert_eq!(db.list_sessions().unwrap(), before);
        assert_eq!(db.load_messages(id).unwrap(), history);
        assert_eq!(db.get_session_agent(id).unwrap().as_deref(), Some("author"));
        assert!(db.delete_session(id).unwrap());
        assert_eq!(
            db.session_archives().unwrap(),
            BTreeMap::from([(other, false)])
        );
        let remaining = db
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM session_archives", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();
        assert_eq!(remaining, 1);
    }

    #[test]
    fn archive_write_checks_workspace_and_parent_against_the_live_row() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let spec = NewSession::new("/one", "test");
        let parent = db.create_session(&spec).unwrap().id;
        let child = db.create_session(&spec.with_parent_id(parent)).unwrap().id;
        for id in [child, Uuid::new_v4()] {
            assert!(!db.set_workspace_session_archived(id, "/one", true).unwrap());
            assert!(
                matches!(db.set_session_archived(id,true), Err(StorageError::SessionNotFound(found)) if found==id)
            );
        }
        assert!(matches!(
            db.set_workspace_session_archived(parent, "", true),
            Err(StorageError::InvalidWorkspacePath)
        ));
        assert!(db.session_archives().unwrap().is_empty());
        assert!(db
            .set_workspace_session_archived(parent, "/one", true)
            .unwrap());
        db.move_session_to_workspace(parent, "/two").unwrap();
        assert!(!db
            .set_workspace_session_archived(parent, "/one", false)
            .unwrap());
        assert_eq!(
            db.session_archives().unwrap(),
            BTreeMap::from([(parent, true)])
        );
        assert!(db
            .set_workspace_session_archived(parent, "/two", false)
            .unwrap());
        assert_eq!(
            db.session_archives().unwrap(),
            BTreeMap::from([(parent, false)])
        );
    }

    #[test]
    fn empty_cleanup_keeps_named_launches_and_rechecks_claims_at_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let host = SqliteRepository::open(&path).unwrap();
        let cli = SqliteRepository::open(&path).unwrap();
        let workspace = "/work";
        let spec = NewSession::new(workspace, "local").with_title("Untitled");
        let name = "ses_build".parse().unwrap();
        let launch = cli.create_named_session(&spec, None, &name).unwrap();
        let ordinary = cli.create_session(&spec).unwrap();
        let late = cli.create_session(&spec).unwrap();
        let all = host.empty_session_candidates().unwrap();
        assert_eq!(all.len(), 2);
        assert!(!all.iter().any(|(id, _)| *id == launch.id));
        assert_eq!(
            host.workspace_empty_session_candidates(workspace).unwrap(),
            all
        );
        assert!(all.contains(&(late.id, late.title.clone())));

        cli.lock()
            .unwrap()
            .execute(
                "INSERT INTO session_names(name,session_id) VALUES ('ses_late',?1)",
                [late.id.to_string()],
            )
            .unwrap();
        for row in [&launch, &late] {
            assert!(!host.prune_empty_session(row.id, &row.title).unwrap());
            assert!(!host
                .prune_workspace_empty_session(workspace, row.id, &row.title)
                .unwrap());
        }
        assert!(host
            .prune_workspace_empty_session(workspace, ordinary.id, &ordinary.title)
            .unwrap());
        assert!(host.empty_session_candidates().unwrap().is_empty());
        assert_eq!(
            cli.named_session(&name, workspace).unwrap(),
            Some(launch.clone())
        );
        assert_eq!(
            cli.named_session(&"ses_late".parse().unwrap(), workspace)
                .unwrap(),
            Some(late)
        );
        assert_eq!(
            cli.delete_named_session_tree(&name, workspace).unwrap(),
            Some((launch.id, 1))
        );
    }

    #[test]
    fn legacy_empty_scan_works_without_creating_a_names_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let db = SqliteRepository::open(&path).unwrap();
        let row = db
            .create_session(&NewSession::new("/workspace", "model"))
            .unwrap();
        db.lock()
            .unwrap()
            .execute("DROP TABLE session_names", [])
            .unwrap();
        drop(db);
        let old = SqliteRepository::from_connection(
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(),
        )
        .unwrap();
        assert_eq!(
            old.workspace_empty_session_candidates("/workspace")
                .unwrap(),
            [(row.id, row.title)]
        );
        assert!(old
            .named_session(&"ses_unknown".parse().unwrap(), "/workspace")
            .unwrap()
            .is_none());
        assert!(!old
            .lock()
            .unwrap()
            .table_exists(None, "session_names")
            .unwrap());
    }

    #[test]
    fn archive_by_name_checks_the_claim_and_current_top_level_workspace_together() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let host = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let name = "ses_one".parse().unwrap();
        let spec = NewSession::new("/work", "model");
        let owner = host.create_named_session(&spec, None, &name).unwrap();
        let change = |scope: &str, archived| {
            host.set_named_session_archived(&name, scope, archived)
                .unwrap()
        };
        assert_eq!(change("/foreign", true), None);
        assert!(host.session_archives().unwrap().is_empty());
        assert_eq!(change("/work", true), Some(owner.id));
        assert_eq!(
            other.session_archives().unwrap().get(&owner.id),
            Some(&true)
        );
        assert_eq!(change("/work", false), Some(owner.id));
        let child = other
            .create_session(&spec.with_parent_id(owner.id))
            .unwrap();
        for id in [child.id.to_string(), "invalid".to_string()] {
            let db = other.lock().unwrap();
            db.execute_batch("PRAGMA foreign_keys=OFF;").unwrap();
            db.execute("UPDATE session_names SET session_id=?1", [id])
                .unwrap();
            db.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
            assert_eq!(change("/work", true), None);
        }
        assert_eq!(
            host.session_archives().unwrap(),
            BTreeMap::from([(owner.id, false)])
        );
    }

    #[test]
    fn native_empty_cleanup_rechecks_archive_content_and_title_at_deletion() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let spec = NewSession::new("/workspace", "test").with_title("  UnTiTled ");
        let make = || db.create_session(&spec).unwrap().id;
        let (archived, renamed, filled, parent) = (make(), make(), make(), make());
        let candidates = db.empty_session_candidates().unwrap();
        assert_eq!(candidates.len(), 4);
        db.set_session_archived(archived, true).unwrap();
        db.update_session_title(renamed, "Renamed").unwrap();
        db.append_message(&Message::text(filled, Role::User, "hello", 50))
            .unwrap();
        db.create_session(&spec.with_parent_id(parent)).unwrap();
        assert!(db.empty_session_candidates().unwrap().is_empty());
        for (id, title) in candidates {
            assert!(!db.prune_empty_session(id, &title).unwrap());
        }
        assert_eq!(db.list_sessions().unwrap().len(), 5);
        db.set_session_archived(archived, false).unwrap();
        assert_eq!(
            db.empty_session_candidates().unwrap(),
            [(archived, "  UnTiTled ".to_owned())]
        );
        assert!(db.prune_empty_session(archived, "  UnTiTled ").unwrap());
        assert!(db.session_archives().unwrap().is_empty());
    }

    #[test]
    fn workspace_cleanup_rechecks_ownership_and_child_creation_after_listing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let spec = NewSession::new("/work", "test");
        let create = || db.create_session(&spec).unwrap();
        let (moved, parent, abandoned) = (create(), create(), create());
        let foreign = db
            .create_session(&NewSession::new("/work/sub", "test"))
            .unwrap();
        let list = db.workspace_empty_session_candidates("/work").unwrap();
        assert_eq!(list.len(), 3);
        assert!(!list.iter().any(|(id, _)| *id == foreign.id));
        assert_eq!(db.empty_session_candidates().unwrap().len(), 4);
        assert!(matches!(
            db.workspace_empty_session_candidates(" "),
            Err(StorageError::InvalidWorkspacePath)
        ));
        assert!(matches!(
            db.prune_workspace_empty_session("", abandoned.id, &abandoned.title),
            Err(StorageError::InvalidWorkspacePath)
        ));

        other
            .move_session_to_workspace(moved.id, "/work/sub")
            .unwrap();
        let child = other
            .create_session(&spec.with_parent_id(parent.id))
            .unwrap();
        for (id, title) in list {
            assert_eq!(
                db.prune_workspace_empty_session("/work", id, &title)
                    .unwrap(),
                id == abandoned.id
            );
        }
        assert!(!db
            .prune_workspace_empty_session("/work", foreign.id, &foreign.title)
            .unwrap());
        assert!(db
            .workspace_empty_session_candidates("/work")
            .unwrap()
            .is_empty());
        assert_eq!(
            db.workspace_empty_session_candidates("/work/sub")
                .unwrap()
                .len(),
            2
        );
        assert_eq!(db.get_session(parent.id).unwrap(), Some(parent));
        assert_eq!(db.get_session(child.id).unwrap(), Some(child));
        assert_eq!(db.list_sessions().unwrap().len(), 4);
    }

    #[test]
    fn legacy_read_only_database_needs_no_archive_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sessions.db");
        let db = SqliteRepository::open(&path).unwrap();
        let session = db
            .create_session(&NewSession::new("/project", "model"))
            .unwrap();
        db.lock()
            .unwrap()
            .execute_batch("DROP TABLE session_archives;")
            .unwrap();
        drop(db);
        let ro = SqliteRepository::from_connection(
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(),
        )
        .unwrap();
        assert!(ro.session_archives().unwrap().is_empty());
        assert_eq!(
            ro.empty_session_candidates().unwrap(),
            [(session.id, session.title)]
        );
        assert!(!ro
            .lock()
            .unwrap()
            .table_exists(None, "session_archives")
            .unwrap());
        drop(ro);
        let db = SqliteRepository::open(&path).unwrap();
        db.set_session_archived(session.id, true).unwrap();
        assert_eq!(
            db.session_archives().unwrap(),
            BTreeMap::from([(session.id, true)])
        );
    }
}
