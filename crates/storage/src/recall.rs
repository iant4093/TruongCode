//! Agent recall defaults to visible text only. Readers with separate consent
//! may request fixed tool categories alongside text. No argument, result,
//! raw name, call ID, reasoning or media is selected from a tool part.

mod earlier;
pub use earlier::EarlierHistory;
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::repository::{SqliteRepository, StorageError};

const READ_BUDGET: usize = 4 * 1024 * 1024;
/// A workspace search samples this many visible entries per candidate.
pub const RECALL_MATCH_LIMIT: usize = 150;

/// Maximum number of visible text parts in an explicitly requested deep scan.
/// The byte budget still applies across all sessions.
pub const DEEP_MATCH_LIMIT: usize = 4096;

/// Remaining workspace search budget, measured before redaction.
#[derive(Clone, Copy)]
pub struct RecallScanLimit {
    pub bytes: usize,
    pub entries: usize,
}

/// Inclusive Unix millisecond bounds. Either end may be omitted. An
/// inverted range matches nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecallRange {
    pub since: Option<i64>,
    pub until: Option<i64>,
}

impl RecallRange {
    pub fn contains(self, ms: i64) -> bool {
        let (since, until) = self.bounds();
        (since..=until).contains(&ms)
    }

    pub(crate) fn bounds(self) -> (i64, i64) {
        (
            self.since.unwrap_or(i64::MIN),
            self.until.unwrap_or(i64::MAX),
        )
    }
}

/// A session authorized for listing or for a bounded search. A message
/// can qualify an older session, so match a title only when its creation
/// timestamp independently satisfies the search range.
pub struct RecallCandidate {
    pub id: Uuid,
    pub title: String,
    pub subagent: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Exclusive continuation in descending session activity order. The timestamp
/// detects a moved boundary. The database resolves the tie-breaker privately.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecallCursor {
    pub id: Uuid,
    pub updated_at: i64,
}

/// A bounded set to rank locally. Stop earlier if a text budget runs out
/// and continue from the last session actually examined.
pub struct RecallBatch {
    pub candidates: Vec<RecallCandidate>,
    pub more: bool,
}

/// A visible part of a conversation. The part UUID survives appends but
/// ceases to resolve when the containing message is rewritten or removed.
pub struct RecallEntry {
    pub anchor: Uuid,
    pub role: String,
    pub text: String,
    /// Message creation time, independent of the session activity date.
    pub created_at: i64,
}

/// A stable boundary for reads. Both directional variants exclude the anchor.
#[derive(Clone, Copy)]
pub enum RecallStart {
    Newest { skip: usize },
    Oldest,
    Around(Uuid),
    Before(Uuid),
    After(Uuid),
}

/// Select the visible parts after authorization. Ordinary reads and searches
/// cannot resolve an anchor belonging to a tool call.
#[derive(Clone, Copy)]
pub enum RecallView {
    /// A page of visible text, with the usual 1–20 entry limit.
    Text(usize),
    /// Also include assistant tool categories. Requires separate consent.
    WithCalls(usize),
    /// Scan at most 500 visible text parts before redaction and matching.
    Search,
    /// Apply message time bounds to the entire scan, including the anchor.
    SearchRange(RecallRange),
}

/// Entries run from the boundary outwards. The other side of an exclusive
/// page is represented by an empty slice with `more` set.
#[derive(Default)]
pub struct RecallSlice {
    pub entries: Vec<RecallEntry>,
    pub more: bool,
}

/// A visible anchor plus the adjacent entries, read in one SQLite snapshot.
#[derive(Default)]
pub struct RecallWindow {
    pub focus: Option<RecallEntry>,
    pub older: RecallSlice,
    pub newer: RecallSlice,
}

struct Scope<'a> {
    subagents: bool,
    calls: bool,
    db: &'a Connection,
    workspace: &'a str,
    caller: String,
    target: Uuid,
    range: RecallRange,
    // Set only by earlier_view after revalidating this chat's cutoff in the read transaction.
    through: Option<i64>,
}

