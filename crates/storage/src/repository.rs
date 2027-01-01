//! SQLite repository for sessions, messages, permission approvals and snapshots.
//!
//! [`SqliteRepository`] is the single persistence surface used by the agent
//! runtime and the TUI. It owns a chat [`rusqlite::Connection`] behind an
//! `Arc<Mutex<_>>` (so clones share the same database), applies the frozen
//! migrations from [`crate::migrations::MIGRATIONS`] using `PRAGMA user_version`,
//! and stores all timestamps as Unix epoch milliseconds (UTC).
//!
//! Storage conventions:
//!
//! * UUIDs are stored as hyphenated `TEXT`.
//! * `sessions.mode` uses [`AgentMode::as_str`]; `messages.role` uses
//!   [`Role::as_str`]; approvals store canonical [`PermissionAction::as_str`] and
//!   `allow` / `ask` / `deny` effect keys.
//! * Each `message_parts` row stores `kind = MessagePart::kind()` and
//!   `payload_json = serde_json::to_string(part)`; parts are ordered by a dense
//!   per-message `seq`.
//! * Workspace paths (sessions and approvals) are stored verbatim; callers
//!   should pass the same normalized absolute path (see
//!   [`opencode_core::normalize_path`]) so approvals match their sessions.
//! * `snapshots.files_json` is the JSON encoding of `Vec<String>`.
//!
//! All multi-row writes run inside a SQLite transaction, and every failure —
//! including a poisoned connection lock — is reported as a typed [`StorageError`].

use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use opencode_core::agent::{AgentError, MessageStore};
use opencode_core::{
    now_millis, AgentMode, Message, MessagePart, PermissionAction, PermissionEffect,
    PermissionRule, PermissionScope, ReasoningEffort, Role, SnapshotRecord,
};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::migrations::{LATEST_SCHEMA_VERSION, MIGRATIONS};

mod admission;
mod approval_authority;
pub(crate) mod approvals;
mod chat_image;
pub use chat_image::ChatImageSource;
mod chat_window;
mod diagnostics;
pub(crate) use chat_window::revision::{current as current_revision, review as pin_revision};
mod export_pick;
pub use export_pick::{ExportCandidates, ExportReader};
mod export_shape;
mod goals;
pub(crate) mod history_guard;
mod import;
pub use import::CheckedImport;
pub(crate) mod history_profile;
mod import_open;
mod move_session;
mod named_sessions;
pub use named_sessions::{NamedSession, SessionName};
mod prompt_failure;
mod recording_export;
mod request_draft;
mod run_selection;
mod runner_store;
mod search_projection;
mod session_delete;
#[cfg(test)]
mod session_delete_tests;
pub(crate) mod skill_origins;
pub use skill_origins::mcp_skill_header;
pub mod side_threads;
mod steering;
mod timeline_projection;
mod tool_changes;
mod tool_exchange;
mod worker_tree;
mod workers;
pub use approvals::{ApprovalReview, ReadOnlyApprovals};
pub use chat_window::{ChatWindowHistory, ChatWindowMessage};
pub use export_shape::SessionShapeMessage;
pub(crate) use goals::restore_goal_progress;
pub use goals::SessionGoal;
pub use move_session::SessionMoveReview;
pub use recording_export::SessionExportHistory;
pub use request_draft::ReviewedRequest;
pub use run_selection::{RunContinuation, RunSelection};
pub use runner_store::is_runner_recovery_hint;
pub use runner_store::ChangeGuard;
pub use search_projection::{
    RecordingSearch, SavedText, SearchBudget, SearchField, SearchProjection,
};
pub use session_delete::{DeleteReplacement, SessionDeleteReview};
pub use timeline_projection::TimelineProjection;
pub use tool_changes::{SavedChangeKey, SavedToolChange};
pub use workers::{WorkerHistory, WorkerInventory, WorkerLine, WorkerRecord};

// Read-modify-write transactions reserve the writer slot before their
// first SELECT. A deferred transaction upgrading a stale WAL snapshot
// can otherwise fail immediately despite the busy timeout when two
// concurrent chats persist a step through separate runtime connections.
/// Busy timeout configured on every repository connection so competing
/// connections (for example the snapshot manager's) wait for locks instead of
/// failing immediately.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum number of explicit local chat preferences in a picker snapshot.
pub const MAX_CHAT_PINS: usize = 1024;

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Typed failure returned by [`SqliteRepository`] operations.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// Underlying SQLite failure (constraint violation, busy database, corrupt file, ...).
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A `payload_json` or `files_json` column could not be (de)serialized.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    /// A migration script failed or left `PRAGMA user_version` inconsistent.
    #[error("migration error: {0}")]
    Migration(String),
    /// Filesystem failure while creating the database directory or its parent directories.
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    /// The referenced session row does not exist.
    #[error("session not found: {0}")]
    SessionNotFound(Uuid),
    /// A requested name is already claimed, or is not a root in this workspace.
    #[error(
        "session name unavailable in this workspace. Check the project or choose a different name"
    )]
    SessionNameUnavailable,
    /// A saved side conversation, its active chat or the reviewed revision changed.
    #[error("Reopen side questions in the original chat and try again.")]
    SideThreadUnavailable,
    /// No previously kept conversation is discarded to make space.
    #[error("This chat already has 20 saved side conversations. Delete one to save another.")]
    SideThreadLimit,
    /// A session move was requested with an empty/blank target workspace path.
    #[error("workspace path cannot be empty")]
    InvalidWorkspacePath,
    /// The selected transcript, descendant set or undo history changed during review.
    #[error("the session changed while preparing its move: {0}")]
    SessionMoveChanged(Uuid),
    /// This session, its parent chain or a descendant changed before deletion.
    #[error("session changed or belongs to a different workspace: {0}")]
    SessionDeleteChanged(Uuid),
    /// A live worker lease in the reviewed family would be removed.
    #[error("session still has a running worker: {0}")]
    SessionDeleteBusy(Uuid),
    /// [`SqliteRepository::append_message`] was called with an id that is already stored.
    #[error("message already exists: {0}; use `save_message` to rewrite it")]
    MessageAlreadyExists(Uuid),
    /// A message id already exists in another session; messages never move between sessions.
    #[error("message {id} belongs to session {actual}, not {expected}")]
    MessageSessionMismatch {
        /// Message id being written.
        id: Uuid,
        /// Session id requested by the caller.
        expected: Uuid,
        /// Session id currently stored for this message.
        actual: Uuid,
    },
    /// A stored column held a value this build does not understand.
    #[error("invalid stored value in `{column}`: {value}")]
    InvalidData {
        /// Column that failed to parse.
        column: &'static str,
        /// Raw value that could not be interpreted.
        value: String,
    },
    /// The database was migrated by a newer build than this one.
    #[error("database schema version {found} is newer than supported version {supported}")]
    UnsupportedSchema {
        /// Version found in `PRAGMA user_version`.
        found: u32,
        /// Latest version known to this build.
        supported: u32,
    },
    /// The internal connection mutex was poisoned by a panicking holder.
    #[error("repository connection lock was poisoned")]
    LockPoisoned,
}

// ---------------------------------------------------------------------------
// Repository
// ---------------------------------------------------------------------------

/// Thread-safe SQLite repository for sessions, messages, approvals and snapshots.
///
/// The repository owns a chat [`rusqlite::Connection`] behind an
/// `Arc<Mutex<_>>`: cloning is cheap, every clone talks to the same connection,
/// and `SqliteRepository` is `Clone + Send + Sync`. Each call is synchronous and
/// internally serialized; async callers should invoke it from a blocking task or
/// dedicated thread when latency matters.
/// [`Self::with_approval_authority`] can bind a separate shared approval store
/// before cloning a repository for an alternate chat history.
///
/// Opening configures `PRAGMA foreign_keys = ON`, a five-second busy timeout, and
/// applies pending migrations transactionally. `PRAGMA user_version` is the
/// migration cursor, so reopening an already-migrated database is a no-op.
#[derive(Clone)]
pub struct SqliteRepository {
    connection: Arc<Mutex<Connection>>,
    approval_authority: Option<Arc<approval_authority::Authority>>,
    // Retain the checked file identity for worktree removal. A managed
    // store displaced after admission must not stand for its replacement.
    admission_id: Option<(u64, u64)>,
}

/// One metadata-only page, before display filtering and pin reordering.
pub struct PrimaryChatWindow {
    pub recent: Vec<SessionRecord>,
    pub pinned: Vec<SessionRecord>,
    pub after: Option<PrimaryChatCursor>,
}

/// A position in a single live repository's primary-chat index. A cursor
/// conveys no authority to open a chat, and must stay on this connection.
#[derive(Clone)]
pub struct PrimaryChatCursor {
    updated_at: i64,
    tie: i64,
    revision: (i64, u64),
    source: std::sync::Weak<Mutex<Connection>>,
}

impl PartialEq for PrimaryChatCursor {
    fn eq(&self, other: &Self) -> bool {
        self.updated_at == other.updated_at
            && self.tie == other.tie
            && self.revision == other.revision
            && self.source.ptr_eq(&other.source)
    }
}
impl Eq for PrimaryChatCursor {}

/// Maximum recent page retained beside one older metadata batch.
pub const PRIMARY_CHAT_LIMIT: usize = 512;
const OLDER_ROWS: usize = 64;

fn picker_revision(db: &Connection) -> Result<(i64, u64), StorageError> {
    if !db.is_autocommit() {
        return Err(std::io::Error::other("chat picker requires a live connection").into());
    }
    let external = db.query_row("PRAGMA main.data_version", [], |row| row.get(0))?;
    Ok((external, db.total_changes()))
}

impl fmt::Debug for SqliteRepository {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SqliteRepository")
            .finish_non_exhaustive()
    }
}

impl SqliteRepository {
    /// Recovery belongs to the original open database, not another
    /// connection or a replacement database at the same path.
    pub(crate) fn connection_identity(&self) -> std::sync::Weak<Mutex<Connection>> {
        Arc::downgrade(&self.connection)
    }

    /// Open (creating it if necessary) the SQLite database at `path` and apply
    /// pending migrations.
    ///
    /// Missing parent directories are created. A fresh database applies every
    /// migration in [`MIGRATIONS`] exactly once; an existing up-to-date database
    /// is left untouched. A database whose `PRAGMA user_version` is newer than
    /// [`LATEST_SCHEMA_VERSION`] is rejected with
    /// [`StorageError::UnsupportedSchema`].
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if history_guard::data_root(path)?.is_some() {
            return Self::open_history(path);
        }
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        Self::from_connection(Connection::open(path)?)
    }

    /// Open an existing native history, including its normal runtime tables.
    ///
    /// A missing profile is distinct from damaged or detached SQLite files.
    /// Never create the database or its directory, even if it disappears
    /// during open. This is not read-only. SQLite can rebuild a WAL index and
    /// the usual migrations run after the native schema is recognized.
    pub fn open_existing(path: impl AsRef<Path>) -> Result<Option<Self>, StorageError> {
        Self::admit_history(path.as_ref(), None, |db, id| {
            let mut repo = Self::from_connection(db)?;
            repo.admission_id = Some(id);
            Ok(repo)
        })
    }

    /// A snapshot writer must not reopen a redirected file or accidentally
    /// create a second history after the original moves. A standalone manager
    /// may make the first database, just like an ordinary fresh chat.
    pub(crate) fn snapshot_connection(
        path: &Path,
        owner: &std::sync::OnceLock<(u64, u64)>,
    ) -> Result<Connection, StorageError> {
        let connect = |mut db: Connection, id| {
            if *owner.get_or_init(|| id) != id {
                return Err(invalid_history());
            }
            configure_connection(&db)?;
            apply_migrations(&mut db)?;
            Ok(db)
        };
        if let Some(db) = Self::admit_history(path, owner.get().copied(), connect)? {
            return Ok(db);
        }
        if owner.get().is_some() {
            return Err(invalid_history());
        }
        // Publish only a closed, migrated native file with the same
        // no-clobber protocol as normal runtime startup.
        let _fresh = Self::open_history(path)?;
        Self::admit_history(path, owner.get().copied(), connect)?.ok_or_else(invalid_history)
    }

    fn admit_history<T>(
        path: &Path,
        expected: Option<(u64, u64)>,
        configure: impl FnOnce(Connection, (u64, u64)) -> Result<T, StorageError>,
    ) -> Result<Option<T>, StorageError> {
        use rusqlite::OpenFlags;

        let path = existing_database_path(path)?;
        let Some(admission) = admission::check(&path, expected)? else {
            return Ok(None);
        };
        let connection = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        admission.verify(&path)?;
        history_profile::verify(&path, &connection)?;
        validate_history(&connection)?;
        admission.verify(&path)?;
        let result = configure(connection, admission.database)?;
        admission.verify(&path)?;
        Ok(Some(result))
    }

    /// Open a private in-memory SQLite database and apply migrations.
    ///
    /// The database lives as long as any clone of this repository (or a
    /// `rusqlite::Connection` created from it) is alive.
    pub fn open_in_memory() -> Result<Self, StorageError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    /// Configure an existing [`Connection`] and apply pending migrations.
    ///
    /// The connection must not be shared with other users while the repository
    /// is alive, and it must not already be inside a transaction.
    pub fn from_connection(mut connection: Connection) -> Result<Self, StorageError> {
        configure_connection(&connection)?;
        apply_migrations(&mut connection)?;
        ensure_runtime_indexes(&connection);
        ensure_runtime_tables(&mut connection)?;
        Ok(Self {
            connection: Arc::new(Mutex::new(connection)),
            approval_authority: None,
            admission_id: None,
        })
    }

    /// The schema version stored in `PRAGMA user_version`.
    ///
    /// After a successful open this always equals [`LATEST_SCHEMA_VERSION`].
    pub fn schema_version(&self) -> Result<u32, StorageError> {
        let connection = self.lock()?;
        read_user_version(&connection)
    }

    /// Local grouping for a provider cache hint, never for permissions,
    /// transcript lookup or private replay. A busy or unavailable history
    /// store simply disables the optional hint for this request.
    pub fn prompt_cache_group(&self, id: Uuid, workspace: &str) -> Option<Uuid> {
        if id.is_nil() || workspace.trim().is_empty() {
            return None;
        }
        let mut db = self.connection.try_lock().ok()?;
        self.verify_approval_source().ok()?;
        let tx = db.transaction().ok()?;
        let group = crate::fork_origin::prompt_group(&tx, id, workspace).ok()??;
        tx.commit().ok()?;
        (!group.is_nil()).then_some(group)
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        let db = self
            .connection
            .lock()
            .map_err(|_| StorageError::LockPoisoned)?;
        // Verify after any wait for a previous chat operation. This only
        // inspects file identity and never takes the approval mutex.
        self.verify_approval_source()?;
        Ok(db)
    }
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

