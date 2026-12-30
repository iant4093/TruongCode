//! User-chosen launch names belong only to this local history. The session
//! itself, its event stream and every export continue to use its UUID.

use std::{fmt, str::FromStr};

use rusqlite::{params, Connection, OptionalExtension, Transaction};
use uuid::Uuid;

use super::{
    parse_uuid, select_session, NewSession, SessionRecord, SqliteRepository, StorageError,
};

/// A case-sensitive local selector such as `ses_review`. Names do not
/// participate in title search and are not inherited by forks or imports.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionName(String);

impl fmt::Debug for SessionName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionName(..)")
    }
}

impl FromStr for SessionName {
    type Err = &'static str;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let valid = raw.strip_prefix("ses_").is_some_and(|name| {
            name.len() <= 64
                && name
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        });
        if !valid {
            return Err("expected ses_ followed by 1 to 64 ASCII letters, digits, underscores or hyphens, starting with a letter or digit");
        }
        Ok(Self(raw.to_owned()))
    }
}

pub(super) fn ensure_table(connection: &Connection) -> Result<(), StorageError> {
    if connection.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(());
    }
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS session_names (
            name TEXT NOT NULL PRIMARY KEY,
            session_id TEXT NOT NULL UNIQUE REFERENCES sessions(id) ON DELETE CASCADE
        )",
    )?;
    Ok(())
}

impl SessionName {
    pub(super) fn claim(&self, tx: &Transaction<'_>, id: Uuid) -> Result<(), StorageError> {
        let inserted = tx.execute(
            "INSERT INTO session_names(name, session_id) VALUES (?1,?2)
             ON CONFLICT(name) DO NOTHING",
            params![self.0, id.to_string()],
        )?;
        if inserted != 1 {
            return Err(StorageError::SessionNameUnavailable);
        }
        Ok(())
    }
}

impl SqliteRepository {
    /// Publish a name, root and optional primary agent together. If another
    /// launch won the name since lookup, roll back the entire insert. Never
    /// send the caller's first prompt into that other launch's conversation.
    pub fn create_named_session(
        &self,
        new: &NewSession,
        agent: Option<&str>,
        name: &SessionName,
    ) -> Result<SessionRecord, StorageError> {
        if new.workspace_path.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        self.create_configured_session(new, agent, None, None, Some(name))
    }

    /// Save an explicit model variant alongside a new local name and
    /// primary agent. A missing effort explicitly selects provider default.
    /// Use [Self::create_named_session] to inherit the runtime preference.
    pub fn create_named_session_with_effort(
        &self,
        new: &NewSession,
        agent: Option<&str>,
        name: &SessionName,
        effort: Option<opencode_core::provider::ReasoningEffort>,
    ) -> Result<SessionRecord, StorageError> {
        if new.workspace_path.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        self.create_configured_session(new, agent, None, Some((&new.model_id, effort)), Some(name))
    }

    /// Rename the reviewed conversation only if its name still points
    /// to that same active root. Renaming never changes the launch name.
    pub fn rename_reviewed_named_session(
        &self,
        name: &SessionName,
        expected: &SessionRecord,
        title: &str,
    ) -> Result<Option<SessionRecord>, StorageError> {
        if expected.workspace_path.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = match name.lookup(&tx, &expected.workspace_path) {
            Ok(Some(row)) => row,
            Ok(None) | Err(StorageError::SessionNameUnavailable) => return Ok(None),
            Err(error) => return Err(error),
        };
        if !Self::matches_title_review(&row, expected) {
            return Ok(None);
        }
        let changed = Self::apply_title(&tx, row, title)?;
        tx.commit()?;
        Ok(changed)
    }

    /// Delete an explicitly confirmed local root. Claim lookup and the
    /// descendant scope check share the same reserved writer. Return the
    /// permanent ID for receipts, even though the name is now available.
    pub fn delete_named_session_tree(
        &self,
        name: &SessionName,
        workspace: &str,
    ) -> Result<Option<(Uuid, i64)>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row = match name.lookup(&tx, workspace) {
            Ok(Some(row)) => row,
            Err(StorageError::SessionNameUnavailable) | Ok(None) => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(Self::delete_checked_tree(tx, row.id, workspace)?.map(|count| (row.id, count)))
    }

    /// Resolve the name and check its owner in one SQLite snapshot. An
    /// intentional project move keeps the association with that exact UUID.
    /// A foreign or broken claim never appears to be an available name.
    pub fn named_session(
        &self,
        name: &SessionName,
        workspace: &str,
    ) -> Result<Option<SessionRecord>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        name.lookup(&tx, workspace)
    }
}

