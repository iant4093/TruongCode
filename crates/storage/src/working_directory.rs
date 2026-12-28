//! Session-local navigation. Each change belongs to the assistant that made
//! it, so deleting a turn reveals the previous surviving directory.
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::repository::{
    read_approvals, select_session, ApprovalRecord, SessionRecord, SqliteRepository, StorageError,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use uuid::Uuid;

mod history;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS session_cwd (
        session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        caller TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        workspace TEXT NOT NULL,
        directory TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS session_manual_cwd (
        session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        workspace TEXT NOT NULL,
        directory TEXT NOT NULL
    );
    CREATE TRIGGER IF NOT EXISTS forget_manual_cwd_on_move
    AFTER UPDATE OF workspace_path ON sessions
    WHEN NEW.workspace_path != OLD.workspace_path
    BEGIN DELETE FROM session_manual_cwd WHERE session_id = OLD.id; END;
    CREATE TRIGGER IF NOT EXISTS forget_manual_cwd_on_tool
    AFTER INSERT ON session_cwd
    BEGIN DELETE FROM session_manual_cwd WHERE session_id = NEW.session_id; END;
    CREATE INDEX IF NOT EXISTS idx_session_cwd_session ON session_cwd(session_id);
    CREATE TRIGGER IF NOT EXISTS forget_moved_cwd
    AFTER UPDATE OF workspace_path ON sessions
    WHEN NEW.workspace_path != OLD.workspace_path
    BEGIN DELETE FROM session_cwd WHERE session_id = OLD.id; END;
    CREATE TRIGGER IF NOT EXISTS forget_rewritten_cwd
    AFTER UPDATE ON messages
    BEGIN DELETE FROM session_cwd WHERE caller = OLD.id; END;";

fn single_row_schema(db: &Connection) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_cwd')
            WHERE name='session_id' AND pk=1)",
        [],
        |row| row.get(0),
    )
}

