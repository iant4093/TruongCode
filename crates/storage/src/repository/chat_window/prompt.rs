//! Commit one reviewed prompt before handing any context to a model.
use super::{revision, select_session, SessionRecord, SqliteRepository, StorageError};
use crate::repository::{append_message_row, goals, SessionGoal};
use opencode_core::{Message, MessagePart, Role};
use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

mod child;

fn primary(db: &Connection, expected: &SessionRecord) -> Result<bool, StorageError> {
    matches_primary(db, expected, false)
}

fn matches_primary(
    db: &Connection,
    expected: &SessionRecord,
    allow_rename: bool,
) -> Result<bool, StorageError> {
    let Some(mut current) = select_session(db, expected.id)? else {
        return Ok(false);
    };
    if allow_rename {
        // A detached title suggestion can finish while the next prompt
        // starts. Only ignore presentation metadata in this comparison.
        // Never write the caller's stale title back to storage.
        current.title.clone_from(&expected.title);
        current.updated_at = expected.updated_at;
    }
    if expected.parent_id.is_some() || &current != expected {
        return Ok(false);
    }
    Ok(db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM session_archives WHERE session_id=?1 AND archived=1)",
        [expected.id.to_string()],
        |row| row.get(0),
    )?)
}

// The runner places at most one text part before all files. Recheck the
// native envelope before taking the SQLite writer. The selected model's
// additional restrictions are enforced by the caller.
fn valid_submission(parts: &[MessagePart]) -> bool {
    use opencode_core::{document, image, recording};
    let files = match parts {
        [MessagePart::Text { text }] => return !text.trim().is_empty(),
        [MessagePart::Text { .. }, files @ ..] => files,
        files => files,
    };
    if files.is_empty() || files.len() > document::MAX_MESSAGE_ATTACHMENTS {
        return false;
    }
    let mut images = 0;
    let mut image_bytes = 0;
    let mut recordings = 0;
    let mut total = 0;
    for part in files {
        total += match part {
            MessagePart::Image {
                media_type, data, ..
            } => {
                images += 1;
                if images > document::MAX_MESSAGE_IMAGES
                    || data.len() > document::MAX_MESSAGE_IMAGE_BYTES.div_ceil(3) * 4
                {
                    return false;
                }
                let Ok(bytes) = image::decode_base64(data) else {
                    return false;
                };
                image_bytes += bytes.len();
                if bytes.len() > document::MAX_MESSAGE_IMAGE_BYTES
                    || image_bytes > document::MAX_MESSAGE_TOTAL_IMAGE_BYTES
                    || image::image_mime_for_bytes(&bytes) != Some(media_type.as_str())
                {
                    return false;
                }
                bytes.len()
            }
            MessagePart::Document {
                media_type, data, ..
            } => {
                let Ok(size) = document::validate_document_payload(media_type, data) else {
                    return false;
                };
                size
            }
            MessagePart::Recording {
                media_type, data, ..
            } => {
                recordings += 1;
                if recordings > recording::MAX_MESSAGE_RECORDINGS {
                    return false;
                }
                let Ok(size) = recording::validate_recording_payload(media_type, data) else {
                    return false;
                };
                size
            }
            _ => return false,
        };
        if total > document::MAX_MESSAGE_TOTAL_ATTACHMENT_BYTES {
            return false;
        }
    }
    true
}

// Reject silent trigger skips and substitutions before consuming the
// review. Compare ordered stored bytes one part at a time.
fn prompt_written(db: &Connection, message: &Message, seq: i64) -> Result<bool, StorageError> {
    let id = message.id.to_string();
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM messages WHERE id=?1 AND session_id=?2
                    AND seq=?3 AND role='user' AND created_at=?4)
            AND NOT EXISTS(SELECT 1 FROM chat_window_reviews WHERE session_id=?2)",
        rusqlite::params![id, message.session_id.to_string(), seq, message.created_at],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(false);
    }
    let mut query = db.prepare_cached(
        "SELECT seq, kind, payload_json FROM message_parts WHERE message_id=?1 ORDER BY seq",
    )?;
    let mut rows = query.query([&id])?;
    for (i, part) in (0_i64..).zip(&message.parts) {
        let Some(row) = rows.next()? else {
            return Ok(false);
        };
        if row.get::<_, i64>(0)? != i
            || row.get_ref(1)?.as_str().ok() != Some(part.kind())
            || row.get_ref(2)?.as_str().ok() != Some(serde_json::to_string(part)?.as_str())
        {
            return Ok(false);
        }
    }
    Ok(rows.next()?.is_none())
}

