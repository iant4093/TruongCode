//! A narrow, text-only view of recent chat activity. Never load media,
//! reasoning, tools, system records or provider replay into a second window.

mod prompt;
pub(super) mod revision;
use opencode_core::{MessagePart, Role};
use serde::Serialize;
use uuid::Uuid;

use super::{
    parse_role, parse_uuid, select_session, SessionRecord, SqliteRepository, StorageError,
};

const ROWS: usize = 160;
const PER_MESSAGE: usize = 64 * 1024;
const TOTAL: usize = 1024 * 1024;
const MAX_PARTS: usize = 128;
const MAX_SERIALIZED_PART: usize = 2 * 1024 * 1024;

/// Renderable user or assistant text, with no nested message payload.
#[derive(Clone, Serialize)]
pub struct ChatWindowMessage {
    /// Stored message ID or the currently streaming assistant ID.
    pub id: Uuid,
    /// Only user and assistant text is eligible.
    pub role: Role,
    /// Plain UTF-8. Can include code and user-entered content.
    pub text: String,
    /// Some of this message did not fit.
    pub clipped: bool,
}

impl ChatWindowMessage {
    /// Begin a bounded live assistant response.
    pub fn streaming(id: Uuid) -> Self {
        Self {
            id,
            role: Role::Assistant,
            text: String::new(),
            clipped: false,
        }
    }

    /// Append a stream fragment without splitting a UTF-8 character.
    pub fn append(&mut self, delta: &str) {
        self.append_bounded(delta, PER_MESSAGE);
    }

    fn append_bounded(&mut self, delta: &str, maximum: usize) {
        if self.clipped {
            return;
        }
        let limit = maximum.saturating_sub(self.text.len()).min(delta.len());
        self.text
            .push_str(&delta[..delta.floor_char_boundary(limit)]);
        self.clipped = limit < delta.len();
    }
}

/// A verified primary session and its most recent visible messages.
pub struct ChatWindowHistory {
    /// Record checked in the same transaction as the text.
    pub session: SessionRecord,
    /// Oldest first. No attachment or tool payloads.
    pub messages: Vec<ChatWindowMessage>,
    /// Older messages have been omitted.
    pub truncated: bool,
    /// Native-only validity marker. Absent on read-only projections.
    pub revision: Option<Uuid>,
}

impl ChatWindowHistory {
    /// Include an in-flight assistant response once. A completed database
    /// message wins over late stream fragments for the same message ID.
    pub fn include_stream(&mut self, row: ChatWindowMessage) {
        if row.role != Role::Assistant
            || row.text.is_empty()
            || row.text.len() > PER_MESSAGE
            || self.messages.iter().any(|m| m.id == row.id)
        {
            return;
        }
        let mut size = self.messages.iter().map(|m| m.text.len()).sum::<usize>() + row.text.len();
        let mut remove = 0;
        while self.messages.len() - remove >= ROWS || size > TOTAL {
            size -= self.messages[remove].text.len();
            remove += 1;
        }
        if remove > 0 {
            self.messages.drain(..remove);
            self.truncated = true;
        }
        self.messages.push(row);
    }
}

#[derive(Copy, Clone, PartialEq)]
enum Projection {
    Window,
    Review,
    SideQuestion,
    Selected { message: Uuid, during_turn: bool },
    Transcript,
}

impl SqliteRepository {
    /// Text from the explicitly selected saved session (including archived
    /// and child rows). A generic marker preserves otherwise empty user turns
    /// with attachments. A transcript may exceed the window's tail
    /// and per-message caps. Consumers must reject a truncated or clipped
    /// result instead of saving a partial document.
    pub fn session_transcript(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
    ) -> Result<Option<ChatWindowHistory>, StorageError> {
        self.window_projection(id, workspace, created_at, Projection::Transcript)
    }

    /// Look up a single unarchived primary chat only while its project and
    /// creation timestamp still match. The query reads the newest rows first,
    /// so even very long chats do not require a full history load.
    pub fn chat_window_history(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
    ) -> Result<Option<ChatWindowHistory>, StorageError> {
        self.window_projection(id, workspace, created_at, Projection::Window)
    }

    /// Read the same bounded history as a reader, marking this exact
    /// transaction for revalidation before the user can submit a turn.
    pub fn review_chat_window(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
    ) -> Result<Option<ChatWindowHistory>, StorageError> {
        self.window_projection(id, workspace, created_at, Projection::Review)
    }