/// A persisted session row.
///
/// All timestamps are Unix epoch milliseconds (UTC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    /// Session UUID.
    pub id: Uuid,
    /// Parent session for `subagent` child sessions.
    pub parent_id: Option<Uuid>,
    /// Human-readable title; empty until the caller names the session.
    pub title: String,
    /// Workspace root the session operates in, stored verbatim (callers should
    /// pass a normalized absolute path, see [`opencode_core::normalize_path`]).
    pub workspace_path: String,
    /// Mode the session runs under.
    pub mode: AgentMode,
    /// Model catalog id used for the session.
    pub model_id: String,
    /// Creation time, Unix epoch milliseconds.
    pub created_at: i64,
    /// Last mutation time, Unix epoch milliseconds.
    pub updated_at: i64,
}

/// Input for [`SqliteRepository::create_session`].
///
/// Build it with [`NewSession::new`] and the optional `with_*` setters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    /// Parent session for `subagent` child sessions.
    pub parent_id: Option<Uuid>,
    /// Initial title (defaults to an empty string).
    pub title: String,
    /// Workspace root the session operates in (stored verbatim; pass a
    /// normalized absolute path so approvals keyed by workspace match).
    pub workspace_path: String,
    /// Mode to run under; defaults to [`AgentMode::Build`].
    pub mode: AgentMode,
    /// Model catalog id.
    pub model_id: String,
}

impl NewSession {
    /// Start building a session for `workspace_path` using `model_id`.
    ///
    /// Defaults: no parent, empty title, [`AgentMode::Build`].
    pub fn new(workspace_path: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self {
            parent_id: None,
            title: String::new(),
            workspace_path: workspace_path.into(),
            mode: AgentMode::Build,
            model_id: model_id.into(),
        }
    }

    /// Set the initial title.
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Set the parent session id (for `subagent` child sessions).
    pub fn with_parent_id(mut self, parent_id: Uuid) -> Self {
        self.parent_id = Some(parent_id);
        self
    }

    /// Set the initial [`AgentMode`].
    pub fn with_mode(mut self, mode: AgentMode) -> Self {
        self.mode = mode;
        self
    }
}

/// Result of [`SqliteRepository::move_session_to_workspace`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMoveOutcome {
    /// The moved target session, carrying its new `workspace_path` and bumped
    /// `updated_at`.
    pub session: SessionRecord,
    /// Workspace the session belonged to before the move.
    pub previous_workspace_path: String,
    /// Every session row that changed workspace: the target first, then its
    /// moved descendants in breadth-first discovery order.
    pub moved_session_ids: Vec<Uuid>,
    /// Number of old `snapshots` rows deleted from the moved sessions.
    pub detached_snapshots: usize,
    /// `false` when the target path equalled the stored path (no row changed).
    pub changed: bool,
}

fn session_record(new: &NewSession) -> SessionRecord {
    let now = now_millis();
    SessionRecord {
        id: Uuid::new_v4(),
        parent_id: new.parent_id,
        title: new.title.clone(),
        workspace_path: new.workspace_path.clone(),
        mode: new.mode,
        model_id: new.model_id.clone(),
        created_at: now,
        updated_at: now,
    }
}

