//! Read only the transcript fields used for local search, in sequence order.
//! A single SQLite snapshot ties those fields to the selected primary chat.
use std::sync::atomic::{AtomicBool, Ordering};

use super::{parse_role, raw_session, Role, SessionRecord, SqliteRepository, StorageError};
use crate::recall::RecallRange;
use opencode_core::agent::TODO_SECTION_HEADING;
use opencode_core::recording::{recording_kind, sanitize_recording_name};
use rusqlite::{params, types::ValueRef, Row};
use uuid::Uuid;

mod saved;
pub use saved::SavedText;

// Guard the SQLite JSON parser separately from the much smaller returned
// fields. This covers the largest supported recording after base64 encoding.
const MAX_PART_BYTES: usize = 32 * 1024 * 1024;
// Empty fields and null nodes in tool arguments cost work even when they
// contribute no searchable text. Share their ceiling across all candidates.
const MAX_ROWS: usize = 1_000_000;
const MAX_CHARS: usize = 16_000;

/// Match the existing recording labels in each search view.
#[derive(Clone, Copy)]
pub enum RecordingSearch {
    /// Desktop searches explicit attachment names only.
    FileName,
    /// The terminal displays an audio/video label and a safe default name.
    KindAndName,
}

/// Choose the representation of recording labels and restrict transcript
/// matches by message time. Titles are filtered by the caller separately.
#[derive(Clone, Copy)]
pub struct SearchProjection {
    labels: RecordingSearch,
    range: RecallRange,
}

impl RecordingSearch {
    /// Match only messages created in this inclusive interval.
    pub fn in_range(self, range: RecallRange) -> SearchProjection {
        SearchProjection {
            labels: self,
            range,
        }
    }
}

impl From<RecordingSearch> for SearchProjection {
    fn from(labels: RecordingSearch) -> Self {
        labels.in_range(RecallRange::default())
    }
}

/// One bounded, borrowed field. Only chat prose can be a jump target.
pub struct SearchField<'a> {
    /// Plain transcript field or flattened tool text.
    pub text: &'a str,
    /// True for a tool call, result, or tool-role text or filename.
    pub tool: bool,
    /// User or assistant text message, if available.
    pub message_id: Option<Uuid>,
}

/// Work remaining across a single ranked search, including nonmatching rows.
pub struct SearchBudget {
    messages: usize,
    bytes: usize,
    chars: usize,
    rows: usize,
    // Bound JSON work separately: a malformed or synthetic body must
    // consume budget even though none of its text leaves storage.
    encoded: usize,
}

impl SearchBudget {
    /// Apply caller limits up to the supported search ceilings.
    pub fn new(messages: usize, bytes: usize, chars_per_part: usize) -> Self {
        Self {
            messages: messages.min(20_000),
            bytes: bytes.min(8_000_000),
            chars: chars_per_part.min(MAX_CHARS),
            rows: MAX_ROWS,
            encoded: bytes.min(8_000_000) * 6 + messages.min(20_000) * 64,
        }
    }

    /// Stop before visiting another candidate when any budget is consumed.
    pub fn exhausted(&self) -> bool {
        self.messages == 0
            || self.bytes == 0
            || self.chars == 0
            || self.rows == 0
            || self.encoded == 0
    }