impl SessionName {
    // The caller holds a transaction or a verified immutable view. Never
    // resolve on a different connection before selecting the conversation.
    pub(crate) fn lookup(
        &self,
        db: &Connection,
        workspace: &str,
    ) -> Result<Option<SessionRecord>, StorageError> {
        let Some(uuid) = self.claimed_id(db)? else {
            return Ok(None);
        };
        let session = select_session(db, uuid)?
            .filter(|row| {
                row.id == uuid && row.workspace_path == workspace && row.parent_id.is_none()
            })
            .ok_or(StorageError::SessionNameUnavailable)?;
        Ok(Some(session))
    }

    // This selects only a pointer. The caller must verify the workspace and
    // root in the same snapshot before returning any row, including the ID.
    pub(crate) fn claimed_id(&self, db: &Connection) -> Result<Option<Uuid>, StorageError> {
        if db.is_readonly(rusqlite::MAIN_DB)? && !db.table_exists(None, "session_names")? {
            return Ok(None);
        }
        let Some(id) = db
            .query_row(
                "SELECT session_id FROM session_names WHERE name=?1",
                [&self.0],
                |row| row.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let uuid = parse_uuid("session_names.session_id", &id)
            .map_err(|_| StorageError::SessionNameUnavailable)?;
        if uuid.to_string() != id {
            return Err(StorageError::SessionNameUnavailable);
        }
        Ok(Some(uuid))
    }
}

/// One row in an explicitly requested, workspace-local list of launch names.
/// This projection never loads titles or transcript content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedSession {
    /// Case-sensitive selector, private to this local profile.
    pub name: SessionName,
    /// Stable identity used by the other session operations.
    pub session_id: Uuid,
    /// An archived chat can still be chosen by name.
    pub archived: bool,
}

