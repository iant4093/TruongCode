//! A single replaceable, provider-private cache entry per session. Nothing in
//! the transcript points here. Forks, exports and chat search use only the
//! original messages. Rewinding past the saved tail deletes the whole entry.

use crate::repository::{SqliteRepository, StorageError};
use opencode_core::agent::{AgentError, NativeCheckpoint, MAX_CHECKPOINT_BYTES};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

pub(crate) fn ensure_table(db: &Connection) -> Result<(), StorageError> {
    if !db.is_readonly(rusqlite::MAIN_DB)? {
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_native_context (
              session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
              generation TEXT NOT NULL,
              cutoff TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
              tail TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
              checkpoint BLOB NOT NULL
            ) WITHOUT ROWID;
            CREATE INDEX IF NOT EXISTS native_cutoff ON session_native_context(cutoff);
            CREATE INDEX IF NOT EXISTS native_tail ON session_native_context(tail);",
        )?;
    }
    Ok(())
}

pub(crate) fn invalidate_rewrite(
    db: &Connection,
    session_id: Uuid,
    seq: i64,
) -> Result<(), StorageError> {
    db.execute(
        "DELETE FROM session_native_context WHERE session_id=?1 AND
        (SELECT seq FROM messages WHERE id=tail) >= ?2",
        params![session_id.to_string(), seq],
    )?;
    Ok(())
}

fn unavailable() -> AgentError {
    // SQL or deserialization details could include retained input.
    AgentError::Storage("Could not access the private context window.".into())
}

pub(crate) fn load(
    repository: &SqliteRepository,
    session_id: Uuid,
) -> Result<Option<NativeCheckpoint>, AgentError> {
    let db = repository.lock().map_err(|_| unavailable())?;
    load_on(&db, session_id)
}

pub(crate) fn load_on(
    db: &Connection,
    session_id: Uuid,
) -> Result<Option<NativeCheckpoint>, AgentError> {
    if !db
        .table_exists(None, "session_native_context")
        .map_err(|_| unavailable())?
    {
        return Ok(None);
    }
    let stored = db
        .query_row(
            "SELECT n.cutoff,n.tail,n.checkpoint,n.generation FROM session_native_context n
         JOIN messages c ON c.id=n.cutoff AND c.session_id=n.session_id
         JOIN messages t ON t.id=n.tail AND t.session_id=n.session_id AND t.seq>=c.seq
         WHERE n.session_id=?1 AND NOT EXISTS(SELECT 1 FROM messages WHERE id=n.generation)
         AND typeof(checkpoint)='blob' AND length(checkpoint) BETWEEN 1 AND ?2
         AND length(cutoff)=36 AND length(tail)=36 AND length(generation)=36",
            params![session_id.to_string(), MAX_CHECKPOINT_BYTES as i64],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|_| unavailable())?;
    let Some((cutoff, tail, bytes, generation)) = stored else {
        return Ok(None);
    };
    // Unknown formats and corrupt entries cannot make a session unusable.
    Ok(serde_json::from_slice::<NativeCheckpoint>(&bytes)
        .ok()
        .filter(|row| {
            !row.boundary.id.is_nil()
                && row.boundary.id.to_string() == generation
                && row.boundary.session_id == session_id
                && row.boundary.cutoff.to_string() == cutoff
                && row.boundary.tail.to_string() == tail
        }))
}

pub(crate) fn save(
    repository: &SqliteRepository,
    row: &NativeCheckpoint,
) -> Result<(), AgentError> {
    let bytes = encode(row)?;
    let db = repository.lock().map_err(|_| unavailable())?;
    save_on(&db, row, &bytes)
}

pub(crate) fn encode(row: &NativeCheckpoint) -> Result<Vec<u8>, AgentError> {
    if row.boundary.id.is_nil() {
        return Err(unavailable());
    }
    row.bounded_json().ok_or_else(unavailable)
}

