//! T36: message-boundary history operations — fork a transcript prefix into a
//! new session and rewind a session to the start of a selected turn.
//!
//! ## Shared semantics
//!
//! The desktop transcript renders persisted rows as *turns*: a user message
//! with non-empty text or attachments starts a turn, and every assistant/tool/compaction row
//! that follows belongs to it until the next user text message. A leading run
//! of rows before the first user text message is its own request-less turn.
//! `Fork from here` and `Rewind to here` both resolve the selected message to
//! that turn boundary, so picking the user bubble or the assistant response of
//! the same turn gives the same, complete result.
//!
//! * **Fork** ([`SqliteRepository::fork_session_from_message`]) copies every
//!   message through the **end** of the selected message's turn into a brand
//!   new top-level session: fresh session and message UUIDs, the same
//!   workspace/model/mode, original message timestamps, all parts verbatim and
//!   compaction pointers remapped to the copied ids. Tool calls and results
//!   stay paired because the whole turn is copied. The source session is never
//!   modified; snapshots and subagent children are not copied (same as the
//!   whole-session fork).
//! * **Rewind** ([`SqliteRepository::review_rewind`] +
//!   [`crate::snapshots::GitSnapshotManager::rewind`]) removes the selected
//!   turn and every later turn. Every affected file uses its own earliest
//!   pre-edit tree in that span. Unrelated paths and hidden Git objects are
//!   retained. The checked transcript rewrite and file changes succeed together.

use std::collections::HashMap;

pub(crate) mod redo;
mod replay;
use replay::Boundary;

use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::now_millis;
use opencode_core::snapshot::SnapshotRecord;
use rusqlite::params;
use uuid::Uuid;

use crate::fork_origin::{self, ForkBoundary};
use crate::repository::{
    ensure_session_exists, insert_message_row, load_messages_on, load_snapshots_oldest_first_on,
    select_session, SessionRecord, SqliteRepository, StorageError,
};

impl From<rusqlite::Error> for HistoryError {
    fn from(error: rusqlite::Error) -> Self {
        HistoryError::Storage(StorageError::Sqlite(error))
    }
}

/// Typed failure returned by the message-boundary history operations.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// Underlying repository failure.
    #[error(transparent)]
    Storage(#[from] StorageError),
    /// The selected message does not exist in the requested session.
    #[error("message `{message_id}` does not belong to session `{session_id}`")]
    MessageNotInSession {
        /// Session whose transcript was searched.
        session_id: Uuid,
        /// Message id that was not found in that transcript.
        message_id: Uuid,
    },
    /// The transcript changed between planning and applying a rewind.
    #[error("the session changed while the rewind was being prepared; try again")]
    StalePlan,
    /// Checked forks require the source workspace and saved agent validated by the host.
    #[error("session or agent selection changed before the fork could be created. Check the source session and try again")]
    StaleFork,
    /// Interactive review refuses to materialize an oversized transcript.
    #[error("this chat exceeds the interactive fork limit of 128 MiB or 100,000 parts")]
    ForkTooLarge,
    /// Bound the native turn-undo buffer before retaining any row payloads.
    #[error("the selected history is too large for a reversible undo")]
    UndoTooLarge,
}

/// Binds an interactive selection to one primary session, its agent and the
/// exact stored history and directory changes. No message bodies are retained.
#[derive(Clone, PartialEq, Eq)]
pub struct ForkReview {
    source: SessionRecord,
    agent: Option<String>,
    revision: blake3::Hash,
}

enum ForkRequest<'a> {
    Through(Option<Uuid>),
    Run(&'a crate::repository::RunSelection),
    Reviewed {
        review: &'a ForkReview,
        before: Option<Uuid>,
    },
}

fn review_messages(
    db: &rusqlite::Connection,
    session: Uuid,
) -> Result<(blake3::Hash, Vec<Message>), HistoryError> {
    let (parts, bytes): (i64, i64) = db.query_row(
        "SELECT COUNT(*), COALESCE(SUM(length(CAST(p.payload_json AS BLOB))),0)
         FROM messages m LEFT JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1",
        [session.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if parts > 100_000 || bytes > 128 * 1024 * 1024 {
        return Err(HistoryError::ForkTooLarge);
    }
    if replay::archived(db, session)? {
        return Err(HistoryError::StaleFork);
    }
    let (revision, messages) = history_revision(db, session)?;
    // A fork inherits every explicit model/agent variant. Those choices
    // can change without touching the session or its message timestamps.
    let mut digest = blake3::Hasher::new();
    digest.update(revision.as_bytes());
    let mut statement = db.prepare(
        "SELECT agent_id,effective_model,effort FROM session_efforts
         WHERE session_id=?1 ORDER BY agent_id",
    )?;
    let mut rows = statement.query([session.to_string()])?;
    while let Some(row) = rows.next()? {
        let choice: (String, String, Option<String>) = (row.get(0)?, row.get(1)?, row.get(2)?);
        serde_json::to_writer(&mut digest, &choice).map_err(StorageError::from)?;
    }
    Ok((digest.finalize(), messages))
}

fn history_revision(
    db: &rusqlite::Connection,
    session: Uuid,
) -> Result<(blake3::Hash, Vec<Message>), HistoryError> {
    let messages = load_messages_on(db, session)?;
    let mut digest = blake3::Hasher::new();
    // A message can be rewritten under the same id, even within the same
    // millisecond. Hash the ordered content without allocating another copy.
    serde_json::to_writer(&mut digest, &messages).map_err(StorageError::from)?;
    Ok((digest_dirs(db, session, digest)?, messages))
}

fn digest_dirs(
    db: &rusqlite::Connection,
    session: Uuid,
    mut digest: blake3::Hasher,
) -> Result<blake3::Hash, HistoryError> {
    let mut dirs = db.prepare(
        "SELECT caller,workspace,directory FROM session_cwd WHERE session_id=?1
         UNION ALL
         SELECT '',workspace,directory FROM session_manual_cwd WHERE session_id=?1
         ORDER BY 1,2,3",
    )?;
    let mut rows = dirs.query([session.to_string()])?;
    while let Some(row) = rows.next()? {
        let directory: [String; 3] = [row.get(0)?, row.get(1)?, row.get(2)?];
        serde_json::to_writer(&mut digest, &directory).map_err(StorageError::from)?;
    }
    Ok(digest.finalize())
}

/// Inclusive range of messages that form one turn in a session's transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageTurn {
    /// Index of the first message of the turn.
    pub start: usize,
    /// Index of the last message of the turn (inclusive).
    pub end: usize,
}

impl MessageTurn {
    /// Number of messages in this turn.
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start) + 1
    }

    /// Always `false`: a turn always contains at least the selected message.
    pub fn is_empty(&self) -> bool {
        false
    }
}

/// Result of [`SqliteRepository::fork_session_from_message`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkedSession {
    /// The newly created session row (source metadata, fresh id/timestamps).
    pub session: SessionRecord,
    /// Fresh message ids in copied transcript order.
    pub message_ids: Vec<Uuid>,
}

/// What a rewind will remove and which snapshot must be restored first.
#[derive(Debug, Clone, PartialEq)]
pub struct RewindPlan {
    /// Session being rewound.
    pub session_id: Uuid,
    /// Boundary of the selected message's turn.
    pub turn: MessageTurn,
    /// Messages removed from the transcript (the selected turn onward).
    pub removed_message_ids: Vec<Uuid>,
    /// Snapshot rows that belong to the removed span (or to no remaining
    /// message) and are deleted when the rewind is applied.
    pub removed_snapshots: Vec<Uuid>,
    /// Earliest snapshot of the removed span, in transcript order. `None` when
    /// the removed span never edited files, in which case the workspace is
    /// left untouched.
    pub restore_snapshot: Option<SnapshotRecord>,
}

/// Result of applying a rewind to the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindOutcome {
    /// Session row after its `updated_at` bump.
    pub session: SessionRecord,
    /// Number of removed messages.
    pub removed_messages: usize,
    /// Number of removed snapshot rows.
    pub removed_snapshots: usize,
    /// Restored snapshot id, when the removed span had one.
    pub restored_snapshot_id: Option<Uuid>,
    /// Workspace-relative files, in first-touch order for a checked rewind.
    pub restored_files: Vec<String>,
}

/// A user message with non-empty text or attachments starts a new turn.
///
/// Mirrors the desktop ledger (`buildTurnsFromMessages`): compaction-only and
/// step-meta-only user rows, assistant rows and tool-result rows continue the
/// current turn.
pub fn starts_turn(message: &Message) -> bool {
    message.role == Role::User
        && message.parts.iter().any(|part| match part {
            MessagePart::Text { text } => !text.trim().is_empty(),
            MessagePart::Image { .. }
            | MessagePart::Document { .. }
            | MessagePart::Recording { .. } => true,
            _ => false,
        })
}