fn insert_session_row(
    transaction: &Transaction<'_>,
    record: &SessionRecord,
) -> Result<(), StorageError> {
    transaction
        .prepare(
            "INSERT INTO sessions
                    (id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?
        .insert(params![
            record.id.to_string(),
            record.parent_id.map(|parent_id| parent_id.to_string()),
            record.title,
            record.workspace_path,
            record.mode.as_str(),
            record.model_id,
            record.created_at,
            record.updated_at,
        ])?;
    Ok(())
}

impl SqliteRepository {
    /// Persist a new session and return the stored record.
    ///
    /// `id` is generated here (`Uuid::new_v4()`), and both timestamps start at
    /// [`now_millis`]. When `parent_id` is set, the parent session must already
    /// exist ([`StorageError::SessionNotFound`] otherwise).
    pub fn create_session(&self, new: &NewSession) -> Result<SessionRecord, StorageError> {
        self.create_session_with_settings(new, None, None)
    }

    /// Store an already reviewed agent and workspace-relative working
    /// directory with a new primary chat. Other clients can only see the
    /// fully configured chat. Directory validation belongs to the caller.
    pub fn create_session_with_settings(
        &self,
        new: &NewSession,
        agent: Option<&str>,
        directory: Option<&str>,
    ) -> Result<SessionRecord, StorageError> {
        self.create_configured_session(new, agent, directory, None, None)
    }

    /// Commit a reviewed primary chat, directory and explicit effort together.
    /// A missing effort here means provider default. Use
    /// [`Self::create_session_with_settings`] to leave the choice unset
    /// and inherit project or runtime preferences.
    pub fn create_session_with_effort(
        &self,
        new: &NewSession,
        agent: Option<&str>,
        directory: Option<&str>,
        effective_model: &str,
        effort: Option<ReasoningEffort>,
    ) -> Result<SessionRecord, StorageError> {
        self.create_configured_session(new, agent, directory, Some((effective_model, effort)), None)
    }

    fn create_configured_session(
        &self,
        new: &NewSession,
        agent: Option<&str>,
        directory: Option<&str>,
        selection: Option<(&str, Option<ReasoningEffort>)>,
        name: Option<&SessionName>,
    ) -> Result<SessionRecord, StorageError> {
        if new.parent_id.is_some()
            && (agent.is_some() || directory.is_some() || selection.is_some() || name.is_some())
        {
            return Err(StorageError::InvalidData {
                column: "parent_id",
                value: "primary chat required".into(),
            });
        }
        let record = session_record(new);
        let now = record.created_at;
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if let Some(parent_id) = record.parent_id {
            ensure_session_exists(&transaction, parent_id)?;
        }
        insert_session_row(&transaction, &record)?;
        if let Some(name) = name {
            name.claim(&transaction, record.id)?;
        }
        if let Some(agent) = agent {
            transaction
                .prepare(
                    "INSERT INTO session_agents (session_id,agent_id,updated_at) VALUES (?1,?2,?3)",
                )?
                .insert(params![record.id.to_string(), agent, now])?;
        }
        if let Some(directory) = directory {
            transaction
                .prepare(
                    "INSERT INTO session_manual_cwd (session_id,workspace,directory)
                     VALUES (?1,?2,?3)",
                )?
                .insert(params![
                    record.id.to_string(),
                    record.workspace_path,
                    directory
                ])?;
        }
        if let Some((model, effort)) = selection {
            crate::session_effort::set_on(
                &transaction,
                &record,
                agent.unwrap_or("build"),
                model,
                effort,
            )?;
        }
        transaction.commit()?;
        Ok(record)
    }

    /// Read only the version tags from successful reads and cd calls since the
    /// last summary. This also handles session restart and transcript rewind.
    pub fn read_guidance_headers(
        &self,
        session: Uuid,
        prefix: &str,
    ) -> Result<Vec<String>, StorageError> {
        let connection = self.lock()?;
        let mut stmt = connection.prepare(
            "SELECT substr(json_extract(p.payload_json, '$.output'),1,1024)
             FROM messages m JOIN message_parts p ON p.message_id=m.id
             WHERE m.session_id=?1 AND m.role='tool' AND p.kind='tool_result'
             AND m.seq > COALESCE((SELECT max(c.seq) FROM messages c JOIN message_parts cp ON cp.message_id=c.id
                 WHERE c.session_id=?1 AND cp.kind='compaction'),-1)
             AND instr(p.payload_json,?2)>0 AND json_extract(p.payload_json,'$.name') IN ('read','cd')
             AND json_extract(p.payload_json,'$.is_error')=0 ORDER BY m.seq DESC LIMIT 256")?;
        let rows = stmt.query_map(params![session.to_string(), prefix], |row| {
            row.get::<_, String>(0)
        })?;
        Ok(rows
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter_map(|value| value.lines().next().map(str::to_owned))
            .collect())
    }

    /// Inspect a single saved owner without initializing, migrating or
    /// repairing a history file. Do not load any conversation content.
    pub fn inspect_session(path: &Path, id: Uuid) -> Result<Option<SessionRecord>, StorageError> {
        let Some((snapshot, db)) = Self::history_reader(path)? else {
            return Ok(None);
        };
        let row = select_session(&db, id).map_err(|_| invalid_history())?;
        snapshot.verify(&db)?;
        Ok(row)
    }

    /// A short, query-only read of native history. Verify the same file
    /// identities again before using a result, then drop the reader.
    pub(crate) fn history_reader(
        path: &Path,
    ) -> Result<Option<(crate::stats::snapshot::Snapshot, Connection)>, StorageError> {
        let Some((snapshot, db)) = crate::stats::snapshot::Snapshot::open(path)? else {
            return Ok(None);
        };
        db.execute_batch("BEGIN DEFERRED")?;
        validate_history(&db)?;
        snapshot.verify(&db)?;
        Ok(Some((snapshot, db)))
    }

    /// Fetch a session by id, or `Ok(None)` when it does not exist.
    pub fn get_session(&self, id: Uuid) -> Result<Option<SessionRecord>, StorageError> {
        let connection = self.lock()?;
        select_session(&connection, id)
    }

    /// List every session, most recently updated first.
    ///
    /// Ties on `updated_at` are ordered by insertion order (newest row first) so
    /// the result is deterministic.
    pub fn list_sessions(&self) -> Result<Vec<SessionRecord>, StorageError> {
        self.list_project_sessions(None)
    }

    /// List a project by the same path hash used in exported summaries.
    /// Match stored paths without opening or canonicalizing any checkout.
    pub fn list_sessions_for_project_hash(
        &self,
        project_hash: &str,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        self.list_project_sessions(Some(project_hash))
    }

    fn list_project_sessions(
        &self,
        project_hash: Option<&str>,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at \
             FROM sessions ORDER BY updated_at DESC, rowid DESC",
        )?;
        let mut rows = statement.query([])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            // Reject damaged session keys in the requested scope only.
            if let Some(hash) = project_hash {
                let workspace: String = row.get(3)?;
                if !crate::snapshots::workspace_hash(Path::new(&workspace))
                    .eq_ignore_ascii_case(hash)
                {
                    continue;
                }
            }
            records.push(raw_session(row)?.into_record()?);
        }
        Ok(records)
    }

    /// The newest active primary chats across projects. Apply the cap after
    /// excluding archives and children and before materializing any records.
    pub fn recent_primary_chats(&self, limit: usize) -> Result<Vec<SessionRecord>, StorageError> {
        self.picker_read(|db| {
            let active = crate::archive::unarchived_filter(db)?;
            let mut statement = db.prepare_cached(&format!(
                "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at
                 FROM sessions s WHERE s.parent_id IS NULL {active}
                 ORDER BY s.updated_at DESC, s.rowid DESC LIMIT ?1"
            ))?;
            let rows =
                statement.query_map([i64::try_from(limit).unwrap_or(i64::MAX)], raw_session)?;
            rows.map(|row| row?.into_record()).collect()
        })
    }

    /// Read the complete recent page and eligible local pins together. The
    /// two ordered lists may overlap. The picker keeps the first occurrence
    /// of each pin and distinguishes recent IDs from older, extra results.
    pub fn primary_chat_page(
        &self,
        limit: usize,
        workspace: &str,
        pins: &[(Uuid, i64)],
    ) -> Result<(Vec<SessionRecord>, Vec<SessionRecord>), StorageError> {
        if pins.is_empty() || pins.len() > MAX_CHAT_PINS || workspace.is_empty() {
            return self.recent_primary_chats(limit).map(|rows| (rows, vec![]));
        }
        let keys = serde_json::to_string(pins)?;
        self.picker_read(|db| {
            let active = crate::archive::unarchived_filter(db)?;
            // One statement gives the page and each pin the same snapshot.
            // Drive the extra lookups by the bounded input, probing sessions
            // by primary key rather than scanning the workspace for matches.
            let mut statement = db.prepare_cached(&format!(
                "WITH recent AS (
                    SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at, s.rowid AS tie
                    FROM sessions s WHERE s.parent_id IS NULL {active}
                    ORDER BY s.updated_at DESC, s.rowid DESC LIMIT ?1
                 )
                 SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at,
                        0 AS pinned, NULL AS priority, tie
                 FROM recent
                 UNION ALL
                 SELECT s.id, s.parent_id, s.title, s.workspace_path, s.mode, s.model_id, s.created_at, s.updated_at,
                        1, MIN(p.key), NULL
                 FROM json_each(?3) p CROSS JOIN sessions s
                 WHERE s.id=json_extract(p.value, '$[0]') AND s.created_at=json_extract(p.value, '$[1]')
                 AND s.workspace_path=?2 AND s.parent_id IS NULL {active}
                 GROUP BY s.id
                 ORDER BY pinned, priority, updated_at DESC, tie DESC"
            ))?;
            let mut rows = statement.query(params![
                i64::try_from(limit).unwrap_or(i64::MAX),
                workspace,
                keys
            ])?;
            let (mut recent, mut pinned) = (Vec::new(), Vec::new());
            while let Some(row) = rows.next()? {
                let record = raw_session(row)?.into_record()?;
                if row.get::<_, bool>(8)? {
                    pinned.push(record);
                } else {
                    recent.push(record);
                }
            }
            Ok((recent, pinned))
        })
    }

    /// Attach a continuation to the actual last recent row, even when a
    /// directory is missing, or that row also appears among the local pins.
    /// A full page may end at the last record; the first scan confirms it.
    pub fn primary_chat_window(
        &self,
        limit: usize,
        workspace: &str,
        pins: &[(Uuid, i64)],
    ) -> Result<PrimaryChatWindow, StorageError> {
        let limit = limit.min(PRIMARY_CHAT_LIMIT);
        let revision = self.picker_read(picker_revision)?;
        let (recent, pinned) = self.primary_chat_page(limit, workspace, pins)?;
        let after = if let Some(last) = recent.last().filter(|_| recent.len() == limit) {
            self.picker_read(|db| {
                let tie = db.query_row(
                    "SELECT rowid FROM sessions WHERE id=?1 AND updated_at=?2 AND parent_id IS NULL",
                    params![last.id.to_string(), last.updated_at],
                    |row| row.get(0),
                )?;
                if picker_revision(db)? != revision {
                    return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock).into());
                }
                Ok(Some(PrimaryChatCursor { updated_at: last.updated_at, tie, revision, source: self.connection_identity() }))
            })?
        } else {
            None
        };
        Ok(PrimaryChatWindow {
            recent,
            pinned,
            after,
        })
    }

    /// Nonblocking veto before displaying a background metadata page.
    pub fn primary_chat_cursor_current(&self, cursor: &PrimaryChatCursor) -> bool {
        cursor.source.ptr_eq(&self.connection_identity())
            && self
                .picker_read(picker_revision)
                .is_ok_and(|now| now == cursor.revision)
    }

    /// Read at most 64 older primary rows plus one lookahead. Charge archives
    /// and malformed or oversized metadata against the raw scan budget without
    /// returning them. An empty batch can therefore still have a continuation.
    /// No fallback scan or sort of all sessions if the optional index is absent.
    pub fn older_primary_chats(
        &self,
        after: &PrimaryChatCursor,
    ) -> Result<(Vec<SessionRecord>, Option<PrimaryChatCursor>), StorageError> {
        self.picker_read(|db| {
            let verify = || -> Result<(), StorageError> {
                if !after.source.ptr_eq(&self.connection_identity())
                    || picker_revision(db)? != after.revision
                {
                    return Err(std::io::Error::other("chat picker changed").into());
                }
                Ok(())
            };
            verify()?;
            let active = crate::archive::unarchived_filter(db)?;
            let mut seen = 0;
            let mut found = Vec::new();
            let mut next = after.clone();
            // Use two direct seeks. A tuple comparison can walk the entire
            // equal-time prefix on each continuation, even with an index.
            for bound in ["updated_at=?1 AND rowid<?2", "updated_at<?1"] {
                let mut statement = db.prepare_cached(&format!(
                    "WITH page AS MATERIALIZED (
                        SELECT updated_at, rowid AS tie
                        FROM sessions INDEXED BY idx_sessions_primary_updated
                        WHERE parent_id IS NULL AND {bound}
                        ORDER BY updated_at DESC, rowid DESC LIMIT ?3
                     )
                     SELECT s.id, s.parent_id, s.title, s.workspace_path, s.mode,
                            s.model_id, s.created_at, p.updated_at, p.tie
                     FROM page p LEFT JOIN sessions s ON s.rowid=p.tie {active}
                       AND octet_length(s.id)=36 AND octet_length(s.mode)<=16
                       AND octet_length(s.title)<=4096 AND octet_length(s.model_id)<=4096
                       AND octet_length(s.workspace_path)<=4096
                     ORDER BY p.updated_at DESC, p.tie DESC"
                ))?;
                let limit = i64::try_from(OLDER_ROWS + 1 - seen).unwrap_or_default();
                let mut rows = statement.query(params![after.updated_at, after.tie, limit])?;
                while let Some(row) = rows.next()? {
                    if seen == OLDER_ROWS {
                        drop(rows);
                        verify()?;
                        return Ok((found, Some(next)));
                    }
                    seen += 1;
                    next.updated_at = row.get(7)?;
                    next.tie = row.get(8)?;
                    if !matches!(row.get_ref(0)?, rusqlite::types::ValueRef::Null) {
                        if let Ok(record) = raw_session(row)?.into_record() {
                            found.push(record);
                        }
                    }
                }
            }
            verify()?;
            Ok((found, None))
        })
    }

    /// Read the active primary owner and one exact primary chat together.
    /// The picker verifies both owners again when accepting the visible row.
    /// Missing, archived and child IDs are indistinguishable. No message data
    /// (including the existence of messages) is needed for this lookup.
    pub fn try_primary_chat_pair(
        &self,
        owner: Uuid,
        agent: Option<&str>,
        target: Uuid,
    ) -> Result<Option<(SessionRecord, SessionRecord)>, StorageError> {
        self.picker_read(|db| {
            let active = crate::archive::unarchived_filter(db)?;
            let mut statement = db.prepare_cached(&format!(
                "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at
                 FROM sessions s WHERE s.id IN (?1, ?2) AND s.parent_id IS NULL {active}
                 AND (s.id != ?1 OR (SELECT agent_id FROM session_agents WHERE session_id=s.id) IS ?3)"
            ))?;
            let rows = statement.query_map(params![owner.to_string(), target.to_string(), agent], raw_session)?;
            let (mut source, mut destination) = (None, None);
            for raw in rows {
                let row = raw?.into_record()?;
                if row.id == owner {
                    source = Some(row.clone());
                }
                if row.id == target {
                    destination = Some(row);
                }
            }
            Ok(source.zip(destination))
        })
    }

    // A keystroke must not queue behind another task or SQLite's normal
    // five-second write timeout. Hold the connection exclusively and restore
    // its own timeout on success, early return or query error.
    fn picker_read<T>(
        &self,
        read: impl FnOnce(&Connection) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        use std::{io::ErrorKind, sync::TryLockError};
        let db = self.connection.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => StorageError::Io(ErrorKind::WouldBlock.into()),
            TryLockError::Poisoned(_) => StorageError::LockPoisoned,
        })?;
        self.verify_approval_source()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Err(StorageError::Io(ErrorKind::PermissionDenied.into()));
        }
        let millis: u32 = db.pragma_query_value(None, "busy_timeout", |row| row.get(0))?;
        db.busy_timeout(Duration::ZERO)?;
        let result = read(&db);
        db.busy_timeout(Duration::from_millis(u64::from(millis)))?;
        result
    }

    /// Sessions recorded for `workspace_path`, most recently updated first.
    ///
    /// Filters in SQL (`WHERE workspace_path = ?1`) instead of loading every
    /// session and filtering in Rust, and optionally caps the result with
    /// `LIMIT`. `limit = None` returns every session for the workspace; a
    /// limit of `Some(0)` returns none. Ordering matches
    /// [`SqliteRepository::list_sessions`] (`updated_at DESC`, ties broken by
    /// insertion order newest-first). The query is backed by the runtime
    /// `idx_sessions_workspace_updated` index created when the repository opens.
    pub fn list_sessions_for_workspace(
        &self,
        workspace_path: &str,
        limit: Option<usize>,
    ) -> Result<Vec<SessionRecord>, StorageError> {
        let connection = self.lock()?;
        let limit = limit
            .map(|value| i64::try_from(value).unwrap_or(i64::MAX))
            .unwrap_or(-1);
        let mut statement = connection.prepare_cached(WORKSPACE_SESSIONS)?;
        let rows = statement.query_map(params![workspace_path, limit], raw_session)?;
        rows.map(|row| row?.into_record()).collect()
    }

    /// Rename a session and return the updated record.
    ///
    /// `updated_at` is bumped to `max(now_millis(), previous updated_at + 1)` so
    /// the timestamp strictly advances even for same-millisecond edits, which
    /// keeps [`SqliteRepository::list_sessions`] ordering stable. Returns
    /// [`StorageError::SessionNotFound`] when `id` does not exist.
    pub fn update_session_title(
        &self,
        id: Uuid,
        title: impl Into<String>,
    ) -> Result<SessionRecord, StorageError> {
        self.update_session_fields(id, Some(title.into()), None, None)
    }

    /// Apply an individually reviewed rename. A different workspace, model,
    /// mode, previous title, chat identity or archive decision invalidates
    /// the approval. Concurrent messages can still advance the timestamp.
    pub fn rename_reviewed_session(
        &self,
        expected: &SessionRecord,
        title: &str,
    ) -> Result<Option<SessionRecord>, StorageError> {
        self.update_title_if(expected.id, title, |row| {
            Self::matches_title_review(row, expected)
        })
    }

    fn matches_title_review(row: &SessionRecord, expected: &SessionRecord) -> bool {
        row.id == expected.id
            && row.parent_id.is_none()
            && expected.parent_id.is_none()
            && row.created_at == expected.created_at
            && row.workspace_path == expected.workspace_path
            && row.mode == expected.mode
            && row.model_id == expected.model_id
            && row.title == expected.title
    }

    /// Rename the exact row that was opened for editing in a workspace list.
    /// Unlike an active-chat rename, this may target a child or an already
    /// archived chat. Preserve the original parent and archive decision, and
    /// distinguish a newly created chat that has reused an imported ID.
    /// Another writer may append messages without invalidating the title.
    pub fn rename_picker_session(
        &self,
        owner: &SessionRecord,
        expected: &SessionRecord,
        parent_created: Option<i64>,
        archived: bool,
        title: &str,
    ) -> Result<Option<SessionRecord>, StorageError> {
        if owner.workspace_path.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        if expected.workspace_path != owner.workspace_path
            || expected.parent_id.is_some() != parent_created.is_some()
            || title.trim().is_empty()
        {
            return Ok(None);
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(active) = select_session(&tx, owner.id)? else {
            return Ok(None);
        };
        if active.created_at != owner.created_at
            || active.parent_id != owner.parent_id
            || active.workspace_path != owner.workspace_path
        {
            return Ok(None);
        }
        let Some(row) = select_session(&tx, expected.id)? else {
            return Ok(None);
        };
        if row.workspace_path != expected.workspace_path
            || row.parent_id != expected.parent_id
            || row.created_at != expected.created_at
            || row.mode != expected.mode
            || row.model_id != expected.model_id
            || row.title != expected.title
        {
            return Ok(None);
        }
        if let Some(parent) = row.parent_id {
            if !select_session(&tx, parent)?.is_some_and(|current| {
                current.workspace_path == owner.workspace_path
                    && Some(current.created_at) == parent_created
            }) {
                return Ok(None);
            }
        }
        let now_archived = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
            [row.parent_id.unwrap_or(row.id).to_string()],
            |record| record.get::<_, bool>(0),
        )?;
        if now_archived != archived {
            return Ok(None);
        }
        let changed = if row.title == title {
            row
        } else {
            Self::update_fields_on(&tx, row, Some(title.to_owned()), None, None)?
        };
        tx.commit()?;
        Ok(Some(changed))
    }

    fn update_title_if(
        &self,
        id: Uuid,
        title: &str,
        applies: impl FnOnce(&SessionRecord) -> bool,
    ) -> Result<Option<SessionRecord>, StorageError> {
        if title.trim().is_empty() {
            return Ok(None);
        }
        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(row) = select_session(&tx, id)? else {
            return Ok(None);
        };
        if !applies(&row) {
            return Ok(None);
        }
        let changed = Self::apply_title(&tx, row, title)?;
        tx.commit()?;
        Ok(changed)
    }

    fn apply_title(
        tx: &Transaction<'_>,
        mut row: SessionRecord,
        title: &str,
    ) -> Result<Option<SessionRecord>, StorageError> {
        let id = row.id;
        if title.trim().is_empty() || row.title == title || tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM session_archives WHERE session_id = ?1 AND archived = 1)",
            [id.to_string()], |record| record.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        row.title = title.to_owned();
        row.updated_at = now_millis().max(row.updated_at.saturating_add(1));
        Self::write_session_fields(tx, &row)?;
        Ok(Some(row))
    }

    /// Change a session's mode and return the updated record.
    ///
    /// Bumps `updated_at` like [`SqliteRepository::update_session_title`].
    pub fn update_session_mode(
        &self,
        id: Uuid,
        mode: AgentMode,
    ) -> Result<SessionRecord, StorageError> {
        self.update_session_fields(id, None, Some(mode), None)
    }

    /// Change a session's model id and return the updated record.
    ///
    /// Bumps `updated_at` like [`SqliteRepository::update_session_title`].
    pub fn update_session_model(
        &self,
        id: Uuid,
        model_id: impl Into<String>,
    ) -> Result<SessionRecord, StorageError> {
        self.update_session_fields(id, None, None, Some(model_id.into()))
    }

    /// T89: move a session to another workspace, cascading its same-workspace
    /// subagent children, and detach the moved sessions' snapshot history.
    ///
    /// The target `workspace_path` is stored verbatim (callers validate and
    /// canonicalize it first; the repository only rejects an empty/blank
    /// string with [`StorageError::InvalidWorkspacePath`]). The session row and
    /// every descendant session (children, grandchildren, ...) whose
    /// `workspace_path` equals the target session's **old** workspace move in
    /// one SQLite transaction; descendants that already belong to another
    /// workspace stay untouched, and non-descendant sessions are never
    /// modified. Every moved row's `updated_at` is bumped to
    /// `max(now_millis(), previous updated_at + 1)` so the moved thread sorts
    /// first in its new workspace.
    ///
    /// Snapshot rows owned by the moved sessions are deleted in the same
    /// transaction: snapshot trees live in the **old** workspace's hidden Git
    /// directory, so keeping the rows would let the moved session plan a
    /// restore against the new workspace's snapshot manager. The old hidden
    /// Git directory itself is never touched (other sessions of the old
    /// workspace keep their history; the detached trees become unreachable).
    /// Undo/redo and rewind therefore start fresh in the target workspace;
    /// a workspace-specific goal is also cleared in the same transaction.
    /// Messages, title, mode, model, agent selection and drafts are untouched.
    ///
    /// Moving to the session's current path is a no-op (`changed == false`,
    /// timestamps and snapshot rows untouched, `moved_session_ids` empty).
    /// Returns [`StorageError::SessionNotFound`] for an unknown id.
    pub fn move_session_to_workspace(
        &self,
        id: Uuid,
        workspace_path: impl Into<String>,
    ) -> Result<SessionMoveOutcome, StorageError> {
        self.commit_move(id, workspace_path.into(), None)
    }

    /// T65: the custom primary agent selected for `session_id`, or `None` for
    /// the default **Build** agent.
    ///
    /// Stored in the additive `session_agents` sidecar table (see
    /// [`crate::session_agents`]); the session row — including `model_id` — is
    /// never modified by an agent selection.
    pub fn get_session_agent(&self, id: Uuid) -> Result<Option<String>, StorageError> {
        let connection = self.lock()?;
        crate::session_agents::get_agent(&connection, id)
    }

    /// T65: persist the selected primary agent for `session_id`.
    ///
    /// `Some("coach")` stores the custom agent id; `None` clears the row
    /// (Back to the default Build agent). Returns the stored value. The
    /// session must exist ([`StorageError::SessionNotFound`]). Agent switches
    /// do not bump `sessions.updated_at` and never write the agent's model
    /// override into `sessions.model_id`.
    pub fn set_session_agent(
        &self,
        id: Uuid,
        agent_id: Option<&str>,
    ) -> Result<Option<String>, StorageError> {
        let mut connection = self.lock()?;
        crate::session_agents::set_agent(&mut connection, id, agent_id)
    }

    /// Delete a session and (via `ON DELETE CASCADE`) its messages, message parts,
    /// snapshots and child sessions.
    ///
    /// Returns `true` when a row was removed and `false` when the id was unknown,
    /// making repeated deletes idempotent.
    pub fn delete_session(&self, id: Uuid) -> Result<bool, StorageError> {
        let connection = self.lock()?;
        let deleted = connection.execute(
            "DELETE FROM sessions WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(deleted > 0)
    }

    /// Delete a top-level conversation only if its entire subtree belongs to
    /// the given normalized workspace. Returns the number of sessions deleted,
    /// or `None` for missing, child or out-of-scope sessions.
    pub fn delete_workspace_session_tree(
        &self,
        id: Uuid,
        workspace: &str,
    ) -> Result<Option<i64>, StorageError> {
        if workspace.trim().is_empty() {
            return Err(StorageError::InvalidWorkspacePath);
        }
        // Reserve the writer before checking scope. Another client must not
        // move a descendant or add a child between validation and the cascade.
        let mut connection = self.lock()?;
        let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        Self::delete_checked_tree(tx, id, workspace)
    }

    fn delete_checked_tree(
        tx: rusqlite::Transaction<'_>,
        id: Uuid,
        workspace: &str,
    ) -> Result<Option<i64>, StorageError> {
        let id = id.to_string();
        let (total, local): (i64, i64) = tx.query_row(
            "WITH RECURSIVE tree(id, workspace_path) AS (
                SELECT id, workspace_path FROM sessions
                WHERE id = ?1 AND parent_id IS NULL AND workspace_path = ?2
                UNION
                SELECT s.id, s.workspace_path FROM sessions s
                JOIN tree t ON s.parent_id = t.id
             )
             SELECT COUNT(*), COUNT(*) FILTER (WHERE workspace_path = ?2) FROM tree",
            params![id, workspace],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if total == 0 || local != total {
            return Ok(None);
        }
        let deleted = tx.execute(
            "DELETE FROM sessions WHERE id = ?1 AND parent_id IS NULL AND workspace_path = ?2",
            params![id, workspace],
        )?;
        if deleted != 1 {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(total))
    }

    fn update_session_fields(
        &self,
        id: Uuid,
        title: Option<String>,
        mode: Option<AgentMode>,
        model_id: Option<String>,
    ) -> Result<SessionRecord, StorageError> {
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let existing =
            select_session(&transaction, id)?.ok_or(StorageError::SessionNotFound(id))?;
        let updated = Self::update_fields_on(&transaction, existing, title, mode, model_id)?;
        transaction.commit()?;
        Ok(updated)
    }

    fn update_fields_on(
        tx: &Transaction<'_>,
        mut row: SessionRecord,
        title: Option<String>,
        mode: Option<AgentMode>,
        model_id: Option<String>,
    ) -> Result<SessionRecord, StorageError> {
        if let Some(title) = title {
            row.title = title;
        }
        if let Some(mode) = mode {
            row.mode = mode;
        }
        if let Some(model_id) = model_id {
            row.model_id = model_id;
        }
        row.updated_at = now_millis().max(row.updated_at.saturating_add(1));
        Self::write_session_fields(tx, &row)?;
        Ok(row)
    }

    pub(crate) fn write_session_fields(
        transaction: &Transaction<'_>,
        updated: &SessionRecord,
    ) -> Result<(), StorageError> {
        let changed = transaction.execute(
            "UPDATE sessions SET title = ?1, mode = ?2, model_id = ?3, updated_at = ?4 \
             WHERE id = ?5",
            params![
                updated.title,
                updated.mode.as_str(),
                updated.model_id,
                updated.updated_at,
                updated.id.to_string(),
            ],
        )?;
        if changed != 1 {
            return Err(rusqlite::Error::StatementChangedRows(changed).into());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

impl SqliteRepository {
    /// Append `message` to its session with the next dense `seq` and return that `seq`.
    ///
    /// The `messages` row and all of its parts are written in one transaction.
    /// Parts receive fresh UUIDs and dense `seq` values starting at 0; `kind` is
    /// [`MessagePart::kind`] and `payload_json` is the serde JSON form of the part.
    ///
    /// Fails with [`StorageError::SessionNotFound`] if the session does not exist
    /// and [`StorageError::MessageAlreadyExists`] if a message with this id is
    /// already stored (use [`SqliteRepository::save_message`] to rewrite it).
    pub fn append_message(&self, message: &Message) -> Result<i64, StorageError> {
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let seq = append_message_row(&transaction, message)?;
        transaction.commit()?;
        Ok(seq)
    }

    /// Insert or rewrite `message` and its parts, returning the message's `seq`.
    ///
    /// If a message with `message.id` already exists in the same session, its
    /// `seq` is preserved (conversation order never changes), its `role` and
    /// `created_at` are updated, and its parts are atomically replaced by the
    /// supplied list (each part receiving a fresh UUID). If the message does not
    /// exist yet it is appended exactly like
    /// [`SqliteRepository::append_message`], including dense `seq` assignment.
    ///
    /// Returns [`StorageError::MessageSessionMismatch`] when the id is already
    /// stored in a different session.
    pub fn save_message(&self, message: &Message) -> Result<i64, StorageError> {
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_session_exists(&transaction, message.session_id)?;
        let seq = save_message_on(&transaction, message)?;
        transaction.commit()?;
        Ok(seq)
    }

    /// Alias for [`SqliteRepository::save_message`]: insert or rewrite `message`.
    pub fn upsert_message(&self, message: &Message) -> Result<i64, StorageError> {
        self.save_message(message)
    }

    /// Load every message in `session_id` ordered by `seq`, with each message's
    /// parts ordered by their per-message `seq`.
    ///
    /// A session without messages (or an unknown session id) yields an empty
    /// vector. Corrupt rows surface as [`StorageError::InvalidData`] or
    /// [`StorageError::Json`] instead of being skipped silently.
    pub fn load_messages(&self, session_id: Uuid) -> Result<Vec<Message>, StorageError> {
        let connection = self.lock()?;
        load_messages_on(&connection, session_id)
    }

    /// Load just the visible text for the runner's completed parent message.
    /// Never fall back to the last row of a conversation that may have
    /// changed concurrently. Skip replay data, reasoning and attachments.
    pub fn assistant_answer(
        &self,
        session_id: Uuid,
        message_id: Uuid,
    ) -> Result<Option<String>, StorageError> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "SELECT m.id, m.role, m.created_at, p.kind, p.payload_json
             FROM messages m JOIN message_parts p ON p.message_id=m.id
             WHERE m.session_id=?1 AND m.id=?2 AND m.role='assistant' AND p.kind='text'
             AND NOT EXISTS (SELECT 1 FROM message_parts x WHERE x.message_id=m.id
                             AND x.kind IN ('tool_call','tool_result','compaction'))
             ORDER BY p.seq",
        )?;
        let mut messages = decode_message_rows(
            session_id,
            &mut statement,
            params![session_id.to_string(), message_id.to_string()],
        )?;
        let Some(message) = messages.pop() else {
            return Ok(None);
        };
        let mut answer = String::new();
        for part in message.parts {
            if let MessagePart::Text { text } = part {
                answer.push_str(&text);
            }
        }
        Ok((!answer.trim().is_empty()).then_some(answer))
    }

    /// Display-only tail for a compact terminal. Limit message IDs before
    /// joining their parts and keep any trailing tool results together with
    /// the assistant call. Agent context and forks use full history.
    pub fn load_replay_messages(
        &self,
        session_id: Uuid,
        limit: usize,
    ) -> Result<Vec<Message>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "WITH recent AS (
                 SELECT seq FROM messages
                  WHERE session_id = ?1 AND role IN ('user', 'assistant')
                  ORDER BY seq DESC LIMIT ?2
             )
             SELECT m.id, m.role, m.created_at, p.kind, p.payload_json
             FROM messages m LEFT JOIN message_parts p ON p.message_id = m.id
             WHERE m.session_id = ?1 AND m.seq >= (SELECT MIN(seq) FROM recent)
             ORDER BY m.seq ASC, p.seq ASC",
        )?;
        decode_message_rows(
            session_id,
            &mut statement,
            params![
                session_id.to_string(),
                i64::try_from(limit).unwrap_or(i64::MAX)
            ],
        )
    }
}