impl SqliteRepository {
    /// Bind a proposed send to the exact primary conversation, without
    /// reading any of its messages into the proposing chat. An existing
    /// review from another window can share this revision until a write.
    pub fn review_prompt(&self, expected: &SessionRecord) -> Result<Option<Uuid>, StorageError> {
        self.review_primary_prompt(expected, false)
    }

    /// Reserve an ordinary foreground send for this primary and its
    /// exact stored agent (None when no sidecar exists). A background
    /// title update does not change the model-visible conversation.
    pub fn review_submission(
        &self,
        expected: &SessionRecord,
        agent: Option<&str>,
    ) -> Result<Option<Uuid>, StorageError> {
        let mut db = self.lock()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(None);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !matches_primary(&tx, expected, true)?
            || crate::session_agents::get_agent(&tx, expected.id)?.as_deref() != agent
        {
            return Ok(None);
        }
        let stamp = revision::review(&tx, expected.id)?;
        tx.commit()?;
        Ok(stamp)
    }

    /// Bind an initial send only while a newly created chat is still empty.
    /// A named chat is eligible. Hidden and non-text messages count as history.
    pub fn review_empty_prompt(
        &self,
        expected: &SessionRecord,
    ) -> Result<Option<Uuid>, StorageError> {
        self.review_primary_prompt(expected, true)
    }

    /// Release an unused first-goal review. Only an unchanged, untitled
    /// primary created for the review is eligible. Recheck its exact stamp
    /// and every relationship under the same writer as the deletion.
    pub fn discard_empty_goal_review(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
    ) -> Result<bool, StorageError> {
        if !expected.title.is_empty() || expected.parent_id.is_some() {
            return Ok(false);
        }
        let mut db = self.lock()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(false);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !primary(&tx, expected)? || revision::current(&tx, expected.id)? != Some(stamp) {
            return Ok(false);
        }
        let deleted=tx.execute(
            "DELETE FROM sessions WHERE id=?1
                AND NOT EXISTS(SELECT 1 FROM sessions WHERE parent_id=?1)
                AND NOT EXISTS(SELECT 1 FROM messages WHERE session_id=?1)
                AND NOT EXISTS(SELECT 1 FROM session_goals WHERE session_id=?1)
                AND NOT EXISTS(SELECT 1 FROM session_fork_origins WHERE session_id=?1 OR source_session_id=?1)",
            [expected.id.to_string()],
        )?;
        tx.commit()?;
        Ok(deleted == 1)
    }

