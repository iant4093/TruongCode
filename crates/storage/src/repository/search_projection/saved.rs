//! Saved-message navigation, deliberately narrower than the flattened
//! workspace search. Never jump on a partial, hidden or synthetic match.
use super::{parse_role, Role, SearchBudget, SessionRecord, SqliteRepository, StorageError};
use opencode_core::agent::contains_background_result;
use rusqlite::{named_params, types::ValueRef};
use std::{
    borrow::Cow,
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

/// Complete prose from one eligible row. A title or provider call ID is
/// never a jump target. Recheck both UUIDs and the rendered text at use.
pub struct SavedText<'a> {
    /// Message inside the expected primary chat.
    pub message_id: Uuid,
    /// Changes even when a rewrite reuses the same message UUID.
    pub part_id: Uuid,
    /// User or assistant.
    pub role: Role,
    /// Original message timestamp in Unix milliseconds.
    pub created_at: i64,
    /// A complete, untruncated text part. Callers apply their display and
    /// credential policy before matching, excerpting or showing it.
    pub text: &'a str,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Plain<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    text: Cow<'a, str>,
}

// Count the same two roles as load_replay_messages, before any part
// filtering. In particular a newer tool call or attachment takes a Mini
// slot and does not entitle the caller to inspect an older prompt.
// The left joins preserve an owner sentinel for a valid but empty chat.
// Never load a sibling's body. Only the selected plain text can leave SQL.
const QUERY: &str = "
SELECT m.id,m.role,m.created_at,p.id,
    CASE WHEN octet_length(p.payload_json)<=:json
      AND NOT EXISTS(
        SELECT 1 FROM message_parts x WHERE x.message_id=m.id AND x.id!=p.id
          AND (m.role='user' OR x.kind NOT IN ('reasoning','provider_replay'))
      ) THEN p.payload_json END
  FROM sessions s
  LEFT JOIN messages m ON m.session_id=s.id AND m.role IN ('user','assistant')
      AND coalesce(:mini,:window)>0 AND (/*selection*/)
  LEFT JOIN message_parts p ON p.rowid=CASE WHEN NOT EXISTS(
      SELECT 1 FROM message_parts WHERE message_id=m.id LIMIT 1 OFFSET 128
  ) THEN (
      SELECT rowid FROM message_parts WHERE message_id=m.id AND kind='text'
      ORDER BY seq LIMIT 1
  ) END
 WHERE s.id=:owner AND s.parent_id IS NULL AND s.workspace_path=:workspace
   AND s.created_at=:created AND s.updated_at=:updated
   AND s.model_id=:model AND s.mode=:mode AND s.title=:title
";