/// Resolve `message_id` to its inclusive turn range in `messages` (transcript
/// order). Returns `None` when the message is not part of this transcript.
pub fn locate_turn(messages: &[Message], message_id: Uuid) -> Option<MessageTurn> {
    locate_range(messages, message_id, |m| m.id, starts_turn)
}

fn locate_range<T>(
    messages: &[T],
    message_id: Uuid,
    id: impl Fn(&T) -> Uuid,
    starts: impl Fn(&T) -> bool,
) -> Option<MessageTurn> {
    let index = messages
        .iter()
        .position(|message| id(message) == message_id)?;
    let start = (0..=index)
        .rev()
        .find(|&candidate| starts(&messages[candidate]))
        .unwrap_or(0);
    let end = (start + 1..messages.len())
        .find(|&candidate| starts(&messages[candidate]))
        .map(|next| next - 1)
        .unwrap_or_else(|| messages.len().saturating_sub(1));
    Some(MessageTurn { start, end })
}

impl SqliteRepository {
    /// Create a new top-level session holding the transcript through the end
    /// of the turn that contains `message_id`.
    ///
    /// The whole copy — session row and every message/part — runs in one
    /// SQLite transaction, so a failure leaves neither a half-copied fork nor
    /// a modified source. `title` is the fork's initial title (computed by the
    /// caller; no title generation happens here). The fork inherits workspace,
    /// mode and model from the source, keeps original message timestamps and
    /// receives fresh message UUIDs; compaction pointers inside the copied
    /// prefix are remapped to the new ids. Snapshots, permission approvals and
    /// subagent children are never copied.
    pub fn fork_session_from_message(
        &self,
        session_id: Uuid,
        message_id: Uuid,
        title: impl Into<String>,
    ) -> Result<ForkedSession, HistoryError> {
        let title = title.into();
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let source = select_session(&transaction, session_id)?
            .ok_or(StorageError::SessionNotFound(session_id))?;
        let target = crate::repository::NewSession::new(&source.workspace_path, &source.model_id)
            .with_title(title)
            .with_mode(source.mode);
        let (fork, _) = Self::copy_history(
            &transaction,
            &source,
            target,
            ForkRequest::Through(Some(message_id)),
        )?;
        transaction.commit()?;
        Ok(fork)
    }

    /// Fork a complete, workspace-local parent transcript for a CLI continuation.
    /// The supplied model, mode and validated primary agent belong only to
    /// the fork. Recheck the selected source and its agent under the write
    /// transaction so a concurrent move or role switch cannot change scope.
    pub fn fork_session_for_run(
        &self,
        expected: &SessionRecord,
        target: crate::repository::NewSession,
        expected_agent: Option<&str>,
        agent: Option<&str>,
    ) -> Result<ForkedSession, HistoryError> {
        if expected.parent_id.is_some() {
            return Err(HistoryError::StaleFork);
        }
        self.fork_session_checked(
            expected,
            target,
            expected_agent,
            agent,
            ForkRequest::Through(None),
            || true,
        )
        .map(|(fork, _)| fork)
    }

    /// Fork the reviewed primary only if its saved agent and archive state
    /// are unchanged, even when the fork has an explicit agent override.
    pub fn fork_reviewed_run(
        &self,
        review: &crate::repository::RunSelection,
        target: crate::repository::NewSession,
        agent: Option<&str>,
    ) -> Result<ForkedSession, HistoryError> {
        if !review.belongs_to(self) {
            return Err(HistoryError::StaleFork);
        }
        self.fork_session_checked(
            &review.session,
            target,
            review.agent(),
            agent,
            ForkRequest::Run(review),
            || true,
        )
        .map(|(fork, _)| fork)
    }

    /// Deliberately copy a displayed transcript (including a child) into an
    /// independent top-level session. Preserve the source mode and model. The
    /// caller can omit a stale agent, but cannot select a different one.
    pub fn fork_session_copy(
        &self,
        expected: &SessionRecord,
        title: impl Into<String>,
        expected_agent: Option<&str>,
        keep_agent: bool,
    ) -> Result<ForkedSession, HistoryError> {
        self.fork_session_copy_through(expected, None, title, expected_agent, keep_agent)
    }

    /// Copy a transcript through the turn containing `message_id`, or all of
    /// it for `None`. Validate the host-selected source and agent before
    /// copying messages, directory changes and the selected primary together.
    pub fn fork_session_copy_through(
        &self,
        expected: &SessionRecord,
        message_id: impl Into<Option<Uuid>>,
        title: impl Into<String>,
        expected_agent: Option<&str>,
        keep_agent: bool,
    ) -> Result<ForkedSession, HistoryError> {
        self.fork_session_copy_in_mode(
            expected,
            message_id.into(),
            title,
            expected_agent,
            keep_agent,
            expected.mode,
        )
    }

    /// Preserve a display's read-only selection across concurrent mode changes.
    /// Never promote stored Plan/Explore to Build.
    pub fn fork_session_copy_in_mode(
        &self,
        expected: &SessionRecord,
        message_id: Option<Uuid>,
        title: impl Into<String>,
        expected_agent: Option<&str>,
        keep_agent: bool,
        mode: opencode_core::AgentMode,
    ) -> Result<ForkedSession, HistoryError> {
        let target =
            crate::repository::NewSession::new(&expected.workspace_path, &expected.model_id)
                .with_title(title)
                .with_mode(if mode.is_read_only() {
                    mode
                } else {
                    expected.mode
                });
        let agent = expected_agent.filter(|_| keep_agent);
        self.fork_session_checked(
            expected,
            target,
            expected_agent,
            agent,
            ForkRequest::Through(message_id),
            || true,
        )
        .map(|(fork, _)| fork)
    }

