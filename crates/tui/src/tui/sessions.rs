//! T117: pure, terminal-free helpers for the `/sessions` manager overlay.
//!
//! The overlay itself lives in [`crate::tui::state::Overlay::Sessions`]; this
//! module holds the deterministic pieces that are easier to test on their own:
//!
//! * [`filter_session_indices`] — case-insensitive token filtering over title,
//!   mode, model id and the short session id, ranked title-first with the
//!   newest-first input order as the stable tie-break;
//! * [`validate_session_title`] / [`SessionTitleError`] — the manual rename
//!   rules (trim, non-empty, at most [`MAX_SESSION_TITLE_CHARS`] characters),
//!   matching the desktop rename limit so both frontends accept the same
//!   titles;
//! * [`SessionTitleEditor`] — the single-line inline title editor with a
//!   character cursor (Unicode-safe);
//! * [`session_subtree_ids`] — the target session plus every transitive
//!   `parent_id` descendant removed by the SQLite `ON DELETE CASCADE` when a
//!   session is deleted (used to warn, to stop background shells and to drop
//!   in-memory undo/redo history);
//! * [`sort_sessions_newest_first`] and [`format_session_age`] — list ordering
//!   after a local mutation and the compact "updated" label;
//! * [`SessionAction`] — the inline sub-mode of the overlay (browse/filter,
//!   rename, delete confirmation).

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;

use uuid::Uuid;

use opencode_storage::repository::SessionRecord;

use crate::tui::completions::fuzzy_match;

/// Maximum number of characters accepted for a manually renamed session
/// title. Mirrors the desktop rename limit (`SESSION_TITLE_MAX_CHARS`).
pub const MAX_SESSION_TITLE_CHARS: usize = 120;

/// Maximum number of characters kept in the session filter query.
pub const MAX_SESSION_FILTER_CHARS: usize = 80;

/// A fresh local list reached through the project chat picker. A key from
/// an earlier list or before a full redraw cannot open its new top row.
#[derive(Debug)]
pub(super) struct LocalScope {
    pub(super) session: Uuid,
    pub(super) ticket: Uuid,
    pub(super) painted: Option<Uuid>,
    // A scope entered via Ctrl+A survives filter changes. A local exact
    // mention only borrows that checked workflow while the token is whole.
    pub(super) literal_only: bool,
}

/// A complete explicit chat reference never ranks as a title, even
/// when there is no matching record in the current scope.
pub(super) fn literal_id(query: &str) -> Option<Uuid> {
    let token = query.trim();
    (token.len() == super::tabs::MENTION_LEN)
        .then(|| super::tabs::mention_at(token))
        .flatten()
}

/// Clipboard padding is not part of a hyphenated UUID. Keep the original
/// filter for display and scope transfers, and partial IDs for text search.
pub(super) fn bare_id(query: &str) -> Option<Uuid> {
    let token = query.trim();
    (token.len() == 36)
        .then(|| Uuid::parse_str(token).ok())
        .flatten()
}

/// A project filter only matches the verified workspace of a listed chat.
/// Never look a path up on disk or combine it with the untrusted chat title.
/// The original query stays intact in the two pickers for Ctrl+A and refresh.
pub(super) struct ChatFilter<'a> {
    pub(super) text: Cow<'a, str>,
    project: Option<(String, bool)>,
}

impl<'a> ChatFilter<'a> {
    pub(super) fn parse(query: &'a str) -> Option<Self> {
        const PREFIX: &str = "project:";
        let scoped = |word: &str| {
            word.get(..PREFIX.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(PREFIX))
        };
        let mut rest = query.trim_start();
        while !rest.is_empty() && !scoped(rest) {
            rest = rest
                .split_once(char::is_whitespace)
                .map_or("", |(_, tail)| tail.trim_start());
        }
        if rest.is_empty() {
            return Some(Self {
                text: Cow::Borrowed(query),
                project: None,
            });
        }

        let before = query.strip_suffix(rest)?.trim_end();
        let value = &rest[PREFIX.len()..];
        let (needle, tail, quoted) = match value.chars().next()? {
            quote @ ('"' | '\'') => {
                let (needle, tail) = value[1..].split_once(quote)?;
                if !tail.is_empty() && !tail.starts_with(char::is_whitespace) {
                    return None;
                }
                (needle, tail, true)
            }
            _ => {
                let (needle, tail) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
                (needle, tail, false)
            }
        };
        if needle.trim().is_empty() || tail.split_whitespace().any(scoped) {
            return None;
        }
        let text = format!("{before} {}", tail.trim_start());
        let filter = Self {
            text: Cow::Owned(text.trim().to_owned()),
            project: Some((needle.replace('\\', "/").to_lowercase(), quoted)),
        };
        // An incomplete or mixed literal must not rank a lookalike title.
        if filter
            .text
            .split_whitespace()
            .any(|word| word.starts_with("@session:"))
            && filter.literal().is_none()
        {
            return None;
        }
        Some(filter)
    }

