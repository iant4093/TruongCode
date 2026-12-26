//! Origin labels narrow access to MCP resources. They never grant access.
//! Unlike a tool result, a summary, worker response or resumed conversation
//! need not carry its original attribution. Retain a conservative set until
//! chat deletion. Store no URIs, content, digests, credentials or approvals.

use super::{SqliteRepository, StorageError};
use opencode_core::MessagePart;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

const PREFIX: &str = "[Untrusted MCP skill from ";
const MAX_ORIGINS: usize = 16;

// Use the host's configured label, never the peer's optional display name.
// This alphabet also makes the label unambiguous in a review or transcript.
fn valid(server: &str) -> bool {
    (1..=64).contains(&server.len())
        && server.as_bytes()[0].is_ascii_alphanumeric()
        && server
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
}

/// A literal first line identifying remote instructions in chat history.
/// This marker can require an additional review, never satisfy one.
pub fn mcp_skill_header(server: &str) -> Option<String> {
    valid(server).then(|| format!("{PREFIX}{server}]"))
}

pub(super) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_skill_origins (
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                server TEXT NOT NULL,
                PRIMARY KEY (session_id, server)
            ) WITHOUT ROWID;",
        )?;
    }
    Ok(())
}

fn unavailable() -> StorageError {
    StorageError::InvalidData {
        column: "session_skill_origins.server",
        value: "cannot safely display the complete source list".into(),
    }
}

// A child can send a result back to its parent. Likewise a new child can
// receive instructions from the parent. Do not cross workspace boundaries.
// UNION (not UNION ALL) bounds traversal even in a malformed cyclic family.
const FAMILY: &str = "WITH RECURSIVE family(id, parent_id, workspace_path) AS (
    SELECT id, parent_id, workspace_path FROM sessions WHERE id=?1
    UNION
    SELECT s.id, s.parent_id, s.workspace_path FROM sessions s
        JOIN family f ON s.id=f.parent_id AND s.workspace_path=f.workspace_path
) ";

fn record(db: &Connection, session: &str, server: &str) -> Result<(), StorageError> {
    // One extra entry signals overflow. A forged import cannot create an
    // unbounded index or turn an incomplete set into a successful review.
    db.prepare_cached(&format!(
        "{FAMILY} INSERT OR IGNORE INTO session_skill_origins(session_id,server)
           SELECT f.id, ?2 FROM family f
           WHERE (SELECT count(*) FROM session_skill_origins o WHERE o.session_id=f.id) <= ?3"
    ))?
    .execute(params![session, server, MAX_ORIGINS as i64])?;
    Ok(())
}