    /// Review a one-shot, optional context excerpt. Do not expose rows from
    /// before the most recent compaction or fragments of clipped messages.
    /// The revision still covers the entire chat, including hidden parts.
    pub fn review_side_question(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
    ) -> Result<Option<ChatWindowHistory>, StorageError> {
        self.window_projection(id, workspace, created_at, Projection::SideQuestion)
    }

    /// Resolve an explicit selection by ID in the same transaction as the
    /// owner, compaction boundary and revision. Never substitute the recent
    /// tail for missing text or join across hidden parts of a message.
    pub fn review_side_selection(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
        message: Uuid,
        during_turn: bool,
    ) -> Result<Option<ChatWindowHistory>, StorageError> {
        self.window_projection(
            id,
            workspace,
            created_at,
            Projection::Selected {
                message,
                during_turn,
            },
        )
    }

    fn window_projection(
        &self,
        id: Uuid,
        workspace: &str,
        created_at: i64,
        projection: Projection,
    ) -> Result<Option<ChatWindowHistory>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let Some(session) = select_session(&tx, id)? else {
            return Ok(None);
        };
        let transcript = projection == Projection::Transcript;
        let rows_limit = if transcript { 10_000 } else { ROWS };
        let message_limit = if transcript { TOTAL } else { PER_MESSAGE };
        if session.workspace_path != workspace || session.created_at != created_at {
            return Ok(None);
        }
        if !transcript && (session.parent_id.is_some()
            || (tx.table_exists(None, "session_archives")? && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
                [id.to_string()], |row| row.get::<_,bool>(0)
            )?)) {
            return Ok(None);
        }
        let side = matches!(
            projection,
            Projection::SideQuestion | Projection::Selected { .. }
        );
        let boundary: Option<i64> = if side {
            tx.query_row(
                "SELECT max(m.seq) FROM messages m WHERE m.session_id=?1
                 AND EXISTS(SELECT 1 FROM message_parts p WHERE p.message_id=m.id AND p.kind='compaction')",
                [id.to_string()],
                |row| row.get(0),
            )?
        } else {
            None
        };
        let revision = if side || projection == Projection::Review {
            revision::review(&tx, id)?
        } else {
            None
        };
        let mut messages = Vec::new();
        let mut total = 0usize;
        let mut truncated = false;
        {
            let mut newest = tx.prepare_cached(if matches!(projection, Projection::Selected { .. }) {
                // A single complete text part has exact boundaries in both
                // views. Ignore a live assistant response beyond the most
                // recent user message, even when already partially saved.
                "SELECT m.id, m.role FROM messages m
                 WHERE m.session_id=?1 AND m.id=?2 AND (?3 IS NULL OR m.seq>?3)
                 AND m.role IN ('user','assistant')
                 AND (NOT ?4 OR m.seq <= (SELECT max(seq) FROM messages
                     WHERE session_id=?1 AND role='user'))
                 AND EXISTS(SELECT 1 FROM message_parts p WHERE p.message_id=m.id AND p.kind='text')"
            } else {
                "SELECT m.id, m.role FROM messages m WHERE m.session_id=?1
                 AND (?3 IS NULL OR m.seq>?3) AND m.role IN ('user','assistant')
                 AND EXISTS(SELECT 1 FROM message_parts p WHERE p.message_id=m.id
                     AND (p.kind='text' OR (?4 AND m.role='user' AND p.kind IN ('image','document','recording'))))
                 ORDER BY m.seq DESC LIMIT ?2"
            })?;
            let mut text = tx.prepare_cached(
                "SELECT payload_json FROM message_parts WHERE message_id=?1 AND kind='text'
                 ORDER BY seq LIMIT ?2",
            )?;
            let mut has_attachment = tx.prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM message_parts WHERE message_id=?1
                    AND kind IN ('image','document','recording'))",
            )?;
            let mut rows = match projection {
                Projection::Selected {
                    message,
                    during_turn,
                } => newest.query((id.to_string(), message.to_string(), boundary, during_turn))?,
                _ => newest.query((id.to_string(), rows_limit as i64 + 1, boundary, transcript))?,
            };
            let mut scanned = 0;
            while let Some(row) = rows.next()? {
                if scanned == rows_limit || total == TOTAL {
                    truncated = true;
                    break;
                }
                scanned += 1;
                let key: String = row.get(0)?;
                let role = parse_role(&row.get::<_, String>(1)?)?;
                if matches!(projection, Projection::Selected { .. })
                    && !eligible_selection(&tx, &key, role)?
                {
                    continue;
                }
                let mut message = ChatWindowMessage {
                    id: parse_uuid("messages.id", &key)?,
                    role,
                    text: String::new(),
                    clipped: false,
                };
                let mut parts = text.query((&key, MAX_PARTS as i64 + 1))?;
                let mut count = 0;
                while let Some(part) = parts.next()? {
                    let rusqlite::types::ValueRef::Text(raw) = part.get_ref(0)? else {
                        message.clipped = true;
                        break;
                    };
                    if count == MAX_PARTS || raw.len() > MAX_SERIALIZED_PART {
                        message.clipped = true;
                        break;
                    }
                    count += 1;
                    let MessagePart::Text { text } = serde_json::from_slice(raw)? else {
                        return Err(StorageError::InvalidData {
                            column: "message_parts.kind",
                            value: "text".to_owned(),
                        });
                    };
                    if !message.text.is_empty() && !text.is_empty() {
                        message.append_bounded("\n", message_limit);
                    }
                    message.append_bounded(&text, message_limit);
                    if message.clipped {
                        break;
                    }
                }
                // A saved reply should never lose its attachment-only prompt.
                // Select only the existence of a part. Keep names, bytes and
                // even the number of files out of the text projection.
                if transcript
                    && message.role == Role::User
                    && !message.clipped
                    && message.text.trim().is_empty()
                    && has_attachment.query_row([&key], |row| row.get::<_, bool>(0))?
                {
                    message.text = "[Attachment omitted]".to_owned();
                }
                if message.text.is_empty() && !message.clipped {
                    continue;
                }
                if total + message.text.len() > TOTAL {
                    truncated = true;
                    break;
                }
                total += message.text.len();
                if side && message.clipped {
                    truncated = true;
                    continue;
                }
                messages.push(message);
            }
        }
        tx.commit()?;
        messages.reverse();
        Ok(Some(ChatWindowHistory {
            session,
            messages,
            truncated,
            revision,
        }))
    }
}