    pub(super) fn matches_project(&self, row: &SessionRecord) -> bool {
        let Some((needle, quoted)) = &self.project else {
            return true;
        };
        let path = row.workspace_path.to_lowercase();
        if *quoted {
            path == *needle
                || path
                    .strip_suffix(needle)
                    .is_some_and(|parent| parent.ends_with('/'))
        } else {
            path.contains(needle)
        }
    }

    pub(super) fn literal(&self) -> Option<Uuid> {
        literal_id(&self.text).or_else(|| self.project.as_ref().and_then(|_| bare_id(&self.text)))
    }
}

/// Keep scoped references on the same reviewed route as standalone mentions
/// without changing the syntax accepted by tabs or the command palette.
pub(super) fn chat_literal_id(query: &str) -> Option<Uuid> {
    ChatFilter::parse(query)?.literal()
}

pub(super) fn transferable_query(query: &str) -> bool {
    plain_filter(query, MAX_SESSION_FILTER_CHARS)
}

pub(super) fn plain_filter(query: &str, room: usize) -> bool {
    query.len() <= room.saturating_mul(4)
        && query.chars().count() <= room
        && !query.chars().any(|c| {
            super::palette::unsafe_character(c)
                || matches!(
                    c,
                    '\u{00ad}' | '\u{180e}' | '\u{200b}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                )
        })
}

/// Label used for a session whose persisted title is empty or whitespace.
pub const UNTITLED_SESSION_LABEL: &str = "(untitled session)";

/// Inline error shown when deleting the active session is refused because a
/// turn is running. The same text is produced by the state-level guard and by
/// the async host (which re-checks the running state).
pub const SESSION_DELETE_BUSY_MESSAGE: &str =
    "Turn running. Cancel it before deleting this session.";

/// Why a manually entered title was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTitleError {
    /// The title was empty after trimming.
    Empty,
    /// The trimmed title is longer than [`MAX_SESSION_TITLE_CHARS`] chars.
    TooLong,
}

impl SessionTitleError {
    /// User-facing inline message shown in the rename editor.
    pub const fn message(self) -> &'static str {
        match self {
            Self::Empty => "Session title cannot be empty.",
            Self::TooLong => "Session title must be 120 characters or fewer.",
        }
    }
}

impl fmt::Display for SessionTitleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for SessionTitleError {}

/// Validate and normalize one manual session title.
///
/// The title is trimmed (leading/trailing whitespace removed); the trimmed
/// result must be non-empty and at most [`MAX_SESSION_TITLE_CHARS`] Unicode
/// scalar values. Internal whitespace is preserved verbatim. The returned
/// string is what is persisted through `update_session_title`.
pub fn validate_session_title(raw: &str) -> Result<String, SessionTitleError> {
    let title = raw.trim();
    if title.is_empty() {
        return Err(SessionTitleError::Empty);
    }
    if title.chars().count() > MAX_SESSION_TITLE_CHARS {
        return Err(SessionTitleError::TooLong);
    }
    Ok(title.to_owned())
}

/// The one-line title shown in the session list, confirmation prompt and
/// notices: `(untitled session)` for a blank persisted title.
pub fn session_display_title(title: &str) -> &str {
    if title.trim().is_empty() {
        UNTITLED_SESSION_LABEL
    } else {
        title
    }
}