pub(crate) fn save_on(
    db: &Connection,
    row: &NativeCheckpoint,
    bytes: &[u8],
) -> Result<(), AgentError> {
    let boundary = row.boundary;
    // A single conditional upsert never revives a deleted session or replaces
    // a newer checkpoint with one prepared against an old tail.
    let written=db.execute(
        "INSERT INTO session_native_context(session_id,cutoff,tail,checkpoint,generation)
         SELECT ?1,?2,?3,?4,?5 WHERE EXISTS(SELECT 1 FROM messages WHERE session_id=?1 AND id=?2)
         AND NOT EXISTS(SELECT 1 FROM messages WHERE id=?5)
         AND (SELECT id FROM messages WHERE session_id=?1 ORDER BY seq DESC LIMIT 1)=?3
         ON CONFLICT(session_id) DO UPDATE SET cutoff=excluded.cutoff,tail=excluded.tail,checkpoint=excluded.checkpoint,generation=excluded.generation",
        params![boundary.session_id.to_string(),boundary.cutoff.to_string(),boundary.tail.to_string(),bytes,boundary.id.to_string()],
    ).map_err(|_|unavailable())?;
    if written != 1 {
        return Err(unavailable());
    }
    Ok(())
}

pub(crate) fn discard(
    repository: &SqliteRepository,
    session_id: Uuid,
    id: Uuid,
) -> Result<(), AgentError> {
    let db = repository.lock().map_err(|_| unavailable())?;
    discard_on(&db, session_id, id)
}