// Candidate discovery, paging and anchor resolution all recheck both
// sides. Direct children require a root parent in the same workspace.
const AUTHORIZED: &str = "
    s.workspace_path=?1 AND s.id<>?2
    AND (s.parent_id IS NULL OR (?3 AND EXISTS(
        SELECT 1 FROM sessions parent WHERE parent.id=s.parent_id
        AND parent.parent_id IS NULL AND parent.workspace_path=?1)))
    AND EXISTS(SELECT 1 FROM sessions a WHERE a.id=?2 AND a.workspace_path=?1 AND a.parent_id IS NULL)";

const TEXT: &str = "m.role IN ('user','assistant') AND p.kind IN ('text','compaction')";

const CANDIDATE_LIMIT: usize = 256;
const SAME_TIME: &str = "s.updated_at=?6 AND s.rowid<?7";
const OLDER: &str = "s.updated_at<?6";
const ACTIVITY_FROM: &str = "s.updated_at>=?4";

fn candidate_sql(when: &str, window: &str) -> String {
    format!(
        "SELECT s.id, CASE WHEN length(CAST(s.title AS BLOB))>16384 THEN '[oversized title omitted]' ELSE s.title END,
                s.parent_id IS NOT NULL, s.created_at, s.updated_at
         FROM sessions s WHERE {AUTHORIZED} AND ({when}) AND {window}
         ORDER BY s.updated_at DESC,s.rowid DESC LIMIT ?8"
    )
}

fn visible_query(suffix: &str, earlier: bool) -> String {
    let authorized = if earlier {
        // Earlier text never includes prior summaries, calls or the retained live tail.
        "s.workspace_path=?1 AND s.id=?2 AND s.parent_id IS NULL
         AND NOT ?3 AND NOT ?5 AND m.seq<=?8 AND p.kind='text'
         AND CASE WHEN length(CAST(p.payload_json AS BLOB))>262144 THEN 1
                  WHEN json_valid(p.payload_json) THEN json_extract(p.payload_json,'$.type')='text'
                  ELSE 0 END"
    } else {
        AUTHORIZED
    };
    format!("
    SELECT p.id, CASE WHEN p.kind='compaction' THEN 'summary'
                      WHEN p.kind='tool_call' THEN 'call' ELSE m.role END,
           CASE WHEN p.kind='tool_call' THEN
                    CASE WHEN length(CAST(p.payload_json AS BLOB))>262144 THEN 'Other tool'
                         WHEN NOT json_valid(p.payload_json) THEN 'Other tool'
                         WHEN json_extract(p.payload_json,'$.type') IS NOT 'tool_call' THEN 'Other tool'
                         ELSE CASE json_extract(p.payload_json,'$.name')
                            WHEN 'read' THEN 'Read'
                            WHEN 'write' THEN 'Write file'
                            WHEN 'edit' THEN 'Edit file'
                            WHEN 'apply_patch' THEN 'Apply patch'
                            WHEN 'list' THEN 'List directory'
                            WHEN 'glob' THEN 'Find files'
                            WHEN 'grep' THEN 'Search files'
                            WHEN 'cd' THEN 'Change directory'
                            WHEN 'bash' THEN 'Run shell command'
                            WHEN 'bash_output' THEN 'Read shell output'
                            WHEN 'bash_wait' THEN 'Wait for shell command'
                            WHEN 'bash_kill' THEN 'Stop shell command'
                            WHEN 'webfetch' THEN 'Fetch web page'
                            WHEN 'websearch' THEN 'Search web'
                            WHEN 'todowrite' THEN 'Update tasks'
                            WHEN 'subagent' THEN 'Delegate task'
                            WHEN 'skill' THEN 'Load skill'
                            WHEN 'artifact' THEN 'Create artifact'
                            WHEN 'classify' THEN 'Classify'
                            WHEN 'question' THEN 'Ask question'
                            ELSE 'Other tool' END
                    END
                WHEN length(CAST(p.payload_json AS BLOB))>262144 THEN '[oversized message omitted]'
                WHEN p.kind='compaction' THEN json_extract(p.payload_json,'$.summary')
                ELSE json_extract(p.payload_json,'$.text') END,
           m.seq,p.seq,m.created_at
    FROM sessions s JOIN messages m ON m.session_id=s.id
    JOIN message_parts p ON p.message_id=m.id
    WHERE {authorized} AND s.id=?4 AND m.created_at BETWEEN ?6 AND ?7
    AND (({TEXT}) OR (?5 AND m.role='assistant' AND p.kind='tool_call'))
    {suffix}")
}

fn row_id(row: &rusqlite::Row<'_>) -> rusqlite::Result<Uuid> {
    let id: String = row.get(0)?;
    Uuid::parse_str(&id).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
    })
}