/// Accept a single text part or a recorded assistant step ending with
/// one text part and its accounting metadata. Never fetch the payload of
/// a reasoning part to decide whether the visible text can be quoted.
fn eligible_selection(
    db: &rusqlite::Connection,
    key: &str,
    role: Role,
) -> Result<bool, StorageError> {
    let mut query = db.prepare_cached(
        "SELECT kind FROM message_parts WHERE message_id=?1 ORDER BY seq LIMIT ?2",
    )?;
    let mut rows = query.query((key, MAX_PARTS as i64 + 1))?;
    let mut count = 0;
    let mut text = false;
    let mut meta = false;
    while let Some(part) = rows.next()? {
        count += 1;
        if count > MAX_PARTS {
            return Ok(false);
        }
        match part.get_ref(0)?.as_str().ok() {
            Some("text") if !text => text = true,
            Some("step_meta") if role == Role::Assistant && text && !meta => meta = true,
            Some("reasoning") if role == Role::Assistant && !text => {}
            _ => return Ok(false),
        }
    }
    Ok(text && (count == 1 || meta))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::Message;

    #[test]
    fn only_saved_transcripts_preserve_attachment_only_prompts_without_loading_payloads() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let session = db.create_session(&NewSession::new("/p", "model")).unwrap();
        let attachment =
            MessagePart::recording("audio/wav", "private", Some("internal.wav".into()));
        let mut ids = Vec::new();
        for (role, parts) in [
            (Role::User, vec![attachment.clone()]),
            (Role::Assistant, vec![MessagePart::text("reply")]),
            (
                Role::User,
                vec![
                    MessagePart::image("image/png", "private", None),
                    attachment.clone(),
                    MessagePart::text(" \n "),
                ],
            ),
            (
                Role::User,
                vec![MessagePart::document("application/pdf", "private", None)],
            ),
            (
                Role::User,
                vec![attachment.clone(), MessagePart::text("question")],
            ),
            (Role::Assistant, vec![attachment.clone()]),
            (Role::Tool, vec![attachment]),
            (Role::User, vec![]),
        ] {
            let message = Message::new(session.id, role, parts, 1);
            db.append_message(&message).unwrap();
            ids.push(message.id);
        }
        // A broken media payload cannot be decoded, but is never needed
        // for an inert marker or a read-only window.
        db.lock().unwrap().execute(
            "UPDATE message_parts SET payload_json='not JSON' WHERE kind IN ('image','document','recording')",[]
        ).unwrap();
        assert!(db.load_messages(session.id).is_err());
        let saved = db
            .session_transcript(session.id, "/p", session.created_at)
            .unwrap()
            .unwrap();
        let rows = saved
            .messages
            .iter()
            .map(|m| (m.id, m.text.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [
                (ids[0], "[Attachment omitted]"),
                (ids[1], "reply"),
                (ids[2], "[Attachment omitted]"),
                (ids[3], "[Attachment omitted]"),
                (ids[4], "question")
            ]
        );
        for history in [
            db.chat_window_history(session.id, "/p", session.created_at),
            db.review_chat_window(session.id, "/p", session.created_at),
            db.review_side_question(session.id, "/p", session.created_at),
        ] {
            let history = history.unwrap().unwrap();
            assert!(history
                .messages
                .iter()
                .all(|m| !m.text.contains("omitted") && m.id != ids[0]));
            assert!(history.messages.iter().any(|m| m.text == "question"));
        }
    }

    #[test]
    fn transcript_is_a_scoped_text_projection_beyond_the_window_tail() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let root = db.create_session(&NewSession::new("/p", "model")).unwrap();
        let row = db
            .create_session(&NewSession::new("/p", "model").with_parent_id(root.id))
            .unwrap();
        let read = || {
            db.session_transcript(row.id, "/p", row.created_at)
                .unwrap()
                .unwrap()
        };
        let long = "a".repeat(PER_MESSAGE + 19);
        db.append_message(&Message::text(row.id, Role::User, long.clone(), 1))
            .unwrap();
        for i in 0..ROWS {
            db.append_message(&Message::text(row.id, Role::Assistant, i.to_string(), 2))
                .unwrap();
        }
        db.append_message(&Message::text(row.id, Role::System, "internal", 3))
            .unwrap();
        let transcript = read();
        assert!(transcript.revision.is_none() && !transcript.truncated);
        assert_eq!(transcript.messages.len(), ROWS + 1);
        assert_eq!(transcript.messages[0].text, long);
        assert!(transcript.messages.iter().all(|m| !m.clipped));
        assert!(db
            .session_transcript(row.id, "/other", row.created_at)
            .unwrap()
            .is_none());
        assert!(db
            .session_transcript(row.id, "/p", row.created_at + 1)
            .unwrap()
            .is_none());
        db.append_message(&Message::text(row.id, Role::User, "b".repeat(TOTAL + 1), 4))
            .unwrap();
        let over = read();
        assert!(over.truncated && over.messages[0].clipped);
    }

    #[test]
    fn selection_of_one_recorded_answer_never_loads_reasoning_or_joins_across_parts() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db.create_session(&NewSession::new("/p", "m")).unwrap();
        let id = row.id;
        let txt = || MessagePart::text("the answer");
        let hidden = || MessagePart::reasoning("not an answer", None);
        let meta = || MessagePart::step_meta("m", 1, 1, 0, 0, 0.01);
        for (eligible, role, parts) in [
            (true, Role::Assistant, vec![txt(), meta()]),
            (
                true,
                Role::Assistant,
                vec![hidden(), hidden(), txt(), meta()],
            ),
            (false, Role::Assistant, vec![txt(), meta(), txt()]),
            (false, Role::Assistant, vec![txt(), meta(), meta()]),
            (false, Role::Assistant, vec![meta(), txt()]),
            (false, Role::Assistant, vec![txt(), hidden(), meta()]),
            (
                false,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("call", "read", serde_json::json!({})),
                    txt(),
                    meta(),
                ],
            ),
            (false, Role::User, vec![txt(), meta()]),
        ] {
            let msg = Message::new(id, role, parts, 1);
            db.append_message(&msg).unwrap();
            let projected = db
                .review_side_selection(id, "/p", row.created_at, msg.id, false)
                .unwrap()
                .unwrap();
            assert_eq!(projected.messages.len(), usize::from(eligible));
            if eligible {
                assert_eq!(projected.messages[0].text, "the answer");
                assert_eq!(projected.messages[0].role, Role::Assistant);
            }
        }
    }

    #[test]
    fn selected_chat_excerpt_reads_one_old_complete_row_and_keeps_the_same_compaction_boundary() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db.create_session(&NewSession::new("/p", "m")).unwrap();
        let id = row.id;
        let other = db.create_session(&NewSession::new("/p", "m")).unwrap();
        let first = Message::text(id, Role::Assistant, "the original", 1);
        db.append_message(&first).unwrap();
        let select = |msg: &Message, running| {
            db.review_side_selection(id, "/p", row.created_at, msg.id, running)
                .unwrap()
                .unwrap()
        };
        assert!(select(&first, true).messages.is_empty());
        for i in 0..=ROWS {
            db.append_message(&Message::text(id, Role::User, format!("newer {i}"), 2))
                .unwrap();
        }
        assert!(db
            .review_side_question(id, "/p", row.created_at)
            .unwrap()
            .unwrap()
            .messages
            .iter()
            .all(|m| m.id != first.id));
        let old = select(&first, true);
        assert_eq!(old.messages.len(), 1);
        assert_eq!(old.messages[0].text, "the original");
        assert_eq!(old.messages[0].id, first.id);
        assert_eq!(old.revision, db.review_prompt(&row).unwrap());
        assert!(!old.truncated);
        let last = Message::text(id, Role::Assistant, "active", 3);
        db.append_message(&last).unwrap();
        assert!(select(&last, true).messages.is_empty());
        assert_eq!(select(&last, false).messages[0].text, "active");
        assert_ne!(select(&first, false).revision, old.revision);
        assert!(db
            .review_side_selection(id, "/other", row.created_at, first.id, false)
            .unwrap()
            .is_none());
        assert!(db
            .review_side_selection(id, "/p", row.created_at + 1, first.id, false)
            .unwrap()
            .is_none());
        for msg in [
            Message::text(other.id, Role::Assistant, "the original", 4),
            Message::new(
                id,
                Role::User,
                vec![MessagePart::text("earlier"), MessagePart::text("later")],
                4,
            ),
            Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::reasoning("hidden", None),
                    MessagePart::text("visible"),
                ],
                4,
            ),
            Message::new(
                id,
                Role::User,
                vec![
                    MessagePart::text("visible"),
                    MessagePart::recording("audio/wav", "private", None),
                ],
                4,
            ),
            Message::text(id, Role::User, "x".repeat(PER_MESSAGE + 1), 4),
            Message::text(id, Role::System, "the original", 4),
            Message::text(id, Role::Tool, "the original", 4),
            Message::new(
                id,
                Role::User,
                vec![MessagePart::compaction("hidden", first.id)],
                5,
            ),
        ] {
            db.append_message(&msg).unwrap();
            assert!(select(&msg, false).messages.is_empty());
        }
        assert!(select(&first, false).messages.is_empty());
        let after = Message::text(id, Role::User, "safe after", 6);
        db.append_message(&after).unwrap();
        assert_eq!(select(&after, false).messages[0].text, "safe after");
    }

    #[test]
    fn side_question_omits_pre_compaction_private_and_clipped_text_but_reviews_all_parts() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db.create_session(&NewSession::new("/p", "m")).unwrap();
        let id = row.id;
        let read = || db.review_side_question(id, "/p", row.created_at).unwrap();
        let old = Message::text(id, Role::User, "before", 1);
        db.append_message(&old).unwrap();
        assert_eq!(read().unwrap().messages[0].text, "before");
        db.append_message(&Message::new(
            id,
            Role::User,
            vec![
                MessagePart::text("mixed"),
                MessagePart::compaction("private", old.id),
            ],
            2,
        ))
        .unwrap();
        for role in [Role::Tool, Role::System] {
            db.append_message(&Message::text(id, role, "private", 3))
                .unwrap();
        }
        db.append_message(&Message::text(
            id,
            Role::User,
            "x".repeat(PER_MESSAGE + 1),
            4,
        ))
        .unwrap();
        db.append_message(&Message::new(
            id,
            Role::Assistant,
            vec![
                MessagePart::reasoning("private", None),
                MessagePart::text("shown"),
                MessagePart::tool_call("abc", "read", serde_json::json!({"input":"private"})),
            ],
            5,
        ))
        .unwrap();
        let history = read().unwrap();
        assert!(history.truncated);
        assert_eq!(history.messages.len(), 1);
        assert_eq!(history.messages[0].text, "shown");
        let revision = history.revision.unwrap();
        assert!(db.chat_window_review_matches(id, revision).unwrap());
        let ordinary = db
            .review_chat_window(id, "/p", row.created_at)
            .unwrap()
            .unwrap();
        assert_eq!(ordinary.messages[0].text, "before");
        assert!(ordinary.messages.iter().any(|message| message.clipped));
        db.append_message(&Message::text(id, Role::Tool, "hidden", 6))
            .unwrap();
        assert!(!db.chat_window_review_matches(id, revision).unwrap());
        db.set_session_archived(id, true).unwrap();
        assert!(read().is_none());
    }

    #[test]
    fn chat_window_filters_roles_private_parts_moved_workers_and_archives() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let primary = db.create_session(&NewSession::new("/p", "model")).unwrap();
        let worker = db
            .create_session(&NewSession::new("/p", "model").with_parent_id(primary.id))
            .unwrap();
        let read = || {
            db.chat_window_history(primary.id, "/p", primary.created_at)
                .unwrap()
        };
        for role in [Role::System, Role::Tool] {
            db.append_message(&Message::text(primary.id, role, "private", 1))
                .unwrap();
        }
        db.append_message(&Message::text(worker.id, Role::Assistant, "other chat", 1))
            .unwrap();
        db.append_message(&Message::text(primary.id, Role::User, "question", 1))
            .unwrap();
        let reply = Message::new(
            primary.id,
            Role::Assistant,
            vec![
                MessagePart::text("a"),
                MessagePart::reasoning("private", Some("signature".into())),
                MessagePart::tool_call("abc", "read", serde_json::json!({"input":"private"})),
                MessagePart::text("b"),
            ],
            2,
        );
        db.append_message(&reply).unwrap();
        db.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json='malformed' WHERE kind!='text'",
                [],
            )
            .unwrap();
        let mut history = read().unwrap();
        assert!(!history.truncated);
        let mut stale = ChatWindowMessage::streaming(reply.id);
        stale.append("late partial");
        history.include_stream(stale);
        assert_eq!(history.messages.len(), 2);
        assert_eq!(history.messages[0].text, "question");
        assert_eq!(history.messages[1].text, "a\nb");
        assert!(!serde_json::to_string(&history.messages)
            .unwrap()
            .contains("private"));
        assert!(db
            .chat_window_history(primary.id, "/p", primary.created_at + 1)
            .unwrap()
            .is_none());
        assert!(db
            .chat_window_history(worker.id, "/p", worker.created_at)
            .unwrap()
            .is_none());
        db.set_session_archived(primary.id, true).unwrap();
        assert!(read().is_none());
        db.set_session_archived(primary.id, false).unwrap();
        assert!(read().is_some());
        db.move_session_to_workspace(primary.id, "/other").unwrap();
        assert!(read().is_none());
    }

    #[test]
    fn chat_window_caps_total_rows_and_bytes_across_utf8_and_live_text() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let s = db.create_session(&NewSession::new("/p", "m")).unwrap();
        let read = || {
            db.chat_window_history(s.id, "/p", s.created_at)
                .unwrap()
                .unwrap()
        };
        for i in 0..=ROWS {
            db.append_message(&Message::text(s.id, Role::User, i.to_string(), 1))
                .unwrap();
        }
        let mut history = read();
        assert!(history.truncated);
        assert_eq!(history.messages.len(), ROWS);
        assert_eq!(history.messages[0].text, "1");
        let mut last = ChatWindowMessage::streaming(Uuid::new_v4());
        last.append(&"x".repeat(PER_MESSAGE - 1));
        last.append("🙂");
        last.append("y");
        assert!(last.clipped);
        assert_eq!(last.text.len(), PER_MESSAGE - 1);
        history.include_stream(last);
        assert_eq!(history.messages.len(), ROWS);
        assert_eq!(history.messages[0].text, "2");
        let long = "你".repeat(PER_MESSAGE / 3 + 2);
        for _ in 0..=TOTAL / PER_MESSAGE {
            db.append_message(&Message::text(s.id, Role::Assistant, &long, 1))
                .unwrap();
        }
        let mut history = read();
        assert!(history.truncated);
        assert!(history
            .messages
            .iter()
            .all(|m| m.clipped && m.text.len() == PER_MESSAGE - 1));
        assert_eq!(history.messages.len(), TOTAL / PER_MESSAGE);
        let mut live = ChatWindowMessage::streaming(Uuid::new_v4());
        live.append(&long);
        history.include_stream(live);
        assert_eq!(history.messages.len(), TOTAL / PER_MESSAGE);
        assert!(history.messages.iter().map(|m| m.text.len()).sum::<usize>() <= TOTAL);
    }
}