/// Single-line inline title editor used by the `/sessions` rename mode.
///
/// The cursor is a character index (`0..=chars.len()`), so multi-byte Unicode
/// text (CJK, emoji, accented letters) is never split. Control characters are
/// rejected by [`SessionTitleEditor::insert`] and replaced with spaces by
/// [`SessionTitleEditor::prefilled`] so the editor always renders on one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTitleEditor {
    chars: Vec<char>,
    cursor: usize,
}

impl SessionTitleEditor {
    /// Start editing `title` with the cursor at the end. Control characters
    /// (for example a stray newline from an imported title) become spaces.
    pub fn prefilled(title: &str) -> Self {
        let chars: Vec<char> = title
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        let cursor = chars.len();
        Self { chars, cursor }
    }

    /// Current draft text.
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    /// Raw characters of the draft.
    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// Cursor position as a character index.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Insert one printable character at the cursor. Returns `false` for a
    /// control character or after one excess character for inline validation.
    pub fn insert(&mut self, ch: char) -> bool {
        if ch.is_control() || self.chars.len() > MAX_SESSION_TITLE_CHARS {
            return false;
        }
        let cursor = self.cursor.min(self.chars.len());
        self.chars.insert(cursor, ch);
        self.cursor = cursor + 1;
        true
    }

    /// Delete the character before the cursor.
    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor -= 1;
        self.chars.remove(self.cursor);
        true
    }

    /// Delete the character at the cursor.
    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.chars.len() {
            return false;
        }
        self.chars.remove(self.cursor);
        true
    }

    /// Move the cursor one character left.
    pub fn move_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    /// Move the cursor one character right.
    pub fn move_right(&mut self) {
        if self.cursor < self.chars.len() {
            self.cursor += 1;
        }
    }

    /// Move the cursor to the start of the title.
    pub fn home(&mut self) {
        self.cursor = 0;
    }

    /// Move the cursor to the end of the title.
    pub fn end(&mut self) {
        self.cursor = self.chars.len();
    }
}

/// Keep an explicit restore distinct from a missing decision. Only archived
/// IDs contribute to the visible badges and pin ordering.
#[derive(Default)]
pub(super) struct ArchiveMarkers {
    pub(super) archived: HashSet<Uuid>,
    pub(super) restored: HashSet<Uuid>,
}

/// One F3 press belongs to the chat that was visible, its workspace owner
/// and the current local view. It is consumed before host vetoes are checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerArchive {
    pub(super) owner: SessionRecord,
    pub(super) row: SessionRecord,
    pub(super) previous: Option<bool>,
    pub(super) selected: usize,
    pub(super) scope: Option<Uuid>,
}

/// The exact row and local chat that owned an inline rename at F2.
/// Refreshing the list must never silently replace this review.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickerRename {
    pub(super) row: SessionRecord,
    pub(super) owner: Option<SessionRecord>,
    pub(super) parent_created: Option<i64>,
    pub(super) archived: bool,
    pub(super) confirmed: bool,
    pub(super) changed: bool,
}

impl PickerRename {
    pub(super) const CHANGED: &'static str =
        "Chat changed. Draft kept. Esc to cancel, then F5 to refresh and F2 to edit again.";

    pub(super) fn new(
        row: SessionRecord,
        owner: Option<Uuid>,
        sessions: &[SessionRecord],
        archived: &HashSet<Uuid>,
    ) -> Self {
        let find = |id| sessions.iter().find(|record| record.id == id);
        Self {
            owner: owner.and_then(find).cloned(),
            parent_created: row.parent_id.and_then(find).map(|parent| parent.created_at),
            archived: archived.contains(&row.parent_id.unwrap_or(row.id)),
            row,
            confirmed: false,
            changed: false,
        }
    }

    pub(super) fn matches(&self, current: &SessionRecord) -> bool {
        current.id == self.row.id
            && current.created_at == self.row.created_at
            && current.workspace_path == self.row.workspace_path
            && current.parent_id == self.row.parent_id
            && current.title == self.row.title
            && current.mode == self.row.mode
            && current.model_id == self.row.model_id
    }