fn decode(row: &rusqlite::Row<'_>) -> rusqlite::Result<RecallEntry> {
    let anchor = row_id(row)?;
    let role: String = row.get(1)?;
    let mut text: String = row.get(2)?;
    if role == "user" && opencode_core::agent::starts_with_background_result(&text) {
        text = "[background tool result omitted]".to_owned();
    }
    Ok(RecallEntry {
        anchor,
        role,
        text,
        created_at: row.get(5)?,
    })
}

impl<'a> Scope<'a> {
    fn new(
        db: &'a Connection,
        workspace: &'a str,
        caller: Uuid,
        target: Uuid,
        subagents: bool,
        calls: bool,
        range: RecallRange,
    ) -> Self {
        Self {
            db,
            workspace,
            caller: caller.to_string(),
            target,
            through: None,
            subagents,
            calls,
            range,
        }
    }

    fn page(
        &self,
        skip: usize,
        limit: usize,
        budget: usize,
    ) -> Result<Vec<RecallEntry>, StorageError> {
        let mut remaining = budget.min(READ_BUDGET);
        Ok(self
            .slice(None, false, skip, limit.min(500), &mut remaining)?
            .entries)
    }

    fn slice(
        &self,
        boundary: Option<(i64, i64)>,
        newer: bool,
        skip: usize,
        limit: usize,
        budget: &mut usize,
    ) -> Result<RecallSlice, StorageError> {
        // Both sequences start at zero. Use sentinels outside the valid
        // range to start at either end without an unindexed OR predicate.
        let (order, comparison, start) = if newer {
            ("ASC", ">", -1)
        } else {
            ("DESC", "<", i64::MAX)
        };
        let (message, part) = boundary.unwrap_or((start, start));
        let (since, until) = self.range.bounds();
        let sql = visible_query(
            &format!(
                "AND (m.seq,p.seq) {comparison} (?9,?10)
            ORDER BY m.seq {order},p.seq {order} LIMIT ?11 OFFSET ?12"
            ),
            self.through.is_some(),
        );
        let mut statement = self.db.prepare_cached(&sql)?;
        let mut rows = statement.query(params![
            self.workspace,
            self.caller,
            self.subagents,
            self.target.to_string(),
            self.calls,
            since,
            until,
            self.through,
            message,
            part,
            (limit + 1) as i64,
            skip.min(100_000) as i64
        ])?;
        let mut slice = RecallSlice::default();
        while let Some(row) = rows.next()? {
            if slice.entries.len() == limit {
                slice.more = true;
                break;
            }
            let entry = decode(row)?;
            let Some(left) = budget.checked_sub(entry.text.len()) else {
                slice.more = true;
                break;
            };
            *budget = left;
            slice.entries.push(entry);
        }
        Ok(slice)
    }
}

impl SqliteRepository {
    /// List recent top-level sessions for recall. A permission prompt can
    /// outlive a caller move or deletion, so check both sides here too.
    pub fn recall_titles(
        &self,
        workspace: &str,
        caller: Uuid,
    ) -> Result<Vec<(Uuid, String)>, StorageError> {
        Ok(self
            .recall_catalog(workspace, caller, false)?
            .into_iter()
            .map(|(id, title, _)| (id, title))
            .collect())
    }

    /// The final flag distinguishes direct child sessions from parent chats.
    pub fn recall_catalog(
        &self,
        workspace: &str,
        caller: Uuid,
        subagents: bool,
    ) -> Result<Vec<(Uuid, String, bool)>, StorageError> {
        Ok(self
            .recall_candidates(workspace, caller, subagents, RecallRange::default(), true)?
            .into_iter()
            .map(|row| (row.id, row.title, row.subagent))
            .collect())
    }

