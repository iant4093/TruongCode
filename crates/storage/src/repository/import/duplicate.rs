//! Compare the portable projection, never a caller-supplied local identity.
//! All reads and the subsequent optional insert share the writer transaction.
use super::{Message, SessionRecord, StorageError, Transaction, Uuid};
use opencode_core::{MessagePart, ProviderReplay};
use rusqlite::{params, types::ValueRef};
use std::collections::HashMap;

const CANDIDATES: usize = 64;
const MAX_PART_BYTES: i64 = 32 * 1024 * 1024;

#[derive(PartialEq)]
pub(super) enum Check {
    Identical,
    Different,
    Incomplete,
}

struct Budget {
    rows: usize,
    bytes: usize,
}

pub(super) fn check(
    tx: &Transaction<'_>,
    session: &SessionRecord,
    messages: &[Message],
    supplied_times: &[bool],
) -> Result<Check, StorageError> {
    if messages.len() != supplied_times.len()
        || messages.len() > 10_000
        || session.workspace_path.trim().is_empty()
        || !messages
            .iter()
            .flat_map(Message::public_parts)
            .any(|p| match p {
                MessagePart::Text { text } | MessagePart::Reasoning { text, .. } => {
                    !text.trim().is_empty()
                }
                MessagePart::StepMeta { .. } => false,
                _ => true,
            })
    {
        return Ok(Check::Incomplete);
    }
    // Each fresh ID identifies one ordinal in the input. Compaction edges
    // must refer to such an ordinal, even when the wire ID looks local.
    let mut positions = HashMap::new();
    for (i, msg) in messages.iter().enumerate() {
        if msg.session_id != session.id || positions.insert(msg.id, i).is_some() {
            return Ok(Check::Incomplete);
        }
    }
    if messages.iter().flat_map(Message::public_parts).any(|p| {
        matches!(p, MessagePart::Compaction { compacted_up_to_message_id, .. }
            if !positions.contains_key(compacted_up_to_message_id))
    }) {
        return Ok(Check::Incomplete);
    }

    let mut candidates = tx.prepare(
        "SELECT CASE WHEN octet_length(s.id)=36 THEN s.id END FROM sessions s
         WHERE s.parent_id IS NULL AND s.workspace_path=?1 AND s.title=?2
           AND s.model_id=?3 AND s.mode=?4
           AND NOT EXISTS (SELECT 1 FROM session_archives WHERE session_id=s.id AND archived=1)
           AND NOT EXISTS (SELECT 1 FROM session_fork_origins WHERE session_id=s.id)
         ORDER BY s.updated_at DESC, s.rowid DESC LIMIT ?5",
    )?;
    let mut rows = candidates.query(params![
        session.workspace_path,
        session.title,
        session.model_id,
        session.mode.as_str(),
        CANDIDATES as i64 + 1
    ])?;
    let mut budget = Budget {
        rows: 250_000,
        bytes: 128 * 1024 * 1024,
    };
    let mut result = Check::Different;
    for _ in 0..CANDIDATES {
        let Some(row) = rows.next()? else {
            return Ok(result);
        };
        let id = row
            .get_ref(0)?
            .as_str()
            .ok()
            .filter(|s| Uuid::parse_str(s).is_ok());
        let Some(id) = id else {
            result = Check::Incomplete;
            continue;
        };
        match compare(tx, id, messages, supplied_times, &positions, &mut budget)? {
            Check::Identical => return Ok(Check::Identical),
            Check::Incomplete if budget.rows == 0 || budget.bytes == 0 => {
                return Ok(Check::Incomplete)
            }
            Check::Incomplete => result = Check::Incomplete,
            Check::Different => {}
        }
    }
    Ok(if rows.next()?.is_some() {
        Check::Incomplete
    } else {
        result
    })
}