impl SessionName {
    /// Explicit user-facing spelling. Debug output stays private.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl NamedSession {
    /// Read a page in byte order from the current project. A missing
    /// profile or a database predating names has no entries.
    pub fn list(
        path: &std::path::Path,
        workspace: &str,
        requested: Option<&SessionName>,
        skip: u32,
        limit: u32,
    ) -> Result<Vec<Self>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        let Some((snapshot, db)) = super::export_pick::verified_reader(path)? else {
            return Ok(Vec::new());
        };
        let mut result = Vec::new();
        if db.table_exists(None, "session_names")? {
            let mut statement = db.prepare(
                "SELECT n.name, s.id, COALESCE(a.archived, 0)
                 FROM session_names n JOIN sessions s ON s.id=n.session_id
                 LEFT JOIN session_archives a ON a.session_id=s.id
                 WHERE s.parent_id IS NULL AND s.workspace_path=?1
                   AND (?2 IS NULL OR n.name=?2)
                 ORDER BY n.name COLLATE BINARY LIMIT ?3 OFFSET ?4",
            )?;
            let mut rows = statement.query(params![
                workspace,
                requested.map(SessionName::as_str),
                limit.min(1000),
                skip
            ])?;
            while let Some(row) = rows.next()? {
                let name = row
                    .get::<_, String>(0)?
                    .parse()
                    .map_err(|_| super::invalid_history())?;
                let id = row.get::<_, String>(1)?;
                let archived = match row.get::<_, i64>(2)? {
                    0 => false,
                    1 => true,
                    _ => return Err(super::invalid_history()),
                };
                result.push(Self {
                    name,
                    session_id: super::session_key("sessions.id", &id)?,
                    archived,
                });
            }
        }
        snapshot.verify(&db)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_names_is_local_ordered_bounded_and_reads_no_titles_or_legacy_sidecars() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("names.db");
        let list = |skip, limit| NamedSession::list(&path, "here", None, skip, limit);
        assert!(list(0, 100).unwrap().is_empty());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        let db = SqliteRepository::open(&path).unwrap();
        let create = |workspace: &str, raw: &str| {
            db.create_named_session(
                &NewSession::new(workspace, "local").with_title("PRIVATE CHAT"),
                None,
                &raw.parse().unwrap(),
            )
            .unwrap()
        };
        let lower = create("here", "ses_z");
        let capital = create("here", "ses_Z");
        let remote = create("elsewhere", "ses_remote");
        let child = create("here", "ses_child");
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET parent_id=?1 WHERE id=?2",
                params![lower.id.to_string(), child.id.to_string()],
            )
            .unwrap();
        db.set_session_archived(capital.id, true).unwrap();
        let all = list(0, 100).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name.as_str(), "ses_Z");
        assert_eq!(all[0].session_id, capital.id);
        assert!(all[0].archived);
        assert_eq!(all[1].name.as_str(), "ses_z");
        assert_eq!(all[1].session_id, lower.id);
        assert!(!all[1].archived);
        assert_eq!(list(1, 1).unwrap(), all[1..]);
        assert!(list(0, 0).unwrap().is_empty());
        assert!(!format!("{all:?}").contains("ses_"));
        assert!(
            NamedSession::list(&path, "here", Some(&"ses_remote".parse().unwrap()), 0, 1)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            NamedSession::list(&path, "elsewhere", None, 0, 1).unwrap()[0].session_id,
            remote.id
        );
        drop(db);
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(list(0, 100).unwrap(), all);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        let db = Connection::open(&path).unwrap();
        db.execute(
            "UPDATE session_names SET name=?1 WHERE session_id=?2",
            params!["UNTRUSTED".repeat(20), lower.id.to_string()],
        )
        .unwrap();
        drop(db);
        let error = list(0, 100).unwrap_err().to_string();
        assert!(!error.contains("UNTRUSTED"));
        let db = Connection::open(&path).unwrap();
        db.execute("DROP TABLE session_names", []).unwrap();
        drop(db);
        let bytes = std::fs::read(&path).unwrap();
        assert!(list(0, 100).unwrap().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn named_rename_is_bound_to_the_same_claim_and_review_at_commit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let name = "ses_focus".parse().unwrap();
        let spec = NewSession::new("/work", "local").with_title("original");
        let row = db.create_named_session(&spec, None, &name).unwrap();
        let second = other.create_session(&spec).unwrap();
        let bind = |id: Uuid| {
            other
                .lock()
                .unwrap()
                .execute(
                    "UPDATE session_names SET session_id=?1 WHERE name='ses_focus'",
                    [id.to_string()],
                )
                .unwrap()
        };
        let attempt = || {
            db.rename_reviewed_named_session(&name, &row, "edited")
                .unwrap()
        };
        assert_eq!(bind(second.id), 1);
        assert!(attempt().is_none());
        assert_eq!(db.get_session(second.id).unwrap(), Some(second));
        assert_eq!(db.get_session(row.id).unwrap().as_ref(), Some(&row));
        assert_eq!(bind(row.id), 1);
        other.set_session_archived(row.id, true).unwrap();
        assert!(attempt().is_none());
        other.set_session_archived(row.id, false).unwrap();
        let changed = other.update_session_title(row.id, "elsewhere").unwrap();
        assert!(attempt().is_none());
        assert_eq!(db.get_session(row.id).unwrap().as_ref(), Some(&changed));
        let edited = db
            .rename_reviewed_named_session(&name, &changed, "edited")
            .unwrap()
            .unwrap();
        assert_eq!(edited.id, row.id);
        assert!(edited.updated_at > changed.updated_at);
        assert_eq!(other.named_session(&name, "/work").unwrap(), Some(edited));
    }

    #[test]
    fn confirmed_name_deletion_checks_the_entire_current_family_under_one_writer() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("names.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let name = "ses_family".parse().unwrap();
        let new = NewSession::new("here", "local");
        let parent = db.create_named_session(&new, None, &name).unwrap();
        let child = db
            .create_session(&NewSession::new("here", "local").with_parent_id(parent.id))
            .unwrap();
        let leaf = db
            .create_session(&NewSession::new("here", "local").with_parent_id(child.id))
            .unwrap();
        let sibling = db.create_session(&new).unwrap();
        let delete = || other.delete_named_session_tree(&name, "here").unwrap();
        let change = |id: Uuid, workspace: &str| {
            db.lock()
                .unwrap()
                .execute(
                    "UPDATE sessions SET workspace_path=?1 WHERE id=?2",
                    params![workspace, id.to_string()],
                )
                .unwrap();
        };
        assert_eq!(
            other.delete_named_session_tree(&name, "elsewhere").unwrap(),
            None
        );
        change(leaf.id, "elsewhere");
        assert_eq!(delete(), None);
        assert_eq!(db.list_sessions().unwrap().len(), 4);
        change(leaf.id, "here");
        db.lock()
            .unwrap()
            .execute(
                "UPDATE session_names SET session_id=?1",
                [child.id.to_string()],
            )
            .unwrap();
        assert_eq!(delete(), None);
        assert_eq!(db.list_sessions().unwrap().len(), 4);
        db.lock()
            .unwrap()
            .execute(
                "UPDATE session_names SET session_id=?1",
                [parent.id.to_string()],
            )
            .unwrap();
        db.set_session_archived(parent.id, true).unwrap();
        assert_eq!(delete(), Some((parent.id, 3)));
        assert_eq!(db.list_sessions().unwrap(), [sibling]);
        assert_eq!(delete(), None);
        assert!(db.named_session(&name, "here").unwrap().is_none());
        let next = db.create_named_session(&new, None, &name).unwrap();
        assert_ne!(parent.id, next.id);
        assert_eq!(
            other
                .delete_workspace_session_tree(parent.id, "here")
                .unwrap(),
            None
        );
        assert_eq!(other.named_session(&name, "here").unwrap(), Some(next));
    }

    #[test]
    fn launch_names_are_explicit_bounded_selectors_and_debug_is_private() {
        for raw in ["ses_1", "ses_A-b_7", &format!("ses_{}", "z".repeat(64))] {
            assert!(raw.parse::<SessionName>().is_ok());
        }
        for raw in [
            "",
            "ses_",
            "ses_-",
            "ses_名",
            "SES_main",
            "ses_abc ",
            " ses_abc",
            "ses_a/b",
            "ses_x.y",
            "ses_foo\n",
            "session_1",
            &format!("ses_{}", "q".repeat(65)),
        ] {
            assert!(raw.parse::<SessionName>().is_err(), "{raw:?}");
        }
        assert!(
            !format!("{:?}", "ses_PRIVATE".parse::<SessionName>().unwrap()).contains("PRIVATE")
        );
    }

    #[test]
    fn named_launch_commits_one_uuid_and_the_exact_primary_across_connections() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("history.db");
        let writer = SqliteRepository::open(&file).unwrap();
        let observer = SqliteRepository::open(&file).unwrap();
        let name = "ses_named".parse().unwrap();
        let new = NewSession::new("/project", "fixture").with_title("other");
        assert_eq!(writer.named_session(&name, "/project").unwrap(), None);
        assert_eq!(observer.named_session(&name, "/project").unwrap(), None);
        let row = writer
            .create_named_session(&new, Some("reader"), &name)
            .unwrap();
        assert_eq!(
            observer.named_session(&name, "/project").unwrap(),
            Some(row.clone())
        );
        assert_eq!(
            observer.get_session_agent(row.id).unwrap().as_deref(),
            Some("reader")
        );
        assert!(matches!(
            observer.create_named_session(&new, Some("writer"), &name),
            Err(StorageError::SessionNameUnavailable)
        ));
        assert_eq!(
            writer.list_sessions().unwrap().as_slice(),
            std::slice::from_ref(&row)
        );
        assert!(matches!(
            observer.named_session(&name, "/foreign"),
            Err(StorageError::SessionNameUnavailable)
        ));
        assert!(observer
            .named_session(&"ses_Named".parse().unwrap(), "/project")
            .unwrap()
            .is_none());
        drop((writer, observer));
        let reopened = SqliteRepository::open_existing(&file).unwrap().unwrap();
        assert_eq!(
            reopened
                .named_session(&name, "/project")
                .unwrap()
                .unwrap()
                .id,
            row.id
        );
        reopened
            .move_session_to_workspace(row.id, "/moved")
            .unwrap();
        assert!(matches!(
            reopened.named_session(&name, "/project"),
            Err(StorageError::SessionNameUnavailable)
        ));
        assert_eq!(
            reopened.named_session(&name, "/moved").unwrap().unwrap().id,
            row.id
        );
        assert!(reopened.delete_session(row.id).unwrap());
        assert!(reopened.named_session(&name, "/moved").unwrap().is_none());
        let replacement = reopened.create_named_session(&new, None, &name).unwrap();
        assert_ne!(row.id, replacement.id);
        assert_eq!(reopened.get_session_agent(replacement.id).unwrap(), None);
    }

    #[test]
    fn a_title_or_child_cannot_claim_a_name_and_failed_primary_setup_leaves_no_reservation() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let name = "ses_named".parse().unwrap();
        let new = NewSession::new("/ws", "fixture").with_title("ses_named");
        let parent = db.create_session(&new).unwrap();
        assert!(db.named_session(&name, "/ws").unwrap().is_none());
        assert!(db
            .create_named_session(&new.clone().with_parent_id(parent.id), None, &name)
            .is_err());
        db.lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER stop_agent BEFORE INSERT ON session_agents
             BEGIN SELECT RAISE(ABORT, 'test-only primary failure'); END;",
            )
            .unwrap();
        assert!(db
            .create_named_session(&new, Some("reader"), &name)
            .is_err());
        assert_eq!(
            db.list_sessions().unwrap().as_slice(),
            std::slice::from_ref(&parent)
        );
        assert!(db.named_session(&name, "/ws").unwrap().is_none());
        let row = db.create_named_session(&new, None, &name).unwrap();
        assert_ne!(row.id, parent.id);
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET parent_id=?1 WHERE id=?2",
                [parent.id.to_string(), row.id.to_string()],
            )
            .unwrap();
        assert!(matches!(
            db.named_session(&name, "/ws"),
            Err(StorageError::SessionNameUnavailable)
        ));
    }
}