    pub(super) fn conflict_message(&self, sessions: &[SessionRecord]) -> &'static str {
        if sessions.iter().any(|session| session.id == self.row.id) {
            Self::CHANGED
        } else {
            // The chat may have moved to another workspace. We only know
            // that this picker can no longer offer it as a rename target.
            "That chat no longer exists in this list. Draft kept. Esc to cancel."
        }
    }

    pub(super) fn refresh(&mut self, sessions: &[SessionRecord], archived: &HashSet<Uuid>) {
        self.confirmed = false;
        let find = |id| sessions.iter().find(|row| row.id == id);
        let same_owner = self.owner.as_ref().is_none_or(|owner| {
            find(owner.id).is_some_and(|current| {
                current.created_at == owner.created_at
                    && current.workspace_path == owner.workspace_path
                    && current.parent_id == owner.parent_id
            })
        });
        let same_parent = self.row.parent_id.is_none_or(|id| {
            find(id).is_some_and(|row| {
                row.workspace_path == self.row.workspace_path
                    && Some(row.created_at) == self.parent_created
            })
        });
        self.changed |= !same_owner
            || !same_parent
            || self.archived != archived.contains(&self.row.parent_id.unwrap_or(self.row.id))
            || !find(self.row.id).is_some_and(|current| self.matches(current));
    }
}

/// Inline sub-mode of the `/sessions` overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionAction {
    /// Printable keys filter the list.
    Browse,
    /// Rename `session_id` inline: the editor is prefilled with the current
    /// title and `error` carries a validation or persistence failure.
    Rename {
        /// Session being renamed (fixed while the editor is open).
        session_id: Uuid,
        /// Original selection and owner, independent of the live list.
        review: Box<PickerRename>,
        /// Inline single-line title editor.
        editor: SessionTitleEditor,
        /// Inline validation or persistence error; cleared on the next edit.
        error: Option<String>,
    },
    /// Delete `session_id` after an inline confirmation.
    ConfirmDelete {
        /// Session being deleted (fixed while the prompt is open).
        session_id: Uuid,
        /// Inline refusal/persistence error (for example a busy active
        /// session); cleared on retry.
        error: Option<String>,
    },
}

impl SessionAction {
    /// The session this action targets, if any.
    pub fn target(&self) -> Option<Uuid> {
        match self {
            Self::Browse => None,
            Self::Rename { session_id, .. } | Self::ConfirmDelete { session_id, .. } => {
                Some(*session_id)
            }
        }
    }

    /// Whether the overlay is in its default browse/filter mode.
    pub fn is_browse(&self) -> bool {
        matches!(self, Self::Browse)
    }
}

/// Filter and rank session rows for a `/sessions` query.
///
/// * An empty or whitespace-only query keeps every session in the supplied
///   (newest-first) order.
/// * A standalone `@session:<uuid>` selects only that primary by identity.
/// * `project:needle` scopes the query by workspace. Quote a label or path
///   for a whole name, including spaces.
/// * Every whitespace-separated token must match the session. A token matches
///   the title (case-insensitive substring, or an in-order fuzzy subsequence),
///   the model id (substring), the mode (`build`/`plan`/`explore` prefix) or
///   the id (full or short prefix; the full UUID string is searched).
/// * Title matches rank above model matches, which rank above mode and id
///   matches; exact substring hits at the start of the title rank highest.
///   Ties keep the newest-first input order, so an empty query's ranking is
///   stable.
/// * A blank persisted title matches the word `untitled`, matching the
///   `(untitled session)` label shown in the overlay.
pub fn filter_session_indices(sessions: &[SessionRecord], query: &str) -> Vec<usize> {
    // A bare ID addresses one row in the local manager, including archived
    // and child rows. @session and project-scoped references below have
    // stricter eligibility. A title cannot substitute for a missing ID.
    if let Some(id) = bare_id(query) {
        return sessions
            .iter()
            .position(|row| row.id == id)
            .into_iter()
            .collect();
    }
    let Some(filter) = ChatFilter::parse(query) else {
        return Vec::new();
    };
    if let Some(id) = filter.literal() {
        return sessions
            .iter()
            .position(|row| {
                row.id == id
                    && !id.is_nil()
                    && row.parent_id.is_none()
                    && filter.matches_project(row)
            })
            .into_iter()
            .collect();
    }
    let tokens: Vec<String> = filter
        .text
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    if tokens.is_empty() && filter.project.is_none() {
        return (0..sessions.len()).collect();
    }
    let mut scored: Vec<(usize, i64)> = sessions
        .iter()
        .enumerate()
        .filter(|(_, session)| filter.matches_project(session))
        .filter_map(|(index, session)| {
            session_match_score(session, &tokens).map(|score| (index, score))
        })
        .collect();
    scored.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
    scored.into_iter().map(|(index, _)| index).collect()
}