    fn review_primary_prompt(
        &self,
        expected: &SessionRecord,
        require_empty: bool,
    ) -> Result<Option<Uuid>, StorageError> {
        let mut db = self.lock()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(None);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !primary(&tx, expected)?
            || (require_empty
                && !tx.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM messages WHERE session_id=?1)",
                    [expected.id.to_string()],
                    |row| row.get::<_, bool>(0),
                )?)
        {
            return Ok(None);
        }
        let stamp = revision::review(&tx, expected.id)?;
        tx.commit()?;
        Ok(stamp)
    }

    /// Append a single new text prompt while its review still matches.
    /// Unlike a separate check followed by save_message, no other SQLite
    /// connection can insert a turn between validation and persistence.
    /// The append itself consumes the revision, including copies held by
    /// other clients. A false return leaves the conversation untouched.
    pub fn append_reviewed_prompt(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
        message: &Message,
    ) -> Result<bool, StorageError> {
        self.append_checked_prompt(expected, stamp, message, None)
    }

    /// Append a reviewed user turn, optionally with native attachments.
    /// Commit a [Self::review_submission] stamp. Only the chat title and
    /// its timestamp may differ. Explicit handoffs and goal approvals use
    /// the stricter text-only operations, including their title check.
    pub fn append_reviewed_submission(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
        message: &Message,
    ) -> Result<bool, StorageError> {
        if message.session_id != expected.id
            || message.role != Role::User
            || !valid_submission(&message.parts)
        {
            return Ok(false);
        }
        self.commit_prompt(expected, stamp, message, None, Origin::Submission)
    }

    /// Start or replace a goal and append its exact user-authored objective
    /// in one commit. A stale goal, prompt review or primary chat changes
    /// neither the transcript nor the saved goal.
    pub fn append_goal_prompt(
        &self,
        owner: &SessionRecord,
        reviewed: Uuid,
        expected_goal: Option<Uuid>,
        next: &SessionGoal,
        message: &Message,
    ) -> Result<bool, StorageError> {
        self.append_checked_prompt(owner, reviewed, message, Some((expected_goal, next)))
    }

    fn append_checked_prompt(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
        message: &Message,
        goal: Option<(Option<Uuid>, &SessionGoal)>,
    ) -> Result<bool, StorageError> {
        let [MessagePart::Text { text }] = message.parts.as_slice() else {
            return Ok(false);
        };
        if message.session_id != expected.id
            || message.role != Role::User
            || text.trim().is_empty()
            || goal.is_some_and(|(_, next)| &next.objective != text)
        {
            return Ok(false);
        }
        self.commit_prompt(expected, stamp, message, goal, Origin::Exact)
    }

    fn commit_prompt(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
        message: &Message,
        goal: Option<(Option<Uuid>, &SessionGoal)>,
        origin: Origin,
    ) -> Result<bool, StorageError> {
        let allow_rename = !matches!(origin, Origin::Exact);
        let mut db = self.lock()?;
        if db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(false);
        }
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !matches_primary(&tx, expected, allow_rename)?
            || revision::current(&tx, expected.id)? != Some(stamp)
        {
            return Ok(false);
        }
        if let Some((previous, next)) = goal {
            if !goals::exchange(&tx, expected, previous, Some(next))? {
                return Ok(false);
            }
        }
        let seq = append_message_row(&tx, message)?;
        if let Some((_, next)) = goal {
            goals::link_prompt(&tx, expected.id, &message.id.to_string(), &next.objective)?;
        }
        if matches!(origin, Origin::Interactive) {
            recall::record(&tx, expected, message, seq)?;
        }
        if !prompt_written(&tx, message, seq)? {
            return Err(StorageError::InvalidData {
                column: "reviewed_prompt",
                value: "incomplete write".into(),
            });
        }
        tx.commit()?;
        Ok(true)
    }
}

mod recall;

enum Origin {
    Exact,
    Submission,
    Interactive,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    fn prompt(id: Uuid) -> Message {
        Message::text(id, Role::User, "approved", 22)
    }

