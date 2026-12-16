//! T36: message-boundary history operations — fork a transcript prefix into a
//! new session and rewind a session to the start of a selected turn.
//!
//! ## Shared semantics
//!
//! The desktop transcript renders persisted rows as *turns*: a user message
//! with non-empty text starts a turn, and every assistant/tool/compaction row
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
//! * **Rewind** ([`SqliteRepository::plan_rewind_to_message`] +
//!   [`SqliteRepository::apply_rewind`]) removes the selected message's turn
//!   and everything after it, and restores the workspace to the state at the
//!   **start** of that turn: the earliest snapshot row (by transcript position
//!   of its `message_id`, ties broken by insertion order) that belongs to the
//!   removed span. Snapshot rows owned by removed messages are deleted so the
//!   review baseline and undo history only cover what remains; hidden Git
//!   objects are left in place (no migration, no gc). When the removed span has
//!   no snapshot the workspace is left untouched. The database rewrite is one
//!   transaction applied only after a successful workspace restore, and a plan
//!   whose transcript tail changed in the meantime is refused as stale.

use std::collections::HashMap;

use opencode_core::message::{Message, MessagePart, Role};
use opencode_core::now_millis;
use opencode_core::snapshot::SnapshotRecord;
use rusqlite::params;
use uuid::Uuid;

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
    /// Workspace-relative files recorded by that snapshot.
    pub restored_files: Vec<String>,
}

/// Whether `message` starts a new turn: a user message with non-empty text.
///
/// Mirrors the desktop ledger (`buildTurnsFromMessages`): compaction-only and
/// step-meta-only user rows, assistant rows and tool-result rows continue the
/// current turn.
pub fn starts_turn(message: &Message) -> bool {
    message.role == Role::User
        && message
            .parts
            .iter()
            .any(|part| matches!(part, MessagePart::Text { text } if !text.trim().is_empty()))
}

/// Resolve `message_id` to its inclusive turn range in `messages` (transcript
/// order). Returns `None` when the message is not part of this transcript.
pub fn locate_turn(messages: &[Message], message_id: Uuid) -> Option<MessageTurn> {
    let index = messages
        .iter()
        .position(|message| message.id == message_id)?;
    let start = (0..=index)
        .rev()
        .find(|&candidate| starts_turn(&messages[candidate]))
        .unwrap_or(0);
    let end = (start + 1..messages.len())
        .find(|&candidate| starts_turn(&messages[candidate]))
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
        let transaction = connection.transaction()?;
        let source = select_session(&transaction, session_id)?
            .ok_or(StorageError::SessionNotFound(session_id))?;
        let messages = load_messages_on(&transaction, session_id)?;
        let turn = locate_turn(&messages, message_id).ok_or(HistoryError::MessageNotInSession {
            session_id,
            message_id,
        })?;
        let copied = &messages[..=turn.end];

        let now = now_millis();
        let fork = SessionRecord {
            id: Uuid::new_v4(),
            parent_id: None,
            title,
            workspace_path: source.workspace_path.clone(),
            mode: source.mode,
            model_id: source.model_id.clone(),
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

        let id_map: HashMap<Uuid, Uuid> = copied
            .iter()
            .map(|message| (message.id, Uuid::new_v4()))
            .collect();
        let mut message_ids = Vec::with_capacity(copied.len());
        for (seq, message) in copied.iter().enumerate() {
            let new_id = *id_map
                .get(&message.id)
                .ok_or_else(|| StorageError::InvalidData {
                    column: "messages.id",
                    value: message.id.to_string(),
                })?;
            let mut parts = message.parts.clone();
            for part in &mut parts {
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
            let copied_message = Message {
                id: new_id,
                session_id: fork.id,
                role: message.role,
                parts,
                created_at: message.created_at,
            };
            let row_seq = i64::try_from(seq).map_err(|_| StorageError::InvalidData {
                column: "messages.seq",
                value: seq.to_string(),
            })?;
            insert_message_row(&transaction, &copied_message, row_seq)?;
            message_ids.push(new_id);
        }
        transaction.commit()?;
        Ok(ForkedSession {
            session: fork,
            message_ids,
        })
    }

    /// Plan a rewind to the start of the turn that contains `message_id`.
    ///
    /// Read-only. Resolves the turn boundary, lists the messages and snapshot
    /// rows that will be removed, and picks the snapshot to restore: the
    /// earliest snapshot (in transcript order of its `message_id`) owned by a
    /// removed message, with ties broken by insertion order. Snapshots whose
    /// `message_id` is not part of the transcript at all are treated as
    /// removed-span leftovers: they are pruned but never restored. The caller
    /// restores [`RewindPlan::restore_snapshot`] (when present) and then calls
    /// [`SqliteRepository::apply_rewind`].
    pub fn plan_rewind_to_message(
        &self,
        session_id: Uuid,
        message_id: Uuid,
    ) -> Result<RewindPlan, HistoryError> {
        let connection = self.lock()?;
        ensure_session_exists(&connection, session_id)?;
        let messages = load_messages_on(&connection, session_id)?;
        let turn = locate_turn(&messages, message_id).ok_or(HistoryError::MessageNotInSession {
            session_id,
            message_id,
        })?;
        let removed_message_ids: Vec<Uuid> = messages[turn.start..]
            .iter()
            .map(|message| message.id)
            .collect();
        let index_by_id: HashMap<Uuid, usize> = messages
            .iter()
            .enumerate()
            .map(|(index, message)| (message.id, index))
            .collect();
        let snapshots = load_snapshots_oldest_first_on(&connection, session_id)?;

        let mut removed_snapshots = Vec::new();
        let mut restore_snapshot: Option<SnapshotRecord> = None;
        let mut restore_index: Option<usize> = None;
        for snapshot in snapshots {
            let index = index_by_id.get(&snapshot.message_id).copied();
            let removed = match index {
                Some(index) => index >= turn.start,
                None => true,
            };
            if !removed {
                continue;
            }
            if let Some(index) = index {
                if restore_index.is_none_or(|current| index < current) {
                    restore_index = Some(index);
                    restore_snapshot = Some(snapshot.clone());
                }
            }
            removed_snapshots.push(snapshot.id);
        }
        Ok(RewindPlan {
            session_id,
            turn,
            removed_message_ids,
            removed_snapshots,
            restore_snapshot,
        })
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
        let transaction = connection.transaction()?;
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

        for snapshot_id in &plan.removed_snapshots {
            transaction.execute(
                "DELETE FROM snapshots WHERE id = ?1 AND session_id = ?2",
                params![snapshot_id.to_string(), plan.session_id.to_string()],
            )?;
        }
        for message_id in &plan.removed_message_ids {
            transaction.execute(
                "DELETE FROM messages WHERE id = ?1 AND session_id = ?2",
                params![message_id.to_string(), plan.session_id.to_string()],
            )?;
        }
        let updated_at = now_millis().max(session.updated_at.saturating_add(1));
        transaction.execute(
            "UPDATE sessions SET updated_at = ?1 WHERE id = ?2",
            params![updated_at, plan.session_id.to_string()],
        )?;
        transaction.commit()?;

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
    fn seed_two_turns(repo: &SqliteRepository, session_id: Uuid) -> Vec<Message> {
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
                    truncated: false,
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
        let all = vec![u1, a1, tool1, u2, a2];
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
