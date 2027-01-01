//! Owner-bound desktop history. A caller can retain a small display proof for
//! a recording without retaining its bytes across the rest of the transcript.
use super::{
    finish_message, select_session, Message, MessagePart, Role, SessionRecord, SqliteRepository,
    StorageError,
};
use rusqlite::types::ValueRef;
use std::collections::BTreeMap;

// Bound even malformed recording rows before pulling their JSON into Rust.
// A supported 16 MiB file needs a little over 21 MiB of base64 on disk.
const MAX_RECORDING_ROW: i64 = 32 * 1024 * 1024;
const TIMELINE_SQL: &str = "
    SELECT m.seq,m.id,m.role,m.created_at,p.kind,
           CASE WHEN p.kind='recording' AND octet_length(p.payload_json)>?2
                THEN NULL ELSE p.payload_json END
    FROM messages m
    LEFT JOIN message_parts p ON p.message_id=m.id AND p.kind!='provider_replay'
    WHERE m.session_id=?1 ORDER BY m.seq,p.seq";

/// A display-only snapshot. Never use this for provider history, transcript
/// transfer or restoring a draft. Provider replay is omitted, and recording
/// data is replaced with a display proof at its public message/part ordinal.
pub struct TimelineProjection<P> {
    /// Authoritative version of the selected chat in this snapshot.
    pub session: SessionRecord,
    messages: Vec<Message>,
    previews: BTreeMap<usize, BTreeMap<usize, P>>,
}

impl<P> TimelineProjection<P> {
    /// Ordered public messages for rendering and task replay checks.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Previews for one message, keyed by its public part index.
    pub fn previews(&self, message: usize) -> Option<&BTreeMap<usize, P>> {
        self.previews.get(&message)
    }

    /// Consume the display snapshot after inspecting its history. Each row
    /// keeps the proofs for its public part indices. No message payload is
    /// copied into a second transcript.
    pub fn into_rows(
        self,
    ) -> (
        SessionRecord,
        impl ExactSizeIterator<Item = (Message, BTreeMap<usize, P>)>,
    ) {
        let mut previews = self.previews;
        let rows = self
            .messages
            .into_iter()
            .enumerate()
            .map(move |(index, message)| (message, previews.remove(&index).unwrap_or_default()));
        (self.session, rows)
    }
}