    /// List by activity date, or find sessions whose title or a visible
    /// message falls in the search range. Filter before the 256-session cap.
    /// The membership check never reads message payloads.
    pub fn recall_candidates(
        &self,
        workspace: &str,
        caller: Uuid,
        subagents: bool,
        range: RecallRange,
        listing: bool,
    ) -> Result<Vec<RecallCandidate>, StorageError> {
        Ok(self
            .recall_batch(workspace, caller, subagents, range, listing, None)?
            .candidates)
    }

    /// Check the cursor under exactly the same ownership and date rules as
    /// the candidates, and use one read snapshot for both statements. Never
    /// restart from the newest rows on an inaccessible or changed cursor.
    pub fn recall_batch(
        &self,
        workspace: &str,
        caller: Uuid,
        subagents: bool,
        range: RecallRange,
        listing: bool,
        before: Option<RecallCursor>,
    ) -> Result<RecallBatch, StorageError> {
        let (since, until) = range.bounds();
        let activity = listing || range == RecallRange::default();
        let when = if activity {
            "s.updated_at BETWEEN ?4 AND ?5".to_owned()
        } else {
            format!(
                "s.created_at BETWEEN ?4 AND ?5 OR EXISTS(
                SELECT 1 FROM messages m JOIN message_parts p ON p.message_id=m.id
                WHERE m.session_id=s.id AND m.created_at BETWEEN ?4 AND ?5 AND {TEXT})"
            )
        };
        let caller = caller.to_string();
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let boundary = if let Some(cursor) = before {
            let sql = format!(
                "SELECT s.rowid FROM sessions s WHERE {AUTHORIZED} AND ({when})
                 AND s.id=?6 AND s.updated_at=?7"
            );
            Some(
                tx.query_row(
                    &sql,
                    params![
                        workspace,
                        caller,
                        subagents,
                        since,
                        until,
                        cursor.id.to_string(),
                        cursor.updated_at
                    ],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .ok_or(StorageError::SessionNotFound(cursor.id))?,
            )
        } else {
            None
        };
        // A tuple comparison behind an optional cursor can rescan every
        // newer row, including thousands of ties from a single import. Seek
        // within the exact timestamp first, then back through earlier times.
        // The validated boundary is already inside the activity range, so
        // the upper bound is redundant and can obscure the earlier seek.
        // Message searches still need their independent date predicate.
        let windows: &[&str] = if boundary.is_some() {
            &[SAME_TIME, OLDER]
        } else {
            &["1"]
        };
        let dates = if activity && boundary.is_some() {
            ACTIVITY_FROM
        } else {
            &when
        };
        let mut candidates = Vec::new();
        let mut more = false;
        for window in windows {
            let sql = candidate_sql(dates, window);
            let mut statement = tx.prepare_cached(&sql)?;
            let mut rows = statement.query(params![
                workspace,
                caller,
                subagents,
                since,
                until,
                before.map(|c| c.updated_at),
                boundary,
                (CANDIDATE_LIMIT + 1 - candidates.len()) as i64,
            ])?;
            while candidates.len() < CANDIDATE_LIMIT {
                let Some(row) = rows.next()? else { break };
                candidates.push(RecallCandidate {
                    id: row_id(row)?,
                    title: row.get(1)?,
                    subagent: row.get(2)?,
                    created_at: row.get(3)?,
                    updated_at: row.get(4)?,
                });
            }
            if candidates.len() == CANDIDATE_LIMIT && rows.next()?.is_some() {
                more = true;
                break;
            }
        }
        tx.commit()?;
        Ok(RecallBatch { candidates, more })
    }

    /// Read bounded visible parts of a different top-level session. Both
    /// session scopes are checked in the same statement as the data read.
    pub fn recall_entries(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        skip: usize,
        limit: usize,
        budget: usize,
    ) -> Result<Vec<RecallEntry>, StorageError> {
        self.recall_page(workspace, caller, target, (skip, limit), budget, false)
    }

    /// Project only authorized text, including direct children on explicit opt-in.
    pub fn recall_page(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        (skip, limit): (usize, usize),
        budget: usize,
        subagents: bool,
    ) -> Result<Vec<RecallEntry>, StorageError> {
        let connection = self.lock()?;
        Scope::new(
            &connection,
            workspace,
            caller,
            target,
            subagents,
            false,
            RecallRange::default(),
        )
        .page(skip, limit, budget)
    }