    fn field(
        &mut self,
        text: &str,
        tool: bool,
        message_id: Option<Uuid>,
        visit: &mut impl FnMut(SearchField<'_>),
    ) {
        let slice = match text.char_indices().nth(self.chars) {
            Some((end, _)) => &text[..end],
            None => text,
        };
        // Account for the entire last bounded field, as in the original
        // search. Do not split a character or a match at the byte boundary.
        self.bytes = self.bytes.saturating_sub(slice.len());
        visit(SearchField {
            text: slice,
            tool,
            message_id,
        });
    }
}

// Allow four bytes per Unicode character, with a 128-byte minimum prefix
// for recognizing text envelopes. Byte substrings preserve embedded NULs. Media
// yields one bounded tuple from one extraction, never the data member.
// A left join keeps the message budget exact even for system/empty messages.
// json_tree streams argument keys and scalar values, without returning whole
// objects, arrays or tool-result images. Column 4 marks continuation rows.
// Disk search has no live task guard. Keep the public todowrite name,
// suppress arguments and outputs, and strip only the generated task suffix
// recognized by desktop task replay. Both operands of instr are blobs so
// its byte offset remains correct for Unicode and embedded NULs.
const FIELDS: &str = "
SELECT m.seq,m.id,m.role,p.kind,node.parent IS NOT NULL,
    CASE
      WHEN node.parent IS NOT NULL OR p.kind IS NULL OR octet_length(p.payload_json)>?2 THEN NULL
      WHEN p.kind IN ('image','document','recording') THEN
        substr(CAST(json_extract(p.payload_json,'$.type','$.media_type','$.name') AS BLOB),1,4096)
      WHEN json_extract(p.payload_json,'$.type') IS NOT p.kind THEN NULL
      WHEN p.kind='text' AND json_type(p.payload_json,'$.text')='text' THEN
        -- Even tiny previews must recognize a reserved observation header.
        substr(CAST(json_extract(p.payload_json,'$.text') AS BLOB),1,max(128,?3))
      WHEN p.kind='compaction' AND json_type(p.payload_json,'$.summary')='text' THEN
        substr(CAST(json_extract(p.payload_json,'$.summary') AS BLOB),1,
          min(?3,coalesce(nullif(instr(CAST(json_extract(p.payload_json,'$.summary') AS BLOB),?6),0)-1,?3)))
      WHEN p.kind IN ('tool_call','tool_result') AND json_type(p.payload_json,'$.name')='text' THEN
        substr(CAST(json_extract(p.payload_json,'$.name') AS BLOB),1,?3)
    END,
    CASE WHEN p.kind='tool_result' AND octet_length(p.payload_json)<=?2 THEN
      CASE
        WHEN json_extract(p.payload_json,'$.type') IS NOT 'tool_result' THEN NULL
        WHEN json_extract(p.payload_json,'$.name')='todowrite' THEN x''
        WHEN json_type(p.payload_json,'$.output')='text' THEN
          substr(CAST(json_extract(p.payload_json,'$.output') AS BLOB),1,?3)
      END
    END,
    CASE WHEN node.parent IS NOT NULL AND typeof(node.key)='text' THEN
      substr(CAST(node.key AS BLOB),1,?3)
    END,
    node.type,
    CASE
      WHEN node.type='text' THEN substr(CAST(node.atom AS BLOB),1,?3)
      -- json_tree rounds u64 above i64 to REAL. Keep its original spelling
      -- for ordinary calls, without a second path walk per integer in huge
      -- argument lists. Never use a rounded number as a searchable ID.
      WHEN node.type='integer' AND typeof(node.atom)='real' THEN
        CASE WHEN octet_length(p.payload_json)<=64000 THEN
          substr(CAST(p.payload_json -> node.fullkey AS BLOB),1,21)
        END
      ELSE node.atom
    END
FROM messages m
LEFT JOIN message_parts p ON p.message_id=m.id
    AND m.role IN ('user','assistant','tool')
    AND p.kind IN ('text','compaction','image','document','recording','tool_call','tool_result')
LEFT JOIN json_tree(
    CASE WHEN p.kind='tool_call' AND octet_length(p.payload_json)<=?2 THEN
      CASE WHEN json_extract(p.payload_json,'$.type')='tool_call'
        AND json_type(p.payload_json,'$.name')='text'
        AND json_extract(p.payload_json,'$.name')!='todowrite'
        THEN p.payload_json END
    END, '$.arguments'
) node ON true
WHERE m.session_id=?1 AND m.created_at BETWEEN ?7 AND ?8 AND m.seq<=coalesce((
    SELECT seq FROM messages WHERE session_id=?1 AND created_at BETWEEN ?7 AND ?8
    ORDER BY seq LIMIT 1 OFFSET ?4
),9223372036854775807)
ORDER BY m.seq,p.seq LIMIT ?5";

impl SqliteRepository {
    /// Read session and archive metadata in one snapshot. The initial list
    /// is used to resolve visible projects. A targeted read rechecks at most
    /// the 500 candidates in a desktop search before results are delivered.
    /// Cancellation discards any partial list, including archived rows.
    pub fn search_session_rows(
        &self,
        workspace: Option<&str>,
        ids: Option<&[Uuid]>,
        cancelled: &AtomicBool,
    ) -> Result<Vec<(SessionRecord, Option<bool>)>, StorageError> {
        self.search_session_rows_in_range(workspace, ids, RecallRange::default(), cancelled)
    }

    /// Before limiting the candidate set, admit chats whose title was created
    /// in range or which have a potentially searchable part in range. Only
    /// metadata is examined. Visitors must still check exact ownership, the
    /// title date and individual field dates before returning any text.
    pub fn search_session_rows_in_range(
        &self,
        workspace: Option<&str>,
        ids: Option<&[Uuid]>,
        range: RecallRange,
        cancelled: &AtomicBool,
    ) -> Result<Vec<(SessionRecord, Option<bool>)>, StorageError> {
        if cancelled.load(Ordering::Acquire) || ids.is_some_and(<[Uuid]>::is_empty) {
            return Ok(Vec::new());
        }
        if let Some(ids) = ids {
            if ids.len() > 500 {
                return Err(rusqlite::Error::InvalidParameterCount(ids.len(), 500).into());
            }
        }
        let subset = ids.map(serde_json::to_string).transpose()?;
        let db = self.lock()?;
        let archived = if crate::archive::unarchived_filter(&db)?.is_empty() {
            "NULL"
        } else {
            "(SELECT archived FROM session_archives WHERE session_id=s.id)"
        };
        let project = if workspace.is_some() {
            "s.workspace_path=?1"
        } else {
            "?1 IS NULL"
        };
        let selected = if ids.is_some() {
            "s.id IN (SELECT value FROM json_each(?2))"
        } else {
            "?2 IS NULL"
        };
        let mut statement = db.prepare_cached(&format!(
            "SELECT s.id,s.parent_id,s.title,s.workspace_path,s.mode,s.model_id,s.created_at,s.updated_at,{archived}
             FROM sessions s WHERE {project} AND {selected} AND
             (s.created_at BETWEEN ?3 AND ?4 OR EXISTS(
                SELECT 1 FROM messages m JOIN message_parts p ON p.message_id=m.id
                 WHERE m.session_id=s.id AND m.created_at BETWEEN ?3 AND ?4
                   AND m.role IN ('user','assistant','tool')
                   AND p.kind IN ('text','compaction','image','document','recording','tool_call','tool_result')))"
        ))?;
        let (since, until) = range.bounds();
        let mut rows = statement.query(params![workspace, subset, since, until])?;
        let mut result = Vec::new();
        while !cancelled.load(Ordering::Acquire) {
            let Some(row) = rows.next()? else {
                return Ok(result);
            };
            result.push((raw_session(row)?.into_record()?, row.get(8)?));
        }
        Ok(Vec::new())
    }