impl SqliteRepository {
    /// True only for two handles sharing a connection. An independently
    /// opened connection to the same database has incomparable revisions.
    pub fn same_connection(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.connection, &other.connection)
    }

    /// Reject a pending search after an intervening write, including
    /// replacement of a part that did not update the session timestamp.
    /// Compare only on the same live repository (or one of its clones).
    /// Never compare different connections or a pinned export snapshot.
    /// This is an additional veto, not authority to display a message.
    pub fn saved_search_revision(&self) -> Result<(i64, u64), StorageError> {
        use std::sync::TryLockError;
        // This check can run in the input loop. Discard the stale candidate
        // instead of waiting behind a long repository operation.
        let db = self.connection.try_lock().map_err(|error| match error {
            TryLockError::Poisoned(_) => StorageError::LockPoisoned,
            TryLockError::WouldBlock => StorageError::Io(std::io::ErrorKind::WouldBlock.into()),
        })?;
        self.verify_approval_source()?;
        if !db.is_autocommit() {
            return Err(std::io::Error::other("search revision requires a live connection").into());
        }
        // data_version tracks commits from other connections, total_changes
        // covers our own writes. A rolled-back local edit may also veto.
        let external = db.query_row("PRAGMA main.data_version", [], |r| r.get(0))?;
        Ok((external, db.total_changes()))
    }

    /// Gate hydration when activating a saved search result. Use only on
    /// the reviewed_export snapshot for this session, then load from that
    /// same handle before dropping it. Never transfer this check to a new
    /// connection. A writable or unpinned connection fails closed.
    ///
    /// Count the actual decoder input, including empty messages and all
    /// trailing tool results after the Mini cutoff. Bound the row scan
    /// and sum stored byte lengths without fetching attachment bodies.
    pub fn saved_replay_fits(&self, id: Uuid, mini: Option<usize>) -> Result<bool, StorageError> {
        let db = self.lock()?;
        if db.is_autocommit() || !db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(false);
        }
        let active = crate::archive::unarchived_filter(&db)?;
        let fits = db.query_row(
            &format!(
                "
            SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.id=?1
                AND s.parent_id IS NULL {active})
              AND count(*)<=10000 AND coalesce(sum(bytes),0)<=8388608
              FROM (
                SELECT octet_length(p.payload_json) AS bytes
                  FROM messages m LEFT JOIN message_parts p ON p.message_id=m.id
                 WHERE m.session_id=?1
                   AND m.seq>=CASE WHEN ?2 IS NULL THEN -9223372036854775808 ELSE (
                     SELECT min(seq) FROM (
                       SELECT seq FROM messages WHERE session_id=?1 AND role IN ('user','assistant')
                       ORDER BY seq DESC LIMIT ?2
                     )
                   ) END
                 LIMIT 10001
              )"
            ),
            rusqlite::params![
                id.to_string(),
                mini.map(|n| i64::try_from(n).unwrap_or(i64::MAX))
            ],
            |r| r.get(0),
        )?;
        Ok(fits)
    }

    /// Visit complete plain messages newest first, including only the exact
    /// replay suffix in Mini. Pass a message ID to recheck one result. The
    /// same budget must be shared across candidates. A visitor returning
    /// false stops this chat. Do not re-enter the repository in the visitor.
    ///
    /// False means cancelled, exhausted on entry or stale. Discard any provisional hits. A
    /// reviewed_export snapshot can be used here without starting a nested
    /// transaction. Re-open a fresh one for confirmation and activation.
    pub fn visit_saved_text(
        &self,
        expected: &SessionRecord,
        mini_replay: Option<usize>,
        only_message: Option<Uuid>,
        budget: &mut SearchBudget,
        cancelled: &AtomicBool,
        mut visit: impl FnMut(SavedText<'_>) -> bool,
    ) -> Result<bool, StorageError> {
        let stopped = || cancelled.load(Ordering::Acquire);
        if expected.parent_id.is_some()
            || expected.workspace_path.trim().is_empty()
            || stopped()
            || budget.exhausted()
        {
            return Ok(false);
        }
        let db = self.lock()?;
        if stopped() {
            return Ok(false);
        }
        let active = crate::archive::unarchived_filter(&db)?;
        let capacity = budget.messages.min(budget.rows);
        let limit = mini_replay.unwrap_or(capacity).min(capacity);
        // A targeted recheck uses the primary key and the *same* Mini
        // cutoff. The ordinary path walks the reverse sequence index and
        // can stop at the first useful row without sorting payloads.
        let restriction = if only_message.is_some() {
            "m.id=:target AND (:mini IS NULL OR m.seq>=(
              SELECT min(seq) FROM (SELECT seq FROM messages WHERE session_id=:owner
                AND role IN ('user','assistant') ORDER BY seq DESC LIMIT :mini)))"
        } else {
            ":target IS NULL"
        };
        let query = QUERY.replace("/*selection*/", restriction);
        let mut statement = db.prepare_cached(&format!(
            "{query} {active} ORDER BY m.seq DESC LIMIT max(1,:window)"
        ))?;
        let mut rows = statement.query(named_params! {
            ":owner":expected.id.to_string(),
            ":workspace":expected.workspace_path,
            ":model":expected.model_id,
            ":mode":expected.mode.as_str(),
            ":title":expected.title,
            ":created":expected.created_at,
            ":updated":expected.updated_at,
            ":window":limit as i64,
            ":target":only_message.map(|id|id.to_string()),
            ":mini":mini_replay.map(|n|i64::try_from(n).unwrap_or(i64::MAX)),
            ":json":(budget.chars*12+64) as i64,
        })?;
        let mut current = false;
        while !stopped() && !budget.exhausted() {
            let Some(row) = rows.next()? else {
                break;
            };
            if stopped() {
                return Ok(false);
            }
            current = true;
            if row.get_ref(0)? == ValueRef::Null {
                break;
            }
            budget.messages -= 1;
            budget.rows -= 1;
            let ValueRef::Text(raw) = row.get_ref(4)? else {
                continue;
            };
            let Some(left) = budget.encoded.checked_sub(raw.len()) else {
                budget.encoded = 0;
                break;
            };
            budget.encoded = left;
            let Ok(part) = serde_json::from_slice::<Plain>(raw) else {
                continue;
            };
            let text = &part.text;
            if part.kind != "text"
                || text.is_empty()
                || text.contains('\0')
                || text.chars().nth(budget.chars).is_some()
                || contains_background_result(text)
            {
                continue;
            }
            let id = |index: usize| {
                row.get_ref(index)
                    .ok()?
                    .as_str()
                    .ok()?
                    .parse::<Uuid>()
                    .ok()
                    .filter(|id| !id.is_nil())
            };
            let (Some(message_id), Some(part_id)) = (id(0), id(3)) else {
                continue;
            };
            let Some(left) = budget.bytes.checked_sub(text.len()) else {
                budget.bytes = 0;
                break;
            };
            budget.bytes = left;
            if !visit(SavedText {
                message_id,
                part_id,
                role: parse_role(row.get_ref(1)?.as_str().unwrap_or_default())?,
                created_at: row.get(2)?,
                text,
            }) {
                break;
            }
        }
        Ok(current && !stopped())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, MessagePart as Part};

    fn owner(repo: &SqliteRepository, id: Uuid) -> SessionRecord {
        repo.get_session(id).unwrap().unwrap()
    }
    fn add(repo: &SqliteRepository, id: Uuid, role: Role, parts: Vec<Part>) -> Message {
        let m = Message::new(id, role, parts, 1234);
        repo.append_message(&m).unwrap();
        m
    }
    fn texts(
        repo: &SqliteRepository,
        owner: &SessionRecord,
        limit: Option<usize>,
        target: Option<Uuid>,
    ) -> Vec<(Uuid, Uuid, String)> {
        let mut data = Vec::new();
        assert!(repo
            .visit_saved_text(
                owner,
                limit,
                target,
                &mut SearchBudget::new(100, 32_000, 4096),
                &AtomicBool::new(false),
                |row| {
                    assert_eq!(row.created_at, 1234);
                    assert!(matches!(row.role, Role::Assistant | Role::User));
                    data.push((row.message_id, row.part_id, row.text.into()));
                    true
                }
            )
            .unwrap());
        data
    }

    #[test]
    fn review_uses_sparse_mini_suffix_before_filtering_and_skips_private_parts() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let id = db
            .create_session(&NewSession::new("home", "model"))
            .unwrap()
            .id;
        let old = add(&db, id, Role::User, vec![Part::text("older")]);
        add(
            &db,
            id,
            Role::User,
            vec![
                Part::text("attachment"),
                Part::image("image/png", "a".repeat(1_000_000), None),
            ],
        );
        add(
            &db,
            id,
            Role::Assistant,
            vec![
                Part::text("call"),
                Part::tool_call("id", "read", serde_json::json!({"path":"secret"})),
            ],
        );
        add(
            &db,
            id,
            Role::Assistant,
            vec![Part::text("split"), Part::text("body")],
        );
        add(
            &db,
            id,
            Role::User,
            vec![Part::text("synthetic <background-result code=1>")],
        );
        add(&db, id, Role::User, vec![Part::text("hidden\0text")]);
        let latest = add(
            &db,
            id,
            Role::Assistant,
            vec![
                Part::reasoning("secret notes", None),
                Part::text("café 🌎\n\"text\""),
            ],
        );
        add(&db, id, Role::System, vec![Part::text("system")]);
        add(&db, id, Role::Tool, vec![Part::text("output")]);
        add(
            &db,
            id,
            Role::User,
            vec![
                Part::reasoning("not a prompt", None),
                Part::text("mixed user"),
            ],
        );
        db.lock().unwrap().execute_batch(
            "UPDATE messages SET seq=seq+100 WHERE seq>=2;
             UPDATE message_parts SET payload_json='not json' WHERE kind IN ('image','tool_call','reasoning');").unwrap();
        let session = owner(&db, id);
        let all = texts(&db, &session, None, None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].0, latest.id);
        assert_eq!(all[0].2, "café 🌎\n\"text\"");
        assert_eq!(all[1].0, old.id);
        assert_eq!(texts(&db, &session, Some(2), None), all[..1]);
        assert_eq!(texts(&db, &session, Some(2), Some(latest.id)), all[..1]);
        assert!(texts(&db, &session, Some(2), Some(old.id)).is_empty());
        assert!(texts(&db, &session, Some(1), None).is_empty());
        assert!(texts(&db, &session, Some(0), None).is_empty());
        assert!(texts(&db, &session, None, Some(Uuid::new_v4())).is_empty());
    }

    #[test]
    fn cancelling_stops_before_the_next_record_and_budgets_never_emit_a_prefix() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let id = db
            .create_session(&NewSession::new("home", "model"))
            .unwrap()
            .id;
        for text in ["one", "two", "☃☃"] {
            add(&db, id, Role::User, vec![Part::text(text)]);
        }
        let session = owner(&db, id);
        let stop = AtomicBool::new(false);
        let mut calls = 0;
        assert!(!db
            .visit_saved_text(
                &session,
                None,
                None,
                &mut SearchBudget::new(10, 90, 20),
                &stop,
                |field| {
                    calls += 1;
                    assert_eq!(field.text, "☃☃");
                    stop.store(true, Ordering::Release);
                    true
                }
            )
            .unwrap());
        assert_eq!(calls, 1);
        assert!(!db
            .visit_saved_text(
                &session,
                None,
                None,
                &mut SearchBudget::new(10, 90, 20),
                &stop,
                |_| panic!("cancelled")
            )
            .unwrap());
        stop.store(false, Ordering::Release);
        for (chars, bytes, count, expected) in [
            (1, 100, 3, None),
            (2, 5, 3, None),
            (2, 6, 3, Some("☃☃")),
            (8, 100, 1, Some("☃☃")),
        ] {
            let mut emitted = Vec::new();
            assert!(db
                .visit_saved_text(
                    &session,
                    None,
                    None,
                    &mut SearchBudget::new(count, bytes, chars),
                    &stop,
                    |row| {
                        emitted.push(row.text.to_owned());
                        true
                    }
                )
                .unwrap());
            assert_eq!(emitted, expected.into_iter().collect::<Vec<_>>());
        }
        let mut single = Vec::new();
        assert!(db
            .visit_saved_text(
                &session,
                None,
                None,
                &mut SearchBudget::new(100, 100, 20),
                &stop,
                |row| {
                    single.push(row.text.to_owned());
                    false
                }
            )
            .unwrap());
        assert_eq!(single, ["☃☃"]);
    }

    #[test]
    fn oversized_part_lists_and_invalid_bodies_cannot_evade_the_work_limits() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let id = db
            .create_session(&NewSession::new("home", "model"))
            .unwrap()
            .id;
        add(&db, id, Role::User, vec![Part::text("ok")]);
        let mut parts = vec![Part::reasoning("ignored", None); 128];
        parts.push(Part::text("over limit"));
        add(&db, id, Role::Assistant, parts);
        let session = owner(&db, id);
        let hit = texts(&db, &session, None, None);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].2, "ok");
        let last = add(&db, id, Role::User, vec![Part::text("untrusted")]);
        db.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json=?1 WHERE message_id=?2",
                ["!".repeat(1024), last.id.to_string()],
            )
            .unwrap();
        let session = owner(&db, id);
        let mut budget = SearchBudget::new(3, 2, 128);
        assert!(db
            .visit_saved_text(
                &session,
                None,
                None,
                &mut budget,
                &AtomicBool::new(false),
                |_| panic!("exhausted")
            )
            .unwrap());
        assert!(budget.exhausted());
    }

    #[test]
    fn pinned_search_drops_its_target_on_archive_or_same_uuid_rewrite() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("local.db");
        let db = SqliteRepository::open(&path).unwrap();
        let id = db
            .create_session(&NewSession::new("home", "model"))
            .unwrap()
            .id;
        let mut m = add(&db, id, Role::User, vec![Part::text("original")]);
        let session = owner(&db, id);
        let snapshot = SqliteRepository::reviewed_export(&path, "home", &session)
            .unwrap()
            .unwrap();
        let hit = texts(&snapshot, &session, None, Some(m.id));
        m.parts[0] = Part::text("replacement");
        db.save_message(&m).unwrap();
        let shown = texts(&db, &owner(&db, id), None, Some(m.id));
        assert_eq!(hit[0].0, shown[0].0);
        assert_ne!(hit[0].1, shown[0].1);
        assert_eq!(shown[0].2, "replacement");
        assert_eq!(texts(&snapshot, &session, None, None), hit);
        drop(snapshot);
        let child = db
            .create_session(&NewSession::new("home", "model").with_parent_id(id))
            .unwrap();
        let revoked = |expected: &SessionRecord| {
            !db.visit_saved_text(
                expected,
                None,
                None,
                &mut SearchBudget::new(1, 100, 32),
                &AtomicBool::new(false),
                |_| panic!("not owned"),
            )
            .unwrap()
        };
        assert!(revoked(&child));
        let mut stale = owner(&db, id);
        stale.workspace_path = "elsewhere".into();
        assert!(revoked(&stale));
        db.set_session_archived(id, true).unwrap();
        assert!(revoked(&owner(&db, id)));
    }
    #[test]
    fn activation_budget_pins_the_exact_mini_tail_and_counts_late_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("chats.db");
        let db = SqliteRepository::open(&path).unwrap();
        let id = db
            .create_session(&NewSession::new("home", "model"))
            .unwrap()
            .id;
        let snapshot = || {
            SqliteRepository::reviewed_export(&path, "home", &owner(&db, id))
                .unwrap()
                .unwrap()
        };
        assert!(!db.saved_replay_fits(id, None).unwrap());
        assert!(snapshot().saved_replay_fits(id, None).unwrap());
        assert!(!snapshot().saved_replay_fits(Uuid::new_v4(), None).unwrap());
        let heavy = add(&db, id, Role::User, vec![Part::text("old")]);
        db.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json=zeroblob(8388609) WHERE message_id=?1",
                [heavy.id.to_string()],
            )
            .unwrap();
        let last = add(&db, id, Role::Assistant, vec![Part::text("hit")]);
        db.lock()
            .unwrap()
            .execute(
                "UPDATE messages SET seq=seq+70 WHERE id=?1",
                [last.id.to_string()],
            )
            .unwrap();
        let first = snapshot();
        assert!(!first.saved_replay_fits(id, None).unwrap());
        assert!(!first.saved_replay_fits(id, Some(2)).unwrap());
        assert!(first.saved_replay_fits(id, Some(1)).unwrap());
        let trailing = add(&db, id, Role::Tool, vec![Part::text("after")]);
        db.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json=zeroblob(8388608) WHERE message_id=?1",
                [trailing.id.to_string()],
            )
            .unwrap();
        assert!(first.saved_replay_fits(id, Some(1)).unwrap());
        assert_eq!(first.load_replay_messages(id, 1).unwrap(), vec![last]);
        let newer = snapshot();
        assert!(!newer.saved_replay_fits(id, Some(1)).unwrap());
        assert!(newer.saved_replay_fits(id, Some(0)).unwrap());
    }

    #[test]
    fn activation_budget_counts_even_empty_messages_and_multiple_parts() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("chats.db");
        let db = SqliteRepository::open(&path).unwrap();
        let id = db
            .create_session(&NewSession::new("home", "model"))
            .unwrap()
            .id;
        let snapshot = || {
            SqliteRepository::reviewed_export(&path, "home", &owner(&db, id))
                .unwrap()
                .unwrap()
        };
        add(&db, id, Role::User, vec![Part::text("a"), Part::text("b")]);
        db.lock()
            .unwrap()
            .execute(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<9998)
             INSERT INTO messages(id,session_id,seq,role,created_at)
             SELECT printf('00000000-0000-0000-0000-%012d',i),?1,i+1,'tool',42 FROM n",
                [id.to_string()],
            )
            .unwrap();
        assert!(snapshot().saved_replay_fits(id, None).unwrap());
        add(&db, id, Role::Tool, vec![]);
        assert!(!snapshot().saved_replay_fits(id, None).unwrap());
        assert!(!snapshot().saved_replay_fits(id, Some(1)).unwrap());
        add(&db, id, Role::Assistant, vec![Part::text("newer")]);
        assert!(snapshot().saved_replay_fits(id, Some(1)).unwrap());
    }
    #[test]
    fn search_revision_detects_same_owner_rewrites_from_either_connection() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("recent.db");
        let db = SqliteRepository::open(&path).unwrap();
        let other = SqliteRepository::open(&path).unwrap();
        let id = db
            .create_session(&NewSession::new("home", "model"))
            .unwrap()
            .id;
        let mut message = add(&db, id, Role::User, vec![Part::text("one")]);
        let expected = owner(&db, id);
        let snap = SqliteRepository::reviewed_export(&path, "home", &expected)
            .unwrap()
            .unwrap();
        assert!(snap.saved_search_revision().is_err());
        assert!(!db.same_connection(&snap));
        assert!(!db.same_connection(&other));
        assert!(db.same_connection(&db.clone()));
        let first = db.saved_search_revision().unwrap();
        assert_eq!(db.clone().saved_search_revision().unwrap(), first);
        message.parts[0] = Part::text("two");
        other.save_message(&message).unwrap();
        let second = db.saved_search_revision().unwrap();
        assert_ne!(second.0, first.0);
        assert_eq!(second.1, first.1);
        assert_eq!(owner(&db, id), expected);
        message.parts[0] = Part::text("one");
        db.clone().save_message(&message).unwrap();
        let last = db.saved_search_revision().unwrap();
        assert!(last.1 > second.1);
        assert_eq!(owner(&db, id), expected);
        let held = db.lock().unwrap();
        assert!(
            matches!(db.saved_search_revision(),Err(StorageError::Io(error)) if error.kind()==std::io::ErrorKind::WouldBlock)
        );
        drop(held);
        assert_eq!(db.saved_search_revision().unwrap(), last);
    }
}