    /// Up to 150 visible text parts, newest transcript positions first.
    /// SQL applies message dates before either the row or byte budget.
    pub fn recall_matches(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        range: RecallRange,
        budget: usize,
        subagents: bool,
    ) -> Result<Vec<RecallEntry>, StorageError> {
        Ok(self
            .recall_match_slice(workspace, caller, target, range, budget, subagents)?
            .entries)
    }

    /// As for recall_matches, but report additional visible entries when
    /// the row cap or the remaining workspace text budget ends the scan.
    pub fn recall_match_slice(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        range: RecallRange,
        budget: usize,
        subagents: bool,
    ) -> Result<RecallSlice, StorageError> {
        self.recall_search_slice(
            workspace,
            caller,
            target,
            range,
            RecallScanLimit {
                bytes: budget,
                entries: RECALL_MATCH_LIMIT,
            },
            subagents,
        )
    }

    /// Scan a bounded number of visible parts under the same caller, child
    /// and date checks as ordinary search. Tool calls are never selected.
    pub fn recall_search_slice(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        range: RecallRange,
        limit: RecallScanLimit,
        subagents: bool,
    ) -> Result<RecallSlice, StorageError> {
        let connection = self.lock()?;
        let mut remaining = limit.bytes.min(READ_BUDGET);
        Scope::new(
            &connection,
            workspace,
            caller,
            target,
            subagents,
            false,
            range,
        )
        .slice(
            None,
            false,
            0,
            limit.entries.min(DEEP_MATCH_LIMIT),
            &mut remaining,
        )
    }

    /// Resolve an exact visible part and page by the pair of sequence numbers,
    /// never by timestamps or a mutable count from the top of the conversation.
    /// A missing or inaccessible anchor is never treated as an unanchored read.
    pub fn recall_window(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        start: RecallStart,
        limit: usize,
    ) -> Result<RecallWindow, StorageError> {
        self.recall_context(workspace, caller, target, start, limit, false)
    }

    /// Recheck scope and anchor visibility in a single SQLite transaction.
    pub fn recall_context(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        start: RecallStart,
        limit: usize,
        subagents: bool,
    ) -> Result<RecallWindow, StorageError> {
        self.recall_view(
            workspace,
            caller,
            target,
            start,
            RecallView::Text(limit),
            subagents,
        )
    }

    /// Read one authorized view. Scope checks, anchor resolution and both
    /// sides of the page share the same SQLite snapshot and byte budget.
    pub fn recall_view(
        &self,
        workspace: &str,
        caller: Uuid,
        target: Uuid,
        start: RecallStart,
        view: RecallView,
        subagents: bool,
    ) -> Result<RecallWindow, StorageError> {
        let (limit, calls, range) = view.settings();
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let scope = Scope::new(&tx, workspace, caller, target, subagents, calls, range);
        let page = scope.window(start, limit)?;
        tx.commit()?;
        Ok(page)
    }
}

impl RecallView {
    fn settings(self) -> (usize, bool, RecallRange) {
        match self {
            RecallView::Text(n) => (n.clamp(1, 20), false, RecallRange::default()),
            RecallView::WithCalls(n) => (n.clamp(1, 20), true, RecallRange::default()),
            RecallView::Search => (500, false, RecallRange::default()),
            RecallView::SearchRange(range) => (500, false, range),
        }
    }
}