pub(crate) fn ensure_table(db: &mut Connection) -> Result<(), StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? {
        return Ok(());
    }
    if !single_row_schema(db)? {
        db.execute_batch(SCHEMA)?;
        return Ok(());
    }
    // The first sidecar stored one row per session. Retain that row without
    // reconstructing earlier paths from untrusted message text. Recheck under
    // the write lock in case another host just performed the upgrade.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if single_row_schema(&tx)? {
        tx.execute_batch(
            "DROP TRIGGER IF EXISTS forget_moved_cwd;
             DROP TRIGGER IF EXISTS forget_rewritten_cwd;
             ALTER TABLE session_cwd RENAME TO session_cwd_previous;",
        )?;
        tx.execute_batch(SCHEMA)?;
        tx.execute_batch(
            "INSERT INTO session_cwd (session_id, caller, workspace, directory)
             SELECT c.session_id,c.caller,c.workspace,c.directory FROM session_cwd_previous c
             JOIN sessions s ON s.id=c.session_id AND s.workspace_path=c.workspace
             JOIN messages m ON m.id=c.caller AND m.session_id=s.id AND m.role='assistant';
             DROP TABLE session_cwd_previous;",
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Copy only directory changes within a fork's transcript prefix. Both the
/// original and the new message must belong to the expected workspace.
pub(crate) fn copy_directories(
    db: &Connection,
    source: Uuid,
    target: Uuid,
    remapped: &HashMap<Uuid, Uuid>,
) -> Result<(), StorageError> {
    let mut read = db.prepare(
        "SELECT c.caller,c.directory,c.workspace FROM session_cwd c
         JOIN sessions s ON s.id=c.session_id AND s.workspace_path=c.workspace
         JOIN messages m ON m.id=c.caller AND m.session_id=s.id AND m.role='assistant'
         WHERE s.id=?1",
    )?;
    // Finish reading the sidecar before inserting into it on this connection.
    let entries = read
        .query_map([source.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut insert = db.prepare(
        "INSERT INTO session_cwd(session_id,caller,workspace,directory)
         SELECT s.id,m.id,s.workspace_path,?4 FROM sessions s JOIN messages m ON m.session_id=s.id
         WHERE s.id=?1 AND m.id=?2 AND s.workspace_path=?3 AND m.role='assistant'",
    )?;
    let target = target.to_string();
    for (caller, directory, workspace) in entries {
        let old = Uuid::parse_str(&caller).map_err(|_| StorageError::InvalidData {
            column: "session_cwd.caller",
            value: caller,
        })?;
        if let Some(new) = remapped.get(&old) {
            if insert.execute(params![target, new.to_string(), workspace, directory])? != 1 {
                return Err(StorageError::InvalidData {
                    column: "session_cwd.caller",
                    value: new.to_string(),
                });
            }
        }
    }
    // A manual override belongs to the current session, not a message.
    // Only a complete copy inherits it. Earlier prefixes retain their own
    // assistant directory history. The insert must follow the tool rows.
    db.execute(
        "INSERT INTO session_manual_cwd(session_id,workspace,directory)
         SELECT t.id,c.workspace,c.directory FROM session_manual_cwd c
         JOIN sessions s ON c.session_id=s.id AND c.workspace=s.workspace_path
         JOIN sessions t ON t.id=?1 AND t.workspace_path=c.workspace AND t.parent_id IS NULL
         WHERE c.session_id=?2 AND (SELECT COUNT(*) FROM messages WHERE session_id=s.id)=?3",
        params![target, source.to_string(), remapped.len() as i64],
    )?;
    Ok(())
}

/// Save the initial directory on the first completed named child answer.
/// An explicit child cd (including a reset) always takes precedence.
pub(crate) fn remember_launch_directory(
    db: &Connection,
    child: Uuid,
    answer: Uuid,
    workspace: &str,
    directory: &str,
) -> Result<bool, StorageError> {
    record_directory(db, child, answer, workspace, directory, true)
}

fn record_directory(
    db: &Connection,
    session: Uuid,
    caller: Uuid,
    workspace: &str,
    directory: &str,
    launch: bool,
) -> Result<bool, StorageError> {
    let count = db.execute(
        "INSERT INTO session_cwd(session_id,caller,workspace,directory)
         SELECT s.id,m.id,s.workspace_path,?4 FROM sessions s JOIN messages m ON m.session_id=s.id
         WHERE s.id=?1 AND m.id=?2 AND s.workspace_path=?3 AND m.role='assistant'
           AND NOT EXISTS (SELECT 1 FROM messages WHERE session_id=s.id AND seq>m.seq AND role='assistant')
           AND (NOT ?5 OR (s.parent_id IS NOT NULL AND
               NOT EXISTS (SELECT 1 FROM session_cwd WHERE session_id=s.id)))
         ON CONFLICT(caller) DO NOTHING",
        params![session.to_string(), caller.to_string(), workspace, directory, launch],
    )?;
    Ok(count == 1)
}

fn effective_directory(
    db: &Connection,
    session: Uuid,
    workspace: &str,
) -> Result<Option<String>, StorageError> {
    if db.is_readonly(rusqlite::MAIN_DB)? && !db.table_exists(None, "session_cwd")? {
        return Ok(None);
    }
    if !db.is_readonly(rusqlite::MAIN_DB)? || db.table_exists(None, "session_manual_cwd")? {
        if let Some(manual) = db.query_row(
            "SELECT c.directory FROM session_manual_cwd c JOIN sessions s ON c.session_id=s.id
             WHERE c.session_id=?1 AND c.workspace=?2 AND s.workspace_path=c.workspace AND s.parent_id IS NULL",
            params![session.to_string(), workspace],
            |row| row.get(0),
        ).optional()? {
            return Ok(Some(manual));
        }
    }
    // Start with this session's small set of directory changes. Otherwise
    // SQLite can walk the entire transcript backwards on every step when
    // no cd was ever issued.
    Ok(db
        .query_row(
            "SELECT c.directory FROM session_cwd c
             JOIN sessions s ON s.id=c.session_id AND s.workspace_path=c.workspace
             CROSS JOIN messages m ON m.id=c.caller AND m.session_id=s.id AND m.role='assistant'
             WHERE c.session_id=?1 AND c.workspace=?2 ORDER BY m.seq DESC LIMIT 1",
            params![session.to_string(), workspace],
            |row| row.get(0),
        )
        .optional()?)
}

fn write_manual_directory(
    db: &Connection,
    session: Uuid,
    workspace: &str,
    directory: &str,
) -> Result<bool, StorageError> {
    Ok(db.execute(
        "INSERT INTO session_manual_cwd(session_id,workspace,directory)
         SELECT id,workspace_path,?3 FROM sessions WHERE id=?1 AND workspace_path=?2 AND parent_id IS NULL
         ON CONFLICT(session_id) DO UPDATE SET directory=excluded.directory,workspace=excluded.workspace",
        params![session.to_string(), workspace, directory],
    )? == 1)
}

impl SqliteRepository {
    /// The latest directory, relative to this workspace. The explicit reset
    /// marker `.` distinguishes a reset from inheriting a launch directory.
    pub fn session_directory(
        &self,
        session: Uuid,
        workspace: &str,
    ) -> Result<Option<String>, StorageError> {
        let db = self.lock()?;
        effective_directory(&db, session, workspace)
    }

    /// Set a user-selected, already permission-checked directory without
    /// fabricating a model turn. The next successful agent cd supersedes it.
    pub fn set_manual_directory(
        &self,
        session: Uuid,
        workspace: &str,
        directory: &str,
    ) -> Result<bool, StorageError> {
        let db = self.lock()?;
        write_manual_directory(&db, session, workspace, directory)
    }

    /// Apply an explicit navigation only if the same primary chat, agent
    /// and effective folder still own it. The final physical folder and
    /// policy check runs under the writer reservation and must not acquire
    /// the repository or wait on any application lock. Supply approvals
    /// here so another client cannot publish a newer denial between the
    /// last check and the write.
    pub fn set_manual_directory_if_current(
        &self,
        owner: &SessionRecord,
        agent: Option<&str>,
        prior: Option<&str>,
        directory: &str,
        check: impl FnOnce(&[ApprovalRecord]) -> bool,
    ) -> Result<bool, StorageError> {
        self.with_directory_approvals(|tx, rules| {
            let id = owner.id;
            let Some(row) = select_session(tx, id)? else {
                return Ok(false);
            };
            if owner.parent_id.is_some()
                || row.parent_id.is_some()
                || row.created_at != owner.created_at
                || row.workspace_path != owner.workspace_path
                || row.mode != owner.mode
                || row.model_id != owner.model_id
                || crate::session_agents::get_agent(tx, id)?.as_deref() != agent
                || effective_directory(tx, id, &owner.workspace_path)?.as_deref() != prior
                || tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_archives \
                     WHERE session_id=?1 AND archived=1)",
                    [id.to_string()],
                    |r| r.get::<_, bool>(0),
                )?
                || !check(&read_approvals(rules, &owner.workspace_path)?)
            {
                return Ok(false);
            }
            self.verify_approval_source()?;
            write_manual_directory(tx, id, &owner.workspace_path, directory)
        })
    }

    /// Bind a change to its invoking assistant in the same workspace. Return
    /// false on a missing, foreign, stale or already applied call.
    pub fn set_session_directory(
        &self,
        session: Uuid,
        caller: Uuid,
        workspace: &str,
        directory: &str,
    ) -> Result<bool, StorageError> {
        let db = self.lock()?;
        record_directory(&db, session, caller, workspace, directory, false)
    }
}

// Include archived and child chats, manual choices and earlier cd targets
// that become current after undo. Do not inspect transcripts or titles.
fn saved_locations(db: &Connection) -> Result<HashSet<(String, String)>, StorageError> {
    let started = Instant::now();
    let mut statement = db.prepare(
        "SELECT workspace_path, '' FROM sessions
         UNION ALL SELECT workspace, directory FROM session_cwd
         UNION ALL SELECT workspace, directory FROM session_manual_cwd",
    )?;
    let mut rows = statement.query([])?;
    let mut locations = HashSet::new();
    while let Some(row) = rows.next()? {
        if started.elapsed() > Duration::from_millis(500) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "checking saved session locations",
            )
            .into());
        }
        locations.insert((row.get(0)?, row.get(1)?));
    }
    Ok(locations)
}