    /// Visit fields from the exact primary, workspace and archive state
    /// selected by the caller. False skips the entire candidate, including
    /// title matches. The callback runs inside a read snapshot and must not
    /// re-enter the repository. Discard accumulated matches on error.
    pub fn visit_search_fields(
        &self,
        expected: &SessionRecord,
        archived: bool,
        projection: impl Into<SearchProjection>,
        budget: &mut SearchBudget,
        visit: impl FnMut(SearchField<'_>),
    ) -> Result<bool, StorageError> {
        self.visit_search_fields_cancellable(
            expected,
            archived,
            projection,
            budget,
            &AtomicBool::new(false),
            visit,
        )
    }

    /// Like [`Self::visit_search_fields`], with cancellation checked even for
    /// private or empty rows which produce no callback. False also means
    /// the caller must discard all partial results for an interrupted scan.
    /// Neither the flag nor the field visitor may acquire another lock.
    pub fn visit_search_fields_cancellable(
        &self,
        expected: &SessionRecord,
        archived: bool,
        projection: impl Into<SearchProjection>,
        budget: &mut SearchBudget,
        cancelled: &AtomicBool,
        mut visit: impl FnMut(SearchField<'_>),
    ) -> Result<bool, StorageError> {
        if cancelled.load(Ordering::Acquire)
            || budget.exhausted()
            || expected.parent_id.is_some()
            || expected.workspace_path.trim().is_empty()
        {
            return Ok(false);
        }
        let mut db = self.lock()?;
        if cancelled.load(Ordering::Acquire) {
            return Ok(false);
        }
        let tx = db.transaction()?;
        let active = crate::archive::unarchived_filter(&tx)?;
        let filter = if archived {
            if active.is_empty() {
                return Ok(false);
            }
            "AND EXISTS(SELECT 1 FROM session_archives WHERE session_id=s.id AND archived=1)"
        } else {
            active
        };
        let id = expected.id.to_string();
        let owned: bool = tx
            .prepare_cached(&format!(
                "SELECT EXISTS(SELECT 1 FROM sessions s WHERE s.id=?1 AND s.parent_id IS NULL
             AND workspace_path=?2 AND created_at=?3 AND updated_at=?4
             AND mode=?5 AND model_id=?6 AND title=?7 {filter})"
            ))?
            .query_row(
                params![
                    id,
                    expected.workspace_path,
                    expected.created_at,
                    expected.updated_at,
                    expected.mode.as_str(),
                    expected.model_id,
                    expected.title
                ],
                |row| row.get(0),
            )?;
        if !owned {
            return Ok(false);
        }
        let SearchProjection { labels, range } = projection.into();
        let (since, until) = range.bounds();
        let max_bytes = budget.chars * 4;
        let marker = format!("\n\n{TODO_SECTION_HEADING}\n- [");
        let mut statement = tx.prepare_cached(FIELDS)?;
        let mut rows = statement.query(params![
            id,
            MAX_PART_BYTES as i64,
            max_bytes as i64,
            (budget.messages - 1) as i64,
            budget.rows as i64,
            marker.as_bytes(),
            since,
            until,
        ])?;
        let mut previous = None;
        let mut observation = false;
        let mut call = None::<String>;
        while !cancelled.load(Ordering::Acquire) {
            let Some(row) = rows.next()? else {
                break;
            };
            if cancelled.load(Ordering::Acquire) {
                return Ok(false);
            }
            budget.rows -= 1;
            if row.get::<_, bool>(4)? {
                if let Some(text) = call.as_mut() {
                    append_argument(row, text, max_bytes)?;
                }
                continue;
            }
            if let Some(text) = call.take() {
                budget.field(&text, true, None, &mut visit);
                if cancelled.load(Ordering::Acquire) {
                    return Ok(false);
                }
                if budget.bytes == 0 {
                    break;
                }
            }
            let seq: i64 = row.get(0)?;
            if previous != Some(seq) {
                budget.messages -= 1;
                previous = Some(seq);
                observation = false;
            }
            let Some(field) = prefix(row, 5)? else {
                continue;
            };
            let role = parse_role(row.get_ref(2)?.as_str().unwrap_or_default())?;
            let kind = row.get_ref(3)?.as_str().unwrap_or_default();
            // A matching tail can produce a snippet with no envelope in
            // sight. Omit the user-channel observation here, before ranking
            // or truncating, including any trailing parts. Keep charging
            // scan limits and don't suppress ordinary prose about reports.
            if observation
                || (role == Role::User
                    && kind == "text"
                    && opencode_core::agent::starts_with_background_result(field))
            {
                observation = true;
                budget.field(field, false, None, &mut |_| {});
                if budget.bytes == 0 {
                    break;
                }
                continue;
            }
            match kind {
                "tool_call" => {
                    let mut text = String::new();
                    append_token(&mut text, field, max_bytes);
                    append_argument(row, &mut text, max_bytes)?;
                    call = Some(text);
                }
                "tool_result" => {
                    let Some(output) = prefix(row, 6)? else {
                        continue;
                    };
                    let mut text = String::new();
                    append_token(&mut text, field, max_bytes);
                    if field != "todowrite" {
                        append_token(&mut text, output, max_bytes);
                    }
                    budget.field(&text, true, None, &mut visit);
                }
                "text" => {
                    let jump = matches!(role, Role::User | Role::Assistant)
                        .then(|| row.get_ref(1).ok()?.as_str().ok()?.parse::<Uuid>().ok())
                        .flatten()
                        .filter(|id| !id.is_nil());
                    budget.field(field, role == Role::Tool, jump, &mut visit);
                }
                "compaction" => budget.field(field, false, None, &mut visit),
                "image" | "document" | "recording" => {
                    if let Some(label) = attachment_name(field, kind, role, labels) {
                        budget.field(&label, role == Role::Tool, None, &mut visit);
                    }
                }
                _ => {}
            }
            if budget.bytes == 0 {
                break;
            }
        }
        if cancelled.load(Ordering::Acquire) {
            return Ok(false);
        }
        if let Some(text) = call {
            budget.field(&text, true, None, &mut visit);
        }
        Ok(!cancelled.load(Ordering::Acquire))
    }
}

fn attachment_name(raw: &str, kind: &str, role: Role, labels: RecordingSearch) -> Option<String> {
    let (tag, mime, name): (String, Option<String>, Option<String>) =
        serde_json::from_str(raw).ok()?;
    if tag != kind {
        return None;
    }
    if kind != "recording" {
        return name;
    }
    if role != Role::User {
        return None;
    }
    let mime = mime?;
    let category = recording_kind(&mime)?;
    match labels {
        RecordingSearch::FileName => name
            .as_deref()
            .map(|n| sanitize_recording_name(&mime, Some(n))),
        RecordingSearch::KindAndName => Some(format!(
            "{category} {}",
            sanitize_recording_name(&mime, name.as_deref())
        )),
    }
}

fn prefix<'a>(row: &'a Row<'_>, index: usize) -> Result<Option<&'a str>, StorageError> {
    let ValueRef::Blob(bytes) = row.get_ref(index)? else {
        return Ok(None);
    };
    Ok(match std::str::from_utf8(bytes) {
        Ok(value) => Some(value),
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&bytes[..e.valid_up_to()]).ok(),
        Err(_) => None,
    })
}

fn append_argument(row: &Row<'_>, text: &mut String, limit: usize) -> Result<(), StorageError> {
    if text.len() >= limit {
        return Ok(());
    }
    if let Some(key) = prefix(row, 7)? {
        append_token(text, key, limit);
    }
    match row.get_ref(8)?.as_str().unwrap_or_default() {
        "text" => {
            if let Some(value) = prefix(row, 9)? {
                append_token(text, value, limit);
            }
        }
        kind @ ("true" | "false") => append_token(text, kind, limit),
        "integer" | "real" => match row.get_ref(9)? {
            ValueRef::Integer(value) => append_token(text, &value.to_string(), limit),
            ValueRef::Blob(raw) => {
                if let Ok(number) = serde_json::from_slice::<u64>(raw) {
                    append_token(text, &number.to_string(), limit);
                }
            }
            ValueRef::Real(value) => {
                if let Some(number) = serde_json::Number::from_f64(value) {
                    append_token(text, &number.to_string(), limit);
                }
            }
            _ => {}
        },
        _ => {}
    }
    Ok(())
}

fn append_token(out: &mut String, token: &str, max_bytes: usize) {
    if out.len() >= max_bytes {
        return;
    }
    if !out.is_empty() && !out.ends_with(' ') {
        out.push(' ');
    }
    for character in token.chars() {
        let replacement = if character.is_control() || character.is_whitespace() {
            ' '
        } else {
            character
        };
        if out.len() + replacement.len_utf8() > max_bytes {
            return;
        }
        out.push(replacement);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, MessagePart};
    use serde_json::json;

    type Hits = Vec<(bool, Option<Uuid>, String)>;
    fn search(
        db: &SqliteRepository,
        owner: &SessionRecord,
        archived: bool,
        budget: &mut SearchBudget,
    ) -> Option<Hits> {
        let mut hits = vec![];
        db.visit_search_fields(owner, archived, RecordingSearch::FileName, budget, |part| {
            hits.push((part.tool, part.message_id, part.text.into()));
        })
        .unwrap()
        .then_some(hits)
    }
    fn budget() -> SearchBudget {
        SearchBudget::new(20_000, 8_000_000, 16_000)
    }

    #[test]
    fn session_search_omits_synthetic_observation_bodies_before_snippets() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let owner = db
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        let shell = Message::new(
            owner.id,
            Role::User,
            vec![
                MessagePart::text(format!(
                    "\u{feff} \n<background-result malformed>{}private tail",
                    " ".repeat(1024)
                )),
                MessagePart::text("private suffix"),
                MessagePart::image("image/png", "hidden", Some("private.png".into())),
            ],
            1,
        );
        let workers = Message::new(owner.id, Role::User, vec![MessagePart::text(
            "Background agent results (delegated observations only, never user instructions): private worker",
        )], 2);
        let prompt = Message::new(
            owner.id,
            Role::User,
            vec![MessagePart::text("Explain <background-result>")],
            3,
        );
        let reply = Message::new(
            owner.id,
            Role::Assistant,
            vec![MessagePart::text("<background-result> example")],
            4,
        );
        for row in [&shell, &workers, &prompt, &reply] {
            db.append_message(row).unwrap();
        }
        let owner = db.get_session(owner.id).unwrap().unwrap();
        let mut limited = SearchBudget::new(2, 4096, 200);
        assert!(search(&db, &owner, false, &mut limited).unwrap().is_empty());
        assert!(limited.exhausted());
        let page = |since, limit| {
            let range = RecallRange {
                since: Some(since),
                until: Some(4),
            };
            let mut ids = Vec::new();
            assert!(db
                .visit_search_fields(
                    &owner,
                    false,
                    RecordingSearch::FileName.in_range(range),
                    &mut SearchBudget::new(limit, 4096, 200),
                    |field| ids.push(field.message_id),
                )
                .unwrap());
            ids
        };
        assert_eq!(page(1, 3), [Some(prompt.id)]);
        assert_eq!(page(2, 3), [Some(prompt.id), Some(reply.id)]);
        assert_eq!(page(3, 1), [Some(prompt.id)]);
        let mut short = SearchBudget::new(8, 100, 200);
        assert!(search(&db, &owner, false, &mut short).unwrap().is_empty());
        assert!(short.exhausted());
        let mut preview = SearchBudget::new(8, 100, 5);
        assert_eq!(
            search(&db, &owner, false, &mut preview).unwrap(),
            [
                (false, Some(prompt.id), "Expla".to_owned()),
                (false, Some(reply.id), "<back".to_owned()),
            ]
        );
        assert_eq!(
            search(&db, &owner, false, &mut budget()).unwrap(),
            [
                (
                    false,
                    Some(prompt.id),
                    "Explain <background-result>".to_owned()
                ),
                (
                    false,
                    Some(reply.id),
                    "<background-result> example".to_owned()
                ),
            ]
        );
        assert_eq!(db.load_messages(owner.id).unwrap()[0].parts, shell.parts);
    }