impl Scope<'_> {
    fn window(&self, start: RecallStart, limit: usize) -> Result<RecallWindow, StorageError> {
        let mut budget = READ_BUDGET;
        let mut page = RecallWindow::default();
        match start {
            RecallStart::Newest { skip } => {
                page.older = self.slice(None, false, skip, limit, &mut budget)?;
                page.newer.more = skip > 0;
            }
            RecallStart::Oldest => page.newer = self.slice(None, true, 0, limit, &mut budget)?,
            RecallStart::Before(id) | RecallStart::After(id) | RecallStart::Around(id) => {
                let (since, until) = self.range.bounds();
                let sql = visible_query("AND p.id=?9", self.through.is_some());
                let (entry, seq) = self
                    .db
                    .query_row(
                        &sql,
                        params![
                            self.workspace,
                            self.caller,
                            self.subagents,
                            self.target.to_string(),
                            self.calls,
                            since,
                            until,
                            self.through,
                            id.to_string()
                        ],
                        |row| Ok((decode(row)?, (row.get(3)?, row.get(4)?))),
                    )
                    .optional()?
                    .ok_or(StorageError::SessionNotFound(self.target))?;
                match start {
                    RecallStart::Before(_) => {
                        page.older = self.slice(Some(seq), false, 0, limit, &mut budget)?;
                        page.newer.more = true;
                    }
                    RecallStart::After(_) => {
                        page.newer = self.slice(Some(seq), true, 0, limit, &mut budget)?;
                        page.older.more = true;
                    }
                    _ => {
                        budget = budget.saturating_sub(entry.text.len());
                        page.focus = Some(entry);
                        page.older =
                            self.slice(Some(seq), false, 0, (limit - 1) / 2, &mut budget)?;
                        page.newer = self.slice(Some(seq), true, 0, limit / 2, &mut budget)?;
                    }
                }
            }
        }
        Ok(page)
    }
}