fn compare(
    tx: &Transaction<'_>,
    id: &str,
    messages: &[Message],
    times: &[bool],
    positions: &HashMap<Uuid, usize>,
    budget: &mut Budget,
) -> Result<Check, StorageError> {
    // Check cheap shape and ownership first. No media or private data.
    let mut headers = tx.prepare_cached(
        "SELECT CASE WHEN octet_length(m.id)=36 THEN m.id END,
                CASE WHEN octet_length(m.role)<=9 THEN m.role END, m.created_at,
                EXISTS(SELECT 1 FROM session_fork_copies WHERE message_id=m.id)
         FROM messages m WHERE m.session_id=?1 ORDER BY m.seq",
    )?;
    let mut rows = headers.query([id])?;
    let mut local = Vec::with_capacity(messages.len());
    for (msg, &timed) in messages.iter().zip(times) {
        if budget.rows == 0 {
            return Ok(Check::Incomplete);
        }
        budget.rows -= 1;
        let Some(row) = rows.next()? else {
            return Ok(Check::Different);
        };
        if row.get_ref(1)?.as_str().ok() != Some(msg.role.as_str())
            || timed && row.get_ref(2)?.as_i64().ok() != Some(msg.created_at)
            || row.get::<_, bool>(3)?
        {
            return Ok(Check::Different);
        }
        let Some(key) = row
            .get_ref(0)?
            .as_str()
            .ok()
            .filter(|s| Uuid::parse_str(s).is_ok())
        else {
            return Ok(Check::Incomplete);
        };
        local.push(key.to_owned());
    }
    if rows.next()?.is_some() {
        return Ok(Check::Different);
    }

    // The inert imported reasoning marker is the only non-public part we
    // may ignore. A real replay row disqualifies the comparison, and its
    // contents never leave SQLite. Limit each payload before materializing.
    let marker = serde_json::to_string(&MessagePart::ProviderReplay(ProviderReplay {
        provider: "imported_history".into(),
        data: serde_json::Value::Null,
    }))?;
    let mut body = tx.prepare_cached(
        "SELECT m.id, CASE WHEN octet_length(p.kind)<=32 THEN p.kind END,
                CASE WHEN p.kind != 'provider_replay'
                AND octet_length(p.payload_json) <= ?2 THEN p.payload_json END
         FROM messages m JOIN message_parts p ON p.message_id=m.id
         WHERE m.session_id=?1 AND CASE WHEN p.kind='provider_replay'
           AND octet_length(p.payload_json)=octet_length(?3) THEN p.payload_json!=?3 ELSE 1 END
         ORDER BY m.seq, p.seq",
    )?;
    let per_part = MAX_PART_BYTES.min(budget.bytes as i64);
    let mut parts = body.query(params![id, per_part, marker])?;
    for (msg, key) in messages.iter().zip(&local) {
        for expected in msg.public_parts() {
            if budget.rows == 0 {
                return Ok(Check::Incomplete);
            }
            budget.rows -= 1;
            let Some(row) = parts.next()? else {
                return Ok(Check::Different);
            };
            if row.get_ref(0)?.as_str().ok() != Some(key.as_str())
                || row.get_ref(1)?.as_str().ok() != Some(expected.kind())
            {
                return Ok(Check::Different);
            }
            let ValueRef::Text(raw) = row.get_ref(2)? else {
                return Ok(Check::Incomplete);
            };
            // Compare the canonical bytes written by insert_parts. Decoding
            // an unfamiliar stored field into today's enum could erase it.
            let canonical = if let MessagePart::Compaction {
                summary,
                compacted_up_to_message_id,
            } = expected
            {
                let Some(target) = positions
                    .get(compacted_up_to_message_id)
                    .and_then(|index| local.get(*index))
                    .and_then(|key| Uuid::parse_str(key).ok())
                else {
                    return Ok(Check::Incomplete);
                };
                serde_json::to_vec(&MessagePart::Compaction {
                    summary: summary.clone(),
                    compacted_up_to_message_id: target,
                })?
            } else {
                serde_json::to_vec(expected)?
            };
            let Some(left) = budget.bytes.checked_sub(raw.len().max(canonical.len())) else {
                budget.bytes = 0;
                return Ok(Check::Incomplete);
            };
            budget.bytes = left;
            if raw != canonical {
                return Ok(Check::Different);
            }
        }
    }
    Ok(if parts.next()?.is_none() {
        Check::Identical
    } else {
        Check::Different
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::{CheckedImport, NewSession, SqliteRepository};
    use opencode_core::Role;
    use std::sync::Barrier;

    fn session() -> NewSession {
        NewSession::new("/local", "model").with_title("Local")
    }

    fn content(id: Uuid) -> Vec<Message> {
        vec![Message::new(
            id,
            Role::User,
            vec![MessagePart::text("one"), MessagePart::text("two")],
            12,
        )]
    }

    fn created(value: CheckedImport, warning: bool) -> Uuid {
        let CheckedImport::Created { review, incomplete } = value else {
            panic!("unexpected skip")
        };
        assert_eq!(incomplete, warning);
        review.root().id
    }

    #[test]
    fn simultaneous_checked_imports_commit_only_one_complete_session() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("imports.db");
        let one = SqliteRepository::open(&file).unwrap();
        let two = SqliteRepository::open(&file).unwrap();
        let ready = Barrier::new(2);
        let import = |repo: &SqliteRepository| {
            repo.import_session_unless_identical(&session(), &[true], |id| {
                let history = content(id);
                ready.wait();
                history
            })
            .unwrap()
        };
        let (a, b) = std::thread::scope(|threads| {
            let other = threads.spawn(|| import(&two));
            let first = import(&one);
            (first, other.join().unwrap())
        });
        let id = match (a, b) {
            (CheckedImport::Skipped, new) | (new, CheckedImport::Skipped) => created(new, false),
            _ => panic!("both writers created a new chat"),
        };
        assert_eq!(one.list_sessions().unwrap().len(), 1);
        let saved = two.load_messages(id).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].parts, content(id)[0].parts);
        assert!(one.delete_session(id).unwrap());
        let again = two
            .import_session_unless_identical(&session(), &[true], content)
            .unwrap();
        assert_ne!(id, created(again, false));
    }

    #[test]
    fn only_active_whole_transcripts_in_the_selected_workspace_qualify() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let import = || {
            repo.import_session_unless_identical(&session(), &[true], content)
                .unwrap()
        };
        let foreign = NewSession::new("/elsewhere", "model").with_title("Local");
        repo.import_session_history(&foreign, content).unwrap();
        let id = created(import(), false);
        let original = repo.get_session(id).unwrap();
        assert!(matches!(import(), CheckedImport::Skipped));
        assert_eq!(repo.get_session(id).unwrap(), original);
        let mut changed = repo.load_messages(id).unwrap().remove(0);
        changed.parts.reverse();
        repo.save_message(&changed).unwrap();
        let other = created(import(), false);
        assert_ne!(other, id);
        assert_eq!(repo.load_messages(id).unwrap(), vec![changed]);
        repo.set_session_archived(other, true).unwrap();
        let latest = created(import(), false);
        let mut row = repo.load_messages(latest).unwrap().remove(0);
        row.parts.push(MessagePart::ProviderReplay(ProviderReplay {
            provider: "private".into(),
            data: serde_json::json!({"value":"private"}),
        }));
        repo.save_message(&row).unwrap();
        assert_ne!(latest, created(import(), false));
        assert_eq!(repo.load_messages(latest).unwrap(), vec![row]);
        assert_eq!(repo.list_sessions().unwrap().len(), 5);
    }

    #[test]
    fn unknown_saved_fields_and_unresolved_compaction_edges_never_prove_equality() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let original = repo.import_session_history(&session(), content).unwrap();
        repo.lock().unwrap().execute("UPDATE message_parts SET payload_json=json_set(payload_json, '$.future', 'hidden') WHERE seq=0", []).unwrap();
        let value = repo
            .import_session_unless_identical(&session(), &[true], content)
            .unwrap();
        assert_ne!(created(value, false), original.root().id);
        let target = Uuid::new_v4();
        for _ in 0..2 {
            let value = repo
                .import_session_unless_identical(&session(), &[true], |id| {
                    let mut messages = content(id);
                    messages[0].parts.push(MessagePart::Compaction {
                        summary: "same".into(),
                        compacted_up_to_message_id: target,
                    });
                    messages
                })
                .unwrap();
            created(value, true);
        }
        assert_eq!(repo.list_sessions().unwrap().len(), 4);
    }

    #[test]
    fn inconclusive_or_failed_comparisons_never_reuse_an_owner() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        for _ in 0..=CANDIDATES {
            repo.create_session(&session()).unwrap();
        }
        let id = created(
            repo.import_session_unless_identical(&session(), &[true], content)
                .unwrap(),
            true,
        );
        assert_eq!(repo.load_messages(id).unwrap().len(), 1);
        // Even with a matching transcript a broken input cannot skip validation.
        assert!(matches!(
            repo.import_session_unless_identical(&session(), &[true], |_| content(id)),
            Err(StorageError::MessageSessionMismatch { .. })
        ));
        assert_eq!(repo.list_sessions().unwrap().len(), CANDIDATES + 2);
        let blank = repo
            .import_session_unless_identical(&session(), &[], |_| Vec::new())
            .unwrap();
        assert_ne!(created(blank, true), id);
    }
}