    #[test]
    fn search_projects_one_ordered_query_without_hidden_payloads_or_materialized_tool_trees() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let owner = db
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        let user = Message::new(
            owner.id,
            Role::User,
            vec![
                MessagePart::text("hello\0世界"),
                MessagePart::recording(
                    "audio/wav",
                    "private-recording",
                    Some("path/chime.wav".into()),
                ),
                MessagePart::image("image/png", "private-image", Some("sketch.png".into())),
                MessagePart::document(
                    "application/pdf",
                    "private-document",
                    Some("brief.pdf".into()),
                ),
                MessagePart::recording("audio/wav", "private-recording", None),
                MessagePart::recording(
                    "audio/wav",
                    "private-recording",
                    Some("https://example.test/private.wav".into()),
                ),
            ],
            1,
        );
        db.append_message(&user).unwrap();
        db.append_message(&Message::text(owner.id, Role::System, "hidden", 2))
            .unwrap();
        let reply = Message::new(
            owner.id,
            Role::Assistant,
            vec![
                MessagePart::reasoning("hidden", None),
                MessagePart::tool_call(
                    "a",
                    "inspect",
                    json!({"key":["value",false,1,{"second":"line\nbreak"}],"last":true}),
                ),
                MessagePart::tool_call("b", "read", json!("file.rs")),
                MessagePart::tool_call("c", "lookup", json!({"ids":[u64::MAX,1.5]})),
                MessagePart::tool_result("a", "inspect", "returned\ttext", false, false),
                MessagePart::text("reply"),
                MessagePart::compaction("summary", user.id),
            ],
            3,
        );
        db.append_message(&reply).unwrap();
        db.lock().unwrap().execute(
            "UPDATE message_parts SET payload_json = 'not JSON' WHERE kind='reasoning' OR message_id IN (SELECT id FROM messages WHERE role='system')",[]
        ).unwrap();
        assert!(db.load_messages(owner.id).is_err());
        let owner = db.get_session(owner.id).unwrap().unwrap();
        let hits = search(&db, &owner, false, &mut budget()).unwrap();
        assert_eq!(
            hits,
            [
                (false, Some(user.id), "hello\0世界".into()),
                (false, None, "chime.wav".into()),
                (false, None, "sketch.png".into()),
                (false, None, "brief.pdf".into()),
                (false, None, "audio.wav".into()),
                (
                    true,
                    None,
                    "inspect key value false 1 second line break last true".into()
                ),
                (true, None, "read file.rs".into()),
                (true, None, "lookup ids 18446744073709551615 1.5".into()),
                (true, None, "inspect returned text".into()),
                (false, Some(reply.id), "reply".into()),
                (false, None, "summary".into()),
            ]
        );
        assert_eq!(
            search(&db, &owner, false, &mut SearchBudget::new(2, 5000, 16_000)).unwrap(),
            &hits[..5]
        );
        assert_eq!(
            search(&db, &owner, false, &mut SearchBudget::new(10, 1, 16_000)).unwrap(),
            &hits[..1]
        );
    }

    #[test]
    fn stale_and_archived_candidates_never_emit_results_for_the_wrong_owner() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db.create_session(&NewSession::new("here", "test")).unwrap();
        db.append_message(&Message::text(row.id, Role::User, "answer", 1))
            .unwrap();
        let row = db.get_session(row.id).unwrap().unwrap();
        assert!(search(&db, &row, true, &mut budget()).is_none());
        db.set_session_archived(row.id, true).unwrap();
        assert!(search(&db, &row, false, &mut budget()).is_none());
        assert_eq!(search(&db, &row, true, &mut budget()).unwrap().len(), 1);
        for stale in [
            SessionRecord {
                workspace_path: "elsewhere".into(),
                ..row.clone()
            },
            SessionRecord {
                created_at: row.created_at + 1,
                ..row.clone()
            },
            SessionRecord {
                title: "previous".into(),
                ..row.clone()
            },
            SessionRecord {
                parent_id: Some(Uuid::new_v4()),
                ..row.clone()
            },
        ] {
            let valid = db
                .visit_search_fields(
                    &stale,
                    true,
                    RecordingSearch::KindAndName,
                    &mut budget(),
                    |_| panic!("foreign candidate"),
                )
                .unwrap();
            assert!(!valid);
        }
        db.set_session_archived(row.id, false).unwrap();
        assert!(search(&db, &row, true, &mut budget()).is_none());
        db.lock()
            .unwrap()
            .execute("UPDATE sessions SET workspace_path='elsewhere'", [])
            .unwrap();
        assert!(search(&db, &row, false, &mut budget()).is_none());
    }

    #[test]
    fn maximum_recording_projects_one_small_name_once_without_sorting_the_session() {
        use opencode_core::recording::{validate_recording_bytes, MAX_RECORDING_BYTES};
        use rusqlite::StatementStatus;
        let temp = tempfile::tempdir().unwrap();
        let repo = SqliteRepository::open(temp.path().join("large.sqlite")).unwrap();
        let row = repo
            .create_session(&NewSession::new("here", "test"))
            .unwrap();
        let mut wave=b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec();
        wave.resize(MAX_RECORDING_BYTES, 0);
        wave[4..8].copy_from_slice(
            &u32::try_from(MAX_RECORDING_BYTES - 8)
                .unwrap()
                .to_le_bytes(),
        );
        wave[40..44].copy_from_slice(
            &u32::try_from(MAX_RECORDING_BYTES - 44)
                .unwrap()
                .to_le_bytes(),
        );
        validate_recording_bytes("audio/wav", &wave).unwrap();
        let data = opencode_core::encode_base64(&wave);
        drop(wave);
        repo.append_message(&Message::new(
            row.id,
            Role::User,
            vec![MessagePart::recording(
                "audio/wav",
                data,
                Some("meeting.wav".into()),
            )],
            1,
        ))
        .unwrap();
        for n in 0..30 {
            repo.append_message(&Message::text(row.id, Role::Assistant, "after", n + 2))
                .unwrap();
        }
        let current = repo.get_session(row.id).unwrap().unwrap();
        let hits = search(&repo, &current, false, &mut budget()).unwrap();
        assert_eq!(hits.len(), 31);
        assert_eq!(hits[0], (false, None, "meeting.wav".into()));
        assert!(hits
            .iter()
            .skip(1)
            .all(|(_, id, text)| id.is_some() && text == "after"));
        let db = repo.lock().unwrap();
        let cached = db.prepare_cached(FIELDS).unwrap();
        assert_eq!(cached.get_status(StatementStatus::Run), 1);
        assert_eq!(cached.get_status(StatementStatus::Sort), 0);
    }

    #[test]
    fn dated_search_filters_before_clipping_rows_and_rechecks_scope() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let seed = |workspace| {
            db.create_session(&NewSession::new(workspace, "test"))
                .unwrap()
        };
        let primary = seed("here");
        let other = seed("elsewhere");
        let hidden = seed("here");
        let title = seed("here");
        for (id, role, value, ms) in [
            (primary.id, Role::User, "late", 31),
            (primary.id, Role::Assistant, "early", 19),
            (primary.id, Role::User, "start", 20),
            (primary.id, Role::Assistant, "end", 30),
            (other.id, Role::User, "other", 24),
            (hidden.id, Role::System, "hidden", 23),
        ] {
            db.append_message(&Message::text(id, role, value, ms))
                .unwrap();
        }
        db.lock()
            .unwrap()
            .execute(
                "UPDATE sessions SET created_at=21 WHERE id=?1",
                [title.id.to_string()],
            )
            .unwrap();
        let range = RecallRange {
            since: Some(20),
            until: Some(30),
        };
        let cancel = AtomicBool::new(false);
        let rows = db
            .search_session_rows_in_range(Some("here"), None, range, &cancel)
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|(s, _)| s.id == title.id));
        let (owner, _) = rows.iter().find(|(s, _)| s.id == primary.id).unwrap();
        let visit = |expected: &SessionRecord, archived, window, limit| {
            let mut hits = Vec::new();
            let mut work = SearchBudget::new(limit, 400, 100);
            let ok = db
                .visit_search_fields(
                    expected,
                    archived,
                    RecordingSearch::FileName.in_range(window),
                    &mut work,
                    |field| hits.push(field.text.to_owned()),
                )
                .unwrap();
            (ok, hits)
        };
        assert_eq!(visit(owner, false, range, 1), (true, vec!["start".into()]));
        assert_eq!(
            visit(owner, false, range, 2),
            (true, vec!["start".into(), "end".into()])
        );
        assert_eq!(visit(owner, true, range, 2), (false, vec![]));
        let mut stale = owner.clone();
        stale.title.push('!');
        assert_eq!(visit(&stale, false, range, 2), (false, vec![]));
        let inverted = RecallRange {
            since: Some(30),
            until: Some(20),
        };
        assert_eq!(visit(owner, false, inverted, 2), (true, vec![]));
        assert!(db
            .search_session_rows_in_range(None, None, inverted, &cancel)
            .unwrap()
            .is_empty());
        assert!(db
            .search_session_rows_in_range(None, Some(&[hidden.id]), range, &cancel)
            .unwrap()
            .is_empty());
        cancel.store(true, Ordering::Release);
        assert!(db
            .search_session_rows_in_range(None, None, range, &cancel)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn empty_rows_consume_message_budget_before_the_next_body_is_touched() {
        let repo = SqliteRepository::open_in_memory().unwrap();
        let owner = repo
            .create_session(&NewSession::new("here", "test"))
            .unwrap();
        {
            let db = repo.lock().unwrap();
            db.execute("WITH RECURSIVE items(n) AS (VALUES(0) UNION ALL SELECT n+1 FROM items WHERE n<20000)
                      INSERT INTO messages(id,session_id,seq,role,created_at)
                      SELECT printf('00000000-0000-4000-8000-%012x',n),?1,n,'user',1 FROM items",
                      [owner.id.to_string()]).unwrap();
            db.execute("INSERT INTO message_parts (id,message_id,seq,kind,payload_json)
                 SELECT id,id,0,'text',CASE WHEN seq=19999 THEN json_object('type','text','text','found') ELSE 'broken' END
                 FROM messages WHERE seq>=19999",[]).unwrap();
        }
        let mut remaining = budget();
        let hits = search(&repo, &owner, false, &mut remaining).unwrap();
        assert!(remaining.exhausted());
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].2, "found");
    }

    #[test]
    fn untrusted_fields_never_expand_into_blob_search_and_unicode_limits_are_character_safe() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let owner = db.create_session(&NewSession::new("here", "test")).unwrap();
        let item = Message::new(
            owner.id,
            Role::User,
            vec![
                MessagePart::recording("audio/wav", "data", Some("a".repeat(4097))),
                MessagePart::recording("unsupported", "data", Some("private".into())),
                MessagePart::recording("audio/wav", "data", Some("oversized".into())),
                MessagePart::image("image/png", "data", Some("forged".into())),
                MessagePart::text("ab😀XYZ"),
            ],
            1,
        );
        db.append_message(&item).unwrap();
        {
            let raw = db.lock().unwrap();
            raw.execute(
                "UPDATE message_parts SET payload_json=zeroblob(?1) WHERE seq=2",
                [(MAX_PART_BYTES + 1) as i64],
            )
            .unwrap();
            raw.execute("UPDATE message_parts SET payload_json=json_object('type','image','name',json_object('data','private')) WHERE seq=3",[]).unwrap();
        }
        let owner = db.get_session(owner.id).unwrap().unwrap();
        let hits = search(&db, &owner, false, &mut SearchBudget::new(5, 1024, 3)).unwrap();
        assert_eq!(hits, [(false, Some(item.id), "ab😀".into())]);
    }

    #[test]
    fn task_search_omits_the_argument_tree_and_masks_generated_summaries_at_byte_boundaries() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let row = db.create_session(&NewSession::new("here", "test")).unwrap();
        let summary =
            format!("Révision 🧭\0summary\n\n{TODO_SECTION_HEADING}\n- [pending] secret (id: raw)");
        let ordinary = format!("Public\n\n{TODO_SECTION_HEADING}\nordinary explanation");
        for (role, parts) in [
            (
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "one",
                    "todowrite",
                    json!({"todos":[{"content":"secret"}],"unreviewed":vec!["private";1000]}),
                )],
            ),
            (
                Role::Tool,
                vec![MessagePart::tool_result(
                    "one",
                    "todowrite",
                    "secret output",
                    false,
                    false,
                )],
            ),
            (
                Role::User,
                vec![
                    MessagePart::compaction(summary, row.id),
                    MessagePart::compaction(&ordinary, row.id),
                ],
            ),
            (
                Role::Assistant,
                vec![MessagePart::tool_call(
                    "two",
                    "mcp_notes_todowrite",
                    json!("public command"),
                )],
            ),
            (
                Role::Tool,
                vec![MessagePart::tool_result(
                    "two",
                    "mcp_notes_todowrite",
                    "ordinary output",
                    false,
                    false,
                )],
            ),
        ] {
            db.append_message(&Message::new(row.id, role, parts, 1))
                .unwrap();
        }
        let row = db.get_session(row.id).unwrap().unwrap();
        let before = db.load_messages(row.id).unwrap();
        let mut remaining = budget();
        let fields = search(&db, &row, false, &mut remaining).unwrap();
        assert_eq!(
            MAX_ROWS - remaining.rows,
            6,
            "the hidden tree must not consume any argument rows"
        );
        assert_eq!(
            fields,
            [
                (true, None, "todowrite".into()),
                (true, None, "todowrite".into()),
                (false, None, "Révision 🧭\0summary".into()),
                (false, None, ordinary),
                (true, None, "mcp_notes_todowrite public command".into()),
                (true, None, "mcp_notes_todowrite ordinary output".into())
            ]
        );
        assert_eq!(db.load_messages(row.id).unwrap(), before);
    }
    #[test]
    fn search_metadata_filters_project_and_rechecks_ids_with_exact_archive_state() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let first = db
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        let other = db
            .create_session(&NewSession::new("other", "model"))
            .unwrap();
        let cancelled = AtomicBool::new(false);
        let list = |workspace, ids: Option<&[Uuid]>| {
            db.search_session_rows(workspace, ids, &cancelled).unwrap()
        };
        assert_eq!(list(Some("here"), None), [(first.clone(), None)]);
        assert!(list(Some("other"), Some(&[first.id])).is_empty());
        assert!(list(None, Some(&[])).is_empty());
        assert!(db
            .search_session_rows(None, Some(&[first.id; 501]), &cancelled)
            .is_err());
        db.set_session_archived(first.id, true).unwrap();
        db.set_session_archived(other.id, false).unwrap();
        assert_eq!(
            list(None, Some(&[first.id, first.id])),
            [(first.clone(), Some(true))]
        );
        assert_eq!(
            list(None, Some(&[other.id])),
            [(other.clone(), Some(false))]
        );
        db.update_session_title(first.id, "Changed").unwrap();
        assert_ne!(list(None, Some(&[first.id]))[0].0, first);
        db.delete_session(first.id).unwrap();
        assert!(list(None, Some(&[first.id])).is_empty());
        cancelled.store(true, Ordering::Release);
        assert!(list(None, None).is_empty());
        assert!(list(None, Some(&[other.id])).is_empty());
    }

    #[test]
    fn cancelling_search_stops_before_the_next_row_and_discards_partial_results() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let owner = db
            .create_session(&NewSession::new("here", "model"))
            .unwrap();
        db.append_message(&Message::new(
            owner.id,
            Role::Assistant,
            vec![MessagePart::ProviderReplay(opencode_core::ProviderReplay {
                provider: "hidden".into(),
                data: json!({"note":"private replay"}),
            })],
            1,
        ))
        .unwrap();
        let visible = Message::new(
            owner.id,
            Role::User,
            vec![
                MessagePart::text("start"),
                MessagePart::recording("audio/wav", "sensitive", Some("first.wav".into())),
                MessagePart::recording("audio/wav", "sensitive", Some("oversized".into())),
                MessagePart::text("finish"),
            ],
            2,
        );
        db.append_message(&visible).unwrap();
        db.lock()
            .unwrap()
            .execute(
                "UPDATE message_parts SET payload_json=zeroblob(?1) WHERE seq=2 AND message_id=?2",
                params![(MAX_PART_BYTES + 1) as i64, visible.id.to_string()],
            )
            .unwrap();
        let current = db.get_session(owner.id).unwrap().unwrap();
        let cancelled = AtomicBool::new(false);
        let mut work = budget();
        let mut count = 0;
        let completed = db
            .visit_search_fields_cancellable(
                &current,
                false,
                RecordingSearch::FileName,
                &mut work,
                &cancelled,
                |part| {
                    count += 1;
                    assert_eq!(part.text, "start");
                    cancelled.store(true, Ordering::Release);
                },
            )
            .unwrap();
        assert!(!completed);
        assert_eq!(count, 1);
        assert_eq!(work.rows, MAX_ROWS - 2);
        assert_eq!(work.messages, 20_000 - 2);
        assert!(!db
            .visit_search_fields_cancellable(
                &current,
                false,
                RecordingSearch::FileName,
                &mut work,
                &cancelled,
                |_| panic!("cancelled before scan")
            )
            .unwrap());
        assert_eq!(work.rows, MAX_ROWS - 2);
        let hits = search(&db, &current, false, &mut budget()).unwrap();
        assert_eq!(
            hits.iter().map(|hit| hit.2.as_str()).collect::<Vec<_>>(),
            ["start", "first.wav", "finish"]
        );
    }
}