fn session_match_score(session: &SessionRecord, tokens: &[String]) -> Option<i64> {
    let display = session_display_title(&session.title);
    // Search the plain words of the untitled label so `untitled` matches.
    let title = if session.title.trim().is_empty() {
        "untitled session".to_owned()
    } else {
        display.to_owned()
    };
    let title_lower = title.to_lowercase();
    let model_lower = session.model_id.to_lowercase();
    let mode_lower = session.mode.as_str().to_lowercase();
    let id_lower = session.id.to_string().to_lowercase();
    let mut total = 0i64;
    for token in tokens {
        if let Some(position) = title_lower.find(token.as_str()) {
            let mut score = 100i64;
            if position == 0 {
                score += 30;
            } else {
                let at_boundary =
                    title_lower[..position]
                        .chars()
                        .next_back()
                        .is_some_and(|previous| {
                            matches!(
                                previous,
                                ' ' | '-' | '_' | ':' | '/' | '.' | '(' | '[' | ','
                            )
                        });
                if at_boundary {
                    score += 15;
                } else {
                    score -= i64::try_from(position).unwrap_or(40).min(40) / 2;
                }
            }
            total += score;
        } else if let Some(fuzzy) = fuzzy_match(token, &title) {
            total += 45 + fuzzy.score.clamp(0, 30);
        } else if let Some(position) = model_lower.find(token.as_str()) {
            total += 30 - i64::try_from(position).unwrap_or(10).min(10);
        } else if mode_lower.starts_with(token.as_str()) {
            total += 15;
        } else if id_lower.contains(token.as_str()) {
            total += 10;
        } else {
            return None;
        }
    }
    Some(total)
}

/// Order sessions most-recently-updated first. Stable: rows with equal
/// `updated_at` keep their previous relative order (the repository's
/// newest-inserted-first tie-break).
pub fn sort_sessions_newest_first(sessions: &mut [SessionRecord]) {
    sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
}

/// `root` followed by every transitive `parent_id` descendant found in
/// `sessions`. This is exactly the set SQLite removes through the
/// `sessions.parent_id → sessions(id) ON DELETE CASCADE` chain when `root` is
/// deleted (and the set whose background shells are stopped after the delete
/// and whose in-memory undo/redo history is cleared after it).
pub fn session_subtree_ids(sessions: &[SessionRecord], root: Uuid) -> Vec<Uuid> {
    let mut doomed = vec![root];
    let mut seen: HashSet<Uuid> = HashSet::new();
    seen.insert(root);
    loop {
        let before = doomed.len();
        for session in sessions {
            if let Some(parent) = session.parent_id {
                if seen.contains(&parent) && seen.insert(session.id) {
                    doomed.push(session.id);
                }
            }
        }
        if doomed.len() == before {
            break;
        }
    }
    doomed
}