fn references_checkout(
    locations: &HashSet<(String, String)>,
    checkout: &Path,
) -> Result<bool, StorageError> {
    let target = checkout.canonicalize()?;
    for (workspace, directory) in locations {
        let path = Path::new(workspace).join(directory);
        if !path.is_absolute()
            || path
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
        {
            return Err(StorageError::InvalidWorkspacePath);
        }
        if path.starts_with(checkout) || path.starts_with(&target) {
            return Ok(true);
        }
        // A saved subdirectory may no longer exist. Resolve the nearest
        // existing ancestor too, including aliases of the checkout.
        for prefix in path.ancestors() {
            match prefix.canonicalize() {
                Ok(actual) if actual.starts_with(&target) => return Ok(true),
                Ok(_) => break,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(false)
}

impl SqliteRepository {
    /// Does a saved workspace or working directory depend on this checkout?
    pub fn worktree_has_sessions(&self, checkout: &Path) -> Result<bool, StorageError> {
        if let Some(group) = self.worktree_histories()? {
            return history::in_use(&group, checkout);
        }
        let locations = saved_locations(&*self.lock()?)?;
        references_checkout(&locations, checkout)
    }

    /// Serialize a short, bounded final removal with session creation and
    /// moves across repository connections. Never call repository methods
    /// from the callback. All path resolution runs before taking a write
    /// reservation. A changed set of locations requires a fresh check.
    pub fn with_unused_worktree<T>(
        &self,
        checkout: &Path,
        remove: impl FnOnce() -> T,
    ) -> Result<Option<T>, StorageError> {
        if let Some(group) = self.worktree_histories()? {
            return history::if_unused(self, &group, checkout, remove);
        }
        let before = saved_locations(&*self.lock()?)?;
        if references_checkout(&before, checkout)? {
            return Ok(None);
        }
        let started = Instant::now();
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if saved_locations(&tx)? != before || started.elapsed() > Duration::from_millis(750) {
            return Ok(None);
        }
        let result = remove();
        // No database mutations. Drop the reservation even on a Git error.
        drop(tx);
        Ok(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{now_millis, Message, Role};

    #[test]
    fn session_directory_is_scoped_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session.db");
        let db = SqliteRepository::open(&file).unwrap();
        let session = db
            .create_session(&NewSession::new("/work", "test"))
            .unwrap()
            .id;
        let other = db
            .create_session(&NewSession::new("/work", "test"))
            .unwrap()
            .id;
        let user = Message::text(session, Role::User, "start", now_millis());
        let first = Message::text(session, Role::Assistant, "first", now_millis());
        let next = Message::text(session, Role::Assistant, "next", now_millis());
        for msg in [&user, &first, &next] {
            db.append_message(msg).unwrap();
        }
        for (owner, caller, workspace) in [
            (session, user.id, "/work"),
            (session, next.id, "/other"),
            (other, next.id, "/work"),
            (session, first.id, "/work"),
        ] {
            assert!(!db
                .set_session_directory(owner, caller, workspace, "dir")
                .unwrap());
        }
        assert!(db
            .set_session_directory(session, next.id, "/work", "lib/src")
            .unwrap());
        assert!(!db
            .set_session_directory(session, next.id, "/work", "elsewhere")
            .unwrap());
        drop(db);
        let db = SqliteRepository::open(&file).unwrap();
        assert_eq!(
            db.session_directory(session, "/work").unwrap().as_deref(),
            Some("lib/src")
        );
        assert_eq!(db.session_directory(other, "/work").unwrap(), None);
        assert_eq!(db.session_directory(session, "/other").unwrap(), None);
    }

    #[test]
    fn session_directory_discarded_on_rewrite_rewind_move_and_delete() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let session = db
            .create_session(&NewSession::new("/work", "test"))
            .unwrap()
            .id;
        for operation in ["rewrite", "rewind", "move", "delete"] {
            let answer = Message::text(session, Role::Assistant, "cd", now_millis());
            db.append_message(&answer).unwrap();
            assert!(db
                .set_session_directory(session, answer.id, "/work", "dir")
                .unwrap());
            match operation {
                "rewrite" => {
                    db.save_message(&answer).unwrap();
                }
                "rewind" => {
                    db.lock()
                        .unwrap()
                        .execute("DELETE FROM messages WHERE id=?1", [answer.id.to_string()])
                        .unwrap();
                }
                "move" => {
                    db.move_session_to_workspace(session, "/other").unwrap();
                    db.move_session_to_workspace(session, "/work").unwrap();
                }
                _ => {
                    db.delete_session(session).unwrap();
                }
            }
            assert!(db.session_directory(session, "/work").unwrap().is_none());
            assert_eq!(
                db.lock()
                    .unwrap()
                    .query_row("SELECT count(*) FROM session_cwd", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }
    fn navigate(repo: &SqliteRepository, session: Uuid, directory: &str) -> Uuid {
        // Deliberately identical timestamps. Transcript order, not wall time,
        // determines the directory associated with each turn.
        let user = Message::text(session, Role::User, "navigate", 100);
        let assistant = Message::text(session, Role::Assistant, "cd", 100);
        repo.append_message(&user).unwrap();
        repo.append_message(&assistant).unwrap();
        assert!(repo
            .set_session_directory(session, assistant.id, "/work", directory)
            .unwrap());
        assistant.id
    }

    fn assert_directory(repo: &SqliteRepository, session: Uuid, expected: Option<&str>) {
        assert_eq!(
            repo.session_directory(session, "/work").unwrap().as_deref(),
            expected
        );
    }

    #[test]
    fn manual_navigation_checks_owner_and_latest_effective_folder_under_writer_lock() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("session.db");
        let db = SqliteRepository::open(&file).unwrap();
        let other = SqliteRepository::open(&file).unwrap();
        let owner = db
            .create_session(&NewSession::new("/work", "model"))
            .unwrap();
        let id = owner.id;
        let save = |expected: Option<&str>| {
            db.set_manual_directory_if_current(&owner, None, expected, "chosen", |_| true)
                .unwrap()
        };
        assert!(other.set_manual_directory(id, "/work", "newer").unwrap());
        assert!(!save(None));
        assert_directory(&db, id, Some("newer"));
        navigate(&other, id, "agent");
        assert!(!save(Some("newer")));
        assert_directory(&db, id, Some("agent"));
        other.set_session_archived(id, true).unwrap();
        assert!(!save(Some("agent")));
        other.set_session_archived(id, false).unwrap();
        other.set_session_agent(id, Some("worker")).unwrap();
        assert!(!save(Some("agent")));
        other.set_session_agent(id, None).unwrap();
        let mut changed = owner.clone();
        changed.created_at -= 1;
        assert!(!db
            .set_manual_directory_if_current(&changed, None, Some("agent"), "wrong", |_| true)
            .unwrap());
        assert!(!db
            .set_manual_directory_if_current(&owner, None, Some("agent"), "wrong", |_| false)
            .unwrap());
        assert_directory(&db, id, Some("agent"));
        let deny = other
            .upsert_approval(
                "/work",
                opencode_core::PermissionAction::Read,
                "/work/secret",
                opencode_core::PermissionEffect::Deny,
            )
            .unwrap();
        let rival = Connection::open(&file).unwrap();
        rival.busy_timeout(Duration::ZERO).unwrap();
        assert!(db
            .set_manual_directory_if_current(&owner, None, Some("agent"), ".", |rules| {
                assert_eq!(rules, std::slice::from_ref(&deny));
                // Probe a different connection with no busy wait. A deferred
                // transaction would allow this writer to acquire the database.
                let err = rival.execute_batch("BEGIN IMMEDIATE").unwrap_err();
                assert_eq!(
                    err.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy)
                );
                true
            })
            .unwrap());
        assert_directory(&other, id, Some("."));
        assert!(!save(None));
        assert!(save(Some(".")));
        assert_directory(&other, id, Some("chosen"));
        assert_eq!(other.load_messages(id).unwrap().len(), 2);
    }

    #[test]
    fn full_and_prefix_forks_remap_directory_changes_and_rewind_independently() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let target = NewSession::new("/work", "test");
        let id = repo.create_session(&target).unwrap().id;
        navigate(&repo, id, "lib");
        let reset = navigate(&repo, id, ".");
        let third = navigate(&repo, id, "docs/src");
        let source = repo.get_session(id).unwrap().unwrap();
        let full = repo
            .fork_session_for_run(&source, target, None, None)
            .unwrap();
        let prefix = repo
            .fork_session_from_message(id, reset, "partial")
            .unwrap();
        assert_directory(&repo, full.session.id, Some("docs/src"));
        assert_directory(&repo, prefix.session.id, Some("."));
        assert_directory(&repo, id, Some("docs/src"));

        let rewind = |session, message| {
            let plan = repo.plan_rewind_to_message(session, message).unwrap();
            repo.apply_rewind(&plan).unwrap();
        };
        rewind(id, third);
        assert_directory(&repo, id, Some("."));
        navigate(&repo, id, "unrelated");
        assert_directory(&repo, id, Some("unrelated"));
        assert_directory(&repo, full.session.id, Some("docs/src"));
        repo.delete_session(id).unwrap();

        // Neither copy may depend on an original caller id or share the
        // remapped caller ids of the other branch.
        assert_directory(&repo, full.session.id, Some("docs/src"));
        rewind(full.session.id, full.message_ids[5]);
        assert_directory(&repo, full.session.id, Some("."));
        rewind(prefix.session.id, prefix.message_ids[3]);
        assert_directory(&repo, prefix.session.id, Some("lib"));
        assert_directory(&repo, full.session.id, Some("."));
        rewind(prefix.session.id, prefix.message_ids[1]);
        assert_directory(&repo, prefix.session.id, None);
        repo.move_session_to_workspace(full.session.id, "/other")
            .unwrap();
        repo.move_session_to_workspace(full.session.id, "/work")
            .unwrap();
        assert_directory(&repo, full.session.id, None);
    }

    #[test]
    fn manual_navigation_is_local_and_inherited_only_by_complete_copies() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let target = NewSession::new("/work", "test");
        let id = repo.create_session(&target).unwrap().id;
        assert!(!repo.set_manual_directory(id, "/other", "bad").unwrap());
        assert!(repo.set_manual_directory(id, "/work", "first").unwrap());
        assert!(repo.load_messages(id).unwrap().is_empty());
        assert_directory(&repo, id, Some("first"));
        let first = navigate(&repo, id, "lib");
        assert_directory(&repo, id, Some("lib"));
        navigate(&repo, id, "second");
        assert!(repo.set_manual_directory(id, "/work", "last").unwrap());
        let source = repo.get_session(id).unwrap().unwrap();
        let full = repo
            .fork_session_for_run(&source, target, None, None)
            .unwrap();
        let prefix = repo.fork_session_from_message(id, first, "prefix").unwrap();
        assert_directory(&repo, full.session.id, Some("last"));
        assert_directory(&repo, prefix.session.id, Some("lib"));
        repo.move_session_to_workspace(id, "/else").unwrap();
        repo.move_session_to_workspace(id, "/work").unwrap();
        assert_directory(&repo, id, None);
        assert_directory(&repo, full.session.id, Some("last"));
    }

    #[test]
    fn failed_directory_copy_rolls_back_the_fork() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let id = repo
            .create_session(&NewSession::new("/work", "test"))
            .unwrap()
            .id;
        let message = navigate(&repo, id, "library");
        repo.lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER reject_copy BEFORE INSERT ON session_cwd
             BEGIN SELECT RAISE(ABORT,'directory copy failed'); END;",
            )
            .unwrap();
        assert!(repo
            .fork_session_from_message(id, message, "failed")
            .is_err());
        assert_eq!(repo.list_sessions().unwrap().len(), 1);
        assert_directory(&repo, id, Some("library"));
    }

    #[test]
    fn legacy_directory_has_read_only_access_and_survives_atomic_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.db");
        let readonly = || {
            let connection =
                Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            SqliteRepository::from_connection(connection).unwrap()
        };
        let repo = SqliteRepository::open(&path).unwrap();
        let id = repo
            .create_session(&NewSession::new("/work", "test"))
            .unwrap()
            .id;
        let answer = Message::text(id, Role::Assistant, "untrusted directory text", 1);
        repo.append_message(&answer).unwrap();
        repo.lock()
            .unwrap()
            .execute_batch(
                "DROP TRIGGER forget_moved_cwd;
             DROP TRIGGER forget_rewritten_cwd;
             DROP TABLE session_cwd;",
            )
            .unwrap();
        assert_directory(&readonly(), id, None);

        {
            let db = repo.lock().unwrap();
            db.execute_batch(
                "CREATE TABLE session_cwd (
                    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                    caller TEXT UNIQUE NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                    workspace TEXT NOT NULL,
                    directory TEXT NOT NULL
                 );
                 CREATE TRIGGER forget_moved_cwd AFTER UPDATE OF workspace_path ON sessions
                 BEGIN DELETE FROM session_cwd WHERE session_id=OLD.id; END;
                 CREATE TRIGGER forget_rewritten_cwd AFTER UPDATE ON messages
                 BEGIN DELETE FROM session_cwd WHERE caller=OLD.id; END;",
            )
            .unwrap();
            db.execute(
                "INSERT INTO session_cwd VALUES(?1,?2,'/work','old')",
                params![id.to_string(), answer.id.to_string()],
            )
            .unwrap();
        }
        drop(repo);
        let old = readonly();
        assert_directory(&old, id, Some("old"));
        assert!(single_row_schema(&old.lock().unwrap()).unwrap());
        drop(old);
        let upgraded = SqliteRepository::open(&path).unwrap();
        assert!(!single_row_schema(&upgraded.lock().unwrap()).unwrap());
        assert_directory(&upgraded, id, Some("old"));
        let reset = navigate(&upgraded, id, ".");
        drop(upgraded);
        let reopened = SqliteRepository::open(&path).unwrap();
        assert_directory(&reopened, id, Some("."));
        let plan = reopened.plan_rewind_to_message(id, reset).unwrap();
        reopened.apply_rewind(&plan).unwrap();
        assert_directory(&reopened, id, Some("old"));
        reopened.save_message(&answer).unwrap();
        assert_directory(&reopened, id, None);
    }

    #[test]
    fn child_launch_directory_never_overwrites_a_reset_or_moves_to_parent() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let parent = repo
            .create_session(&NewSession::new("/work", "test"))
            .unwrap()
            .id;
        let child = repo
            .create_session(&NewSession::new("/work", "test").with_parent_id(parent))
            .unwrap()
            .id;
        let answer = Message::text(child, Role::Assistant, "answer", 10);
        repo.append_message(&answer).unwrap();
        let launch = |id, caller, workspace| {
            remember_launch_directory(&repo.lock().unwrap(), id, caller, workspace, "first")
                .unwrap()
        };
        assert!(!launch(parent, answer.id, "/work"));
        assert!(!launch(child, answer.id, "/other"));
        assert!(launch(child, answer.id, "/work"));
        assert_directory(&repo, child, Some("first"));
        let reset = navigate(&repo, child, ".");
        let done = Message::text(child, Role::Assistant, "done", 20);
        repo.append_message(&done).unwrap();
        assert!(!launch(child, done.id, "/work"));
        assert_directory(&repo, child, Some("."));
        let plan = repo.plan_rewind_to_message(child, reset).unwrap();
        repo.apply_rewind(&plan).unwrap();
        assert_directory(&repo, child, Some("first"));
        assert_directory(&repo, parent, None);
    }
}