fn labels(db: &Connection, session: Uuid) -> Result<Vec<String>, StorageError> {
    let mut query = db.prepare_cached(&format!(
        "{FAMILY} SELECT DISTINCT o.server FROM family f
           JOIN session_skill_origins o ON o.session_id=f.id ORDER BY o.server LIMIT ?2"
    ))?;
    let labels = query
        .query_map(
            params![session.to_string(), (MAX_ORIGINS + 1) as i64],
            |row| row.get::<_, String>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(labels)
}

pub(crate) fn copy(db: &Connection, source: Uuid, destination: Uuid) -> Result<(), StorageError> {
    for server in labels(db, source)? {
        record(db, &destination.to_string(), &server)?;
    }
    Ok(())
}

// Also recognize receipts imported into a fresh database. A spurious
// marker can at most require confirmation in the receiving conversation.
pub(super) fn from_receipt(
    db: &Connection,
    message: Uuid,
    part: &MessagePart,
) -> Result<(), StorageError> {
    let MessagePart::ToolResult {
        name,
        output,
        is_error: false,
        ..
    } = part
    else {
        return Ok(());
    };
    if !matches!(name.as_str(), "skill" | "read") {
        return Ok(());
    }
    let Some(server) = output
        .strip_prefix(PREFIX)
        .and_then(|text| text.lines().next())
        .and_then(|line| line.strip_suffix(']'))
        .filter(|label| valid(label))
    else {
        return Ok(());
    };
    let session: Option<String> = db
        .query_row(
            "SELECT session_id FROM messages WHERE id=?1 AND role='tool'",
            [message.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(session) = session {
        record(db, &session, server)?;
    }
    Ok(())
}

impl SqliteRepository {
    /// Register the original server before returning remote content. This
    /// closes the gap between parallel tool calls and message persistence.
    /// No permission is stored or implied.
    pub fn note_mcp_skill_source(&self, session: Uuid, server: &str) -> Result<(), StorageError> {
        if !valid(server) {
            return Err(unavailable());
        }
        let mut db = self.lock()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        record(&tx, &session.to_string(), server)?;
        let sources = labels(&tx, session)?;
        if sources.is_empty() {
            return Err(StorageError::SessionNotFound(session));
        }
        if sources.len() > MAX_ORIGINS
            || !sources.iter().any(|s| s == server)
            || !sources.iter().all(|s| valid(s))
        {
            return Err(unavailable());
        }
        tx.commit()?;
        Ok(())
    }

    /// Host-assigned labels requiring resource review in this chat. A
    /// missing chat or incomplete provenance must fail closed.
    pub fn mcp_skill_sources(&self, session: Uuid) -> Result<Vec<String>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1)",
            [session.to_string()],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(StorageError::SessionNotFound(session));
        }
        let sources = labels(&tx, session)?;
        if sources.len() > MAX_ORIGINS || !sources.iter().all(|s| valid(s)) {
            return Err(unavailable());
        }
        tx.commit()?;
        Ok(sources)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, Role};
    use tempfile::tempdir;

    fn session(db: &SqliteRepository, directory: &str, parent: Option<Uuid>) -> Uuid {
        let mut new = NewSession::new(directory, "model");
        new.parent_id = parent;
        db.create_session(&new).unwrap().id
    }

    fn receipt(db: &SqliteRepository, id: Uuid, role: Role, tool: &str, server: &str, error: bool) {
        let out = format!("{PREFIX}{server}]\nPrivate skill content\n");
        let result = MessagePart::tool_result("call", tool, out, error, false);
        db.append_message(&Message::new(id, role, vec![result], 1))
            .unwrap();
    }

    #[test]
    fn origin_review_follows_workers_and_chat_copies_but_not_unrelated_sessions() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("one.db");
        let db = SqliteRepository::open(&path).unwrap();
        let root = session(&db, "repo", None);
        let child = session(&db, "repo", Some(root));
        let grandchild = session(&db, "repo", Some(child));
        let peer = session(&db, "repo", Some(root));
        let foreign = session(&db, "another", Some(root));
        let unrelated = session(&db, "repo", None);
        db.note_mcp_skill_source(grandchild, "manuals").unwrap();
        db.note_mcp_skill_source(grandchild, "manuals").unwrap();
        db.note_mcp_skill_source(root, "docs").unwrap();
        db.note_mcp_skill_source(foreign, "demos").unwrap();
        for id in [root, child, grandchild, peer] {
            assert_eq!(db.mcp_skill_sources(id).unwrap(), ["docs", "manuals"]);
        }
        assert!(db.mcp_skill_sources(unrelated).unwrap().is_empty());
        assert_eq!(db.mcp_skill_sources(foreign).unwrap(), ["demos"]);
        db.append_message(&Message::new(
            root,
            Role::User,
            vec![MessagePart::text("Continue")],
            1,
        ))
        .unwrap();
        let live = db.get_session(root).unwrap().unwrap();
        let fork = db
            .fork_session_copy(&live, "copied", None, false)
            .unwrap()
            .session
            .id;
        db.note_mcp_skill_source(root, "later").unwrap();
        drop(db);
        let db = SqliteRepository::open(&path).unwrap();
        assert_eq!(db.mcp_skill_sources(fork).unwrap(), ["docs", "manuals"]);
        assert_eq!(
            db.mcp_skill_sources(grandchild).unwrap(),
            ["docs", "later", "manuals"]
        );
        assert!(db.delete_session(fork).unwrap());
        assert!(db.mcp_skill_sources(fork).is_err());
        assert!(db.note_mcp_skill_source(fork, "docs").is_err());
        let rows: i64 = db
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM session_skill_origins WHERE session_id=?1",
                [fork.to_string()],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn imported_receipts_can_only_require_more_reviews() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let id = session(&db, "repo", None);
        receipt(&db, id, Role::Tool, "bash", "shell", false);
        receipt(&db, id, Role::User, "skill", "spoof", false);
        receipt(&db, id, Role::Tool, "skill", "failed", true);
        receipt(&db, id, Role::Tool, "skill", "bad label", false);
        assert!(db.mcp_skill_sources(id).unwrap().is_empty());
        receipt(&db, id, Role::Tool, "skill", "docs", false);
        receipt(&db, id, Role::Tool, "read", "manuals", false);
        assert_eq!(db.mcp_skill_sources(id).unwrap(), ["docs", "manuals"]);
        assert_eq!(
            mcp_skill_header("docs").as_deref(),
            Some("[Untrusted MCP skill from docs]")
        );
        for label in [
            "",
            "./other",
            "[docs]",
            "docs\nother",
            "docs:another",
            "docs,server",
            &"s".repeat(65),
        ] {
            assert!(mcp_skill_header(label).is_none());
            assert!(db.note_mcp_skill_source(id, label).is_err());
        }
        assert_eq!(db.mcp_skill_sources(id).unwrap(), ["docs", "manuals"]);
    }

    #[test]
    fn incomplete_origin_sets_fail_closed_and_do_not_grow_without_bound() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let id = session(&db, "repo", None);
        for n in 0..MAX_ORIGINS {
            db.note_mcp_skill_source(id, &format!("doc-{n}")).unwrap();
        }
        assert!(db.note_mcp_skill_source(id, "overflow").is_err());
        assert_eq!(db.mcp_skill_sources(id).unwrap().len(), MAX_ORIGINS);
        for n in 0..10 {
            receipt(&db, id, Role::Tool, "skill", &format!("extra-{n}"), false);
        }
        assert!(db.mcp_skill_sources(id).is_err());
        assert_eq!(
            labels(&db.lock().unwrap(), id).unwrap().len(),
            MAX_ORIGINS + 1
        );
    }
}