pub(crate) fn discard_on(db: &Connection, session_id: Uuid, id: Uuid) -> Result<(), AgentError> {
    db.execute(
        "DELETE FROM session_native_context WHERE session_id=?1 AND generation=?2",
        params![session_id.to_string(), id.to_string()],
    )
    .map_err(|_| unavailable())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{
        agent::{MessageStore, NativeBoundary},
        Message, ProviderReplay, Role,
    };
    use serde_json::json;

    fn seed(repo: &SqliteRepository) -> (Message, Message, NativeCheckpoint) {
        let session_id = repo
            .create_session(&NewSession::new("/project", "primary"))
            .unwrap()
            .id;
        let first = Message::text(session_id, Role::User, "start", 1);
        let last = Message::text(session_id, Role::Assistant, "answer", 2);
        for row in [&first, &last] {
            repo.save_message(row).unwrap();
        }
        let checkpoint = NativeCheckpoint {
            boundary: NativeBoundary {
                id: Uuid::new_v4(),
                session_id,
                cutoff: first.id,
                tail: last.id,
                created_at: 3,
            },
            state: ProviderReplay {
                provider: "mock".into(),
                data: json!(["private-retained-body"]),
            },
        };
        (first, last, checkpoint)
    }

    fn summary(first: &Message) -> Message {
        Message::new(
            first.session_id,
            Role::User,
            vec![opencode_core::MessagePart::compaction(
                "Reviewed summary",
                first.id,
            )],
            4,
        )
    }

    #[test]
    fn manual_compaction_commits_only_one_result_for_the_same_history_across_connections() {
        use opencode_core::agent::CompactionWrite;
        for native_first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("concurrent.db");
            let repo = SqliteRepository::open(&path).unwrap();
            let peer = SqliteRepository::open(&path).unwrap();
            let (first, _, checkpoint) = seed(&repo);
            let row = repo.get_session(first.session_id).unwrap().unwrap();
            let one = repo.runner_store(&row, "/project");
            let two = peer.runner_store(&row, "/project");
            let save_text = one.begin_compaction(row.id).unwrap().unwrap();
            let save_native = two.begin_compaction(row.id).unwrap().unwrap();
            // A manual title edit changes no provider-visible history.
            peer.update_session_title(row.id, "Revised name").unwrap();
            let text = summary(&first);
            if native_first {
                save_native(CompactionWrite::Native(&checkpoint)).unwrap();
                assert!(save_text(CompactionWrite::Summary(&text)).is_err());
                assert_eq!(one.load_messages(row.id).unwrap().len(), 2);
                assert_eq!(one.native_checkpoint(row.id).unwrap(), Some(checkpoint));
            } else {
                save_text(CompactionWrite::Summary(&text)).unwrap();
                assert!(save_native(CompactionWrite::Native(&checkpoint)).is_err());
                assert_eq!(two.load_messages(row.id).unwrap().last(), Some(&text));
                assert!(two.native_checkpoint(row.id).unwrap().is_none());
            }
        }
    }

    #[test]
    fn manual_compaction_refuses_rewritten_or_archived_history_even_if_identifiers_return() {
        use opencode_core::agent::CompactionWrite;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let peer = SqliteRepository::open(&path).unwrap();
        let (first, last, checkpoint) = seed(&repo);
        let row = repo.get_session(first.session_id).unwrap().unwrap();
        let store = repo.runner_store(&row, "/project");
        for change in ["parts", "archive", "agent", "model"] {
            let text = store.begin_compaction(row.id).unwrap().unwrap();
            let native = store.begin_compaction(row.id).unwrap().unwrap();
            match change {
                "parts" => {
                    let mut changed = last.clone();
                    changed.parts =
                        Message::text(row.id, Role::Assistant, "replacement", last.created_at)
                            .parts;
                    peer.save_message(&changed).unwrap();
                    peer.save_message(&last).unwrap();
                }
                "archive" => {
                    peer.set_session_archived(row.id, true).unwrap();
                    assert!(store.begin_compaction(row.id).is_err());
                    peer.set_session_archived(row.id, false).unwrap();
                }
                "agent" => {
                    peer.set_session_agent(row.id, Some("other")).unwrap();
                    peer.set_session_agent(row.id, None).unwrap();
                }
                _ => {
                    peer.update_session_model(row.id, "other").unwrap();
                    peer.update_session_model(row.id, &row.model_id).unwrap();
                }
            }
            assert!(
                text(CompactionWrite::Summary(&summary(&first))).is_err(),
                "{change}"
            );
            assert!(
                native(CompactionWrite::Native(&checkpoint)).is_err(),
                "{change}"
            );
            assert_eq!(
                store.load_messages(row.id).unwrap(),
                [first.clone(), last.clone()]
            );
            assert!(store.native_checkpoint(row.id).unwrap().is_none());
        }
        let fresh = store.begin_compaction(row.id).unwrap().unwrap();
        fresh(CompactionWrite::Summary(&summary(&first))).unwrap();
        assert_eq!(store.load_messages(row.id).unwrap().len(), 3);
    }

    #[test]
    fn private_window_survives_restart_but_is_never_forked_exported_or_logged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.db");
        let repo = SqliteRepository::open(&path).unwrap();
        let (first, last, row) = seed(&repo);
        let id = first.session_id;
        assert!(repo.supports_native_compaction());
        repo.save_native_checkpoint(&row).unwrap();
        drop(repo);
        let repo = SqliteRepository::open(&path).unwrap();
        let saved = repo.native_checkpoint(id).unwrap();
        assert!(!format!("{saved:?}").contains("private-retained-body"));
        assert_eq!(saved, Some(row.clone()));
        assert_eq!(repo.load_messages(id).unwrap(), vec![first, last]);
        let session = repo.get_session(id).unwrap().unwrap();
        let child = repo
            .fork_session_copy(&session, "child", None, false)
            .unwrap();
        assert!(repo.native_checkpoint(child.session.id).unwrap().is_none());
        assert_eq!(repo.load_messages(child.session.id).unwrap().len(), 2);
        assert!(repo.delete_session(id).unwrap());
        assert!(repo.native_checkpoint(id).unwrap().is_none());
        assert!(repo.save_native_checkpoint(&row).is_err());
    }

    #[test]
    fn delayed_rejection_does_not_erase_a_newer_window_or_another_session() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let (_, _, old) = seed(&repo);
        let (_, _, other) = seed(&repo);
        let mut new = old.clone();
        new.boundary.id = Uuid::new_v4();
        for row in [&old, &other, &new] {
            repo.save_native_checkpoint(row).unwrap();
        }
        let id = old.boundary.session_id;
        repo.discard_native_checkpoint(id, old.boundary.id).unwrap();
        assert_eq!(repo.native_checkpoint(id).unwrap(), Some(new.clone()));
        repo.discard_native_checkpoint(id, new.boundary.id).unwrap();
        assert!(repo.native_checkpoint(id).unwrap().is_none());
        assert_eq!(
            repo.native_checkpoint(other.boundary.session_id).unwrap(),
            Some(other)
        );
    }

    #[test]
    fn foreign_or_reversed_message_bounds_never_load_a_private_window() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let (first, last, row) = seed(&repo);
        let (other_first, other_last, _) = seed(&repo);
        let id = first.session_id;
        repo.save_native_checkpoint(&row).unwrap();
        for (cutoff, tail) in [
            (other_first.id, last.id),
            (first.id, other_last.id),
            (other_first.id, other_last.id),
            (last.id, first.id),
        ] {
            let mut invalid = row.clone();
            invalid.boundary.cutoff = cutoff;
            invalid.boundary.tail = tail;
            // The envelope and its SQL columns agree. Only the canonical
            // message ownership and position can reject this cache row.
            repo.lock().unwrap().execute(
                "UPDATE session_native_context SET cutoff=?2,tail=?3,checkpoint=?4 WHERE session_id=?1",
                params![id.to_string(), cutoff.to_string(), tail.to_string(), encode(&invalid).unwrap()],
            ).unwrap();
            assert!(repo.native_checkpoint(id).unwrap().is_none());
        }
        assert_eq!(repo.load_messages(id).unwrap(), vec![first, last]);
        repo.save_native_checkpoint(&row).unwrap();
        assert_eq!(repo.native_checkpoint(id).unwrap(), Some(row));
    }

    #[test]
    fn a_private_generation_must_be_distinct_from_real_message_ids() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let (first, last, row) = seed(&repo);
        let id = first.session_id;
        repo.save_native_checkpoint(&row).unwrap();
        for generation in [first.id, last.id, Uuid::nil()] {
            let mut invalid = row.clone();
            invalid.boundary.id = generation;
            assert!(repo.save_native_checkpoint(&invalid).is_err());
            assert_eq!(repo.native_checkpoint(id).unwrap(), Some(row.clone()));
        }
    }

    #[test]
    fn private_window_checks_cutoff_tail_rewrites_and_bounded_storage() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let (first, last, row) = seed(&repo);
        let id = first.session_id;
        let (other, _, _) = seed(&repo);
        let mut invalid = row.clone();
        invalid.boundary.cutoff = other.id;
        assert!(repo.save_native_checkpoint(&invalid).is_err());
        repo.save_native_checkpoint(&row).unwrap();
        let new = Message::text(id, Role::User, "added", 4);
        repo.save_message(&new).unwrap();
        assert!(repo.save_native_checkpoint(&row).is_err());
        repo.save_message(&new).unwrap();
        assert_eq!(repo.native_checkpoint(id).unwrap(), Some(row.clone()));
        repo.save_message(&first).unwrap();
        assert!(repo.native_checkpoint(id).unwrap().is_none());
        let mut next = row.clone();
        next.boundary.tail = new.id;
        repo.save_native_checkpoint(&next).unwrap();
        invalid = next.clone();
        invalid.state.data = json!("a".repeat(MAX_CHECKPOINT_BYTES));
        assert!(repo.save_native_checkpoint(&invalid).is_err());
        assert_eq!(repo.native_checkpoint(id).unwrap(), Some(next));
        repo.lock()
            .unwrap()
            .execute("DELETE FROM messages WHERE id=?1", [new.id.to_string()])
            .unwrap();
        assert!(repo.native_checkpoint(id).unwrap().is_none());
        assert_eq!(repo.load_messages(id).unwrap(), vec![first, last]);
        repo.save_native_checkpoint(&row).unwrap();
        for expr in ["X'4142'", "zeroblob(8388609)"] {
            repo.lock()
                .unwrap()
                .execute(
                    &format!("UPDATE session_native_context SET checkpoint={expr}"),
                    [],
                )
                .unwrap();
            assert!(repo.native_checkpoint(id).unwrap().is_none());
        }
    }
}