    /// Read one bounded, consistent snapshot for an interactive picker.
    /// A worker, moved project or stale agent cannot be promoted here.
    pub fn review_fork(
        &self,
        expected: &SessionRecord,
        expected_agent: Option<&str>,
    ) -> Result<(ForkReview, Vec<Message>), HistoryError> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        if expected.parent_id.is_some()
            || select_session(&transaction, expected.id)?.as_ref() != Some(expected)
            || crate::session_agents::get_agent(&transaction, expected.id)?.as_deref()
                != expected_agent
        {
            return Err(HistoryError::StaleFork);
        }
        let (revision, messages) = review_messages(&transaction, expected.id)?;
        transaction.commit()?;
        Ok((
            ForkReview {
                source: expected.clone(),
                agent: expected_agent.map(str::to_owned),
                revision,
            },
            messages,
        ))
    }

    /// Branch immediately before an exact reviewed user prompt, leaving that
    /// prompt out of persisted history for editing. A first prompt can produce
    /// an empty session. None copies the whole reviewed conversation.
    /// Returns the exact committed messages with remapped ids for local replay.
    pub fn fork_session_copy_before(
        &self,
        review: &ForkReview,
        before: Option<Uuid>,
        title: impl Into<String>,
    ) -> Result<(ForkedSession, Vec<Message>), HistoryError> {
        self.fork_session_copy_before_guarded(review, before, title, review.source.mode, || true)
    }

    /// As for [Self::fork_session_copy_before], with the display's live
    /// read-only mode and a final admission check. The callback must not
    /// re-enter storage. False rolls back the entire copy before commit.
    pub fn fork_session_copy_before_guarded(
        &self,
        review: &ForkReview,
        before: Option<Uuid>,
        title: impl Into<String>,
        mode: opencode_core::AgentMode,
        allowed: impl FnOnce() -> bool,
    ) -> Result<(ForkedSession, Vec<Message>), HistoryError> {
        let source = &review.source;
        let target = crate::repository::NewSession::new(&source.workspace_path, &source.model_id)
            .with_title(title)
            .with_mode(if mode.is_read_only() {
                mode
            } else {
                source.mode
            });
        let agent = review.agent.as_deref();
        self.fork_session_checked(
            source,
            target,
            agent,
            agent,
            ForkRequest::Reviewed { review, before },
            allowed,
        )
    }

    fn fork_session_checked(
        &self,
        expected: &SessionRecord,
        target: crate::repository::NewSession,
        expected_agent: Option<&str>,
        agent: Option<&str>,
        boundary: ForkRequest<'_>,
        allowed: impl FnOnce() -> bool,
    ) -> Result<(ForkedSession, Vec<Message>), HistoryError> {
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let source = select_session(&transaction, expected.id)?
            .ok_or(StorageError::SessionNotFound(expected.id))?;
        if &source != expected
            || target.parent_id.is_some()
            || target.workspace_path != source.workspace_path
            || crate::session_agents::get_agent(&transaction, source.id)?.as_deref()
                != expected_agent
        {
            return Err(HistoryError::StaleFork);
        }
        let (fork, messages) = Self::copy_history(&transaction, &source, target, boundary)?;
        if let Some(agent) = agent {
            transaction.execute(
                "INSERT INTO session_agents (session_id, agent_id, updated_at) VALUES (?1, ?2, ?3)",
                params![fork.session.id.to_string(), agent, fork.session.created_at],
            )?;
        }
        if !allowed() {
            return Err(HistoryError::StaleFork);
        }
        transaction.commit()?;
        Ok((fork, messages))
    }

    fn copy_history(
        transaction: &rusqlite::Transaction<'_>,
        source: &SessionRecord,
        target: crate::repository::NewSession,
        boundary: ForkRequest<'_>,
    ) -> Result<(ForkedSession, Vec<Message>), HistoryError> {
        let session_id = source.id;
        let (mut copied, before) = match boundary {
            ForkRequest::Run(review) => {
                if !review.archive_current(transaction)? {
                    return Err(HistoryError::StaleFork);
                }
                (load_messages_on(transaction, session_id)?, None)
            }
            ForkRequest::Through(through) => {
                let mut messages = load_messages_on(transaction, session_id)?;
                if let Some(message_id) = through {
                    let turn = locate_turn(&messages, message_id).ok_or(
                        HistoryError::MessageNotInSession {
                            session_id,
                            message_id,
                        },
                    )?;
                    messages.truncate(turn.end + 1);
                }
                (messages, None)
            }
            ForkRequest::Reviewed { review, before } => {
                let (revision, mut messages) = review_messages(transaction, session_id)?;
                if revision != review.revision {
                    return Err(HistoryError::StaleFork);
                }
                if let Some(before) = before {
                    let start = messages
                        .iter()
                        .position(|m| m.id == before && starts_turn(m))
                        .ok_or(HistoryError::StaleFork)?;
                    messages.truncate(start);
                }
                (messages, before)
            }
        };
        let now = now_millis();
        let fork = SessionRecord {
            id: Uuid::new_v4(),
            parent_id: None,
            title: target.title,
            workspace_path: target.workspace_path,
            mode: target.mode,
            model_id: target.model_id,
            created_at: now,
            updated_at: now,
        };
        transaction.execute(
            "INSERT INTO sessions \
                 (id, parent_id, title, workspace_path, mode, model_id, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                fork.id.to_string(),
                Option::<String>::None,
                fork.title,
                fork.workspace_path,
                fork.mode.as_str(),
                fork.model_id,
                fork.created_at,
                fork.updated_at,
            ],
        )?;

        if source.parent_id.is_none() {
            // Capture the exact source boundary before remapping IDs. A turn
            // fork can include replies and tool results after the chosen row.
            let selection = match (before, copied.last()) {
                (Some(message_id), _) => ForkBoundary::Before { message_id },
                (None, Some(last)) => ForkBoundary::Through {
                    message_id: last.id,
                },
                (None, None) => ForkBoundary::Empty,
            };
            fork_origin::record(transaction, fork.id, session_id, selection, copied.len())?;
            if source.model_id == fork.model_id && source.workspace_path == fork.workspace_path {
                crate::session_effort::copy(transaction, session_id, fork.id)?;
            }
        }
        if !copied.is_empty() {
            // A summary or worker reply can carry instructions even if the
            // original remote receipt is outside the copied range.
            crate::repository::skill_origins::copy(transaction, session_id, fork.id)?;
        }
        let id_map: HashMap<Uuid, Uuid> = copied
            .iter()
            .map(|message| (message.id, Uuid::new_v4()))
            .collect();
        let mut message_ids = Vec::with_capacity(copied.len());
        for (seq, message) in copied.iter_mut().enumerate() {
            let new_id = *id_map
                .get(&message.id)
                .ok_or_else(|| StorageError::InvalidData {
                    column: "messages.id",
                    value: message.id.to_string(),
                })?;
            // The transaction owns this temporary transcript. Reassign IDs in
            // place instead of cloning potentially large image/PDF payloads.
            message.id = new_id;
            message.session_id = fork.id;
            for part in &mut message.parts {
                if let MessagePart::Compaction {
                    compacted_up_to_message_id,
                    ..
                } = part
                {
                    if let Some(mapped) = id_map.get(&*compacted_up_to_message_id) {
                        *compacted_up_to_message_id = *mapped;
                    }
                }
            }
            let row_seq = i64::try_from(seq).map_err(|_| StorageError::InvalidData {
                column: "messages.seq",
                value: seq.to_string(),
            })?;
            insert_message_row(transaction, message, row_seq)?;
            message_ids.push(new_id);
        }
        if !copied.is_empty() {
            // Worker-to-chat copies have no public origin but their historical
            // steps must not register as new activity either.
            fork_origin::mark_copies(transaction, fork.id, message_ids.len())?;
            crate::working_directory::copy_directories(transaction, session_id, fork.id, &id_map)?;
        }
        Ok((
            ForkedSession {
                session: fork,
                message_ids,
            },
            copied,
        ))
    }

    /// Bind a rewind to the exact primary chat, its ordered history and its
    /// snapshots. Hand the opaque result to [`crate::snapshots::GitSnapshotManager::rewind`].
    pub fn review_rewind(
        &self,
        expected: &SessionRecord,
        message_id: Uuid,
    ) -> Result<RewindReview, HistoryError> {
        let mut connection = self.lock()?;
        let transaction = connection.transaction()?;
        let (review, _) = RewindReview::read(&transaction, expected, message_id, 0)?;
        transaction.commit()?;
        Ok(review)
    }

    /// Review an exact, single-part user prompt in a loaded transcript.
    /// The returned replay contains only *previously visible* retained rows,
    /// even when the caller originally loaded a bounded tail.
    pub fn review_prompt_rewind(
        &self,
        expected: &SessionRecord,
        message_id: Uuid,
        text: &str,
        window: &RewindWindow,
    ) -> Result<(RewindReview, Vec<Message>), HistoryError> {
        let mut connection = self.lock()?;
        let db = connection.transaction()?;
        let (review, mut messages) = RewindReview::read(&db, expected, message_id, window.count)?;
        let turn = window
            .count
            .checked_sub(review.removed_messages())
            .ok_or(HistoryError::StalePlan)?;
        let row = messages.get(turn).ok_or(HistoryError::StalePlan)?;
        if row.id != message_id
            || row.session_id != expected.id
            || row.role != Role::User
            || text.trim().is_empty()
            || !matches!(row.parts.as_slice(),[MessagePart::Text{text:stored}] if stored==text)
            || !window.matches(&messages)
        {
            return Err(HistoryError::StalePlan);
        }
        db.commit()?;
        messages.truncate(turn);
        Ok((review, messages))
    }

    /// Plan a rewind to the start of the turn that contains `message_id`.
    ///
    /// Read-only. Resolves the turn boundary, lists the messages and snapshot
    /// rows that will be removed, and picks the snapshot to restore: the
    /// earliest snapshot (in transcript order of its `message_id`) owned by a
    /// removed message, with ties broken by insertion order. Snapshots whose
    /// `message_id` is not part of the transcript at all are treated as
    /// removed-span leftovers: they are pruned but never restored. This
    /// metadata-only plan lists just the first snapshot. For a workspace
    /// restore use [`SqliteRepository::review_rewind`] instead.
    pub fn plan_rewind_to_message(
        &self,
        session_id: Uuid,
        message_id: Uuid,
    ) -> Result<RewindPlan, HistoryError> {
        let mut connection = self.lock()?;
        let tx = connection.transaction()?;
        ensure_session_exists(&tx, session_id)?;
        let mut index = Vec::new();
        crate::repository::visit_messages_on(&tx, session_id, |m| {
            index.push(Boundary::from(&m));
            Ok(())
        })?;
        let snapshots = load_snapshots_oldest_first_on(&tx, session_id)?;
        let (plan, _) = rewind_span(session_id, message_id, &index, snapshots)?;
        tx.commit()?;
        Ok(plan)
    }

    /// Apply a planned rewind to the database in one transaction.
    ///
    /// Deletes the snapshot rows of the removed span, removes the selected
    /// turn's messages (their parts cascade), and bumps `sessions.updated_at`;
    /// title, mode, model and workspace stay as they are. The plan is
    /// re-validated against the current transcript first: if messages were
    /// appended after the plan was made (or the rows already changed), nothing
    /// is written and [`HistoryError::StalePlan`] is returned, so a failed
    /// apply never truncates a transcript the plan no longer describes.
    pub fn apply_rewind(&self, plan: &RewindPlan) -> Result<RewindOutcome, HistoryError> {
        let mut connection = self.lock()?;
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let session = select_session(&transaction, plan.session_id)?
            .ok_or(StorageError::SessionNotFound(plan.session_id))?;
        let current = load_messages_on(&transaction, plan.session_id)?;
        let tail_ids: Vec<Uuid> = current
            .iter()
            .skip(plan.turn.start)
            .map(|message| message.id)
            .collect();
        if tail_ids != plan.removed_message_ids {
            return Err(HistoryError::StalePlan);
        }

        let outcome = remove_span(&transaction, plan, session)?;
        transaction.commit()?;
        Ok(outcome)
    }
}

/// Fingerprint of a replayed window. Live rows without a verified replay
/// cannot extend the deletion boundary. No second copy of chat text is kept.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct RewindWindow {
    revision: Option<blake3::Hash>,
    count: usize,
}

