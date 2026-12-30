//! A local Enter can name a saved part for keyboard recall. Never infer that
//! authority from a user role, matching text or a round-tripped transcript.
use super::{matches_primary, Origin, SessionRecord, SqliteRepository, StorageError};
use opencode_core::{Message, MessagePart, Role};
use rusqlite::{params, Connection};
use uuid::Uuid;

const LIMIT: i64 = 50;

fn eligible(text: &str) -> bool {
    text.len() <= 64 * 1024
        && !text.trim().is_empty()
        && text.split('\n').count() <= 1000
        && !text.trim_start().starts_with(['/', '!'])
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\t' | '\n'))
        && !opencode_core::agent::contains_background_result(text)
}

// Old clients replace message parts on edit, giving each a fresh UUID. Also
// invalidate on in-place edits (even if later reverted), added parts and
// moves. Title suggestions and subsequent conversation must keep the mark.
pub(super) fn record(
    db: &Connection,
    owner: &SessionRecord,
    message: &Message,
    seq: i64,
) -> Result<(), StorageError> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS interactive_prompts (
            session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            message_id TEXT PRIMARY KEY NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
            part_id TEXT NOT NULL UNIQUE REFERENCES message_parts(id) ON DELETE CASCADE,
            session_created INTEGER NOT NULL,
            prompt_created INTEGER NOT NULL,
            seq INTEGER NOT NULL,
            UNIQUE(session_id, seq)
         );
         CREATE TRIGGER IF NOT EXISTS interactive_prompt_owner
         AFTER UPDATE OF id,workspace_path,parent_id,created_at ON sessions
         WHEN NEW.id!=OLD.id OR NEW.workspace_path!=OLD.workspace_path
           OR NEW.parent_id IS NOT OLD.parent_id OR NEW.created_at!=OLD.created_at
         BEGIN DELETE FROM interactive_prompts WHERE session_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS interactive_prompt_message
         AFTER UPDATE ON messages
         BEGIN DELETE FROM interactive_prompts WHERE message_id=OLD.id; END;
         CREATE TRIGGER IF NOT EXISTS interactive_prompt_edit
         AFTER UPDATE ON message_parts
         BEGIN DELETE FROM interactive_prompts WHERE message_id IN (OLD.message_id,NEW.message_id); END;
         CREATE TRIGGER IF NOT EXISTS interactive_prompt_extra
         AFTER INSERT ON message_parts
         BEGIN DELETE FROM interactive_prompts WHERE message_id=NEW.message_id; END;",
    )?;
    let id = owner.id.to_string();
    let inserted = db.execute(
        "INSERT INTO interactive_prompts(session_id,message_id,part_id,session_created,prompt_created,seq)
         SELECT ?1,?2,id,?3,?4,?5 FROM message_parts WHERE message_id=?2 AND seq=0 AND kind='text'",
        params![id, message.id.to_string(), owner.created_at, message.created_at, seq],
    )?;
    if inserted != 1 {
        return Err(StorageError::InvalidData {
            column: "interactive_prompts",
            value: "missing saved prompt".into(),
        });
    }
    db.execute(
        "DELETE FROM interactive_prompts WHERE session_id=?1 AND seq <
            (SELECT seq FROM interactive_prompts WHERE session_id=?1 ORDER BY seq DESC LIMIT 1 OFFSET ?2)",
        params![id, LIMIT - 1],
    )?;
    Ok(())
}

// A different connection can create this private table on first use.
// A real schema query also refreshes SQLite's per-connection schema cache.
fn available(db: &Connection) -> Result<bool, StorageError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='interactive_prompts')",
        [],
        |row| row.get(0),
    )?)
}

impl SqliteRepository {
    /// Append one locally authored, explicitly submitted plain-text prompt.
    /// Callers must verify its editor provenance and exact outgoing text.
    /// Other turns, including external arguments, use [Self::append_reviewed_submission].
    pub fn append_reviewed_interactive_prompt(
        &self,
        expected: &SessionRecord,
        stamp: Uuid,
        message: &Message,
    ) -> Result<bool, StorageError> {
        if expected.workspace_path.trim().is_empty()
            || message.session_id != expected.id
            || message.id.is_nil()
            || message.role != Role::User
            || !matches!(message.parts.as_slice(), [MessagePart::Text { text }] if eligible(text))
        {
            return Ok(false);
        }
        self.commit_prompt(expected, stamp, message, None, Origin::Interactive)
    }