// The caller checks session ownership inside this same writer transaction.
fn save_message_on(transaction: &Transaction<'_>, message: &Message) -> Result<i64, StorageError> {
    let existing = transaction
        .query_row(
            "SELECT session_id, seq FROM messages WHERE id = ?1",
            params![message.id.to_string()],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    let seq = match existing {
        Some((stored_session_id, seq)) => {
            let stored_session_id = parse_uuid("messages.session_id", &stored_session_id)?;
            if stored_session_id != message.session_id {
                return Err(StorageError::MessageSessionMismatch {
                    id: message.id,
                    expected: message.session_id,
                    actual: stored_session_id,
                });
            }
            transaction.execute(
                "UPDATE messages SET role = ?1, created_at = ?2 WHERE id = ?3",
                params![
                    message.role.as_str(),
                    message.created_at,
                    message.id.to_string(),
                ],
            )?;
            crate::native_compaction::invalidate_rewrite(transaction, message.session_id, seq)?;
            replace_parts(transaction, message.id, &message.parts)?;
            seq
        }
        None => {
            let next_seq = next_message_seq(transaction, message.session_id)?;
            insert_message_row(transaction, message, next_seq)?;
            next_seq
        }
    };
    Ok(seq)
}

/// Load every message of `session_id` in display order on an existing
/// connection (used by [`SqliteRepository::load_messages`] and T36 history
/// planning/applying, which already hold the lock inside a transaction).
pub(crate) fn load_messages_on(
    connection: &Connection,
    session_id: Uuid,
) -> Result<Vec<Message>, StorageError> {
    let mut messages = Vec::new();
    visit_messages_on(connection, session_id, |message| {
        messages.push(message);
        Ok(())
    })?;
    Ok(messages)
}

/// Visit each complete message in transcript order, including empty messages.
/// Consumers that only need boundaries or a digest can drop old parts immediately.
pub(crate) fn visit_messages_on(
    connection: &Connection,
    session_id: Uuid,
    visit: impl FnMut(Message) -> Result<(), StorageError>,
) -> Result<(), StorageError> {
    // One JOIN instead of one parts query per message (the old N+1 shape
    // executed 2,001 statements for a 2,000-message session). `LEFT JOIN`
    // keeps messages without parts as a single row with NULL part columns;
    // `ORDER BY m.seq, p.seq` yields messages in display order with each
    // message's parts in stored order. Borrow the current SQLite payload
    // while decoding so attachments need no second copy of their JSON.
    let mut statement = connection.prepare(
        "SELECT m.id, m.role, m.created_at, p.kind, p.payload_json \
         FROM messages m LEFT JOIN message_parts p ON p.message_id = m.id \
         WHERE m.session_id = ?1 ORDER BY m.seq ASC, p.seq ASC",
    )?;
    visit_message_rows(
        session_id,
        &mut statement,
        params![session_id.to_string()],
        visit,
    )
}

pub(crate) fn decode_message_rows(
    session_id: Uuid,
    statement: &mut rusqlite::Statement<'_>,
    parameters: impl rusqlite::Params,
) -> Result<Vec<Message>, StorageError> {
    let mut messages = Vec::new();
    visit_message_rows(session_id, statement, parameters, |message| {
        messages.push(message);
        Ok(())
    })?;
    Ok(messages)
}

fn visit_message_rows(
    session_id: Uuid,
    statement: &mut rusqlite::Statement<'_>,
    parameters: impl rusqlite::Params,
    mut visit: impl FnMut(Message) -> Result<(), StorageError>,
) -> Result<(), StorageError> {
    use rusqlite::types::ValueRef;
    let mut rows = statement.query(parameters)?;
    let mut current: Option<(String, String, i64, Vec<MessagePart>)> = None;
    while let Some(row) = rows.next()? {
        let raw_id = row.get::<_, String>(0)?;
        let starts_new_message = current
            .as_ref()
            .is_some_and(|(current_id, _, _, _)| *current_id != raw_id);
        if starts_new_message {
            if let Some((id, role, created_at, parts)) = current.take() {
                visit(finish_message(session_id, &id, &role, created_at, parts)?)?;
            }
        }
        if current.is_none() {
            current = Some((raw_id, row.get(1)?, row.get(2)?, Vec::new()));
        }
        match (row.get::<_, Option<String>>(3)?, row.get_ref(4)?) {
            (Some(kind), ValueRef::Text(payload_json)) => {
                let part: MessagePart = serde_json::from_slice(payload_json)?;
                if part.kind() != kind {
                    return Err(StorageError::InvalidData {
                        column: "message_parts.kind",
                        value: kind,
                    });
                }
                if let Some((_, _, _, parts)) = current.as_mut() {
                    parts.push(part);
                }
            }
            (None, ValueRef::Null) => {}
            (kind, _) => {
                return Err(StorageError::InvalidData {
                    column: "message_parts.kind",
                    value: kind.unwrap_or_default(),
                });
            }
        }
    }
    if let Some((id, role, created_at, parts)) = current {
        visit(finish_message(session_id, &id, &role, created_at, parts)?)?;
    }
    Ok(())
}

/// Finish one message assembled from JOIN rows.
fn finish_message(
    session_id: Uuid,
    raw_id: &str,
    raw_role: &str,
    created_at: i64,
    parts: Vec<MessagePart>,
) -> Result<Message, StorageError> {
    Ok(Message {
        id: parse_uuid("messages.id", raw_id)?,
        session_id,
        role: parse_role(raw_role)?,
        parts,
        created_at,
    })
}

fn append_message_row(
    transaction: &Transaction<'_>,
    message: &Message,
) -> Result<i64, StorageError> {
    ensure_session_exists(transaction, message.session_id)?;
    let existing_seq = transaction
        .query_row(
            "SELECT seq FROM messages WHERE id = ?1",
            params![message.id.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    if existing_seq.is_some() {
        return Err(StorageError::MessageAlreadyExists(message.id));
    }
    let next_seq = next_message_seq(transaction, message.session_id)?;
    insert_message_row(transaction, message, next_seq)?;
    Ok(next_seq)
}

fn next_message_seq(transaction: &Transaction<'_>, session_id: Uuid) -> Result<i64, StorageError> {
    let seq = transaction.query_row(
        "SELECT COALESCE(MAX(seq) + 1, 0) FROM messages WHERE session_id = ?1",
        params![session_id.to_string()],
        |row| row.get(0),
    )?;
    Ok(seq)
}

pub(crate) fn insert_message_row(
    transaction: &Transaction<'_>,
    message: &Message,
    seq: i64,
) -> Result<(), StorageError> {
    transaction.prepare_cached(
        "INSERT INTO messages (id, session_id, seq, role, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?.insert(params![
            message.id.to_string(),
            message.session_id.to_string(),
            seq,
            message.role.as_str(),
            message.created_at,
        ],
    )?;
    insert_parts(transaction, message.id, &message.parts)?;
    restore_goal_progress(transaction, message.session_id, Some(seq))
}

pub(crate) fn replace_parts(
    transaction: &Transaction<'_>,
    message_id: Uuid,
    parts: &[MessagePart],
) -> Result<(), StorageError> {
    transaction.execute(
        "DELETE FROM message_parts WHERE message_id = ?1",
        params![message_id.to_string()],
    )?;
    insert_parts(transaction, message_id, parts)
}

fn insert_parts(
    transaction: &Transaction<'_>,
    message_id: Uuid,
    parts: &[MessagePart],
) -> Result<(), StorageError> {
    let mut statement = transaction.prepare_cached(
        "INSERT INTO message_parts (id, message_id, seq, kind, payload_json) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (index, part) in parts.iter().enumerate() {
        let seq = i64::try_from(index).map_err(|_| StorageError::InvalidData {
            column: "message_parts.seq",
            value: index.to_string(),
        })?;
        skill_origins::from_receipt(transaction, message_id, part)?;
        let payload_json = serde_json::to_string(part)?;
        statement.execute(params![
            Uuid::new_v4().to_string(),
            message_id.to_string(),
            seq,
            part.kind(),
            payload_json,
        ])?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Permission approvals
// ---------------------------------------------------------------------------

/// A persisted `permission_approvals` row: a project-scoped allow/ask/deny rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRecord {
    /// Approval row UUID (stable across effect updates for the same key).
    pub id: Uuid,
    /// Workspace root the rule belongs to.
    pub workspace_path: String,
    /// Permission action the rule applies to.
    pub action: PermissionAction,
    /// Normalized glob pattern the rule matches.
    pub pattern: String,
    /// Decision applied when the rule matches.
    pub effect: PermissionEffect,
    /// Creation time, Unix epoch milliseconds.
    pub created_at: i64,
}

impl ApprovalRecord {
    /// Convert this persisted approval into a project-scoped [`PermissionRule`]
    /// for the permission engine.
    pub fn to_rule(&self) -> PermissionRule {
        PermissionRule {
            action: self.action,
            pattern: self.pattern.clone(),
            effect: self.effect,
            scope: PermissionScope::Project,
        }
    }
}

/// Read the same ordered approvals through either an ordinary connection
/// or a transaction reserving a specific local operation.
pub(crate) fn read_approvals(
    connection: &Connection,
    workspace_path: &str,
) -> Result<Vec<ApprovalRecord>, StorageError> {
    let mut statement = connection.prepare(
        "SELECT id, workspace_path, action, pattern, effect, created_at \
             FROM permission_approvals \
             WHERE workspace_path = ?1 ORDER BY created_at ASC, rowid ASC",
    )?;
    let rows = statement
        .query_map(params![workspace_path], raw_approval)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(RawApproval::into_record).collect()
}

impl SqliteRepository {
    /// Create or update the approval keyed by `(workspace_path, action, pattern)`.
    ///
    /// On conflict the existing row keeps its `id` and `created_at` while its
    /// `effect` is replaced, so repeated "Allow Always" answers never duplicate a
    /// rule. Returns the stored record with typed action and effect values.
    pub fn upsert_approval(
        &self,
        workspace_path: &str,
        action: PermissionAction,
        pattern: &str,
        effect: PermissionEffect,
    ) -> Result<ApprovalRecord, StorageError> {
        self.with_approvals(|connection| {
            let transaction = if self.approval_authority.is_some() {
                let tx = connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                self.verify_approval_source()?;
                tx
            } else {
                connection.transaction()?
            };
            transaction.execute(
                "INSERT INTO permission_approvals \
                     (id, workspace_path, action, pattern, effect, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(workspace_path, action, pattern) DO UPDATE SET effect = excluded.effect",
                params![
                    Uuid::new_v4().to_string(),
                    workspace_path,
                    action.as_str(),
                    pattern,
                    effect_key(effect),
                    now_millis(),
                ],
            )?;
            let raw = transaction.query_row(
                "SELECT id, workspace_path, action, pattern, effect, created_at \
                 FROM permission_approvals \
                 WHERE workspace_path = ?1 AND action = ?2 AND pattern = ?3",
                params![workspace_path, action.as_str(), pattern],
                raw_approval,
            )?;
            if self.approval_authority.is_some() {
                let record = raw.into_record()?;
                self.verify_approval_source()?;
                transaction.commit()?;
                Ok(record)
            } else {
                transaction.commit()?;
                raw.into_record()
            }
        })
    }

    /// List every approval saved for `workspace_path`, oldest first.
    pub fn list_approvals(
        &self,
        workspace_path: &str,
    ) -> Result<Vec<ApprovalRecord>, StorageError> {
        self.with_approvals(|connection| read_approvals(connection, workspace_path))
    }

    /// Delete the approval keyed by `(workspace_path, action, pattern)`.
    ///
    /// Returns `true` when a row was removed.
    pub fn delete_approval(
        &self,
        workspace_path: &str,
        action: PermissionAction,
        pattern: &str,
    ) -> Result<bool, StorageError> {
        self.delete_approval_rows(
            "DELETE FROM permission_approvals \
             WHERE workspace_path = ?1 AND action = ?2 AND pattern = ?3",
            params![workspace_path, action.as_str(), pattern],
        )
    }

    /// Delete an approval by its row id; returns `true` when a row was removed.
    pub fn delete_approval_by_id(&self, id: Uuid) -> Result<bool, StorageError> {
        self.delete_approval_rows(
            "DELETE FROM permission_approvals WHERE id = ?1",
            params![id.to_string()],
        )
    }
}

fn effect_key(effect: PermissionEffect) -> &'static str {
    match effect {
        PermissionEffect::Allow => "allow",
        PermissionEffect::Ask => "ask",
        PermissionEffect::Deny => "deny",
    }
}

fn effect_from_key(raw: &str) -> Result<PermissionEffect, StorageError> {
    match raw {
        "allow" => Ok(PermissionEffect::Allow),
        "ask" => Ok(PermissionEffect::Ask),
        "deny" => Ok(PermissionEffect::Deny),
        other => Err(StorageError::InvalidData {
            column: "permission_approvals.effect",
            value: other.to_owned(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Snapshots
// ---------------------------------------------------------------------------

impl SqliteRepository {
    /// Persist a snapshot row, encoding `files` as the JSON array `files_json`.
    ///
    /// The referenced session must exist ([`StorageError::SessionNotFound`]
    /// otherwise); `message_id` is stored as given (the schema has no foreign key
    /// on it). Duplicate snapshot ids surface as [`StorageError::Sqlite`].
    pub fn insert_snapshot(&self, snapshot: &SnapshotRecord) -> Result<(), StorageError> {
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure_session_exists(&transaction, snapshot.session_id)?;
        let files_json = serde_json::to_string(&snapshot.files)?;
        transaction.execute(
            "INSERT INTO snapshots \
                 (id, session_id, message_id, git_tree_oid, files_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                snapshot.id.to_string(),
                snapshot.session_id.to_string(),
                snapshot.message_id.to_string(),
                snapshot.git_tree_oid,
                files_json,
                snapshot.created_at,
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Fetch a snapshot by id, or `Ok(None)` when it does not exist.
    pub fn get_snapshot(&self, id: Uuid) -> Result<Option<SnapshotRecord>, StorageError> {
        let connection = self.lock()?;
        let raw = connection
            .query_row(
                "SELECT id, session_id, message_id, git_tree_oid, files_json, created_at \
                 FROM snapshots WHERE id = ?1",
                params![id.to_string()],
                raw_snapshot,
            )
            .optional()?;
        raw.map(RawSnapshot::into_record).transpose()
    }

    /// The most recent snapshot for `session_id`, or `Ok(None)` when there is none.
    ///
    /// "Most recent" is `created_at DESC, rowid DESC` so snapshots written within
    /// the same millisecond still resolve to the one inserted last.
    pub fn latest_snapshot(
        &self,
        session_id: Uuid,
    ) -> Result<Option<SnapshotRecord>, StorageError> {
        let connection = self.lock()?;
        let raw = connection
            .query_row(
                "SELECT id, session_id, message_id, git_tree_oid, files_json, created_at \
                 FROM snapshots WHERE session_id = ?1 \
                 ORDER BY created_at DESC, rowid DESC LIMIT 1",
                params![session_id.to_string()],
                raw_snapshot,
            )
            .optional()?;
        raw.map(RawSnapshot::into_record).transpose()
    }

    /// List every snapshot for `session_id`, newest first.
    ///
    /// Ordered by `created_at DESC, rowid DESC`, matching
    /// [`SqliteRepository::latest_snapshot`].
    pub fn list_snapshots(&self, session_id: Uuid) -> Result<Vec<SnapshotRecord>, StorageError> {
        let connection = self.lock()?;
        let mut statement = connection.prepare(
            "SELECT id, session_id, message_id, git_tree_oid, files_json, created_at \
             FROM snapshots WHERE session_id = ?1 ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = statement
            .query_map(params![session_id.to_string()], raw_snapshot)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter().map(RawSnapshot::into_record).collect()
    }

    /// Delete a snapshot by id; returns `true` when a row was removed.
    pub fn delete_snapshot(&self, id: Uuid) -> Result<bool, StorageError> {
        let connection = self.lock()?;
        let deleted = connection.execute(
            "DELETE FROM snapshots WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(deleted > 0)
    }
}

// ---------------------------------------------------------------------------
// Agent runtime adapter
// ---------------------------------------------------------------------------

/// `SqliteRepository` is the durable [`MessageStore`] for [`opencode_core::agent::AgentRunner`].
///
/// Each method delegates to the existing inherent repository method — the
/// repository's ordering (dense per-session `seq`) and upsert-by-id semantics
/// are unchanged — and maps every [`StorageError`] into
/// [`AgentError::Storage`] with the original diagnostic preserved.
impl MessageStore for SqliteRepository {
    fn discard_native_checkpoint(&self, session_id: Uuid, id: Uuid) -> Result<(), AgentError> {
        crate::native_compaction::discard(self, session_id, id)
    }

    fn supports_native_compaction(&self) -> bool {
        self.lock()
            .is_ok_and(|db| matches!(db.is_readonly(rusqlite::MAIN_DB), Ok(false)))
    }

    fn native_checkpoint(
        &self,
        session_id: Uuid,
    ) -> Result<Option<opencode_core::agent::NativeCheckpoint>, AgentError> {
        crate::native_compaction::load(self, session_id)
    }

    fn save_native_checkpoint(
        &self,
        row: &opencode_core::agent::NativeCheckpoint,
    ) -> Result<(), AgentError> {
        crate::native_compaction::save(self, row)
    }

    fn record_auxiliary_usage(
        &self,
        row: &opencode_core::agent::AuxiliaryUsage,
    ) -> Result<(), AgentError> {
        let connection = self
            .lock()
            .map_err(|error| AgentError::Storage(error.to_string()))?;
        crate::auxiliary::record(&connection, row)
            .map_err(|error| AgentError::Storage(error.to_string()))
    }

    fn load_messages(&self, session_id: Uuid) -> Result<Vec<Message>, AgentError> {
        SqliteRepository::load_messages(self, session_id)
            .map_err(|error| AgentError::Storage(error.to_string()))
    }

    fn save_message(&self, message: &Message) -> Result<(), AgentError> {
        SqliteRepository::save_message(self, message)
            .map(|_seq| ())
            .map_err(|error| AgentError::Storage(error.to_string()))
    }

    fn update_session_title(&self, session_id: Uuid, title: &str) -> Result<(), AgentError> {
        SqliteRepository::update_session_title(self, session_id, title)
            .map(|_record| ())
            .map_err(|error| AgentError::Storage(error.to_string()))
    }

    fn set_generated_title_if_blank(
        &self,
        session_id: Uuid,
        title: &str,
    ) -> Result<Option<i64>, AgentError> {
        self.update_title_if(session_id, title, |row| row.title.trim().is_empty())
            .map(|change| change.map(|row| row.updated_at))
            .map_err(|error| AgentError::Storage(error.to_string()))
    }

    fn session_title(&self, session_id: Uuid) -> Result<Option<String>, AgentError> {
        SqliteRepository::get_session(self, session_id)
            .map(|record| record.map(|record| record.title))
            .map_err(|error| AgentError::Storage(error.to_string()))
    }

    fn update_session_mode(
        &self,
        session_id: Uuid,
        mode: opencode_core::AgentMode,
    ) -> Result<(), AgentError> {
        SqliteRepository::update_session_mode(self, session_id, mode)
            .map(|_record| ())
            .map_err(|error| AgentError::Storage(error.to_string()))
    }

    fn create_session(
        &self,
        spec: &opencode_core::agent::SessionSpec,
    ) -> Result<opencode_core::agent::SessionInfo, AgentError> {
        let new = NewSession::new(spec.workspace_path.clone(), spec.model_id.clone())
            .with_title(spec.title.clone())
            .with_mode(spec.mode);
        let new = match spec.parent_id {
            Some(parent_id) => new.with_parent_id(parent_id),
            None => new,
        };
        let record = SqliteRepository::create_session(self, &new)
            .map_err(|error| AgentError::Storage(error.to_string()))?;
        Ok(session_info(record))
    }
}
fn session_info(record: SessionRecord) -> opencode_core::agent::SessionInfo {
    opencode_core::agent::SessionInfo {
        id: record.id,
        parent_id: record.parent_id,
        title: record.title,
        workspace_path: record.workspace_path,
        mode: record.mode,
        model_id: record.model_id,
        created_at: record.created_at,
        updated_at: record.updated_at,
    }
}

// ---------------------------------------------------------------------------
// Migration and connection helpers
// ---------------------------------------------------------------------------

fn invalid_history() -> StorageError {
    std::io::Error::other("The local session database is unavailable or incomplete.").into()
}

fn existing_database_path(input: &Path) -> Result<std::path::PathBuf, StorageError> {
    use std::path::Component;
    if input
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(invalid_history());
    }
    let path = std::path::absolute(input)?;
    #[cfg(windows)]
    if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(
        p.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        || input.components().any(|c| {
            matches!(c, Component::Normal(name)
            if name.to_str().is_none_or(|s| s.contains(':') || s.ends_with(['.', ' '])))
        })
    {
        return Err(invalid_history());
    }
    // Normalize only the standard macOS temporary-directory aliases.
    // Resolving the final component would hide a redirected database.
    #[cfg(target_os = "macos")]
    if path.starts_with("/var") || path.starts_with("/tmp") {
        return Ok(
            Path::new("/private").join(path.strip_prefix("/").map_err(|_| invalid_history())?)
        );
    }
    Ok(path)
}

// SQLite can discard an unrecognized WAL when rebuilding its index. Check
// the file signature before opening the database. Leave frame checks and
// recovery to SQLite. Never open the main DB or shared lock file by hand.
fn validate_wal_header(path: &Path) -> Result<(), StorageError> {
    use approvals::readonly::{entry, parent_id};
    let parent = path.parent().ok_or_else(invalid_history)?.canonicalize()?;
    let directory = parent_id(&parent)?.ok_or_else(invalid_history)?;
    let mut name = path.file_name().ok_or_else(invalid_history)?.to_owned();
    name.push("-wal");
    let (id, meta) = entry(&parent.join(name), false)?.ok_or_else(invalid_history)?;
    validate_pinned_wal(path, directory, id, meta.len(), || {})
}

fn validate_pinned_wal(
    path: &Path,
    directory: (u64, u64),
    expected: (u64, u64),
    minimum: u64,
    between_reads: impl FnOnce(),
) -> Result<(), StorageError> {
    use approvals::readonly::{entry, id, parent_id};
    use std::io::{Read, Seek};
    let parent = path.parent().ok_or_else(invalid_history)?.canonicalize()?;
    let mut name = path.file_name().ok_or_else(invalid_history)?.to_owned();
    name.push("-wal");
    let (dir, mut wal) =
        crate::guarded_file::open_wal(&parent, &name).ok_or_else(invalid_history)?;
    let verify = |file: &std::fs::File, minimum: u64| {
        let size = file.metadata()?.len();
        if id(&dir)? != directory || id(file)? != expected || size < minimum.max(32) {
            return Err(invalid_history());
        }
        Ok(size)
    };
    // A live writer may append frames at any point. Requiring the entire
    // file's length and timestamp to stay fixed rejects healthy histories.
    // Instead require the same complete header (including both salts),
    // monotonically increasing length and the original pinned identities.
    let before = verify(&wal, minimum)?;
    let mut header = [0u8; 32];
    wal.read_exact(&mut header).map_err(|_| invalid_history())?;
    between_reads();
    let observed = verify(&wal, before)?;
    wal.rewind().map_err(|_| invalid_history())?;
    let mut second = [0u8; 32];
    wal.read_exact(&mut second).map_err(|_| invalid_history())?;
    let after = verify(&wal, observed)?;
    if second != header
        || parent_id(&parent)? != Some(directory)
        || !entry(&parent.join(name), false)?
            .is_some_and(|(key, meta)| key == expected && meta.len() >= after)
    {
        return Err(invalid_history());
    }
    let mut fields = header
        .chunks_exact(4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    // SQLite database file format, §4.1 (magic, version, page size).
    match (fields.next(), fields.next(), fields.next()) {
        (Some(0x377f_0682 | 0x377f_0683), Some(3_007_000), Some(size))
            if (512..=65536).contains(&size) && size.is_power_of_two() =>
        {
            Ok(())
        }
        _ => Err(invalid_history()),
    }
}

// Check the original native schema before any journal-mode change, index
// installation or migration. A valid SQLite file alone is not a chat store.
fn validate_history(db: &Connection) -> Result<(), StorageError> {
    db.busy_timeout(BUSY_TIMEOUT)?;
    validate_native_schema(db)
}

fn validate_native_schema(db: &Connection) -> Result<(), StorageError> {
    db.execute_batch("PRAGMA trusted_schema=OFF;")?;
    let version = read_user_version(db)?;
    if version > LATEST_SCHEMA_VERSION {
        return Err(StorageError::UnsupportedSchema {
            found: version,
            supported: LATEST_SCHEMA_VERSION,
        });
    }
    let native: bool = db.query_row(
        "SELECT count(*)=5 FROM sqlite_schema WHERE type='table' AND name IN
         ('sessions','messages','message_parts','permission_approvals','snapshots')",
        [],
        |row| row.get(0),
    )?;
    if version == 0 || !native {
        return Err(invalid_history());
    }
    db.prepare(
        "SELECT s.id,s.parent_id,s.title,s.workspace_path,s.mode,s.model_id,s.created_at,s.updated_at,
                m.id,m.session_id,m.seq,m.role,m.created_at,p.id,p.message_id,p.seq,p.kind,p.payload_json,
                a.id,a.workspace_path,a.action,a.pattern,a.effect,a.created_at,
                b.id,b.session_id,b.message_id,b.git_tree_oid,b.files_json,b.created_at
         FROM sessions s, messages m, message_parts p, permission_approvals a, snapshots b LIMIT 0",
    )?;
    Ok(())
}

fn configure_connection(connection: &Connection) -> Result<(), StorageError> {
    connection.busy_timeout(BUSY_TIMEOUT)?;
    connection.execute_batch("PRAGMA foreign_keys = ON;")?;
    // WAL + synchronous=NORMAL: commits no longer fsync on every write (a
    // 1-message + 3-part append measured ~0.70 ms on the default rollback
    // journal vs ~0.17 ms here), and readers no longer block writers — the
    // snapshot manager writes through its own connection. WAL is persistent
    // for file databases; in-memory, temporary and read-only databases keep
    // their existing journal mode. Both pragmas are therefore best-effort and
    // never fail an open (`synchronous` is per-connection and is still applied
    // when WAL is unavailable).
    let _ = connection.execute_batch("PRAGMA journal_mode = WAL;");
    let _ = connection.execute_batch("PRAGMA synchronous = NORMAL;");
    Ok(())
}

const WORKSPACE_SESSIONS: &str =
    "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at \
     FROM sessions WHERE workspace_path = ?1 \
     ORDER BY updated_at DESC, rowid DESC LIMIT ?2";

// SQLite puts rowid last in this index. A backwards scan supplies both
// descending update time and descending insertion order without sorting
// every record sharing a timestamp before satisfying a small LIMIT.
fn workspace_index(connection: &Connection) -> rusqlite::Result<()> {
    const PREVIOUS: &str = "CREATE INDEX idx_sessions_workspace_updated \
         ON sessions(workspace_path, updated_at DESC, created_at DESC)";
    // Keep the definition check and replacement in one snapshot. A busy
    // writer, read-only open or failed rebuild leaves the old index intact.
    let tx = connection.unchecked_transaction()?;
    let sql: Option<String> = tx
        .query_row(
            "SELECT sql FROM main.sqlite_schema WHERE type='index'
         AND name='idx_sessions_workspace_updated' AND tbl_name='sessions'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    match sql.as_deref() {
        Some(PREVIOUS) => {
            tx.execute("DROP INDEX main.idx_sessions_workspace_updated", [])?;
        }
        Some(_) => return tx.commit(),
        None => {}
    }
    tx.execute(
        "CREATE INDEX IF NOT EXISTS main.idx_sessions_workspace_updated
                ON sessions(workspace_path, updated_at ASC)",
        [],
    )?;
    tx.commit()
}

/// Create indexes that are not part of the frozen Phase 0 migration file.
///
/// Existing databases pick up these optional indexes on the next writable
/// open. Read-only and locked databases retain the same query results.
fn ensure_runtime_indexes(connection: &Connection) {
    let _ = workspace_index(connection);
    // The picker constrains parent_id, then walks backwards for descending
    // update time AND descending rowid on ties. The older DESC index has
    // the opposite tie order. Keep child sessions out of this index.
    let _ = connection.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_sessions_primary_updated \
         ON sessions(parent_id, updated_at ASC) WHERE parent_id IS NULL;",
    );
}

/// Fresh histories need dozens of table, index and trigger definitions.
/// Commit them together. An established database may already have a writer,
/// so only take a writer reservation when the last runtime table is absent.
/// The marker is a batching hint, never a reason to skip a schema check.
fn ensure_runtime_tables(connection: &mut Connection) -> Result<(), StorageError> {
    // These two upgrades own their own transactions on legacy histories.
    crate::auxiliary::ensure_table(connection)?;
    crate::working_directory::ensure_table(connection)?;
    let initialize = !connection.is_readonly(rusqlite::MAIN_DB)?
        && connection.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM main.sqlite_schema
                 WHERE type='table' AND name='chat_window_reviews')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
    if !initialize {
        return ensure_shared_tables(connection);
    }
    // Another initializer may have finished while we waited for the lock.
    // All definitions are idempotent, including the review triggers.
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure_shared_tables(&transaction)?;
    transaction.commit()?;
    Ok(())
}

fn ensure_shared_tables(db: &Connection) -> Result<(), StorageError> {
    crate::session_agents::ensure_table(db)?;
    named_sessions::ensure_table(db)?;
    side_threads::ensure_tables(db)?;
    crate::session_effort::ensure_table(db)?;
    crate::archive::ensure_table(db)?;
    crate::native_compaction::ensure_table(db)?;
    crate::closed_windows::ensure_table(db)?;
    crate::fork_origin::ensure_table(db)?;
    crate::output_cache::ensure_table(db)?;
    skill_origins::ensure_table(db)?;
    tool_changes::ensure_table(db)?;
    crate::child_threads::ensure_table(db)?;
    goals::ensure_table(db)?;
    // Install review triggers only after every observed table exists.
    chat_window::revision::ensure_table(db)?;
    Ok(())
}

fn read_user_version(connection: &Connection) -> Result<u32, StorageError> {
    let raw: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    u32::try_from(raw).map_err(|_| StorageError::InvalidData {
        column: "PRAGMA user_version",
        value: raw.to_string(),
    })
}

fn apply_migrations(connection: &mut Connection) -> Result<(), StorageError> {
    let current = read_user_version(connection)?;
    if current > LATEST_SCHEMA_VERSION {
        return Err(StorageError::UnsupportedSchema {
            found: current,
            supported: LATEST_SCHEMA_VERSION,
        });
    }
    if current == LATEST_SCHEMA_VERSION {
        return Ok(());
    }

    let transaction = connection.transaction()?;
    let mut version = current;
    for migration in MIGRATIONS {
        if migration.version <= version {
            continue;
        }
        if migration.version != version + 1 {
            return Err(StorageError::Migration(format!(
                "migration gap: database is at schema version {version}, \
                 next available migration is {} (`{}`)",
                migration.version, migration.name
            )));
        }
        transaction.execute_batch(migration.sql).map_err(|error| {
            StorageError::Migration(format!(
                "failed to apply migration {} (`{}`): {error}",
                migration.version, migration.name
            ))
        })?;
        let applied = read_user_version(&transaction)?;
        if applied != migration.version {
            return Err(StorageError::Migration(format!(
                "migration {} (`{}`) left user_version at {applied}, expected {}",
                migration.version, migration.name, migration.version
            )));
        }
        version = applied;
    }
    if version != LATEST_SCHEMA_VERSION {
        return Err(StorageError::Migration(format!(
            "database is at schema version {version} after applying migrations, \
             expected {LATEST_SCHEMA_VERSION}"
        )));
    }
    transaction.commit()?;
    Ok(())
}

pub(crate) fn ensure_session_exists(
    connection: &Connection,
    session_id: Uuid,
) -> Result<(), StorageError> {
    let exists: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1)",
        params![session_id.to_string()],
        |row| row.get(0),
    )?;
    if exists {
        Ok(())
    } else {
        Err(StorageError::SessionNotFound(session_id))
    }
}

// ---------------------------------------------------------------------------
// Row decoding
// ---------------------------------------------------------------------------

pub(crate) fn parse_uuid(column: &'static str, raw: &str) -> Result<Uuid, StorageError> {
    Uuid::parse_str(raw).map_err(|_| StorageError::InvalidData {
        column,
        value: raw.to_owned(),
    })
}

fn parse_role(raw: &str) -> Result<Role, StorageError> {
    match raw {
        "system" => Ok(Role::System),
        "user" => Ok(Role::User),
        "assistant" => Ok(Role::Assistant),
        "tool" => Ok(Role::Tool),
        other => Err(StorageError::InvalidData {
            column: "messages.role",
            value: other.to_owned(),
        }),
    }
}

struct RawSession {
    id: String,
    parent_id: Option<String>,
    title: String,
    workspace_path: String,
    mode: String,
    model_id: String,
    created_at: i64,
    updated_at: i64,
}

fn raw_session(row: &Row<'_>) -> rusqlite::Result<RawSession> {
    Ok(RawSession {
        id: row.get(0)?,
        parent_id: row.get(1)?,
        title: row.get(2)?,
        workspace_path: row.get(3)?,
        mode: row.get(4)?,
        model_id: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

// Session lookups bind the lowercase hyphenated UUID. A SQLite TEXT key
// with another spelling could otherwise open a different chat on selection.
pub(crate) fn matches_session_key(id: Uuid, key: &str) -> bool {
    !id.is_nil() && id.hyphenated().encode_lower(&mut Uuid::encode_buffer()) == key
}

pub(crate) fn session_key(column: &'static str, key: &str) -> Result<Uuid, StorageError> {
    Uuid::parse_str(key)
        .ok()
        .filter(|id| matches_session_key(*id, key))
        .ok_or_else(|| StorageError::InvalidData {
            column,
            value: "invalid session identifier".into(),
        })
}

impl RawSession {
    fn into_record(self) -> Result<SessionRecord, StorageError> {
        let id = session_key("sessions.id", &self.id)?;
        let parent_id = match self.parent_id {
            Some(raw) => Some(session_key("sessions.parent_id", &raw)?),
            None => None,
        };
        let mode = self
            .mode
            .parse::<AgentMode>()
            .map_err(|_| StorageError::InvalidData {
                column: "sessions.mode",
                value: self.mode.clone(),
            })?;
        Ok(SessionRecord {
            id,
            parent_id,
            title: self.title,
            workspace_path: self.workspace_path,
            mode,
            model_id: self.model_id,
            created_at: self.created_at,
            updated_at: self.updated_at,
        })
    }
}

pub(crate) fn select_session(
    connection: &Connection,
    id: Uuid,
) -> Result<Option<SessionRecord>, StorageError> {
    let raw = connection
        .query_row(
            "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at \
             FROM sessions WHERE id = ?1",
            params![id.to_string()],
            raw_session,
        )
        .optional()?;
    raw.map(RawSession::into_record).transpose()
}

struct RawApproval {
    id: String,
    workspace_path: String,
    action: String,
    pattern: String,
    effect: String,
    created_at: i64,
}

fn raw_approval(row: &Row<'_>) -> rusqlite::Result<RawApproval> {
    Ok(RawApproval {
        id: row.get(0)?,
        workspace_path: row.get(1)?,
        action: row.get(2)?,
        pattern: row.get(3)?,
        effect: row.get(4)?,
        created_at: row.get(5)?,
    })
}

impl RawApproval {
    fn into_record(self) -> Result<ApprovalRecord, StorageError> {
        let id = parse_uuid("permission_approvals.id", &self.id)?;
        let action =
            PermissionAction::from_key(&self.action).ok_or_else(|| StorageError::InvalidData {
                column: "permission_approvals.action",
                value: self.action.clone(),
            })?;
        let effect = effect_from_key(&self.effect)?;
        Ok(ApprovalRecord {
            id,
            workspace_path: self.workspace_path,
            action,
            pattern: self.pattern,
            effect,
            created_at: self.created_at,
        })
    }
}

struct RawSnapshot {
    id: String,
    session_id: String,
    message_id: String,
    git_tree_oid: String,
    files_json: String,
    created_at: i64,
}

fn raw_snapshot(row: &Row<'_>) -> rusqlite::Result<RawSnapshot> {
    Ok(RawSnapshot {
        id: row.get(0)?,
        session_id: row.get(1)?,
        message_id: row.get(2)?,
        git_tree_oid: row.get(3)?,
        files_json: row.get(4)?,
        created_at: row.get(5)?,
    })
}

impl RawSnapshot {
    fn into_record(self) -> Result<SnapshotRecord, StorageError> {
        let id = parse_uuid("snapshots.id", &self.id)?;
        let session_id = parse_uuid("snapshots.session_id", &self.session_id)?;
        let message_id = parse_uuid("snapshots.message_id", &self.message_id)?;
        let files: Vec<String> = serde_json::from_str(&self.files_json)?;
        Ok(SnapshotRecord {
            id,
            session_id,
            message_id,
            git_tree_oid: self.git_tree_oid,
            files,
            created_at: self.created_at,
        })
    }
}

/// Every snapshot row of `session_id`, oldest first (`created_at ASC, rowid ASC`).
///
/// T36 rewind planning needs the earliest snapshot of a removed span, ties
/// broken by insertion order; [`RawSnapshot`] keeps that parsing in one place.
pub(crate) fn load_snapshots_oldest_first_on(
    connection: &Connection,
    session_id: Uuid,
) -> Result<Vec<SnapshotRecord>, StorageError> {
    let mut statement = connection.prepare(
        "SELECT id, session_id, message_id, git_tree_oid, files_json, created_at \
         FROM snapshots WHERE session_id = ?1 ORDER BY created_at ASC, rowid ASC",
    )?;
    let rows = statement
        .query_map(params![session_id.to_string()], raw_snapshot)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter().map(RawSnapshot::into_record).collect()
}

#[cfg(test)]
mod initialization_tests;

#[cfg(test)]
mod tests {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use super::*;

    #[test]
    fn prompt_cache_group_never_waits_for_a_busy_chat_or_installs_fork_tables() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("old.db");
        let store = SqliteRepository::open(&path).unwrap();
        let session = store
            .create_session(&NewSession::new("/work", "test"))
            .unwrap();
        store
            .lock()
            .unwrap()
            .execute_batch("DROP TABLE session_fork_origins")
            .unwrap();
        drop(store);
        let repo = SqliteRepository::from_connection(
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap(),
        )
        .unwrap();
        let guard = repo.lock().unwrap();
        assert_eq!(repo.prompt_cache_group(session.id, "/work"), None);
        drop(guard);
        assert_eq!(
            repo.prompt_cache_group(session.id, "/work"),
            Some(session.id)
        );
        assert!(!crate::fork_origin::available(&repo.lock().unwrap()).unwrap());
    }

    #[test]
    fn open_existing_requires_native_history_before_upgrades_and_never_recreates_it() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("profile");
        let db = dir.join("sessions#%2f.db");
        assert!(SqliteRepository::open_existing(&db).unwrap().is_none());
        assert!(!dir.exists());
        std::fs::create_dir(&dir).unwrap();
        assert!(SqliteRepository::open_existing(&db).unwrap().is_none());
        assert!(!db.exists());

        // Valid SQLite does not prove this application's ownership. Ensure
        // even a matching version and table names cannot trigger upgrades.
        for sql in [
            "CREATE TABLE unrelated(private TEXT)",
            "PRAGMA user_version=1; CREATE TABLE sessions(private TEXT)",
            "PRAGMA user_version=1; CREATE TABLE sessions(id); CREATE TABLE messages(id);
             CREATE TABLE message_parts(id); CREATE TABLE snapshots(id); CREATE TABLE permission_approvals(id)",
        ] {
            Connection::open(&db).unwrap().execute_batch(sql).unwrap();
            let bytes = std::fs::read(&db).unwrap();
            assert!(SqliteRepository::open_existing(&db).is_err());
            assert_eq!(std::fs::read(&db).unwrap(), bytes);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            std::fs::remove_file(&db).unwrap();
        }
        // An original native profile, without the later runtime tables.
        Connection::open(&db)
            .unwrap()
            .execute_batch(MIGRATIONS[0].sql)
            .unwrap();
        let existing = SqliteRepository::open_existing(&db).unwrap().unwrap();
        assert!(existing
            .lock()
            .unwrap()
            .table_exists(None, "session_archives")
            .unwrap());
        let row = existing
            .create_session(&NewSession::new("/scope", "test"))
            .unwrap();
        drop(existing);
        let reopened = SqliteRepository::open_existing(&db).unwrap().unwrap();
        assert_eq!(reopened.list_sessions().unwrap(), [row]);
        drop(reopened);
        std::fs::remove_file(&db).unwrap();
        assert!(SqliteRepository::open_existing(&db).unwrap().is_none());
        assert!(!db.exists());
    }

    #[test]
    fn live_wal_admission_accepts_appended_frames_and_keeps_the_original_database() {
        use approvals::readonly::{entry, parent_id};
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("live.db");
        let wal = temp.path().join("live.db-wal");
        let owner = SqliteRepository::open(&path).unwrap();
        owner
            .lock()
            .unwrap()
            .execute_batch("PRAGMA wal_autocheckpoint=0;")
            .unwrap();
        let session = owner
            .create_session(&NewSession::new("/scope", "local"))
            .unwrap();
        let dir = parent_id(&temp.path().canonicalize().unwrap())
            .unwrap()
            .unwrap();
        let (id, original) = entry(&wal, false).unwrap().unwrap();
        let length = original.len();
        assert!(length > 32);
        validate_pinned_wal(&path, dir, id, length, || {
            owner
                .update_session_title(session.id, "during admission")
                .unwrap();
        })
        .unwrap();
        assert!(wal.metadata().unwrap().len() > length);
        let second = SqliteRepository::open_existing(&path).unwrap().unwrap();
        assert_eq!(
            second.get_session(session.id).unwrap().unwrap().title,
            "during admission"
        );
        assert_eq!(
            owner.list_sessions().unwrap(),
            second.list_sessions().unwrap()
        );
    }

    #[test]
    fn wal_admission_rejects_replaced_logs_truncation_and_new_checkpoint_salts() {
        use approvals::readonly::{entry, parent_id};
        use std::io::{Seek, SeekFrom, Write};
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("state.db");
        let wal = temp.path().join("state.db-wal");
        let dir = parent_id(&temp.path().canonicalize().unwrap())
            .unwrap()
            .unwrap();
        let mut header = [0u8; 48];
        for (index, word) in [0x377f0682u32, 3_007_000, 4096].iter().enumerate() {
            header[4 * index..4 * index + 4].copy_from_slice(&word.to_be_bytes());
        }
        std::fs::write(&wal, header).unwrap();
        let (id, _) = entry(&wal, false).unwrap().unwrap();
        let verify = |change: fn(&Path)| validate_pinned_wal(&path, dir, id, 48, || change(&wal));
        verify(|_| {}).unwrap();
        assert!(verify(|file| {
            let mut write = std::fs::OpenOptions::new().write(true).open(file).unwrap();
            write.seek(SeekFrom::Start(20)).unwrap();
            write.write_all(&[1, 2, 3, 4]).unwrap();
            write.set_len(96).unwrap();
        })
        .is_err());
        std::fs::write(&wal, header).unwrap();
        assert!(verify(|file| std::fs::OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_len(32)
            .unwrap())
        .is_err());
        std::fs::rename(&wal, temp.path().join("previous")).unwrap();
        std::fs::write(&wal, header).unwrap();
        assert!(verify(|_| {}).is_err());
        let fresh = entry(&wal, false).unwrap().unwrap().0;
        assert!(validate_pinned_wal(&path, (0, 0), fresh, 48, || {}).is_err());
        std::fs::write(&wal, [0; 48]).unwrap();
        assert!(validate_pinned_wal(&path, dir, fresh, 48, || {}).is_err());
        std::fs::hard_link(&wal, temp.path().join("alias")).unwrap();
        assert!(validate_pinned_wal(&path, dir, fresh, 48, || {}).is_err());
    }

    #[test]
    fn open_existing_lets_sqlite_rebuild_a_missing_wal_index_from_committed_frames() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.db");
        let copy = temp.path().join("copy.db");
        drop(SqliteRepository::open(&source).unwrap());
        // Copy the checkpoint only while no process has the database open.
        std::fs::copy(&source, &copy).unwrap();
        let writer = SqliteRepository::open(&source).unwrap();
        let row = writer
            .create_session(&NewSession::new("/scope", "model"))
            .unwrap();
        // The writer is idle. Copy just its committed WAL to simulate a
        // reopened profile without the transient shared memory index.
        std::fs::copy(
            temp.path().join("source.db-wal"),
            temp.path().join("copy.db-wal"),
        )
        .unwrap();
        assert!(!temp.path().join("copy.db-shm").exists());
        let repo = SqliteRepository::open_existing(&copy).unwrap().unwrap();
        assert_eq!(repo.list_sessions().unwrap(), [row]);
        assert!(temp.path().join("copy.db-shm").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn open_existing_rejects_windows_streams_and_ambiguous_names() {
        for path in [
            r"C:\history.db:extra",
            r"C:\history.db ",
            r"C:\history.db.",
            r"\\server\share\history.db",
        ] {
            assert!(existing_database_path(Path::new(path)).is_err(), "{path}");
        }
        for path in [r"C:\store\history#%2f.db", r"\\?\C:\store\history.db"] {
            assert!(existing_database_path(Path::new(path)).is_ok(), "{path}");
        }
    }

    #[test]
    fn picker_older_pages_bound_archives_before_filtering_and_walk_ties_exactly_once() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let create = |title: &str| {
            repo.create_session(&NewSession::new("/here", "fixture").with_title(title))
                .unwrap()
        };
        let last = create("oldest");
        let mut expected = (0..(2 * OLDER_ROWS + 3))
            .map(|n| create(&format!("chat {n}")).id)
            .collect::<Vec<_>>();
        let invalid = create("placeholder");
        for _ in 0..OLDER_ROWS {
            let row = create("never display");
            repo.set_session_archived(row.id, true).unwrap();
        }
        let edge = create("end of recents");
        let newest = create("newest");
        repo.create_session(&NewSession::new("/here", "fixture").with_parent_id(newest.id))
            .unwrap();
        {
            let db = repo.lock().unwrap();
            db.execute("UPDATE sessions SET updated_at=30", []).unwrap();
            db.execute(
                "UPDATE sessions SET updated_at=10 WHERE id=?1",
                [last.id.to_string()],
            )
            .unwrap();
            db.execute(
                "UPDATE sessions SET title=?1 WHERE id=?2",
                params!["z".repeat(4097), invalid.id.to_string()],
            )
            .unwrap();
        }
        let window = repo
            .primary_chat_window(2, "/here", &[(last.id, last.created_at)])
            .unwrap();
        assert_eq!(
            window.recent.iter().map(|r| r.id).collect::<Vec<_>>(),
            [newest.id, edge.id]
        );
        assert_eq!(window.pinned[0].id, last.id);
        let (first, mut after) = repo.older_primary_chats(&window.after.unwrap()).unwrap();
        assert!(first.is_empty() && after.is_some());
        let mut found = Vec::new();
        for _ in 0..3 {
            let (batch, next) = repo.older_primary_chats(&after.unwrap()).unwrap();
            assert!(!batch.is_empty() && batch.len() <= OLDER_ROWS);
            found.extend(batch.into_iter().map(|record| record.id));
            after = next;
        }
        assert!(after.is_none());
        expected.reverse();
        expected.push(last.id);
        assert_eq!(found, expected);
        assert!(repo
            .primary_chat_window(0, "", &[])
            .unwrap()
            .after
            .is_none());
    }

    #[test]
    fn picker_older_pages_veto_busy_changed_or_unindexed_storage() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("older.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = Connection::open(&path).unwrap();
        let create = || {
            repo.create_session(&NewSession::new("/here", "fixture"))
                .unwrap()
        };
        let older = create();
        create();
        let cursor = || {
            repo.primary_chat_window(1, "/here", &[])
                .unwrap()
                .after
                .unwrap()
        };
        let replacement = SqliteRepository::open(&path).unwrap();
        let before = cursor();
        assert!(repo.primary_chat_cursor_current(&before));
        assert!(!replacement.primary_chat_cursor_current(&before));
        assert!(replacement.older_primary_chats(&before).is_err());
        {
            let _guard = repo.lock().unwrap();
            assert!(!repo.primary_chat_cursor_current(&before));
            assert!(repo.older_primary_chats(&before).is_err());
        }
        assert_eq!(repo.older_primary_chats(&before).unwrap().0, [older]);
        other
            .execute("UPDATE sessions SET title='changed'", [])
            .unwrap();
        assert!(!repo.primary_chat_cursor_current(&before));
        assert!(repo.older_primary_chats(&before).is_err());
        let refreshed = cursor();
        create();
        assert!(!repo.primary_chat_cursor_current(&refreshed));
        assert!(repo.older_primary_chats(&refreshed).is_err());
        repo.lock()
            .unwrap()
            .execute_batch("DROP INDEX idx_sessions_primary_updated")
            .unwrap();
        assert!(repo.older_primary_chats(&cursor()).is_err());
        assert_eq!(repo.recent_primary_chats(1).unwrap().len(), 1);
    }

    #[test]
    fn picker_page_and_pair_exclude_archives_and_children_before_the_limit() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let create = |label: &str| {
            repo.create_session(&NewSession::new("/project", "fixture").with_title(label))
                .unwrap()
        };
        let owner = create("owner");
        let target = create("target");
        let child = repo
            .create_session(&NewSession::new("/project", "fixture").with_parent_id(owner.id))
            .unwrap();
        let archived = create("archived");
        repo.set_session_archived(archived.id, true).unwrap();
        repo.lock()
            .unwrap()
            .execute("UPDATE sessions SET updated_at=42", [])
            .unwrap();
        let owner = repo.get_session(owner.id).unwrap().unwrap();
        let target = repo.get_session(target.id).unwrap().unwrap();
        assert!(repo.recent_primary_chats(0).unwrap().is_empty());
        assert_eq!(
            repo.recent_primary_chats(1).unwrap().as_slice(),
            std::slice::from_ref(&target)
        );
        assert_eq!(
            repo.recent_primary_chats(4).unwrap(),
            [target.clone(), owner.clone()]
        );
        assert_eq!(
            repo.try_primary_chat_pair(owner.id, None, target.id)
                .unwrap(),
            Some((owner.clone(), target.clone()))
        );
        assert_eq!(
            repo.try_primary_chat_pair(owner.id, None, owner.id)
                .unwrap(),
            Some((owner.clone(), owner.clone()))
        );
        for blocked in [archived.id, child.id, Uuid::new_v4()] {
            assert!(repo
                .try_primary_chat_pair(owner.id, None, blocked)
                .unwrap()
                .is_none());
            assert!(repo
                .try_primary_chat_pair(blocked, None, owner.id)
                .unwrap()
                .is_none());
        }
        repo.set_session_agent(owner.id, Some("custom")).unwrap();
        assert!(repo
            .try_primary_chat_pair(owner.id, None, target.id)
            .unwrap()
            .is_none());
        assert!(repo
            .try_primary_chat_pair(owner.id, Some("custom"), target.id)
            .unwrap()
            .is_some());
    }

    #[test]
    fn workspace_pages_do_not_sort_all_ties_and_upgrade_the_old_index_once() {
        use rusqlite::StatementStatus;
        let repo = SqliteRepository::open_in_memory().unwrap();
        let version = repo.schema_version().unwrap();
        {
            let db = repo.lock().unwrap();
            db.execute_batch(
                "WITH RECURSIVE fixture(i) AS (
                    SELECT 1 UNION ALL SELECT i+1 FROM fixture WHERE i<8192
                 )
                 INSERT INTO sessions(id,workspace_path,model_id,created_at,updated_at)
                 SELECT printf('00000000-0000-0000-0000-%012d',i),
                        CASE WHEN i%2=0 THEN '/this' ELSE '/other' END,
                        'fixture',8192-i,77 FROM fixture;",
            )
            .unwrap();
        }
        let read = || {
            let page = repo.list_sessions_for_workspace("/this", Some(32)).unwrap();
            let db = repo.lock().unwrap();
            let statement = db.prepare_cached(WORKSPACE_SESSIONS).unwrap();
            assert_eq!(statement.get_status(StatementStatus::Run), 1);
            (
                page,
                statement.get_status(StatementStatus::VmStep),
                statement.get_status(StatementStatus::Sort),
            )
        };
        let (expected, fast, sorts) = read();
        assert_eq!(sorts, 0);
        assert_eq!(
            expected
                .iter()
                .map(|row| row.created_at)
                .collect::<Vec<_>>(),
            (0..64).step_by(2).collect::<Vec<_>>()
        );
        {
            let db = repo.lock().unwrap();
            db.flush_prepared_statement_cache();
            db.execute_batch(
                "DROP INDEX idx_sessions_workspace_updated;
                 CREATE INDEX IF NOT EXISTS idx_sessions_workspace_updated ON sessions(workspace_path, updated_at DESC, created_at DESC);
                 PRAGMA query_only=ON;"
            ).unwrap();
            ensure_runtime_indexes(&db);
        }
        let (legacy, slow, old_sorts) = read();
        assert_eq!(legacy, expected);
        assert!(old_sorts > 0 && fast * 8 < slow, "old {slow} vs new {fast}");
        {
            let db = repo.lock().unwrap();
            db.flush_prepared_statement_cache();
            db.execute_batch("PRAGMA query_only=OFF").unwrap();
            let schema = || {
                db.pragma_query_value(None, "schema_version", |row| row.get::<_, i64>(0))
                    .unwrap()
            };
            let before = schema();
            workspace_index(&db).unwrap();
            let after = schema();
            assert!(after > before);
            ensure_runtime_indexes(&db);
            assert_eq!(schema(), after);
        }
        let (page, updated, sorts) = read();
        assert_eq!(page, expected);
        assert_eq!(sorts, 0);
        assert!(updated * 8 < slow);
        assert_eq!(repo.schema_version().unwrap(), version);
    }

    #[test]
    fn workspace_index_preserves_concurrent_writers_and_unrecognized_definitions() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("db.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let db = repo.lock().unwrap();
        db.busy_timeout(std::time::Duration::ZERO).unwrap();
        db.execute_batch(
            "DROP INDEX idx_sessions_workspace_updated;
             CREATE INDEX idx_sessions_workspace_updated ON sessions(workspace_path, updated_at DESC, created_at DESC);"
        ).unwrap();
        let definition = || {
            db.query_row(
                "SELECT sql FROM sqlite_schema WHERE name='idx_sessions_workspace_updated'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
        };
        let old = definition();
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(workspace_index(&db).is_err());
        assert_eq!(definition(), old);
        writer.execute_batch("ROLLBACK").unwrap();
        workspace_index(&db).unwrap();
        assert_ne!(definition(), old);
        db.execute_batch(
            "DROP INDEX idx_sessions_workspace_updated;
             CREATE INDEX idx_sessions_workspace_updated ON sessions(title);",
        )
        .unwrap();
        let custom = definition();
        ensure_runtime_indexes(&db);
        assert_eq!(definition(), custom);
    }

    #[test]
    fn picker_index_stops_at_a_tied_primary_page_and_remains_optional() {
        use rusqlite::StatementStatus;
        let repo = SqliteRepository::open_in_memory().unwrap();
        let version = repo.schema_version().unwrap();
        repo.lock()
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE fixture(i) AS (
                SELECT 1 UNION ALL SELECT i+1 FROM fixture WHERE i<8192
             )
             INSERT INTO sessions(id, parent_id, workspace_path, model_id, created_at, updated_at)
             SELECT printf('00000000-0000-0000-0000-%012d', i),
                    CASE WHEN i%3=0 THEN '00000000-0000-0000-0000-000000000001' END,
                    '/project', 'fixture', i, 77 FROM fixture;
             INSERT INTO session_archives(session_id, archived)
             SELECT id, 1 FROM sessions WHERE parent_id IS NULL AND created_at%4=0;",
            )
            .unwrap();
        let key = |i| {
            (
                Uuid::parse_str(&format!("00000000-0000-0000-0000-{i:012}")).unwrap(),
                i,
            )
        };
        let pins = [key(1), key(8191)];
        let read = || {
            let page = repo.recent_primary_chats(32).unwrap();
            let (recent, pinned) = repo.primary_chat_page(32, "/project", &pins).unwrap();
            assert_eq!(recent, page);
            assert_eq!(
                pinned.iter().map(|p| p.id).collect::<Vec<_>>(),
                [pins[0].0, pins[1].0]
            );
            assert_eq!(
                page.iter().map(|s| s.created_at).collect::<Vec<_>>(),
                (1..=8192)
                    .rev()
                    .filter(|i| i % 3 != 0 && i % 4 != 0)
                    .take(32)
                    .collect::<Vec<_>>()
            );
            let db = repo.lock().unwrap();
            let active = crate::archive::unarchived_filter(&db).unwrap();
            // Inspect the actual cached picker read, without timing the OS.
            let sql = format!(
                "SELECT id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at
                 FROM sessions s WHERE s.parent_id IS NULL {active}
                 ORDER BY s.updated_at DESC, s.rowid DESC LIMIT ?1"
            );
            let stmt = db.prepare_cached(&sql).unwrap();
            assert_eq!(stmt.get_status(StatementStatus::Run), 1);
            let plan = db
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map([32], |row| row.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            (
                page,
                stmt.get_status(StatementStatus::VmStep),
                stmt.get_status(StatementStatus::Sort),
                plan,
            )
        };
        let (expected, indexed, sorts, plan) = read();
        {
            let db = repo.lock().unwrap();
            db.flush_prepared_statement_cache();
            db.execute_batch(
                "DROP INDEX IF EXISTS idx_sessions_primary_updated; PRAGMA query_only=ON;",
            )
            .unwrap();
            ensure_runtime_indexes(&db);
            db.execute_batch("PRAGMA query_only=OFF;").unwrap();
        }
        let (actual, fallback, _, _) = read();
        assert_eq!(actual, expected);
        assert!(
            indexed * 8 < fallback,
            "indexed {indexed}, fallback {fallback}, {plan:?}"
        );
        assert_eq!(sorts, 0);
        assert!(
            plan.iter()
                .any(|s| s.contains("idx_sessions_primary_updated")),
            "{plan:?}"
        );
        ensure_runtime_indexes(&repo.lock().unwrap());
        assert_eq!(repo.schema_version().unwrap(), version);
    }

    #[test]
    fn picker_pins_and_recents_share_the_active_snapshot_without_spending_recent_slots() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("picker-pins.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let create = |workspace: &str| {
            repo.create_session(&NewSession::new(workspace, "fixture"))
                .unwrap()
        };
        let older = create("/project");
        let moved = create("/other");
        let stale = create("/project");
        let recent = create("/project");
        let foreign = create("/other");
        let child = repo
            .create_session(&NewSession::new("/project", "fixture").with_parent_id(older.id))
            .unwrap();
        let archived = create("/project");
        repo.set_session_archived(archived.id, true).unwrap();
        repo.lock()
            .unwrap()
            .execute("UPDATE sessions SET updated_at=42", [])
            .unwrap();
        let key = |row: &SessionRecord| (row.id, row.created_at);
        let pins = [
            key(&older),
            key(&moved),
            (stale.id, stale.created_at + 1),
            key(&child),
            key(&archived),
            (Uuid::new_v4(), 0),
            key(&recent),
            key(&older),
        ];
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        writer
            .execute(
                "UPDATE sessions SET title='new title' WHERE id=?1",
                [recent.id.to_string()],
            )
            .unwrap();
        let (page, shown) = repo.primary_chat_page(2, "/project", &pins).unwrap();
        assert_eq!(page, repo.recent_primary_chats(2).unwrap());
        assert_eq!(
            page.iter().map(key).collect::<Vec<_>>(),
            [key(&foreign), key(&recent)]
        );
        assert_eq!(
            shown.iter().map(key).collect::<Vec<_>>(),
            [key(&older), key(&recent)]
        );
        assert_eq!(page[1], shown[1]);
        assert_ne!(page[1].title, "new title");
        writer.execute_batch("COMMIT").unwrap();
        let (page, shown) = repo.primary_chat_page(2, "/project", &pins).unwrap();
        assert_eq!(page[1], shown[1]);
        assert_eq!(page[1].title, "new title");
        let oversized = vec![key(&older); MAX_CHAT_PINS + 1];
        assert_eq!(
            repo.primary_chat_page(2, "/project", &oversized).unwrap(),
            (page, vec![])
        );
    }

    #[test]
    fn picker_reads_fail_fast_and_restore_prior_busy_timeout_on_every_result() {
        use std::sync::mpsc;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("picker.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let timeout = |db: &Connection| {
            db.pragma_query_value(None, "busy_timeout", |row| row.get::<_, i64>(0))
                .unwrap()
        };
        {
            let db = repo.lock().unwrap();
            db.execute_batch("PRAGMA journal_mode=DELETE;").unwrap();
            db.busy_timeout(Duration::from_millis(137)).unwrap();
        }
        let (held, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let other = repo.clone();
        let holder = std::thread::spawn(move || {
            let _guard = other.lock().unwrap();
            held.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(2));
        });
        ready.recv().unwrap();
        let blocked = repo.recent_primary_chats(1);
        let keys = [(Uuid::new_v4(), 1)];
        let blocked_pins = repo.primary_chat_page(1, "/project", &keys);
        release.send(()).unwrap();
        holder.join().unwrap();
        assert!(
            matches!(blocked_pins,Err(StorageError::Io(e)) if e.kind()==std::io::ErrorKind::WouldBlock)
        );
        assert!(
            matches!(blocked,Err(StorageError::Io(e)) if e.kind()==std::io::ErrorKind::WouldBlock)
        );
        repo.picker_read(|db| {
            assert_eq!(timeout(db), 0);
            Ok(())
        })
        .unwrap();
        assert_eq!(timeout(&repo.lock().unwrap()), 137);
        let id = Uuid::new_v4();
        assert!(repo.try_primary_chat_pair(id, None, id).unwrap().is_none());
        assert_eq!(timeout(&repo.lock().unwrap()), 137);
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let blocked = repo.try_primary_chat_pair(id, None, id);
        let blocked_pins = repo.primary_chat_page(1, "/project", &keys);
        writer.execute_batch("ROLLBACK").unwrap();
        assert!(
            matches!(blocked_pins, Err(StorageError::Sqlite(error)) if error.sqlite_error_code()==Some(rusqlite::ErrorCode::DatabaseBusy))
        );
        assert!(
            matches!(blocked, Err(StorageError::Sqlite(error)) if error.sqlite_error_code()==Some(rusqlite::ErrorCode::DatabaseBusy))
        );
        assert_eq!(timeout(&repo.lock().unwrap()), 137);
        assert!(repo.recent_primary_chats(1).unwrap().is_empty());
        assert_eq!(timeout(&repo.lock().unwrap()), 137);

        let borrowed =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        borrowed.busy_timeout(Duration::from_millis(17)).unwrap();
        let reader = SqliteRepository {
            connection: Arc::new(Mutex::new(borrowed)),
            approval_authority: None,
            admission_id: None,
        };
        assert!(reader.try_primary_chat_pair(id, None, id).is_err());
        assert!(reader.primary_chat_page(1, "/project", &keys).is_err());
        assert_eq!(timeout(&reader.lock().unwrap()), 17);
    }

    #[test]
    fn poisoned_connection_lock_maps_to_typed_error() {
        let repository = SqliteRepository::open_in_memory().expect("open in-memory repository");
        let connection = repository.connection.clone();
        let _ = catch_unwind(AssertUnwindSafe(move || {
            let _guard = match connection.lock() {
                Ok(guard) => guard,
                Err(_) => return,
            };
            panic!("poison the connection mutex on purpose");
        }));
        assert!(matches!(
            repository.schema_version(),
            Err(StorageError::LockPoisoned)
        ));
        assert!(matches!(
            repository.list_sessions(),
            Err(StorageError::LockPoisoned)
        ));
    }
}