/// Compact relative age for a session's `updated_at` timestamp.
///
/// `just now` under a minute, then `Nm ago`, `Nh ago`, `Nd ago`, `Nmo ago`
/// (30-day months) and `>1y ago` beyond a year. Future timestamps (clock skew)
/// render as `just now`.
pub fn format_session_age(updated_at_ms: i64, now_ms: i64) -> String {
    const MINUTE: i64 = 60_000;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    let delta = now_ms.saturating_sub(updated_at_ms).max(0);
    if delta < MINUTE {
        "just now".to_owned()
    } else if delta < HOUR {
        format!("{}m ago", delta / MINUTE)
    } else if delta < DAY {
        format!("{}h ago", delta / HOUR)
    } else if delta < 30 * DAY {
        format!("{}d ago", delta / DAY)
    } else if delta < 365 * DAY {
        format!("{}mo ago", (delta / (30 * DAY)).max(1))
    } else {
        ">1y ago".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencode_core::mode::AgentMode;

    fn record(
        id: Uuid,
        title: &str,
        mode: AgentMode,
        model: &str,
        updated_at: i64,
    ) -> SessionRecord {
        SessionRecord {
            id,
            parent_id: None,
            title: title.to_owned(),
            workspace_path: "/tmp/workspace".to_owned(),
            mode,
            model_id: model.to_owned(),
            created_at: 1,
            updated_at,
        }
    }

    fn fixed_id(tail: u128) -> Uuid {
        Uuid::from_u128(tail)
    }

    #[test]
    fn title_validation_trims_enforces_non_empty_and_the_120_char_cap() {
        assert_eq!(
            validate_session_title("  Fix the bug  "),
            Ok("Fix the bug".to_owned())
        );
        assert_eq!(validate_session_title(""), Err(SessionTitleError::Empty));
        assert_eq!(
            validate_session_title("  \t\n "),
            Err(SessionTitleError::Empty)
        );
        assert_eq!(
            SessionTitleError::Empty.message(),
            "Session title cannot be empty."
        );
        let max = "é".repeat(MAX_SESSION_TITLE_CHARS);
        assert_eq!(
            validate_session_title(&format!("  {max}  ")),
            Ok(max.clone())
        );
        let too_long = "é".repeat(MAX_SESSION_TITLE_CHARS + 1);
        assert_eq!(
            validate_session_title(&too_long),
            Err(SessionTitleError::TooLong)
        );
        assert_eq!(
            SessionTitleError::TooLong.message(),
            "Session title must be 120 characters or fewer."
        );
        // Character count, not byte count: 120 multi-byte chars are accepted.
        assert_eq!(max.chars().count(), 120);
        assert!(max.len() > 120);
    }

    #[test]
    fn title_editor_prefills_at_the_end_and_edits_unicode_by_character() {
        let mut editor = SessionTitleEditor::prefilled("Fix bug");
        assert_eq!(editor.text(), "Fix bug");
        assert_eq!(editor.cursor(), 7);
        assert!(editor.insert('!'));
        assert_eq!(editor.text(), "Fix bug!");
        assert_eq!(editor.cursor(), 8);
        assert!(editor.backspace());
        assert_eq!(editor.text(), "Fix bug");

        // Unicode: each CJK / emoji is one cursor step and never split.
        let mut unicode = SessionTitleEditor::prefilled("日本語");
        assert_eq!(unicode.cursor(), 3);
        assert!(unicode.insert('🚀'));
        assert_eq!(unicode.text(), "日本語🚀");
        assert_eq!(unicode.cursor(), 4);
        assert!(unicode.backspace());
        assert_eq!(unicode.text(), "日本語");
        unicode.home();
        assert_eq!(unicode.cursor(), 0);
        assert!(unicode.delete());
        assert_eq!(unicode.text(), "本語");
        unicode.end();
        assert_eq!(unicode.cursor(), 2);
        unicode.move_left();
        assert!(unicode.insert('a'));
        assert_eq!(unicode.text(), "本a語");
        assert_eq!(unicode.cursor(), 2);
        unicode.move_left();
        unicode.move_left();
        unicode.move_left(); // already at 0: clamped
        assert_eq!(unicode.cursor(), 0);
        unicode.move_right();
        assert_eq!(unicode.cursor(), 1);
        assert!(unicode.delete());
        assert_eq!(unicode.text(), "本語");
        assert!(unicode.backspace());
        assert_eq!(unicode.text(), "語");
        assert_eq!(unicode.cursor(), 0);
        assert!(!unicode.backspace());
        assert!(unicode.delete());
        assert_eq!(unicode.text(), "");
        assert!(!unicode.delete());
    }

    #[test]
    fn title_editor_rejects_control_characters_and_sanitizes_prefill() {
        let mut editor = SessionTitleEditor::prefilled("line one\nline\ttwo\u{7}");
        assert!(!editor.text().chars().any(char::is_control));
        assert_eq!(editor.text(), "line one line two ");
        assert!(!editor.insert('\n'));
        assert!(!editor.insert('\u{1b}'));
        assert_eq!(editor.text(), "line one line two ");
    }

    #[test]
    fn empty_filter_keeps_the_input_order_and_whitespace_only_is_empty() {
        let sessions = vec![
            record(fixed_id(1), "Newest", AgentMode::Build, "a", 30),
            record(fixed_id(2), "Older", AgentMode::Plan, "b", 20),
        ];
        assert_eq!(filter_session_indices(&sessions, ""), vec![0, 1]);
        assert_eq!(filter_session_indices(&sessions, "   \t "), vec![0, 1]);
    }

    #[test]
    fn padded_session_ids_never_rank_a_title_or_model_above_identity() {
        let id = fixed_id(0xabcd1234);
        let upper = id.to_string().to_uppercase();
        let mut rows = vec![
            record(fixed_id(1), &id.to_string(), AgentMode::Build, "x", 30),
            record(fixed_id(2), "Decoy", AgentMode::Build, &upper, 20),
            record(id, "Intended", AgentMode::Plan, "x", 10),
        ];
        for query in [
            id.to_string(),
            format!(" {upper} "),
            format!("\u{2003}{upper}\u{00a0}"),
            format!("  @session:{id}  "),
            format!("project:workspace  {id}  "),
        ] {
            assert_eq!(filter_session_indices(&rows, &query), [2]);
            assert!(filter_session_indices(&rows[..2], &query).is_empty());
        }
        assert_eq!(filter_session_indices(&rows, " abcd1234 ").len(), 3);
        assert_eq!(
            filter_session_indices(&rows, &format!("{id} build")),
            [0, 1]
        );
        rows[2].parent_id = Some(fixed_id(3));
        assert_eq!(filter_session_indices(&rows, &format!(" {id} ")), [2]);
        assert!(filter_session_indices(&rows, &format!(" @session:{id} ")).is_empty());
    }

    #[test]
    fn filter_matches_title_case_insensitively_and_ranks_title_hits_first() {
        let sessions = vec![
            record(
                fixed_id(1),
                "Build the parser",
                AgentMode::Build,
                "claude",
                40,
            ),
            record(
                fixed_id(2),
                "Fix the bug",
                AgentMode::Plan,
                "build-model",
                30,
            ),
            record(
                fixed_id(3),
                "Refactor build steps",
                AgentMode::Build,
                "claude",
                20,
            ),
        ];
        // Title hits: "Build the parser" (starts with the token) and
        // "Refactor build steps" (word-boundary hit) outrank "Fix the bug"
        // (which only matches the model id).
        let ranked = filter_session_indices(&sessions, "build");
        assert_eq!(ranked, vec![0, 2, 1]);
        // Case-insensitive.
        assert_eq!(filter_session_indices(&sessions, "BUILD"), vec![0, 2, 1]);
        // The mode also matches when the title does not.
        let plan_ranked = filter_session_indices(&sessions, "plan");
        assert_eq!(plan_ranked.first().copied(), Some(1));
        // Model match.
        assert_eq!(filter_session_indices(&sessions, "claude"), vec![0, 2]);
        // No match.
        assert!(filter_session_indices(&sessions, "zzz-nothing").is_empty());
    }

    #[test]
    fn filter_requires_every_token_and_matches_mode_model_id_and_untitled() {
        let mut child = record(fixed_id(0xabcd_1234), "", AgentMode::Plan, "muse-cheap", 10);
        child.parent_id = Some(fixed_id(1));
        let sessions = vec![
            record(fixed_id(1), "Fix login", AgentMode::Build, "test-model", 30),
            record(fixed_id(2), "Fix logout", AgentMode::Plan, "test-cheap", 20),
            child,
        ];
        // AND across tokens, across fields: title + mode + model.
        assert_eq!(filter_session_indices(&sessions, "fix plan"), vec![1]);
        assert_eq!(filter_session_indices(&sessions, "fix test-model"), vec![0]);
        // Fuzzy title subsequence still matches ("fx lgn" -> "Fix login" only;
        // "Fix logout" has no `n` after the `g`).
        assert_eq!(filter_session_indices(&sessions, "fxlgn"), vec![0]);
        // Short id prefix and full id.
        assert_eq!(
            filter_session_indices(&sessions, "abcd1234"),
            vec![2],
            "short session id prefix filters"
        );
        assert_eq!(
            filter_session_indices(&sessions, "abcd"),
            vec![2],
            "a short id fragment filters"
        );
        // Blank titles match the untitled label.
        assert_eq!(filter_session_indices(&sessions, "untitled"), vec![2]);
    }

    #[test]
    fn filter_ties_keep_newest_first_order_and_model_hits_rank_above_mode_hits() {
        let sessions = vec![
            record(fixed_id(1), "Alpha", AgentMode::Plan, "other", 40),
            record(fixed_id(2), "Beta", AgentMode::Build, "plan-model", 30),
            record(fixed_id(3), "Gamma", AgentMode::Plan, "other", 20),
        ];
        // "plan" hits: Beta model (30) > Alpha/Gamma mode (15 each, ties in
        // input order), while no title contains "plan".
        assert_eq!(filter_session_indices(&sessions, "plan"), vec![1, 0, 2]);
    }

    #[test]
    fn sort_newest_first_is_stable_and_subtree_collects_transitive_children() {
        let mut sessions = vec![
            record(fixed_id(1), "root", AgentMode::Build, "m", 10),
            record(fixed_id(2), "child", AgentMode::Build, "m", 10),
            record(fixed_id(3), "other", AgentMode::Build, "m", 30),
        ];
        sessions[1].parent_id = Some(fixed_id(1));
        let grandchild = {
            let mut row = record(fixed_id(4), "grandchild", AgentMode::Build, "m", 10);
            row.parent_id = Some(fixed_id(2));
            row
        };
        let great = {
            let mut row = record(fixed_id(5), "great", AgentMode::Build, "m", 10);
            row.parent_id = Some(fixed_id(4));
            row
        };
        sessions.push(grandchild);
        sessions.push(great);
        sort_sessions_newest_first(&mut sessions);
        assert_eq!(sessions[0].title, "other");
        assert_eq!(
            session_subtree_ids(&sessions, fixed_id(1)),
            vec![fixed_id(1), fixed_id(2), fixed_id(4), fixed_id(5)]
        );
        assert_eq!(
            session_subtree_ids(&sessions, fixed_id(3)),
            vec![fixed_id(3)]
        );
        assert_eq!(
            session_subtree_ids(&sessions, fixed_id(99)),
            vec![fixed_id(99)],
            "an unknown root still yields just itself"
        );
    }

    #[test]
    fn session_age_formats_compactly() {
        let now = 1_000_000_000_000i64;
        assert_eq!(format_session_age(now, now), "just now");
        assert_eq!(format_session_age(now - 59_999, now), "just now");
        assert_eq!(format_session_age(now - 60_000, now), "1m ago");
        assert_eq!(format_session_age(now - 3 * 3_600_000, now), "3h ago");
        assert_eq!(format_session_age(now - 2 * 86_400_000, now), "2d ago");
        assert_eq!(format_session_age(now - 60 * 86_400_000, now), "2mo ago");
        assert_eq!(format_session_age(now - 400 * 86_400_000, now), ">1y ago");
        assert_eq!(format_session_age(now + 5_000, now), "just now");
    }

    #[test]
    fn display_title_and_action_targets() {
        assert_eq!(session_display_title(""), UNTITLED_SESSION_LABEL);
        assert_eq!(session_display_title("  \n "), UNTITLED_SESSION_LABEL);
        assert_eq!(session_display_title("Named"), "Named");
        let id = fixed_id(7);
        assert_eq!(SessionAction::Browse.target(), None);
        assert!(SessionAction::Browse.is_browse());
        let editor = SessionTitleEditor::prefilled("Old");
        let rename = SessionAction::Rename {
            session_id: id,
            review: Box::new(PickerRename::new(
                record(id, "Old", AgentMode::Build, "model", 1),
                None,
                &[],
                &HashSet::new(),
            )),
            editor: editor.clone(),
            error: None,
        };
        assert_eq!(rename.target(), Some(id));
        assert!(!rename.is_browse());
        let confirm = SessionAction::ConfirmDelete {
            session_id: id,
            error: None,
        };
        assert_eq!(confirm.target(), Some(id));
    }
}