    /// Up to 50 (message ID, part ID, message timestamp) references, oldest
    /// first. Look these up in the displayed replay only. These metadata
    /// pointers alone never authorize recalling text into an editor.
    pub fn interactive_prompt_refs(
        &self,
        expected: &SessionRecord,
    ) -> Result<Vec<(Uuid, Uuid, i64)>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if !available(&tx)? || !matches_primary(&tx, expected, true)? {
            return Ok(Vec::new());
        }
        let mut stmt = tx.prepare(
            "SELECT message_id,part_id,prompt_created FROM interactive_prompts
             WHERE session_id=?1 AND session_created=?2 ORDER BY seq DESC LIMIT ?3",
        )?;
        let mut rows = stmt.query(params![expected.id.to_string(), expected.created_at, LIMIT])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let (Ok(message), Ok(part)) = (
                Uuid::parse_str(&row.get::<_, String>(0)?),
                Uuid::parse_str(&row.get::<_, String>(1)?),
            ) else {
                continue;
            };
            if !message.is_nil() && !part.is_nil() {
                found.push((message, part, row.get(2)?));
            }
        }
        found.reverse();
        Ok(found)
    }

    /// Check one visible candidate again just before use. Query by the
    /// original part ID, never by text. No hidden content leaves SQLite.
    pub fn interactive_prompt_matches(
        &self,
        expected: &SessionRecord,
        message_id: Uuid,
        part_id: Uuid,
        created_at: i64,
        text: &str,
    ) -> Result<bool, StorageError> {
        if message_id.is_nil() || part_id.is_nil() || !eligible(text) {
            return Ok(false);
        }
        let payload = serde_json::to_string(&MessagePart::Text { text: text.into() })?;
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if !available(&tx)? || !matches_primary(&tx, expected, true)? {
            return Ok(false);
        }
        Ok(tx.query_row(
            "SELECT EXISTS(
               SELECT 1 FROM interactive_prompts r
               JOIN messages m ON m.id=r.message_id AND m.seq=r.seq AND m.session_id=r.session_id
               JOIN message_parts p ON p.id=r.part_id AND p.message_id=m.id
               WHERE r.session_id=?1 AND r.session_created=?2 AND r.message_id=?3 AND r.part_id=?4
                 AND m.role='user' AND m.created_at=?5 AND r.prompt_created=?5
                 AND p.seq=0 AND p.kind='text' AND p.payload_json=?6
                 AND NOT EXISTS(SELECT 1 FROM message_parts extra WHERE extra.message_id=?3 AND extra.seq<>0)
            )",
            params![expected.id.to_string(), expected.created_at, message_id.to_string(), part_id.to_string(), created_at, payload],
            |row| row.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;

    fn chat(db: &SqliteRepository) -> SessionRecord {
        db.create_session(&NewSession::new("/project", "demo"))
            .unwrap()
    }

    fn entered(db: &SqliteRepository, owner: &SessionRecord, text: &str) -> Message {
        let prompt = Message::text(owner.id, Role::User, text, 100);
        let stamp = db.review_submission(owner, None).unwrap().unwrap();
        assert!(db
            .append_reviewed_interactive_prompt(owner, stamp, &prompt)
            .unwrap());
        assert!(!db
            .append_reviewed_interactive_prompt(owner, stamp, &prompt)
            .unwrap());
        prompt
    }

    fn installed(db: &SqliteRepository) -> bool {
        db.lock()
            .unwrap()
            .table_exists(Some("main"), "interactive_prompts")
            .unwrap()
    }

    #[test]
    fn ordinary_or_rejected_submissions_never_install_recall_metadata() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = chat(&db);
        let stamp = db.review_submission(&row, None).unwrap().unwrap();
        for invalid in [
            Message::text(row.id, Role::Assistant, "reply", 1),
            Message::text(row.id, Role::User, " ", 1),
            Message::text(row.id, Role::User, "\t /review", 1),
            Message::text(row.id, Role::User, "!task", 1),
            Message::text(row.id, Role::User, "x".repeat(65537), 1),
            Message::text(row.id, Role::User, "line\n".repeat(1000), 1),
            Message::new(
                row.id,
                Role::User,
                vec![MessagePart::text("typed"), MessagePart::text("extra")],
                1,
            ),
        ] {
            assert!(!db
                .append_reviewed_interactive_prompt(&row, stamp, &invalid)
                .unwrap());
        }
        let prompt = Message::text(row.id, Role::User, "same text", 100);
        assert!(db.append_reviewed_submission(&row, stamp, &prompt).unwrap());
        assert!(db.interactive_prompt_refs(&row).unwrap().is_empty());
        assert!(!db
            .interactive_prompt_matches(&row, prompt.id, Uuid::new_v4(), 100, "same text")
            .unwrap());
        assert!(!installed(&db));
        let local = entered(&db, &row, "same text");
        assert!(installed(&db));
        let (message, part, time) = db.interactive_prompt_refs(&row).unwrap()[0];
        assert_eq!(message, local.id);
        assert_eq!(time, 100);
        let imported = db
            .import_session_history(&NewSession::new("/project", "demo"), |id| {
                vec![Message::text(id, Role::User, "same text", 100)]
            })
            .unwrap();
        assert!(db
            .interactive_prompt_refs(imported.root())
            .unwrap()
            .is_empty());
        assert!(!db
            .interactive_prompt_matches(&row, prompt.id, part, time, "same text")
            .unwrap());
        assert_eq!(db.interactive_prompt_refs(&row).unwrap().len(), 1);
    }

    #[test]
    fn only_the_current_primary_part_and_visible_text_match_even_across_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("interactive.db");
        let writer = SqliteRepository::open(&path).unwrap();
        let reader = SqliteRepository::open(&path).unwrap();
        let row = chat(&writer);
        let text = "explain α\nand \"β\"";
        let first = entered(&writer, &row, text);
        let child = writer
            .create_session(&NewSession::new("/project", "demo").with_parent_id(row.id))
            .unwrap();
        reader
            .lock()
            .unwrap()
            .execute_batch("PRAGMA query_only=ON;")
            .unwrap();
        let (id, part, at) = reader.interactive_prompt_refs(&row).unwrap()[0];
        assert_eq!(first.id, id);
        let matches = |owner: &SessionRecord| {
            reader
                .interactive_prompt_matches(owner, id, part, at, text)
                .unwrap()
        };
        assert!(matches(&row));
        assert!(!matches(&child));
        let mut wrong = row.clone();
        wrong.created_at += 1;
        assert!(!matches(&wrong));
        wrong = row.clone();
        wrong.workspace_path = "/elsewhere".into();
        assert!(!matches(&wrong));
        assert!(!reader
            .interactive_prompt_matches(&row, id, part, at, "explain α")
            .unwrap());
        assert!(!reader
            .interactive_prompt_matches(&row, id, part, at + 1, text)
            .unwrap());
        assert!(!reader
            .interactive_prompt_matches(&row, id, Uuid::new_v4(), at, text)
            .unwrap());
        writer
            .update_session_title(row.id, "Updated title")
            .unwrap();
        writer
            .append_message(&Message::text(row.id, Role::Assistant, "reply", 101))
            .unwrap();
        assert!(matches(&row));
        writer.set_session_archived(row.id, true).unwrap();
        assert!(!matches(&row));
        assert!(reader.interactive_prompt_refs(&row).unwrap().is_empty());
    }

    #[test]
    fn edits_moves_and_replacements_retire_even_byte_identical_receipts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("changes.db");
        let reader = SqliteRepository::open(&path).unwrap();
        let writer = SqliteRepository::open(&path).unwrap();
        let row = chat(&writer);
        for change in [
            "content", "extra", "role", "identity", "move", "rewrite", "delete",
        ] {
            let message = entered(&writer, &row, "typed");
            let (id, part, at) = reader.interactive_prompt_refs(&row).unwrap()[0];
            assert!(reader
                .interactive_prompt_matches(&row, id, part, at, "typed")
                .unwrap());
            match change {
                "rewrite" => {
                    writer.save_message(&message).unwrap();
                }
                "delete" => {
                    writer
                        .lock()
                        .unwrap()
                        .execute("DELETE FROM messages WHERE id=?1", [id.to_string()])
                        .unwrap();
                    writer.append_message(&message).unwrap();
                }
                _ => {
                    let db = writer.lock().unwrap();
                    let statements = match change {
                        "content" => [
                            "UPDATE message_parts SET payload_json='{}' WHERE id=?1",
                            r#"UPDATE message_parts SET payload_json='{"type":"text","text":"typed"}' WHERE id=?1"#,
                        ],
                        "extra" => [
                            "INSERT INTO message_parts SELECT 'added',message_id,1,kind,payload_json FROM message_parts WHERE id=?1",
                            "DELETE FROM message_parts WHERE id='added' AND ?1 IS NOT NULL",
                        ],
                        "role" => [
                            "UPDATE messages SET role='assistant' WHERE id=?1",
                            "UPDATE messages SET role='user' WHERE id=?1",
                        ],
                        "identity" => [
                            "UPDATE sessions SET created_at=created_at+1 WHERE id=?1",
                            "UPDATE sessions SET created_at=created_at-1 WHERE id=?1",
                        ],
                        "move" => [
                            "UPDATE sessions SET workspace_path='/moved' WHERE id=?1",
                            "UPDATE sessions SET workspace_path='/project' WHERE id=?1",
                        ],
                        _ => unreachable!(),
                    };
                    let key = match change {
                        "content" | "extra" => part,
                        "role" => id,
                        _ => row.id,
                    };
                    for sql in statements {
                        assert_eq!(db.execute(sql, [key.to_string()]).unwrap(), 1);
                    }
                }
            }
            assert!(
                reader.interactive_prompt_refs(&row).unwrap().is_empty(),
                "{change}"
            );
            assert!(
                !reader
                    .interactive_prompt_matches(&row, id, part, at, "typed")
                    .unwrap(),
                "{change}"
            );
            assert_eq!(reader.load_messages(row.id).unwrap().last(), Some(&message));
        }
    }

    #[test]
    fn storage_keeps_only_fifty_reference_pairs_per_primary() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let a = chat(&db);
        let b = chat(&db);
        let other = entered(&db, &b, "other");
        let entries = (0..57)
            .map(|i| entered(&db, &a, &format!("typed {i}")).id)
            .collect::<Vec<_>>();
        let ids = db
            .interactive_prompt_refs(&a)
            .unwrap()
            .into_iter()
            .map(|(id, _, _)| id)
            .collect::<Vec<_>>();
        assert_eq!(ids, entries[7..]);
        assert_eq!(db.interactive_prompt_refs(&b).unwrap()[0].0, other.id);
        let conn = db.lock().unwrap();
        let count = || {
            conn.query_row("SELECT COUNT(*) FROM interactive_prompts", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap()
        };
        assert_eq!(count(), 51);
        conn.execute("DELETE FROM sessions WHERE id=?1", [a.id.to_string()])
            .unwrap();
        assert_eq!(count(), 1);
    }

    #[test]
    fn a_lost_review_or_incomplete_write_cannot_leave_a_recall_reference() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lost.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let row = chat(&db);
        let prompt = Message::text(row.id, Role::User, "typed", 100);
        let stamp = db.review_submission(&row, None).unwrap().unwrap();
        other
            .append_message(&Message::text(row.id, Role::Assistant, "updated", 99))
            .unwrap();
        assert!(!db
            .append_reviewed_interactive_prompt(&row, stamp, &prompt)
            .unwrap());
        assert!(!installed(&db));
        let stamp = db.review_submission(&row, None).unwrap().unwrap();
        db.lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER incomplete AFTER INSERT ON message_parts
             BEGIN UPDATE message_parts SET payload_json='{}' WHERE id=NEW.id; END;",
            )
            .unwrap();
        assert!(matches!(
            db.append_reviewed_interactive_prompt(&row, stamp, &prompt),
            Err(StorageError::InvalidData {
                column: "reviewed_prompt",
                ..
            })
        ));
        assert!(!installed(&other));
        assert_eq!(db.load_messages(row.id).unwrap().len(), 1);
        assert!(other
            .append_reviewed_interactive_prompt(&row, stamp, &prompt)
            .unwrap());
        assert_eq!(db.interactive_prompt_refs(&row).unwrap()[0].0, prompt.id);
    }
}