impl SqliteRepository {
    /// Match the immutable parts of a local navigation path in a single
    /// read transaction. No titles, messages or unrelated rows are read.
    pub fn matches_display_owners(
        &self,
        workspace: &str,
        owners: &[(uuid::Uuid, i64, Option<uuid::Uuid>)],
    ) -> Result<bool, StorageError> {
        if workspace.trim().is_empty() || owners.is_empty() {
            return Ok(false);
        }
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let mut query=tx.prepare_cached(
            "SELECT 1 FROM sessions WHERE id=?1 AND workspace_path=?2 AND created_at=?3 AND parent_id IS ?4",
        )?;
        for (id, created, parent) in owners {
            if !query.exists(rusqlite::params![
                id.to_string(),
                workspace,
                created,
                parent.map(|p| p.to_string())
            ])? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Read the current version of this same chat, including new appends.
    /// A replaced, moved, missing or regressed owner returns None. The small
    /// preview callback receives role, MIME type, optional name and base64.
    /// It runs inside the read transaction and must not access the repository.
    pub fn project_timeline<P>(
        &self,
        expected: &SessionRecord,
        mut preview: impl FnMut(Role, &str, Option<&str>, &str) -> P,
    ) -> Result<Option<TimelineProjection<P>>, StorageError> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let Some(session) = select_session(&tx, expected.id)? else {
            return Ok(None);
        };
        if session.workspace_path.trim().is_empty()
            || session.workspace_path != expected.workspace_path
            || session.created_at != expected.created_at
            || session.parent_id != expected.parent_id
            || session.updated_at < expected.updated_at
        {
            return Ok(None);
        }
        let mut projection = TimelineProjection {
            session,
            messages: Vec::new(),
            previews: BTreeMap::new(),
        };
        let mut statement = tx.prepare_cached(TIMELINE_SQL)?;
        let mut rows = statement.query((expected.id.to_string(), MAX_RECORDING_ROW))?;
        let mut current: Option<(i64, Message)> = None;
        while let Some(row) = rows.next()? {
            let seq: i64 = row.get(0)?;
            if current.as_ref().is_some_and(|(prev, _)| *prev != seq) {
                if let Some((_, message)) = current.take() {
                    projection.messages.push(message);
                }
            }
            let message = match current.as_mut() {
                Some((_, message)) => message,
                None => {
                    let next = finish_message(
                        expected.id,
                        &row.get::<_, String>(1)?,
                        &row.get::<_, String>(2)?,
                        row.get(3)?,
                        Vec::new(),
                    )?;
                    &mut current.insert((seq, next)).1
                }
            };
            let Some(kind) = row.get::<_, Option<String>>(4)? else {
                // Keep empty messages and messages containing only replay.
                continue;
            };
            // Borrow SQLite's current row instead of copying its complete
            // encoded payload before deserializing.
            let ValueRef::Text(payload) = row.get_ref(5)? else {
                return Err(StorageError::InvalidData {
                    column: "message_parts.payload_json",
                    value: "unavailable".into(),
                });
            };
            let mut part: MessagePart = serde_json::from_slice(payload)?;
            if part.kind() != kind {
                return Err(StorageError::InvalidData {
                    column: "message_parts.kind",
                    value: kind,
                });
            }
            if let MessagePart::Recording {
                media_type,
                name,
                data,
            } = &part
            {
                let proof = preview(message.role, media_type, name.as_deref(), data);
                // clear() would retain every recording's original capacity.
                // Drop untrusted long names along with the body. The preview
                // already has the metadata needed by the display consumer.
                part = MessagePart::recording("", "", None);
                projection
                    .previews
                    .entry(projection.messages.len())
                    .or_default()
                    .insert(message.parts.len(), proof);
            }
            message.parts.push(part);
        }
        if let Some((_, message)) = current {
            projection.messages.push(message);
        }
        Ok(Some(projection))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{encode_base64, recording::validate_recording_bytes, ProviderReplay};
    use rusqlite::StatementStatus;
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn one_ordered_read_retains_no_recording_buffers_across_messages_or_parts() {
        let root = tempfile::tempdir().unwrap();
        let db = SqliteRepository::open(root.path().join("history.sqlite")).unwrap();
        let initial = db
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        let replay = MessagePart::ProviderReplay(ProviderReplay {
            provider: "private".into(),
            data: json!({"note":"secret"}),
        });
        db.append_message(&Message::new(
            initial.id,
            Role::Assistant,
            vec![replay.clone()],
            1,
        ))
        .unwrap();
        let mut expected = Vec::new();
        // Five valid WAVs total 40 MiB encoded. Two in one turn catch a
        // projector that retains buffers until the end of a whole message.
        for count in [2, 2, 1] {
            let mut parts = vec![MessagePart::text("public"), replay.clone()];
            for _ in 0..count {
                let mut wave=b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec();
                wave.resize(6 * 1024 * 1024, u8::try_from(expected.len()).unwrap());
                let len = u32::try_from(wave.len()).unwrap();
                wave[4..8].copy_from_slice(&(len - 8).to_le_bytes());
                wave[40..44].copy_from_slice(&(len - 44).to_le_bytes());
                validate_recording_bytes("audio/wav", &wave).unwrap();
                let encoded = encode_base64(&wave);
                expected.push(blake3::hash(encoded.as_bytes()));
                parts.push(MessagePart::recording(
                    "audio/wav",
                    encoded,
                    Some("same.wav".into()),
                ));
            }
            db.append_message(&Message::new(initial.id, Role::User, parts, 2))
                .unwrap();
        }
        let current = db.update_session_title(initial.id, "current").unwrap();
        let mut count = 0;
        let timeline = db
            .project_timeline(&initial, |role, mime, name, data| {
                assert_eq!(role, Role::User);
                assert_eq!(mime, "audio/wav");
                assert_eq!(name, Some("same.wav"));
                assert_eq!(data.len(), 8 * 1024 * 1024);
                let hash = blake3::hash(data.as_bytes());
                assert_eq!(hash, expected[count]);
                count += 1;
                hash
            })
            .unwrap()
            .unwrap();
        assert_eq!(count, 5);
        assert_eq!(timeline.session, current);
        assert_eq!(timeline.messages().len(), 4);
        assert!(timeline.messages()[0].parts.is_empty());
        assert!(timeline.previews(0).is_none());
        let mut seen = 0;
        for (ordinal, message) in timeline.messages().iter().enumerate().skip(1) {
            assert_eq!(message.parts[0], MessagePart::text("public"));
            for (index, part) in message.parts.iter().enumerate().skip(1) {
                let MessagePart::Recording {
                    media_type,
                    data,
                    name,
                } = part
                else {
                    panic!("wrong part")
                };
                assert_eq!(data.capacity(), 0);
                assert_eq!(media_type.capacity(), 0);
                assert!(name.is_none());
                assert_eq!(timeline.previews(ordinal).unwrap()[&index], expected[seen]);
                seen += 1;
            }
        }
        assert_eq!(seen, 5);
        let before = timeline.messages()[1].parts.as_ptr();
        let (owner, mut rows) = timeline.into_rows();
        assert_eq!(owner, current);
        assert_eq!(rows.len(), 4);
        let (empty, blank) = rows.next().unwrap();
        assert!(empty.parts.is_empty() && blank.is_empty());
        let mut found = Vec::new();
        for (index, (message, proofs)) in rows.enumerate() {
            if index == 0 {
                assert_eq!(message.parts.as_ptr(), before);
            }
            for (part_index, proof) in proofs {
                assert!(
                    matches!(&message.parts[part_index], MessagePart::Recording { data, .. } if data.capacity() == 0)
                );
                found.push(proof);
            }
        }
        assert_eq!(found, expected);
        let connection = db.lock().unwrap();
        let query = connection.prepare_cached(TIMELINE_SQL).unwrap();
        assert_eq!(query.get_status(StatementStatus::Run), 1);
        assert_eq!(query.get_status(StatementStatus::Sort), 0);
    }

    #[test]
    fn display_owners_require_the_same_workspace_generation_and_parent_at_every_hop() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let root = db
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        let child = db
            .create_session(&NewSession::new("here", "model").with_parent_id(root.id))
            .unwrap();
        let owners = [
            (child.id, child.created_at, Some(root.id)),
            (root.id, root.created_at, None),
        ];
        assert!(db.matches_display_owners("here", &owners).unwrap());
        db.append_message(&Message::text(child.id, Role::Assistant, "done", 1))
            .unwrap();
        assert!(db.matches_display_owners("here", &owners).unwrap());
        assert!(!db.matches_display_owners("elsewhere", &owners).unwrap());
        assert!(!db.matches_display_owners("here", &[]).unwrap());
        for index in 0..2 {
            let mut wrong = owners;
            wrong[index].1 += 1;
            assert!(!db.matches_display_owners("here", &wrong).unwrap());
            wrong = owners;
            wrong[index].2 = Some(Uuid::new_v4());
            assert!(!db.matches_display_owners("here", &wrong).unwrap());
        }
        assert!(!db
            .matches_display_owners("here", &[(child.id, child.created_at, None)])
            .unwrap());
        assert!(!db
            .matches_display_owners("here", &[(Uuid::new_v4(), root.created_at, None)])
            .unwrap());
    }

    #[test]
    fn invalid_timeline_owners_never_reach_the_recording_projector() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db.create_session(&NewSession::new("here", "test")).unwrap();
        db.append_message(&Message::new(
            row.id,
            Role::User,
            vec![MessagePart::recording("audio/wav", "data", None)],
            1,
        ))
        .unwrap();
        let row = db.get_session(row.id).unwrap().unwrap();
        let rejected = |expected: &SessionRecord| {
            assert!(db
                .project_timeline(expected, |_, _, _, _| panic!("wrong owner"))
                .unwrap()
                .is_none())
        };
        for stale in [
            SessionRecord {
                id: Uuid::new_v4(),
                ..row.clone()
            },
            SessionRecord {
                workspace_path: "elsewhere".into(),
                ..row.clone()
            },
            SessionRecord {
                parent_id: Some(Uuid::new_v4()),
                ..row.clone()
            },
            SessionRecord {
                created_at: row.created_at + 1,
                ..row.clone()
            },
            SessionRecord {
                updated_at: row.updated_at + 1,
                ..row.clone()
            },
        ] {
            rejected(&stale);
        }
        db.move_session_to_workspace(row.id, "elsewhere").unwrap();
        rejected(&row);
    }

    #[test]
    fn invalid_or_oversized_recording_rows_fail_before_display() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db.create_session(&NewSession::new("here", "test")).unwrap();
        db.append_message(&Message::new(
            row.id,
            Role::User,
            vec![MessagePart::recording("audio/wav", "data", None)],
            1,
        ))
        .unwrap();
        for malformed in [
            "'{broken'",
            r#"'{"type":"text","text":"foreign"}'"#,
            "CAST(zeroblob(33554433) AS TEXT)",
        ] {
            db.lock()
                .unwrap()
                .execute(
                    &format!("UPDATE message_parts SET payload_json={malformed}"),
                    [],
                )
                .unwrap();
            let result = db.project_timeline(&row, |_, _, _, _| panic!("untrusted recording"));
            assert!(result.is_err());
            if malformed.starts_with("CAST") {
                assert!(matches!(
                    result,
                    Err(StorageError::InvalidData {
                        column: "message_parts.payload_json",
                        ..
                    })
                ));
            }
        }
    }
}