impl std::fmt::Debug for RewindWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RewindWindow")
            .field("count", &self.count)
            .finish_non_exhaustive()
    }
}

impl RewindWindow {
    /// Number of database rows in the drawn window, including non-chat roles.
    pub fn message_count(&self) -> usize {
        self.count
    }

    /// Include the next rows actually replayed, in transcript order.
    pub fn include(&mut self, messages: &[Message]) {
        for message in messages {
            let mut digest = blake3::Hasher::new();
            if let Some(previous) = self.revision {
                digest.update(previous.as_bytes());
            } else if self.count != 0 {
                return;
            }
            self.count += 1;
            self.revision = serde_json::to_writer(&mut digest, message)
                .ok()
                .map(|()| digest.finalize());
        }
    }

    fn matches(&self, messages: &[Message]) -> bool {
        let mut current = Self::default();
        current.include(messages);
        self.revision.is_some() && self == &current
    }
}

/// A checked, one-use rewind. Only matching snapshots in the discarded
/// transcript are eligible to restore files. No message bodies are retained.
#[derive(PartialEq)]
pub struct RewindReview {
    pub(crate) source: SessionRecord,
    pub(crate) records: Vec<SnapshotRecord>,
    message: Uuid,
    plan: RewindPlan,
    revision: blake3::Hash,
}

impl RewindReview {
    /// True only when applying this review would discard the selected
    /// message alone, without touching any other row or snapshot (even
    /// an unlinked snapshot or one with an empty file list). Use with
    /// [`SqliteRepository::review_prompt_rewind`] to recover a saved prompt.
    pub fn removes_only_message(&self, id: Uuid) -> bool {
        self.message == id
            && self.plan.removed_message_ids == [id]
            && self.plan.removed_snapshots.is_empty()
            && self.plan.restore_snapshot.is_none()
            && self.records.is_empty()
    }

    /// Check policy on *every* recorded spelling before resolving any
    /// snapshot path or displaying a filename. Excludes unlinked records.
    pub fn recorded_paths(&self) -> impl Iterator<Item = &str> {
        self.records
            .iter()
            .flat_map(|record| record.files.iter().map(String::as_str))
    }

    /// Number of saved rows to be discarded, starting at the selected turn.
    pub fn removed_messages(&self) -> usize {
        self.plan.removed_message_ids.len()
    }

    fn read(
        db: &rusqlite::Connection,
        expected: &SessionRecord,
        message: Uuid,
        retain: usize,
    ) -> Result<(Self, Vec<Message>), HistoryError> {
        if expected.parent_id.is_some()
            || select_session(db, expected.id)?.as_ref() != Some(expected)
        {
            return Err(HistoryError::StalePlan);
        }
        let replay::Scan {
            history,
            index,
            visible,
        } = replay::scan(db, expected.id, retain)?;
        let snapshots = load_snapshots_oldest_first_on(db, expected.id)?;
        let mut digest = blake3::Hasher::new();
        digest.update(history.as_bytes());
        let archived = replay::archived(db, expected.id)?;
        digest.update(&[u8::from(archived)]);
        serde_json::to_writer(
            &mut digest,
            &crate::session_agents::get_agent(db, expected.id)?,
        )
        .map_err(StorageError::from)?;
        serde_json::to_writer(&mut digest, &snapshots).map_err(StorageError::from)?;
        let (plan, records) = rewind_span(expected.id, message, &index, snapshots)?;
        // A worker can contribute an edit only to its original primary
        // chat. Bind the link and child identity, never its private transcript.
        if !records.is_empty() && db.table_exists(None, "worker_edits")? {
            let owner = expected.id.to_string();
            let mut links = db.prepare(
                "SELECT e.child,c.parent_id,c.workspace_path,c.created_at FROM worker_edits e
             LEFT JOIN sessions c ON c.id=e.child WHERE e.snapshot_id=?1",
            )?;
            for record in &records {
                if let Some(row) = links.query([record.id.to_string()])?.next()? {
                    let child: String = row.get(0)?;
                    if row.get::<_, Option<String>>(1)?.as_deref() != Some(owner.as_str())
                        || row.get::<_, String>(2)? != expected.workspace_path
                    {
                        return Err(HistoryError::StalePlan);
                    }
                    serde_json::to_writer(&mut digest, &(record.id, child, row.get::<_, i64>(3)?))
                        .map_err(StorageError::from)?;
                }
            }
        }
        Ok((
            Self {
                source: expected.clone(),
                message,
                records,
                plan,
                revision: digest.finalize(),
            },
            visible,
        ))
    }

    pub(crate) fn stage(
        &self,
        transaction: &rusqlite::Transaction<'_>,
    ) -> Result<RewindOutcome, HistoryError> {
        if &Self::read(transaction, &self.source, self.message, 0)?.0 != self {
            return Err(HistoryError::StalePlan);
        }
        remove_span(transaction, &self.plan, self.source.clone())
    }
}

fn rewind_span(
    session_id: Uuid,
    message_id: Uuid,
    messages: &[Boundary],
    snapshots: Vec<SnapshotRecord>,
) -> Result<(RewindPlan, Vec<SnapshotRecord>), HistoryError> {
    let turn = locate_range(messages, message_id, |m| m.id, |m| m.starts).ok_or(
        HistoryError::MessageNotInSession {
            session_id,
            message_id,
        },
    )?;
    let removed_message_ids: Vec<Uuid> = messages[turn.start..]
        .iter()
        .map(|message| message.id)
        .collect();
    let index_by_id: HashMap<Uuid, usize> = messages
        .iter()
        .enumerate()
        .map(|(index, message)| (message.id, index))
        .collect();

    let mut removed_snapshots = Vec::new();
    let mut ordered = Vec::new();
    for snapshot in snapshots {
        if let Some(&index) = index_by_id.get(&snapshot.message_id) {
            if index < turn.start {
                continue;
            }
            removed_snapshots.push(snapshot.id);
            ordered.push((index, snapshot));
        } else {
            // Orphans still leave the undo stack, but their paths must
            // never influence the workspace.
            removed_snapshots.push(snapshot.id);
        }
    }
    // Stable sort retains capture order (including same-ms ties) within
    // a message while giving transcript chronology precedence over clocks.
    ordered.sort_by_key(|(index, _)| *index);
    let records: Vec<_> = ordered.into_iter().map(|(_, record)| record).collect();
    let plan = RewindPlan {
        session_id,
        turn,
        removed_message_ids,
        removed_snapshots,
        restore_snapshot: records.first().cloned(),
    };
    Ok((plan, records))
}