    #[test]
    fn first_goal_cleanup_only_releases_the_unchanged_empty_primary_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let review = || {
            let row = repo
                .create_session(&NewSession::new("/work", "model"))
                .unwrap();
            let stamp = repo.review_empty_prompt(&row).unwrap().unwrap();
            (row, stamp)
        };
        for change in [
            "unmodified",
            "agent",
            "child",
            "title",
            "message",
            "archived",
        ] {
            let (row, stamp) = review();
            assert!(!repo
                .discard_empty_goal_review(&row, Uuid::new_v4())
                .unwrap());
            match change {
                "agent" => {
                    other.set_session_agent(row.id, Some("coach")).unwrap();
                    other.set_session_agent(row.id, None).unwrap();
                }
                "child" => {
                    other
                        .create_session(&NewSession::new("/work", "model").with_parent_id(row.id))
                        .unwrap();
                }
                "title" => {
                    other.update_session_title(row.id, "Keep this").unwrap();
                }
                "message" => {
                    other.append_message(&prompt(row.id)).unwrap();
                }
                "archived" => {
                    other.set_session_archived(row.id, true).unwrap();
                }
                _ => {}
            }
            assert_eq!(
                repo.discard_empty_goal_review(&row, stamp).unwrap(),
                change == "unmodified"
            );
            assert!(!repo.discard_empty_goal_review(&row, stamp).unwrap());
            assert_eq!(
                other.get_session(row.id).unwrap().is_none(),
                change == "unmodified"
            );
        }
    }

    #[test]
    fn empty_prompt_accepts_named_chats_and_rejects_intervening_nontext_messages() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = repo
            .create_session(&NewSession::new("/work", "model").with_title("Named"))
            .unwrap();
        let stamp = repo.review_empty_prompt(&row).unwrap().unwrap();
        let hidden = Message::new(
            row.id,
            Role::Assistant,
            vec![MessagePart::reasoning("private", None)],
            row.created_at,
        );
        other.append_message(&hidden).unwrap();
        let current = other.get_session(row.id).unwrap().unwrap();
        assert_eq!(repo.review_empty_prompt(&current).unwrap(), None);
        assert!(!repo
            .append_reviewed_prompt(&current, stamp, &prompt(row.id))
            .unwrap());
        assert!(repo.review_prompt(&current).unwrap().is_some());
        assert_eq!(repo.load_messages(row.id).unwrap(), vec![hidden]);
    }

    #[test]
    fn reviewed_prompt_consumed_once_across_connections_without_partial_saves() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = repo
            .create_session(&NewSession::new("/work", "model"))
            .unwrap();
        let child = repo
            .create_session(&NewSession::new("/work", "model").with_parent_id(row.id))
            .unwrap();
        assert!(repo.review_prompt(&child).unwrap().is_none());
        let stamp = repo.review_prompt(&row).unwrap().unwrap();
        let window = other
            .review_chat_window(row.id, "/work", row.created_at)
            .unwrap()
            .unwrap();
        assert_eq!(window.revision, Some(stamp));
        for invalid in [
            Message::text(row.id, Role::Assistant, "not a user", 1),
            Message::text(row.id, Role::User, "  ", 1),
            Message::new(
                row.id,
                Role::User,
                vec![
                    MessagePart::Text { text: "a".into() },
                    MessagePart::Text { text: "b".into() },
                ],
                1,
            ),
            prompt(child.id),
        ] {
            assert!(!other.append_reviewed_prompt(&row, stamp, &invalid).unwrap());
        }
        assert!(repo.load_messages(row.id).unwrap().is_empty());
        let first = prompt(row.id);
        assert!(other.append_reviewed_prompt(&row, stamp, &first).unwrap());
        assert!(!repo
            .append_reviewed_prompt(&row, stamp, &prompt(row.id))
            .unwrap());
        let fresh = repo.review_prompt(&row).unwrap().unwrap();
        assert_ne!(fresh, stamp);
        assert!(repo.append_reviewed_prompt(&row, fresh, &first).is_err());
        assert!(repo.chat_window_review_matches(row.id, fresh).unwrap());
        assert_eq!(repo.load_messages(row.id).unwrap().len(), 1);
    }

    #[test]
    fn reviewed_prompt_rechecks_the_owner_history_route_and_working_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let repo = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        for change in [
            "history",
            "agent",
            "effort",
            "directory",
            "archive",
            "rename",
            "remove",
        ] {
            let row = repo
                .create_session(&NewSession::new("/work", "model"))
                .unwrap();
            let id = row.id;
            let mut message = Message::text(id, Role::Assistant, "original", 42);
            repo.append_message(&message).unwrap();
            let stamp = repo.review_prompt(&row).unwrap().unwrap();
            match change {
                "history" => {
                    message.parts = vec![MessagePart::Text {
                        text: "changed".into(),
                    }];
                    other.save_message(&message).unwrap();
                }
                "agent" => {
                    other.set_session_agent(id, Some("helper")).unwrap();
                    other.set_session_agent(id, None).unwrap();
                }
                "effort" => other
                    .set_session_effort(&row, "build", "model", None)
                    .unwrap(),
                "directory" => assert!(other.set_manual_directory(id, "/work", "src").unwrap()),
                "archive" => {
                    other.set_session_archived(id, true).unwrap();
                    assert!(repo.review_prompt(&row).unwrap().is_none());
                    other.set_session_archived(id, false).unwrap();
                }
                "rename" => {
                    other.update_session_title(id, "later").unwrap();
                }
                _ => assert!(other.delete_session(id).unwrap()),
            }
            assert!(
                !repo
                    .append_reviewed_prompt(&row, stamp, &prompt(id))
                    .unwrap(),
                "{change}"
            );
            assert!(
                repo.load_messages(id)
                    .unwrap()
                    .iter()
                    .all(|m| m.role != Role::User),
                "{change}"
            );
        }
    }

    fn media() -> Vec<MessagePart> {
        use opencode_core::encode_base64;
        let mut audio = vec![0; 43];
        audio[..8].copy_from_slice(b"fLaC\x80\0\0\x22");
        vec![
            MessagePart::image(
                "image/png",
                encode_base64(b"\x89PNG\r\n\x1a\n"),
                Some("a.png".into()),
            ),
            MessagePart::document(
                "application/pdf",
                encode_base64(b"%PDF-1.7\nbody\n%%EOF"),
                None,
            ),
            MessagePart::recording(
                "audio/flac",
                encode_base64(&audio),
                Some("voice.flac".into()),
            ),
        ]
    }

    #[test]
    fn reviewed_submissions_commit_exact_text_and_media_or_files_alone_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = db.create_session(&NewSession::new("/work", "m")).unwrap();
        let mut expected = Vec::new();
        let mut mixed = media();
        mixed.insert(0, MessagePart::text("review these"));
        for parts in [media(), mixed, vec![MessagePart::text("next")]] {
            let current = db.get_session(row.id).unwrap().unwrap();
            let stamp = db.review_prompt(&current).unwrap().unwrap();
            let message = Message::new(row.id, Role::User, parts, 303);
            if message.parts.len() > 1 {
                assert!(!db
                    .append_reviewed_prompt(&current, stamp, &message)
                    .unwrap());
            }
            assert!(other
                .append_reviewed_submission(&current, stamp, &message)
                .unwrap());
            assert!(!db
                .append_reviewed_submission(&current, stamp, &prompt(row.id))
                .unwrap());
            expected.push(message);
            assert_eq!(db.load_messages(row.id).unwrap(), expected);
        }
    }

    #[test]
    fn ordinary_submission_preserves_title_changes_before_and_after_the_review() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = db.create_session(&NewSession::new("/work", "m")).unwrap();
        other.update_session_title(row.id, "Generated").unwrap();
        assert!(db.review_prompt(&row).unwrap().is_none());
        assert!(db
            .review_submission(&row, Some("helper"))
            .unwrap()
            .is_none());
        let stamp = db.review_submission(&row, None).unwrap().unwrap();
        other.update_session_title(row.id, "My title").unwrap();
        let sent = prompt(row.id);
        assert!(!db.append_reviewed_prompt(&row, stamp, &sent).unwrap());
        assert!(db.append_reviewed_submission(&row, stamp, &sent).unwrap());
        assert_eq!(other.load_messages(row.id).unwrap(), [sent]);
        assert_eq!(
            other.get_session(row.id).unwrap().unwrap().title,
            "My title"
        );
    }

    #[test]
    fn title_edits_never_override_agent_identity_route_or_transcript_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = db.create_session(&NewSession::new("/work", "m")).unwrap();
        let id = row.id;
        other.set_session_agent(id, Some("helper")).unwrap();
        assert!(db.review_submission(&row, None).unwrap().is_none());
        assert!(db.review_submission(&row, Some("other")).unwrap().is_none());
        for change in ["agent", "mode", "messages"] {
            let stamp = db.review_submission(&row, Some("helper")).unwrap().unwrap();
            other.update_session_title(id, change).unwrap();
            match change {
                "agent" => {
                    other.set_session_agent(id, None).unwrap();
                    other.set_session_agent(id, Some("helper")).unwrap();
                }
                "mode" => {
                    other
                        .update_session_mode(id, opencode_core::AgentMode::Plan)
                        .unwrap();
                    assert!(db
                        .review_submission(&row, Some("helper"))
                        .unwrap()
                        .is_none());
                    other.update_session_mode(id, row.mode).unwrap();
                }
                _ => {
                    other
                        .save_message(&Message::text(id, Role::Assistant, "reply", 23))
                        .unwrap();
                }
            };
            assert!(!db
                .append_reviewed_submission(&row, stamp, &prompt(id))
                .unwrap());
        }
        assert!(other
            .load_messages(id)
            .unwrap()
            .iter()
            .all(|m| m.role != Role::User));
    }

    #[test]
    fn malformed_submissions_cannot_consume_an_existing_primary_review() {
        let dir = tempfile::tempdir().unwrap();
        let db = SqliteRepository::open(dir.path().join("review.db")).unwrap();
        let row = db.create_session(&NewSession::new("/work", "m")).unwrap();
        let stamp = db.review_prompt(&row).unwrap().unwrap();
        let files = media();
        for invalid in [
            vec![],
            vec![MessagePart::text("   ")],
            vec![MessagePart::text("a"), MessagePart::text("b")],
            vec![files[0].clone(), MessagePart::text("trailing")],
            vec![MessagePart::reasoning("private", None)],
            vec![MessagePart::document("application/pdf", "eA==", None)],
            vec![MessagePart::image("image/png", "eA==", None)],
            vec![MessagePart::image("image/png", "%%%", None)],
            vec![MessagePart::recording("audio/flac", "eA==", None)],
            vec![files[0].clone(); opencode_core::document::MAX_MESSAGE_IMAGES + 1],
            vec![files[1].clone(); opencode_core::document::MAX_MESSAGE_ATTACHMENTS + 1],
            vec![files[2].clone(); opencode_core::recording::MAX_MESSAGE_RECORDINGS + 1],
        ] {
            let msg = Message::new(row.id, Role::User, invalid, 30);
            assert!(
                !db.append_reviewed_submission(&row, stamp, &msg).unwrap(),
                "{:?}",
                msg.parts
            );
        }
        for msg in [
            Message::new(row.id, Role::Assistant, media(), 31),
            Message::new(Uuid::new_v4(), Role::User, media(), 32),
        ] {
            assert!(!db.append_reviewed_submission(&row, stamp, &msg).unwrap());
        }
        assert_eq!(db.review_prompt(&row).unwrap(), Some(stamp));
        assert!(db.load_messages(row.id).unwrap().is_empty());
    }

    #[test]
    fn ignored_or_substituted_file_parts_roll_back_the_whole_reviewed_turn() {
        for trigger in [
            "BEFORE INSERT ON message_parts WHEN NEW.seq=1 BEGIN SELECT RAISE(IGNORE); END;",
            "AFTER INSERT ON message_parts WHEN NEW.seq=1 BEGIN UPDATE message_parts SET payload_json='{}' WHERE id=NEW.id; END;",
        ] {
            let dir=tempfile::tempdir().unwrap();
            let db=SqliteRepository::open(dir.path().join("review.db")).unwrap();
            let row=db.create_session(&NewSession::new("/work","m")).unwrap();
            let stamp=db.review_prompt(&row).unwrap().unwrap();
            let msg=Message::new(row.id,Role::User,media(),32);
            db.lock().unwrap().execute_batch(&format!("CREATE TEMP TRIGGER incomplete {trigger}")).unwrap();
            assert!(matches!(db.append_reviewed_submission(&row,stamp,&msg),Err(StorageError::InvalidData{column:"reviewed_prompt",..})));
            assert_eq!(db.review_prompt(&row).unwrap(),Some(stamp));
            assert!(db.load_messages(row.id).unwrap().is_empty());
            db.lock().unwrap().execute_batch("DROP TRIGGER incomplete").unwrap();
            assert!(db.append_reviewed_submission(&row,stamp,&msg).unwrap());
            assert_eq!(db.load_messages(row.id).unwrap(),vec![msg]);
        }
    }

    #[test]
    fn another_window_can_invalidate_or_win_a_reviewed_media_send() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = db.create_session(&NewSession::new("/work", "m")).unwrap();
        let stamp = db.review_prompt(&row).unwrap().unwrap();
        other.set_session_archived(row.id, true).unwrap();
        other.set_session_archived(row.id, false).unwrap();
        let prompt = Message::new(row.id, Role::User, media(), 35);
        assert!(!db.append_reviewed_submission(&row, stamp, &prompt).unwrap());
        let row = db.get_session(row.id).unwrap().unwrap();
        let fresh = db.review_prompt(&row).unwrap().unwrap();
        let second = Message::new(row.id, Role::User, media(), 36);
        let gate = std::sync::Barrier::new(2);
        let first_won = std::thread::scope(|s| {
            let first = s.spawn(|| {
                gate.wait();
                db.append_reviewed_submission(&row, fresh, &prompt).unwrap()
            });
            gate.wait();
            let later = other
                .append_reviewed_submission(&row, fresh, &second)
                .unwrap();
            let earlier = first.join().unwrap();
            assert_ne!(earlier, later);
            earlier
        });
        assert_eq!(
            db.load_messages(row.id).unwrap(),
            vec![if first_won { prompt } else { second }]
        );
    }
}