#[cfg(test)]
mod time;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::NewSession;
    use opencode_core::{Message, MessagePart, Role};

    #[test]
    fn child_recall_checks_both_sides_and_excludes_grandchildren_and_foreign_parents() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let create = |workspace: &str, parent| {
            let mut spec = NewSession::new(workspace, "m");
            spec.parent_id = parent;
            db.create_session(&spec).unwrap().id
        };
        let caller = create("w", None);
        let parent = create("w", None);
        let child = create("w", Some(parent));
        let grandchild = create("w", Some(child));
        let outside = create("other", None);
        let mismatched = create("w", Some(outside));
        let abroad = create("other", Some(parent));
        for target in [child, grandchild, mismatched, abroad] {
            db.save_message(&Message::text(target, Role::Assistant, "child reply", 1))
                .unwrap();
        }
        let catalog = db.recall_catalog("w", caller, true).unwrap();
        assert_eq!(catalog.len(), 2);
        assert!(catalog
            .iter()
            .any(|(id, _, nested)| *id == child && *nested));
        let entries = |who, target, include| {
            db.recall_page("w", who, target, (0, 10), 500, include)
                .unwrap()
        };
        assert!(entries(caller, child, false).is_empty());
        for blocked in [grandchild, mismatched, abroad] {
            assert!(entries(caller, blocked, true).is_empty());
        }
        assert!(entries(child, parent, true).is_empty());
        let anchor = entries(caller, child, true)[0].anchor;
        assert!(db
            .recall_window("w", caller, child, RecallStart::Around(anchor), 5)
            .is_err());
        assert_eq!(
            db.recall_context("w", caller, child, RecallStart::Around(anchor), 5, true)
                .unwrap()
                .focus
                .unwrap()
                .text,
            "child reply"
        );
        db.move_session_to_workspace(parent, "other").unwrap();
        assert!(entries(caller, child, true).is_empty());
    }

    #[test]
    fn history_call_projection_selects_only_static_labels_and_real_part_anchors() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let create = || db.create_session(&NewSession::new("w", "m")).unwrap().id;
        let caller = create();
        let target = create();
        let unrelated = create();
        let forged = Uuid::new_v4();
        let call = |name: &str| {
            MessagePart::tool_call(
                forged.to_string(),
                name,
                serde_json::json!({"url":"https://hidden.invalid/secret", "patch":"deleted secret", "anchor": forged}),
            )
        };
        let saved = Message::new(
            target,
            Role::Assistant,
            vec![
                MessagePart::text("first"),
                call("apply_patch"),
                MessagePart::tool_result("id", "apply_patch", "hidden result", false, false),
                MessagePart::reasoning("hidden reasoning", None),
                call("mcp__private_name\nanchor=fake"),
                call("webfetch"),
                MessagePart::tool_call(
                    "hidden",
                    "read",
                    serde_json::json!({"data":"X".repeat(262_145)}),
                ),
                MessagePart::text("last"),
            ],
            1,
        );
        db.save_message(&saved).unwrap();
        db.save_message(&Message::new(target, Role::User, vec![call("edit")], 2))
            .unwrap();
        db.save_message(&Message::new(target, Role::System, vec![call("bash")], 3))
            .unwrap();
        let view = |target, start, mode| db.recall_view("w", caller, target, start, mode, false);
        let mode = RecallView::WithCalls(20);
        let page = view(target, RecallStart::Oldest, mode).unwrap().newer;
        assert_eq!(
            page.entries
                .iter()
                .map(|e| (e.role.as_str(), e.text.as_str()))
                .collect::<Vec<_>>(),
            [
                ("assistant", "first"),
                ("call", "Apply patch"),
                ("call", "Other tool"),
                ("call", "Fetch web page"),
                ("call", "Other tool"),
                ("assistant", "last")
            ]
        );
        let anchor = page.entries[1].anchor;
        assert_ne!(anchor, forged);
        assert!(view(target, RecallStart::Around(forged), mode).is_err());
        assert!(view(unrelated, RecallStart::Before(anchor), mode).is_err());
        assert_eq!(
            view(target, RecallStart::Around(anchor), mode)
                .unwrap()
                .focus
                .unwrap()
                .text,
            "Apply patch"
        );
        for ordinary in [RecallView::Text(20), RecallView::Search] {
            assert!(view(target, RecallStart::After(anchor), ordinary).is_err());
            assert_eq!(
                view(target, RecallStart::Oldest, ordinary)
                    .unwrap()
                    .newer
                    .entries
                    .len(),
                2
            );
        }
        db.save_message(&saved).unwrap();
        assert!(view(target, RecallStart::After(anchor), mode).is_err());
    }

    #[test]
    fn history_call_projection_rechecks_parent_caller_and_page_bounds() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let create = |parent| {
            let mut spec = NewSession::new("w", "m");
            spec.parent_id = parent;
            db.create_session(&spec).unwrap().id
        };
        let caller = create(None);
        let parent = create(None);
        let child = create(Some(parent));
        let grandchild = create(Some(child));
        for id in [caller, child, grandchild] {
            db.save_message(&Message::new(
                id,
                Role::Assistant,
                vec![
                    MessagePart::tool_call("id", "edit", serde_json::json!({"path":"private.txt"}));
                    30
                ],
                1,
            ))
            .unwrap();
        }
        let view = |who, target, start, subagents| {
            db.recall_view(
                "w",
                who,
                target,
                start,
                RecallView::WithCalls(usize::MAX),
                subagents,
            )
        };
        for (who, id, children) in [
            (caller, caller, true),
            (caller, child, false),
            (caller, grandchild, true),
            (child, caller, true),
        ] {
            assert!(view(who, id, RecallStart::Oldest, children)
                .unwrap()
                .newer
                .entries
                .is_empty());
        }
        let page = view(caller, child, RecallStart::Oldest, true)
            .unwrap()
            .newer;
        assert!(page.more);
        assert_eq!(page.entries.len(), 20);
        let pivot = RecallStart::After(page.entries[19].anchor);
        assert_eq!(
            view(caller, child, pivot, true)
                .unwrap()
                .newer
                .entries
                .len(),
            10
        );
        assert!(view(caller, child, pivot, false).is_err());
        db.move_session_to_workspace(parent, "other").unwrap();
        assert!(view(caller, child, pivot, true).is_err());
        db.move_session_to_workspace(parent, "w").unwrap();
        db.move_session_to_workspace(caller, "other").unwrap();
        assert!(view(caller, child, pivot, true).is_err());
    }

    #[test]
    fn recall_titles_recheck_the_caller_and_exclude_child_sessions() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let caller = db.create_session(&NewSession::new("w", "m")).unwrap().id;
        let target = db
            .create_session(&NewSession::new("w", "m").with_title("previous"))
            .unwrap()
            .id;
        let child = db
            .create_session(&NewSession::new("w", "m").with_parent_id(target))
            .unwrap()
            .id;
        db.create_session(&NewSession::new("other", "m")).unwrap();
        assert_eq!(
            db.recall_titles("w", caller).unwrap(),
            vec![(target, "previous".into())]
        );
        assert!(db.recall_titles("w", child).unwrap().is_empty());
        db.move_session_to_workspace(caller, "other").unwrap();
        assert!(db.recall_titles("w", caller).unwrap().is_empty());
        db.delete_session(caller).unwrap();
        assert!(db.recall_titles("other", caller).unwrap().is_empty());
    }

    #[test]
    fn recall_cursor_excludes_other_scopes_hidden_parts_and_stale_rewrites() {
        let db = SqliteRepository::open_in_memory().unwrap();
        let root = || db.create_session(&NewSession::new("w", "m")).unwrap().id;
        let caller = root();
        let target = root();
        let unrelated = root();
        let child = db
            .create_session(&NewSession::new("w", "m").with_parent_id(caller))
            .unwrap()
            .id;
        let saved = Message::new(
            target,
            Role::User,
            vec![
                MessagePart::text("visible"),
                MessagePart::document(
                    "application/pdf",
                    "PRIVATE_DOCUMENT",
                    Some("hidden.pdf".into()),
                ),
                MessagePart::reasoning("PRIVATE_REASONING", None),
                MessagePart::text("also visible"),
            ],
            1,
        );
        db.save_message(&saved).unwrap();
        db.save_message(&Message::text(target, Role::System, "PRIVATE_SYSTEM", 1))
            .unwrap();
        let before = db.recall_entries("w", caller, target, 0, 5, 4096).unwrap();
        assert_eq!(
            before.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
            ["also visible", "visible"]
        );
        let anchor = before[0].anchor;
        let read = |from, to, id| db.recall_window("w", from, to, RecallStart::Around(id), 3);
        for (from, to) in [
            (caller, unrelated),
            (child, target),
            (target, target),
            (caller, child),
        ] {
            assert!(read(from, to, anchor).is_err());
        }
        for kind in ["document", "reasoning"] {
            let hidden: String = db
                .lock()
                .unwrap()
                .query_row(
                    "SELECT id FROM message_parts WHERE kind=?1",
                    [kind],
                    |row| row.get(0),
                )
                .unwrap();
            assert!(read(caller, target, hidden.parse().unwrap()).is_err());
        }
        db.save_message(&saved).unwrap();
        assert!(read(caller, target, anchor).is_err());
        let fresh = db.recall_entries("w", caller, target, 0, 1, 4096).unwrap()[0].anchor;
        db.move_session_to_workspace(target, "other").unwrap();
        assert!(read(caller, target, fresh).is_err());
        assert!(db
            .recall_entries("w", caller, target, 0, 5, 4096)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn recall_cursor_is_stable_across_parts_appends_and_database_reopen() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sessions.sqlite");
        let db = SqliteRepository::open(&path).unwrap();
        let caller = db.create_session(&NewSession::new("w", "m")).unwrap().id;
        let target = db.create_session(&NewSession::new("w", "m")).unwrap().id;
        db.save_message(&Message::new(
            target,
            Role::Assistant,
            vec![
                MessagePart::text("first"),
                MessagePart::reasoning("not visible", None),
                MessagePart::text("second"),
                MessagePart::text("third"),
            ],
            1,
        ))
        .unwrap();
        let anchor = db.recall_entries("w", caller, target, 0, 3, 4096).unwrap()[1].anchor;
        drop(db);
        let db = SqliteRepository::open(&path).unwrap();
        db.save_message(&Message::text(target, Role::User, "fourth", 1))
            .unwrap();
        let read = |start, limit| db.recall_window("w", caller, target, start, limit).unwrap();
        let middle = read(RecallStart::Around(anchor), 3);
        assert_eq!(middle.focus.unwrap().text, "second");
        assert_eq!(middle.older.entries[0].text, "first");
        assert!(!middle.older.more);
        let next = middle.newer.entries[0].anchor;
        assert_eq!(middle.newer.entries[0].text, "third");
        assert!(middle.newer.more);
        let last = read(RecallStart::After(next), 1);
        assert_eq!(last.newer.entries[0].text, "fourth");
        assert!(!last.newer.more && last.older.more);
        let previous = read(RecallStart::Before(anchor), 3);
        assert_eq!(previous.older.entries.len(), 1);
        assert_eq!(previous.older.entries[0].text, "first");
        assert!(!previous.older.more && previous.newer.more);
    }
}