fn remove_span(
    transaction: &rusqlite::Transaction<'_>,
    plan: &RewindPlan,
    session: SessionRecord,
) -> Result<RewindOutcome, HistoryError> {
    for snapshot_id in &plan.removed_snapshots {
        if transaction.execute(
            "DELETE FROM snapshots WHERE id = ?1 AND session_id = ?2",
            params![snapshot_id.to_string(), plan.session_id.to_string()],
        )? != 1
        {
            return Err(HistoryError::StalePlan);
        }
    }
    for message_id in &plan.removed_message_ids {
        if transaction.execute(
            "DELETE FROM messages WHERE id = ?1 AND session_id = ?2",
            params![message_id.to_string(), plan.session_id.to_string()],
        )? != 1
        {
            return Err(HistoryError::StalePlan);
        }
    }
    let updated_at = now_millis().max(session.updated_at.saturating_add(1));
    if transaction.execute(
        "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
        params![updated_at, plan.session_id.to_string()],
    )? != 1
    {
        return Err(HistoryError::StalePlan);
    }

    let mut updated = session;
    updated.updated_at = updated_at;
    Ok(RewindOutcome {
        session: updated,
        removed_messages: plan.removed_message_ids.len(),
        removed_snapshots: plan.removed_snapshots.len(),
        restored_snapshot_id: plan.restore_snapshot.as_ref().map(|snapshot| snapshot.id),
        restored_files: plan
            .restore_snapshot
            .as_ref()
            .map(|snapshot| snapshot.files.clone())
            .unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use opencode_core::AgentMode;
    use serde_json::json;

    use super::*;
    use crate::repository::NewSession;

    fn text(text: &str) -> MessagePart {
        MessagePart::Text {
            text: text.to_owned(),
        }
    }

    fn message(session_id: Uuid, role: Role, parts: Vec<MessagePart>, created_at: i64) -> Message {
        Message {
            id: Uuid::new_v4(),
            session_id,
            role,
            parts,
            created_at,
        }
    }

    fn snapshot(
        session_id: Uuid,
        message_id: Uuid,
        files: &[&str],
        created_at: i64,
    ) -> SnapshotRecord {
        SnapshotRecord {
            id: Uuid::new_v4(),
            session_id,
            message_id,
            git_tree_oid: "0".repeat(40),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
            created_at,
        }
    }

    fn new_session(repo: &SqliteRepository, title: &str) -> SessionRecord {
        let mut new = NewSession::new("/tmp/ws", "test-model")
            .with_title(title)
            .with_mode(AgentMode::Plan);
        new.parent_id = None;
        repo.create_session(&new).expect("create session")
    }

    /// Two complete turns with a tool call/result pair and a compaction pointer:
    /// `u1 a1(tool_call) u1-tool-result u2 a2`.
    fn two_turns(session_id: Uuid) -> Vec<Message> {
        let u1 = message(
            session_id,
            Role::User,
            vec![text("first prompt")],
            1_700_000_000_000,
        );
        let a1 = message(
            session_id,
            Role::Assistant,
            vec![
                text("calling a tool"),
                MessagePart::ToolCall {
                    call_id: "call-1".to_owned(),
                    name: "write".to_owned(),
                    arguments: json!({"path": "a.txt"}),
                },
                MessagePart::Compaction {
                    summary: "summary".to_owned(),
                    compacted_up_to_message_id: u1.id,
                },
            ],
            1_700_000_001_000,
        );
        let tool1 = message(
            session_id,
            Role::Tool,
            vec![
                MessagePart::ToolResult {
                    call_id: "call-1".to_owned(),
                    name: "write".to_owned(),
                    output: "ok".to_owned(),
                    is_error: false,
                    cancelled: false,
                    exit_code: None,
                    truncated: false,
                    documents: Vec::new(),
                    recordings: Vec::new(),
                    images: Vec::new(),
                },
                MessagePart::Compaction {
                    summary: "summary two".to_owned(),
                    compacted_up_to_message_id: u1.id,
                },
            ],
            1_700_000_002_000,
        );
        let u2 = message(
            session_id,
            Role::User,
            vec![text("second prompt")],
            1_700_000_003_000,
        );
        let a2 = message(
            session_id,
            Role::Assistant,
            vec![text("second answer")],
            1_700_000_004_000,
        );
        vec![u1, a1, tool1, u2, a2]
    }

    fn seed_two_turns(repo: &SqliteRepository, session_id: Uuid) -> Vec<Message> {
        let all = two_turns(session_id);
        for message in &all {
            repo.save_message(message).expect("seed message");
        }
        all
    }

    #[test]
    fn locate_turn_resolves_user_and_assistant_selections_to_the_same_turn() {
        let repo = SqliteRepository::open_in_memory().expect("repo");
        let session = new_session(&repo, "source");
        let seeded = seed_two_turns(&repo, session.id);
        let (u1, a1, tool1, u2, a2) = (&seeded[0], &seeded[1], &seeded[2], &seeded[3], &seeded[4]);

        assert_eq!(
            locate_turn(&seeded, u1.id),
            Some(MessageTurn { start: 0, end: 2 })
        );
        assert_eq!(
            locate_turn(&seeded, a1.id),
            Some(MessageTurn { start: 0, end: 2 })
        );
        assert_eq!(
            locate_turn(&seeded, tool1.id),
            Some(MessageTurn { start: 0, end: 2 })
        );
        assert_eq!(
            locate_turn(&seeded, u2.id),
            Some(MessageTurn { start: 3, end: 4 })
        );
        assert_eq!(
            locate_turn(&seeded, a2.id),
            Some(MessageTurn { start: 3, end: 4 })
        );
        assert_eq!(locate_turn(&seeded, Uuid::new_v4()), None);
        assert_eq!(seeded[3].created_at, 1_700_000_003_000);
    }

    #[test]
    fn locate_turn_keeps_compaction_only_user_rows_and_leading_rows_in_the_current_turn() {
        let session_id = Uuid::new_v4();
        let a0 = message(session_id, Role::Assistant, vec![text("orphan answer")], 10);
        let u1 = message(session_id, Role::User, vec![text("turn one")], 20);
        let compact_only = message(
            session_id,
            Role::User,
            vec![MessagePart::Compaction {
                summary: "compacted".to_owned(),
                compacted_up_to_message_id: Uuid::new_v4(),
            }],
            30,
        );
        let a1 = message(session_id, Role::Assistant, vec![text("answer one")], 40);
        let u2 = message(session_id, Role::User, vec![text("turn two")], 50);
        let a2 = message(session_id, Role::Assistant, vec![text("answer two")], 60);
        let messages = vec![a0, u1, compact_only, a1, u2, a2];
        let ids: Vec<Uuid> = messages.iter().map(|m| m.id).collect();

        assert_eq!(
            locate_turn(&messages, ids[0]),
            Some(MessageTurn { start: 0, end: 0 })
        );
        assert_eq!(
            locate_turn(&messages, ids[3]),
            Some(MessageTurn { start: 1, end: 3 })
        );
        assert_eq!(
            locate_turn(&messages, ids[2]),
            Some(MessageTurn { start: 1, end: 3 })
        );
        assert_eq!(
            locate_turn(&messages, ids[4]),
            Some(MessageTurn { start: 4, end: 5 })
        );
        // Whitespace-only user text does not start a turn.
        let blank = message(session_id, Role::User, vec![text("   \n")], 70);
        let messages_with_blank = vec![messages[0].clone(), messages[1].clone(), blank.clone()];
        assert_eq!(
            locate_turn(&messages_with_blank, blank.id),
            Some(MessageTurn { start: 1, end: 2 })
        );
        assert!(!MessageTurn { start: 2, end: 2 }.is_empty());
        assert_eq!(MessageTurn { start: 2, end: 4 }.len(), 3);
    }

    #[test]
    fn recording_only_turns_round_trip_and_form_rewind_boundaries() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let source = new_session(&repo, "source");
        let first = message(source.id, Role::User, vec![text("request")], 1);
        let recording = message(
            source.id,
            Role::User,
            vec![MessagePart::recording(
                "audio/wav",
                "UklGRg==",
                Some("clip.wav".into()),
            )],
            2,
        );
        let reply = message(source.id, Role::Assistant, vec![text("heard")], 3);
        for row in [&first, &recording, &reply] {
            repo.append_message(row).unwrap();
        }
        let plan = repo.plan_rewind_to_message(source.id, reply.id).unwrap();
        assert_eq!(plan.removed_message_ids, vec![recording.id, reply.id]);
        let prefix = repo
            .fork_session_from_message(source.id, recording.id, "prefix")
            .unwrap();
        // Forking is inclusive of the complete selected turn, including its reply.
        assert_eq!(prefix.message_ids.len(), 3);
        let copy = repo.load_messages(prefix.session.id).unwrap();
        assert_eq!(copy[1].parts, recording.parts);
        assert_eq!(copy[2].parts, reply.parts);
        let before = repo
            .fork_session_from_message(source.id, first.id, "before")
            .unwrap();
        assert_eq!(before.message_ids.len(), 1);
    }

    #[test]
    fn attachment_only_requests_are_distinct_fork_and_rewind_turns() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let source = new_session(&repo, "source");
        let first = message(source.id, Role::User, vec![text("request")], 1);
        let second = message(
            source.id,
            Role::User,
            vec![MessagePart::document(
                "application/pdf",
                "JVBERi0xLjQ=",
                None,
            )],
            2,
        );
        let third = message(
            source.id,
            Role::User,
            vec![MessagePart::image("image/png", "iVBORw0KGgo=", None)],
            3,
        );
        for row in [&first, &second, &third] {
            repo.append_message(row).unwrap();
        }
        let prefix = repo
            .fork_session_from_message(source.id, second.id, "prefix")
            .unwrap();
        assert_eq!(prefix.message_ids.len(), 2);
        let plan = repo.plan_rewind_to_message(source.id, third.id).unwrap();
        assert_eq!(plan.removed_message_ids, vec![third.id]);
    }

    #[test]
    fn reviewed_fork_admission_rechecks_archive_effort_and_read_only_mode() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let id = new_session(&repo, "source").id;
        let first = Message::text(id, Role::User, "first", 10);
        repo.save_message(&first).unwrap();
        let row = repo.get_session(id).unwrap().unwrap();
        let (review, _) = repo.review_fork(&row, None).unwrap();
        let count = || repo.list_sessions().unwrap().len();
        let initial = count();
        let called = std::cell::Cell::new(false);
        assert!(matches!(
            repo.fork_session_copy_before_guarded(
                &review,
                None,
                "blocked",
                AgentMode::Build,
                || {
                    called.set(true);
                    false
                }
            ),
            Err(HistoryError::StaleFork)
        ));
        assert!(called.get());
        assert_eq!(count(), initial);
        repo.set_session_archived(id, true).unwrap();
        assert!(matches!(
            repo.review_fork(&row, None),
            Err(HistoryError::StaleFork)
        ));
        assert!(matches!(
            repo.fork_session_copy_before(&review, None, "archived"),
            Err(HistoryError::StaleFork)
        ));
        repo.set_session_archived(id, false).unwrap();
        repo.set_session_effort(&row, "build", &row.model_id, None)
            .unwrap();
        assert!(matches!(
            repo.fork_session_copy_before(&review, None, "stale"),
            Err(HistoryError::StaleFork)
        ));
        assert_eq!(count(), initial);
        let (fresh, _) = repo.review_fork(&row, None).unwrap();
        let (copy, _) = repo
            .fork_session_copy_before_guarded(&fresh, None, "saved plan", AgentMode::Build, || true)
            .unwrap();
        assert_eq!(copy.session.mode, AgentMode::Plan);
        let (copy, _) = repo
            .fork_session_copy_before_guarded(
                &fresh,
                Some(first.id),
                "explore",
                AgentMode::Explore,
                || true,
            )
            .unwrap();
        assert_eq!(copy.session.mode, AgentMode::Explore);
        assert_eq!(repo.get_session(id).unwrap(), Some(row));
    }

    #[test]
    fn reviewed_fork_excludes_the_chosen_turn_and_keeps_only_prior_directories() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let id = new_session(&repo, "source").id;
        let original = two_turns(id);
        repo.set_session_agent(id, Some("guide")).unwrap();
        // A directory change must arrive while its assistant is current.
        for message in &original[..3] {
            repo.save_message(message).unwrap();
        }
        assert!(repo
            .set_session_directory(id, original[1].id, "/tmp/ws", "earlier")
            .unwrap());
        for message in &original[3..] {
            repo.save_message(message).unwrap();
        }
        assert!(repo
            .set_session_directory(id, original[4].id, "/tmp/ws", "latest")
            .unwrap());
        let source = repo.get_session(id).unwrap().unwrap();
        let (review, stored) = repo.review_fork(&source, Some("guide")).unwrap();
        assert_eq!(stored, original);
        for (before, count, directory) in [
            (Some(original[0].id), 0, None),
            (Some(original[3].id), 3, Some("earlier")),
            (None, 5, Some("latest")),
        ] {
            let (fork, committed) = repo
                .fork_session_copy_before(&review, before, "fork")
                .unwrap();
            let copy = repo.load_messages(fork.session.id).unwrap();
            assert_eq!(copy, committed);
            assert_eq!(copy.len(), count);
            assert_eq!(
                copy.iter().map(|m| m.id).collect::<Vec<_>>(),
                fork.message_ids
            );
            assert!(copy
                .iter()
                .zip(&original)
                .all(|(a, b)| a.id != b.id && a.created_at == b.created_at));
            if count > 0 {
                assert!(
                    matches!(copy[1].parts.last(),Some(MessagePart::Compaction{compacted_up_to_message_id,..}) if *compacted_up_to_message_id==copy[0].id)
                );
            }
            assert_eq!(
                repo.session_directory(fork.session.id, "/tmp/ws")
                    .unwrap()
                    .as_deref(),
                directory
            );
            assert_eq!(
                repo.get_session_agent(fork.session.id).unwrap().as_deref(),
                Some("guide")
            );
            assert_eq!(fork.session.mode, source.mode);
        }
        assert_eq!(repo.load_messages(id).unwrap(), original);
    }

    #[test]
    fn reviewed_fork_rejects_stale_content_directories_agent_and_non_prompt_ids() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let id = new_session(&repo, "source").id;
        let original = seed_two_turns(&repo, id);
        let source = repo.get_session(id).unwrap().unwrap();
        let (review, _) = repo.review_fork(&source, None).unwrap();
        for before in [original[1].id, original[2].id, Uuid::new_v4()] {
            assert!(matches!(
                repo.fork_session_copy_before(&review, Some(before), "bad"),
                Err(HistoryError::StaleFork)
            ));
        }
        repo.set_session_agent(id, Some("other")).unwrap();
        assert!(matches!(
            repo.fork_session_copy_before(&review, None, "bad"),
            Err(HistoryError::StaleFork)
        ));
        repo.set_session_agent(id, None).unwrap();
        assert!(!repo
            .set_session_directory(id, original[1].id, "/tmp/ws", "too-late")
            .unwrap());
        assert!(repo
            .set_session_directory(id, original[4].id, "/tmp/ws", "changed")
            .unwrap());
        assert!(matches!(
            repo.fork_session_copy_before(&review, None, "bad"),
            Err(HistoryError::StaleFork)
        ));
        let (review, _) = repo.review_fork(&source, None).unwrap();
        // Same session, timestamps, message and part ids. A body rewrite
        // still invalidates even a full-session choice.
        repo.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json=?1 WHERE message_id=?2 AND kind='text'",
                params![
                    serde_json::to_string(&text("rewritten")).unwrap(),
                    original[3].id.to_string()
                ],
            )
            .unwrap();
        for before in [None, Some(original[3].id)] {
            assert!(matches!(
                repo.fork_session_copy_before(&review, before, "bad"),
                Err(HistoryError::StaleFork)
            ));
        }
        assert_eq!(repo.list_sessions().unwrap(), [source]);
    }

    #[test]
    fn reviewed_first_turn_fork_rolls_back_a_failed_agent_copy() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let id = new_session(&repo, "source").id;
        let original = seed_two_turns(&repo, id);
        repo.set_session_agent(id, Some("guide")).unwrap();
        let source = repo.get_session(id).unwrap().unwrap();
        let (review, _) = repo.review_fork(&source, Some("guide")).unwrap();
        repo.lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER reject_review BEFORE INSERT ON session_agents
             BEGIN SELECT RAISE(ABORT, 'agent sidecar failure'); END;",
            )
            .unwrap();
        assert!(matches!(
            repo.fork_session_copy_before(&review, Some(original[0].id), "bad"),
            Err(HistoryError::Storage(_))
        ));
        assert_eq!(repo.list_sessions().unwrap(), [source]);
        assert_eq!(repo.load_messages(id).unwrap(), original);
    }

    #[test]
    fn checked_prefix_fork_revalidates_scope_and_rolls_back_every_insert_on_agent_failure() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let id = new_session(&repo, "original").id;
        let messages = seed_two_turns(&repo, id);
        let source = repo.get_session(id).unwrap().unwrap();
        let last = messages[4].id;
        assert!(repo
            .set_session_directory(id, last, "/tmp/ws", "src")
            .unwrap());
        repo.set_session_agent(id, Some("coach")).unwrap();
        let copy = |expected: &SessionRecord, selected, agent| {
            repo.fork_session_copy_through(expected, selected, "copy", agent, true)
        };
        assert!(matches!(
            copy(&source, last, None),
            Err(HistoryError::StaleFork)
        ));
        let mut stale = source.clone();
        stale.workspace_path = "/another-project".into();
        assert!(matches!(
            copy(&stale, last, Some("coach")),
            Err(HistoryError::StaleFork)
        ));
        assert!(matches!(
            copy(&source, Uuid::new_v4(), Some("coach")),
            Err(HistoryError::MessageNotInSession { .. })
        ));
        repo.lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER reject_copy BEFORE INSERT ON session_agents
             BEGIN SELECT RAISE(ABORT, 'agent sidecar failure'); END;",
            )
            .unwrap();
        assert!(matches!(
            copy(&source, last, Some("coach")),
            Err(HistoryError::Storage(_))
        ));
        assert_eq!(repo.list_sessions().unwrap(), [source]);
        assert_eq!(repo.load_messages(id).unwrap(), messages);
        assert_eq!(
            repo.get_session_agent(id).unwrap().as_deref(),
            Some("coach")
        );
        let counts: (i64, i64) = repo
            .lock()
            .unwrap()
            .query_row(
                "SELECT (SELECT count(*) FROM messages), (SELECT count(*) FROM session_cwd)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(counts, (5, 1));
    }

    #[test]
    fn full_fork_rechecks_child_identity_and_never_resumes_it_as_a_cli_parent() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let parent = new_session(&repo, "parent");
        let child = repo
            .create_session(&NewSession::new("/tmp/ws", "model").with_parent_id(parent.id))
            .unwrap();
        let fresh = repo.update_session_title(child.id, "renamed").unwrap();
        let before = repo.list_sessions().unwrap();
        assert!(matches!(
            repo.fork_session_copy(&child, "stale", None, false),
            Err(HistoryError::StaleFork)
        ));
        for expected in [
            fresh.clone(),
            SessionRecord {
                parent_id: None,
                ..fresh
            },
        ] {
            assert!(matches!(
                repo.fork_session_for_run(
                    &expected,
                    NewSession::new("/tmp/ws", "model"),
                    None,
                    None
                ),
                Err(HistoryError::StaleFork)
            ));
        }
        assert_eq!(repo.list_sessions().unwrap(), before);
    }

    #[test]
    fn run_fork_rejects_stale_scope_and_rolls_back_failed_agent_selection() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let source = new_session(&repo, "source");
        let seeded = seed_two_turns(&repo, source.id);
        repo.set_session_agent(source.id, Some("old")).unwrap();
        let source = repo.get_session(source.id).unwrap().unwrap();
        let target = NewSession::new("/tmp/ws", "model");
        assert!(matches!(
            repo.fork_session_for_run(&source, target.clone(), None, None),
            Err(HistoryError::StaleFork)
        ));
        assert!(matches!(
            repo.fork_session_for_run(
                &source,
                NewSession::new("/other", "model"),
                Some("old"),
                None
            ),
            Err(HistoryError::StaleFork)
        ));
        repo.lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER reject_agent BEFORE INSERT ON session_agents
            BEGIN SELECT RAISE(ABORT,'test sidecar write failure'); END;",
            )
            .unwrap();
        assert!(matches!(
            repo.fork_session_for_run(&source, target, Some("old"), Some("new")),
            Err(HistoryError::Storage(_))
        ));
        assert_eq!(repo.list_sessions().unwrap(), vec![source.clone()]);
        assert_eq!(repo.load_messages(source.id).unwrap(), seeded);
        assert_eq!(
            repo.get_session_agent(source.id).unwrap().as_deref(),
            Some("old")
        );
    }

    #[test]
    fn fork_from_message_copies_the_turn_prefix_with_fresh_ids_and_remaps_compaction() {
        let repo = SqliteRepository::open_in_memory().expect("repo");
        let source = new_session(&repo, "Source thread");
        let seeded = seed_two_turns(&repo, source.id);
        let (_u1, a1, _tool1, u2, _a2) =
            (&seeded[0], &seeded[1], &seeded[2], &seeded[3], &seeded[4]);
        // A child session (subagent) must never be copied into the fork.
        let mut child_new = NewSession::new("/tmp/ws", "test-model");
        child_new.parent_id = Some(source.id);
        let child = repo.create_session(&child_new).expect("child session");
        repo.append_message(&message(
            child.id,
            Role::User,
            vec![text("subagent prompt")],
            1,
        ))
        .expect("child message");
        let source_before = repo.get_session(source.id).expect("get").expect("source");
        let source_messages_before = repo.load_messages(source.id).expect("load");

        // Selecting the assistant of turn one copies the whole first turn.
        let fork = repo
            .fork_session_from_message(source.id, a1.id, "Source thread (fork)")
            .expect("fork from assistant message");
        assert_ne!(fork.session.id, source.id);
        assert_eq!(fork.session.title, "Source thread (fork)");
        assert_eq!(fork.session.parent_id, None, "forks are always top-level");
        assert_eq!(fork.session.workspace_path, source.workspace_path);
        assert_eq!(fork.session.mode, source.mode);
        assert_eq!(fork.session.model_id, source.model_id);
        assert_eq!(fork.message_ids.len(), 3);
        assert!(!fork.message_ids.contains(&seeded[0].id));

        let copied = repo.load_messages(fork.session.id).expect("load fork");
        assert_eq!(copied.len(), 3);
        assert_eq!(
            copied.iter().map(|m| m.id).collect::<Vec<_>>(),
            fork.message_ids
        );
        assert_eq!(
            copied.iter().map(|m| m.role).collect::<Vec<_>>(),
            vec![Role::User, Role::Assistant, Role::Tool]
        );
        assert_eq!(
            copied.iter().map(|m| m.created_at).collect::<Vec<_>>(),
            vec![1_700_000_000_000, 1_700_000_001_000, 1_700_000_002_000],
            "original message timestamps are preserved"
        );
        assert_eq!(copied[0].parts, seeded[0].parts);
        // Compaction pointers to a copied message are remapped to its new id.
        match &copied[1].parts[2] {
            MessagePart::Compaction {
                compacted_up_to_message_id,
                ..
            } => assert_eq!(*compacted_up_to_message_id, copied[0].id),
            other => panic!("unexpected part: {other:?}"),
        }
        match &copied[2].parts[1] {
            MessagePart::Compaction {
                compacted_up_to_message_id,
                ..
            } => assert_eq!(*compacted_up_to_message_id, copied[0].id),
            other => panic!("unexpected part: {other:?}"),
        }
        // Tool call and its result stay paired and untouched.
        assert!(matches!(
            &copied[1].parts[1],
            MessagePart::ToolCall { call_id, .. } if call_id == "call-1"
        ));
        assert!(matches!(
            &copied[2].parts[0],
            MessagePart::ToolResult { call_id, .. } if call_id == "call-1"
        ));
        // The source session and its transcript are untouched.
        assert_eq!(
            repo.get_session(source.id).expect("get").expect("source"),
            source_before
        );
        assert_eq!(
            repo.load_messages(source.id).expect("load"),
            source_messages_before
        );
        let fork_message_ids: HashSet<Uuid> = fork.message_ids.iter().copied().collect();
        assert!(source_messages_before
            .iter()
            .all(|message| !fork_message_ids.contains(&message.id)));

        // Selecting the last user message forks the full two-turn transcript.
        let full = repo
            .fork_session_from_message(source.id, u2.id, "Full fork")
            .expect("fork from last turn");
        assert_eq!(full.message_ids.len(), 5);
        assert_eq!(repo.load_messages(full.session.id).expect("load").len(), 5);
        // No cross-session leakage: the child's prompt is not in the fork.
        assert!(repo
            .load_messages(full.session.id)
            .expect("load")
            .iter()
            .all(|message| !message.parts.iter().any(
                |part| matches!(part, MessagePart::Text { text } if text == "subagent prompt")
            )));

        // Selecting the first turn copies exactly that turn (including its tool rows).
        let first_only = repo
            .fork_session_from_message(source.id, seeded[0].id, "First fork")
            .expect("fork from first turn");
        assert_eq!(
            first_only.message_ids.len(),
            3,
            "the first turn includes its tool rows"
        );

        // Foreign message ids and unknown sessions are clean errors.
        let sessions_before_errors = repo.list_sessions().expect("list").len();
        let other = new_session(&repo, "Other");
        let foreign = message(other.id, Role::User, vec![text("foreign")], 1);
        repo.append_message(&foreign).expect("append foreign");
        assert!(matches!(
            repo.fork_session_from_message(source.id, foreign.id, "nope"),
            Err(HistoryError::MessageNotInSession { session_id, message_id })
                if session_id == source.id && message_id == foreign.id
        ));
        assert!(matches!(
            repo.fork_session_from_message(Uuid::new_v4(), seeded[0].id, "nope"),
            Err(HistoryError::Storage(StorageError::SessionNotFound(_)))
        ));
        // The failed foreign/unknown attempts left no stray session behind.
        assert_eq!(
            repo.list_sessions().expect("list").len(),
            sessions_before_errors + 1,
            "only the `other` session was added; no fork rows leaked"
        );
    }

    #[test]
    fn fork_from_message_includes_the_whole_selected_turn_and_not_the_next() {
        let repo = SqliteRepository::open_in_memory().expect("repo");
        let session = new_session(&repo, "Three turns");
        let u1 = message(session.id, Role::User, vec![text("one")], 1);
        let a1 = message(session.id, Role::Assistant, vec![text("answer one")], 2);
        let u2 = message(session.id, Role::User, vec![text("two")], 3);
        let a2 = message(session.id, Role::Assistant, vec![text("answer two")], 4);
        let u3 = message(session.id, Role::User, vec![text("three")], 5);
        let a3 = message(session.id, Role::Assistant, vec![text("answer three")], 6);
        for message in [&u1, &a1, &u2, &a2, &u3, &a3] {
            repo.append_message(message).expect("append");
        }
        let second_turn_user = repo
            .fork_session_from_message(session.id, u2.id, "turn two")
            .expect("fork user of turn two");
        let texts: Vec<String> = repo
            .load_messages(second_turn_user.session.id)
            .expect("load")
            .iter()
            .filter_map(|message| match message.parts.first() {
                Some(MessagePart::Text { text }) => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec!["one", "answer one", "two", "answer two"]);
        let third_turn_assistant = repo
            .fork_session_from_message(session.id, a3.id, "turn three")
            .expect("fork assistant of turn three");
        assert_eq!(
            repo.load_messages(third_turn_assistant.session.id)
                .expect("load")
                .len(),
            6
        );
    }

    #[test]
    fn plan_rewind_picks_the_earliest_snapshot_in_transcript_order_and_prunes_the_removed_span() {
        let repo = SqliteRepository::open_in_memory().expect("repo");
        let session = new_session(&repo, "Rewind me");
        let seeded = seed_two_turns(&repo, session.id);
        let (u1, a1, _tool1, u2, a2) = (&seeded[0], &seeded[1], &seeded[2], &seeded[3], &seeded[4]);
        let other = new_session(&repo, "Other session");

        // Two snapshots for a1 (same message): the first pre-edit one must win.
        let s1a = snapshot(session.id, a1.id, &["a.txt"], 100);
        let s1b = snapshot(session.id, a1.id, &["b.txt"], 101);
        let s2 = snapshot(session.id, a2.id, &["c.txt"], 50); // created earlier, later in transcript
        let orphan = snapshot(session.id, Uuid::new_v4(), &["orphan.txt"], 10);
        let other_snapshot = snapshot(other.id, a2.id, &["other.txt"], 20);
        for record in [&s1a, &s1b, &s2, &orphan, &other_snapshot] {
            repo.insert_snapshot(record).expect("insert snapshot");
        }

        // Rewind to the second turn: only a2's snapshot is removed/restored.
        let plan = repo
            .plan_rewind_to_message(session.id, u2.id)
            .expect("plan from user of turn two");
        assert_eq!(plan.turn, MessageTurn { start: 3, end: 4 });
        assert_eq!(plan.removed_message_ids, vec![seeded[3].id, seeded[4].id]);
        assert_eq!(
            plan.restore_snapshot.as_ref().map(|snapshot| snapshot.id),
            Some(s2.id),
            "the snapshot of the first removed message is restored"
        );
        assert_eq!(
            plan.removed_snapshots,
            vec![orphan.id, s2.id],
            "snapshot rows are listed in oldest-first order"
        );

        let outcome = repo.apply_rewind(&plan).expect("apply rewind");
        assert_eq!(outcome.removed_messages, 2);
        assert_eq!(outcome.removed_snapshots, 2);
        assert_eq!(outcome.restored_snapshot_id, Some(s2.id));
        assert_eq!(outcome.restored_files, vec!["c.txt".to_owned()]);
        assert!(outcome.session.updated_at > session.updated_at);
        let remaining: Vec<Uuid> = repo
            .load_messages(session.id)
            .expect("load")
            .iter()
            .map(|message| message.id)
            .collect();
        assert_eq!(remaining, vec![u1.id, a1.id, seeded[2].id]);
        let snapshots: HashSet<Uuid> = repo
            .list_snapshots(session.id)
            .expect("list snapshots")
            .into_iter()
            .map(|snapshot| snapshot.id)
            .collect();
        assert_eq!(snapshots, HashSet::from([s1a.id, s1b.id]));
        assert_eq!(
            repo.get_snapshot(other_snapshot.id)
                .expect("get other snapshot"),
            Some(other_snapshot.clone()),
            "snapshots of another session are never deleted"
        );
        let updated = repo.get_session(session.id).expect("get").expect("session");
        assert_eq!(updated.title, "Rewind me");
        assert_eq!(updated.mode, session.mode);
        assert_eq!(updated.updated_at, outcome.session.updated_at);

        // Rewinding to the first turn now removes the rest and restores the
        // earliest snapshot of the removed span (s1a rather than s1b).
        let plan_first = repo
            .plan_rewind_to_message(session.id, a1.id)
            .expect("plan from assistant of first turn");
        assert_eq!(plan_first.turn, MessageTurn { start: 0, end: 2 });
        assert_eq!(
            plan_first
                .restore_snapshot
                .as_ref()
                .map(|snapshot| snapshot.id),
            Some(s1a.id)
        );
        assert_eq!(
            plan_first.removed_snapshots,
            vec![s1a.id, s1b.id],
            "both snapshots of the removed span are pruned"
        );
        let emptied = repo
            .apply_rewind(&plan_first)
            .expect("apply first-turn rewind");
        assert_eq!(emptied.removed_messages, 3);
        assert_eq!(repo.load_messages(session.id).expect("load"), Vec::new());
        assert!(repo.list_snapshots(session.id).expect("list").is_empty());
        let still = repo.get_session(session.id).expect("get").expect("session");
        assert_eq!(still.updated_at, emptied.session.updated_at);

        // Originals of the messages/parts are gone (cascade), while the other
        // session and its snapshot remain intact.
        let connection = repo.lock().expect("lock");
        let parts: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM message_parts WHERE message_id = ?1",
                params![a1.id.to_string()],
                |row| row.get(0),
            )
            .expect("count parts");
        assert_eq!(parts, 0);
        drop(connection);
        assert_eq!(repo.load_messages(other.id).expect("other load").len(), 0);
        assert!(repo.get_snapshot(other_snapshot.id).expect("get").is_some());
    }

    #[test]
    fn isolated_prompt_excludes_extra_messages_and_even_empty_or_unlinked_snapshots() {
        for case in ["answer", "linked", "unlinked"] {
            let repo = SqliteRepository::open_in_memory().unwrap();
            let session = new_session(&repo, "Interrupt");
            let rows = seed_two_turns(&repo, session.id);
            let prompt = message(
                session.id,
                Role::User,
                vec![text("resume")],
                rows[4].created_at + 1,
            );
            repo.append_message(&prompt).unwrap();
            repo.insert_snapshot(&snapshot(session.id, rows[4].id, &["prior.txt"], 100))
                .unwrap();
            let read = || {
                let owner = repo.get_session(session.id).unwrap().unwrap();
                let saved = repo.load_messages(session.id).unwrap();
                let mut window = RewindWindow::default();
                window.include(&saved);
                let (review, prefix) = repo
                    .review_prompt_rewind(&owner, prompt.id, "resume", &window)
                    .unwrap();
                assert_eq!(prefix, rows);
                review
            };
            let review = read();
            assert!(review.removes_only_message(prompt.id));
            assert!(!review.removes_only_message(rows[4].id));
            if case == "answer" {
                repo.append_message(&message(
                    session.id,
                    Role::Assistant,
                    vec![text("ok")],
                    prompt.created_at + 1,
                ))
                .unwrap();
            } else {
                let target = if case == "linked" {
                    prompt.id
                } else {
                    Uuid::new_v4()
                };
                repo.insert_snapshot(&snapshot(session.id, target, &[], 101))
                    .unwrap();
            }
            let changed = read();
            assert!(changed.recorded_paths().next().is_none());
            assert!(!changed.removes_only_message(prompt.id), "{case}");
        }
    }

    #[test]
    fn rewind_with_no_snapshots_still_truncates_and_keeps_the_workspace_untouched() {
        let repo = SqliteRepository::open_in_memory().expect("repo");
        let session = new_session(&repo, "No snapshots");
        let seeded = seed_two_turns(&repo, session.id);
        let plan = repo
            .plan_rewind_to_message(session.id, seeded[3].id)
            .expect("plan");
        assert!(plan.restore_snapshot.is_none());
        assert!(plan.removed_snapshots.is_empty());
        let outcome = repo.apply_rewind(&plan).expect("apply");
        assert_eq!(outcome.restored_snapshot_id, None);
        assert!(outcome.restored_files.is_empty());
        assert_eq!(outcome.removed_messages, 2);
        assert_eq!(repo.load_messages(session.id).expect("load").len(), 3);

        // Last remaining message: removing the first/only turn empties the transcript.
        let plan_all = repo
            .plan_rewind_to_message(session.id, seeded[0].id)
            .expect("plan all");
        assert_eq!(plan_all.removed_message_ids.len(), 3);
        repo.apply_rewind(&plan_all).expect("apply all");
        assert!(repo.load_messages(session.id).expect("load").is_empty());

        // Empty sessions: the selected message is not in the transcript.
        let empty = new_session(&repo, "Empty");
        for target in [Uuid::new_v4(), seeded[0].id] {
            assert!(matches!(
                repo.plan_rewind_to_message(empty.id, target),
                Err(HistoryError::MessageNotInSession { .. })
            ));
        }
        // Unknown session ids are typed errors, not panics.
        assert!(matches!(
            repo.plan_rewind_to_message(Uuid::new_v4(), seeded[0].id),
            Err(HistoryError::Storage(StorageError::SessionNotFound(_)))
        ));
    }

    #[test]
    fn apply_rewind_refuses_a_stale_plan_without_touching_messages_or_snapshots() {
        let repo = SqliteRepository::open_in_memory().expect("repo");
        let session = new_session(&repo, "Stale");
        let seeded = seed_two_turns(&repo, session.id);
        let s2 = snapshot(session.id, seeded[4].id, &["c.txt"], 50);
        repo.insert_snapshot(&s2).expect("snapshot");
        let plan = repo
            .plan_rewind_to_message(session.id, seeded[3].id)
            .expect("plan");
        assert_eq!(plan.removed_message_ids, vec![seeded[3].id, seeded[4].id]);

        // A new prompt lands after the plan was made (e.g. a concurrent send).
        let late = message(
            session.id,
            Role::User,
            vec![text("late prompt")],
            1_700_000_009_000,
        );
        repo.append_message(&late).expect("append late");
        assert!(matches!(
            repo.apply_rewind(&plan),
            Err(HistoryError::StalePlan)
        ));
        assert_eq!(repo.load_messages(session.id).expect("load").len(), 6);
        assert!(repo.get_snapshot(s2.id).expect("get").is_some());
        assert_eq!(
            repo.get_session(session.id)
                .expect("get")
                .expect("s")
                .updated_at,
            session.updated_at
        );

        // A plan applied twice is stale the second time and changes nothing.
        let fresh = repo
            .plan_rewind_to_message(session.id, seeded[3].id)
            .expect("fresh plan");
        assert_eq!(fresh.removed_message_ids.len(), 3);
        repo.apply_rewind(&fresh).expect("first apply");
        assert!(matches!(
            repo.apply_rewind(&fresh),
            Err(HistoryError::StalePlan)
        ));
        assert_eq!(repo.load_messages(session.id).expect("load").len(), 3);
    }
}
