//! In-memory tabs are per workspace. Closing a tab changes navigation only.
//! The host reopens transcripts from SQLite. We retain just what SQLite
//! cannot reconstruct: the local editor, staged bytes and a bounded, text-free
//! reading position. Never apply an old editor or position to a recycled tab.
mod bookmark;
pub(super) mod persistence;

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::time::{Duration, Instant};

use opencode_core::{AgentEvent, TurnStopReason};
use opencode_storage::repository::SessionRecord;
use uuid::Uuid;

use super::sessions::SessionTitleEditor;
use super::state::{AppState, Composer, Effect, NoticeKind, Overlay, TabAction, UserShell};
use crate::cli::attachments::PendingFiles;

const CLOSED_LIMIT: usize = 25;
const FILTER_CHARS: usize = 256;
pub(super) const INVALID_QUERY: &str = "Use one plain line of up to 256 characters.";
pub(super) const MAX_BOOKMARK_BYTES: usize = 256 * 1024;
const VISIT_LIMIT: usize = 100;

/// In-memory per-workspace navigation. Keep only chat IDs. The host checks
/// their exact owners before a switch and commits the new cursor on success.
#[derive(Default, Clone)]
pub(super) struct Visits {
    entries: Vec<Uuid>,
    cursor: usize,
}

impl Visits {
    fn record(&mut self, id: Uuid) {
        if self.entries.get(self.cursor) == Some(&id) {
            return;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(id);
        if self.entries.len() > VISIT_LIMIT {
            self.entries.remove(0);
        }
        self.cursor = self.entries.len() - 1;
    }

    fn retain(&mut self, eligible: impl Fn(Uuid) -> bool) {
        let at = self.cursor;
        let kept = self
            .entries
            .iter()
            .take(at + 1)
            .filter(|&&id| eligible(id))
            .count();
        self.entries.retain(|&id| eligible(id));
        self.cursor = kept.saturating_sub(1);
    }

    pub(super) fn step(&self, current: Uuid, forward: bool) -> Option<(Uuid, Self)> {
        if self.entries.get(self.cursor) != Some(&current) {
            return None;
        }
        let mut cursor = self.cursor;
        loop {
            cursor = if forward {
                cursor + 1
            } else {
                cursor.checked_sub(1)?
            };
            let id = *self.entries.get(cursor)?;
            if id != current {
                return Some((
                    id,
                    Self {
                        entries: self.entries.clone(),
                        cursor,
                    },
                ));
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct Tab {
    pub(super) id: Uuid,
    pub(super) parent: Option<Uuid>,
    pub(super) title: String,
    pub(super) unread_kind: Option<Unread>,
    // A local terminal receipt is narrower than an unread badge. Neither
    // database changes nor remote events can create one.
    pub(super) terminal_result: Option<TerminalResult>,
    created: i64,
    updated: i64,
    seen: i64,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(super) struct Identity {
    pub id: Uuid,
    parent: Option<Uuid>,
    created: i64,
}

const PREFIX: &str = "@session:";
pub(super) const MENTION_LEN: usize = PREFIX.len() + 36;

/// An explicit, complete hyphenated chat ID can end at punctuation, but
/// never within a path, word or longer ID. The caller checks its left edge.
pub(super) fn mention_at(text: &str) -> Option<Uuid> {
    let id = text.get(..MENTION_LEN)?.strip_prefix(PREFIX)?;
    if text
        .as_bytes()
        .get(MENTION_LEN)
        .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'/' | b'-'))
    {
        return None;
    }
    Uuid::parse_str(id).ok()
}

/// Check one literal without inferring links from filenames or prose.
pub(super) fn reply_mention(text: &str) -> Option<Uuid> {
    let (before, _) = text.split_once(PREFIX)?;
    let token = &text[before.len()..];
    let id = mention_at(token)?;
    reply_prose(text, before, token.get(MENTION_LEN..)?, id)
}

/// A bare UUID can stand for many things. Only recognize it as a
/// possible chat when the *entire* inline code span is one such ID.
/// The caller still needs a matching, open, idle destination.
pub(super) struct ReplyReference {
    pub target: Uuid,
    // UTF-8 byte range after removing only the two Markdown delimiters.
    pub inline: Option<std::ops::Range<usize>>,
}

pub(super) fn reply_reference(text: &str) -> Option<ReplyReference> {
    if text.len() > 4096 {
        return None;
    }
    let Some((before, rest)) = text.split_once('`') else {
        return Some(ReplyReference {
            target: reply_mention(text)?,
            inline: None,
        });
    };
    let (code, tail) = rest.split_once('`')?;
    let id = code.strip_prefix(PREFIX).unwrap_or(code);
    if id.len() != 36 || bare_id(before) || bare_id(tail) {
        return None;
    }
    Some(ReplyReference {
        target: reply_prose(text, before, tail, Uuid::parse_str(id).ok()?)?,
        inline: Some(before.len()..before.len() + code.len()),
    })
}

fn bare_id(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .any(|token| token.len() == 36 && Uuid::parse_str(token).is_ok())
}

fn prose_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, ' ' | '.' | ',' | ';' | '?' | '!' | ':' | '\'' | '-')
}

fn prose_paragraph(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 4096
        && text.trim() == text
        && !text.starts_with("- ")
        && !text.split_once(". ").is_some_and(|(prefix, _)| {
            !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit())
        })
        && !text
            .as_bytes()
            .windows(4)
            .any(|w| w.eq_ignore_ascii_case(b"www."))
        && !text
            .as_bytes()
            .windows(7)
            .any(|w| w.eq_ignore_ascii_case(b"mailto:"))
}

fn reply_prose(text: &str, before: &str, tail: &str, id: Uuid) -> Option<Uuid> {
    let after = tail.strip_prefix(['.', ',', ';', '?', '!']).unwrap_or(tail);
    if id.is_nil()
        || !prose_paragraph(text)
        || (!before.is_empty() && !before.ends_with(' '))
        || (!after.is_empty() && !after.starts_with(' '))
        || !before.chars().chain(after.chars()).all(prose_char)
    {
        return None;
    }
    Some(id)
}

pub(super) struct ReplyTarget {
    pub id: Uuid,
    pub visible: std::ops::Range<usize>,
}

/// Admit the entire reply or none of it. The only syntax that can be
/// stripped is one pair of backticks around a complete ID or its exact
/// session command. A command alone is never a reference. The byte offsets
/// address the projection with those pairs removed.
pub(super) fn reply_targets(text: &str, source: bool) -> Option<Vec<ReplyTarget>> {
    if text.len() > 4096 || !text.contains(['@', '`']) || (source && text.contains('`')) {
        return None;
    }
    let mut targets = Vec::new();
    let mut offset = 0;
    for paragraph in text.split("\n\n") {
        if !prose_paragraph(paragraph) {
            return None;
        }
        let mut words = paragraph.split(' ');
        let mut command = None;
        let mut paired = false;
        while let Some(word) = words.next() {
            // A copied invocation may precede a standalone inline ID in
            // the same paragraph. Keep its words and UUID entirely inert.
            if matches!(word, "`opencode" | "`opencode-rs" | "`truongcode") {
                if command.is_some() || words.next()? != "--session" {
                    return None;
                }
                let argument = words.next()?.strip_suffix('`')?;
                if argument.len() != 36 {
                    return None;
                }
                command = Some(Uuid::parse_str(argument).ok()?);
                offset += word.len() - 1 + " --session ".len() + argument.len() + 1;
                continue;
            }
            if word.contains(['@', '`']) {
                let reference = reply_reference(word)?;
                paired |= reference.inline.is_some() && command == Some(reference.target);
                if targets.len() >= 8
                    || targets
                        .iter()
                        .any(|t: &ReplyTarget| t.id == reference.target)
                {
                    return None;
                }
                let len = reference
                    .inline
                    .as_ref()
                    .map_or(MENTION_LEN, |span| span.len());
                targets.push(ReplyTarget {
                    id: reference.target,
                    visible: offset..offset + len,
                });
                offset += word.len() - if reference.inline.is_some() { 2 } else { 0 };
            } else {
                if !word.chars().all(prose_char) || word.starts_with('-') || bare_id(word) {
                    return None;
                }
                offset += word.len();
            }
            offset += 1;
        }
        if command.is_some() && !paired {
            return None;
        }
        // The last word accounted for one separator. Paragraphs have two.
        offset += 1;
    }
    (!targets.is_empty()).then_some(targets)
}

/// An open, idle, distinct primary chat. No title or transcript is held.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Destination {
    pub origin: Identity,
    pub target: Identity,
    updated: i64,
    title: blake3::Hash,
}

impl Destination {
    pub(super) fn capture(state: &AppState, id: Uuid) -> Option<Self> {
        if !state.tab_idle()
            || state.worker_parent.is_some()
            || state.clipboard_barrier
            || state.history_barrier
            || state.tabs.running.contains_key(&id)
        {
            return None;
        }
        let origin = state.tabs.find(state.session_id?)?.identity();
        let tab = state.tabs.find(id)?;
        if origin.id == id || id.is_nil() || origin.parent.is_some() || tab.parent.is_some() {
            return None;
        }
        Some(Self {
            origin,
            target: tab.identity(),
            updated: tab.updated,
            title: blake3::hash(tab.title.as_bytes()),
        })
    }

    pub(super) fn matches(&self, row: &SessionRecord) -> bool {
        self.target.id == row.id
            && self.target.created == row.created_at
            && row.parent_id.is_none()
            && self.updated == row.updated_at
    }
}

/// The storage generation in which the visible titles were checked.
/// Only a fully painted, approved projection receives a source digest.
#[derive(Clone, Copy)]
pub(super) struct ReplyContext {
    pub hash: Option<blake3::Hash>,
    pub revision: (i64, u64),
}

/// A click owns an explicit chat review. A hover can only retain the
/// read-only database revision. The types prevent promoting a hover
/// directly to a click. Neither holds a draft, prompt or title.
pub(super) struct Link<Revision = Uuid> {
    pub destination: Destination,
    // Only a keyboard review can cycle between multiple visible links.
    pub choices: Box<[Destination]>,
    // Only a keyboard review made with the entire reply visible can
    // quote its context. Never snapshot the text or the target's title.
    pub visible_reply: Option<ReplyContext>,
    pub index: usize,
    pub message: Uuid,
    pub created: i64,
    pub reply: bool,
    pub revision: Revision,
    pub epoch: u64,
    pub screen: Option<ratatui::layout::Size>,
}

impl<Revision> fmt::Debug for Link<Revision> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Link").finish_non_exhaustive()
    }
}

/// The tab picker may edit a draft only at a freshly painted destination.
/// Retain no title, query, draft text or attachment data in this receipt.
#[derive(PartialEq, Eq)]
pub(super) struct Mention {
    pub screen: ratatui::layout::Size,
    pub destination: Destination,
    stamp: u64,
}

impl fmt::Debug for Mention {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mention").finish_non_exhaustive()
    }
}

impl Mention {
    pub(super) fn capture(state: &AppState, screen: ratatui::layout::Size) -> Option<Box<Self>> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Overlay::Tabs {
            matches,
            selected,
            query,
            painted: Some(id),
            filter_rejected: false,
            closed: false,
        } = &state.overlay
        else {
            return None;
        };
        if matches.get(*selected) != Some(id)
            || state.composer.chars().len() > MAX_BOOKMARK_BYTES
            || !state.composer.can_insert_mention()
        {
            return None;
        }
        let destination = Destination::capture(state, *id)?;
        let tab = state.tabs.find(*id)?;
        let mut stamp = DefaultHasher::new();
        state.transcript_epoch.hash(&mut stamp);
        state.workspace_root.hash(&mut stamp);
        state.mode.as_str().hash(&mut stamp);
        state.active_agent.hash(&mut stamp);
        state.displayed_model().hash(&mut stamp);
        state.mini_replay.hash(&mut stamp);
        state.composer.chars().hash(&mut stamp);
        state.composer.cursor().hash(&mut stamp);
        query.hash(&mut stamp);
        selected.hash(&mut stamp);
        matches.len().hash(&mut stamp);
        state
            .tabs
            .open
            .iter()
            .position(|row| row.id == *id)?
            .hash(&mut stamp);
        tab.title.hash(&mut stamp);
        Some(Box::new(Self {
            screen,
            destination,
            stamp: stamp.finish(),
        }))
    }

    pub(super) fn insert(self, state: &mut AppState) {
        let composer = &mut state.composer;
        let (before, after) = composer.chars().split_at(composer.cursor());
        let prefix = if before.last().is_some_and(|c| !c.is_whitespace()) {
            " "
        } else {
            ""
        };
        let reuse = after.first() == Some(&' ');
        let suffix = if reuse { "" } else { " " };
        composer.insert_str(&format!(
            "{prefix}{PREFIX}{}{suffix}",
            self.destination.target.id
        ));
        if reuse {
            composer.move_right();
        }
        // The insertion is never a local command or a trusted /copy prefix.
        composer.typed_context = None;
        composer.typed_goal = None;
        composer.copy_intent = None;
    }
}

impl Tab {
    pub(super) fn unread(&self) -> bool {
        self.unread_kind.is_some()
    }

    // A rename, background shell completion or late stream event must not
    // bury a failed turn. Only a visit or a newer outcome replaces it.
    fn notify(&mut self) {
        self.unread_kind.get_or_insert(Unread::Activity);
    }

    fn settled(&mut self, failed: bool) {
        self.terminal_result = None;
        self.unread_kind = Some(if failed {
            Unread::Failed
        } else {
            Unread::Activity
        });
    }

    pub(super) fn identity(&self) -> Identity {
        Identity {
            id: self.id,
            parent: self.parent,
            created: self.created,
        }
    }

    fn from_record(record: &SessionRecord) -> Self {
        Self {
            id: record.id,
            parent: record.parent_id,
            title: title_text(&record.title),
            unread_kind: None,
            terminal_result: None,
            created: record.created_at,
            updated: record.updated_at,
            seen: opencode_core::now_millis(),
        }
    }

    pub(super) fn matches_primary(&self, id: Uuid, created: i64) -> bool {
        self.parent.is_none() && self.id == id && self.created == created
    }

    pub(super) fn current_mention(&self, record: &SessionRecord) -> bool {
        self.parent.is_none()
            && self.owns(record)
            && self.updated == record.updated_at
            && self.title == title_text(&record.title)
    }

    pub(super) fn owns(&self, record: &SessionRecord) -> bool {
        self.id == record.id && self.parent == record.parent_id && self.created == record.created_at
    }
}

pub(super) fn title_text(title: &str) -> String {
    let mut title = super::markdown::sanitize(title);
    title.retain(|c| !super::fork_picker::unsafe_character(c));
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        "New chat".to_owned()
    } else {
        title
    }
}

struct TabInput {
    owner: Tab,
    composer: Composer,
    files: PendingFiles,
    scroll_back: usize,
}

// A tab picker action belongs to one displayed primary row. Keep no
// title, filter, clipboard payload or composer text in the receipt.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Row {
    pub id: Uuid,
    stamp: u64,
}

#[derive(PartialEq, Eq)]
pub(super) struct ActionFrame {
    pub screen: ratatui::layout::Size,
    pub row: Row,
    edit: Option<u64>,
}

pub(super) struct Rename {
    pub row: Row,
    pub original: SessionRecord,
    pub chat_draft: Option<super::state::stash::Stamp>,
    pub suggestion: Option<TitleSuggestion>,
    pub editor: SessionTitleEditor,
    pub guard: super::app::Guard,
    pub error: Option<&'static str>,
}

// Present only in the active chat's local rename editor. Neither the
// source prompt nor the generated text is copied into a paint receipt.
pub(super) struct TitleSuggestion {
    pub revision: Uuid,
    pub prompt: (Uuid, i64),
    pub model: String,
    pub state: TitleState,
}

pub(super) enum TitleState {
    Ready,
    Running {
        ticket: Uuid,
        // Closing the editor drops the sender and the provider future.
        _cancel: tokio::sync::watch::Sender<()>,
    },
    Review,
    Unavailable,
}

impl TitleSuggestion {
    pub(super) fn running(&self) -> bool {
        matches!(self.state, TitleState::Running { .. })
    }

    pub(super) fn line(&self, width: usize) -> Option<String> {
        let line = match self.state {
            TitleState::Ready => format!(
                "Ctrl+G Suggest title · sends first prompt to {}",
                self.model
            ),
            TitleState::Running { .. } => "Suggesting a title… · Esc stops".to_owned(),
            TitleState::Review => "Suggested title · review before saving".to_owned(),
            TitleState::Unavailable => {
                "No suggestion available · enter a title manually".to_owned()
            }
        };
        (ratatui::text::Span::raw(&line).width() <= width).then_some(line)
    }
}

impl Rename {
    pub(super) fn modal_width(screen: u16, edit: Option<&Self>) -> u16 {
        // Leave room for the full generated title, including wide glyphs.
        let limit = if edit.is_some_and(|edit| edit.chat_draft.is_some()) {
            172
        } else {
            92
        };
        screen.saturating_sub(2).min(limit)
    }

    pub(super) fn review_clipped(&self, width: usize) -> bool {
        self.suggestion
            .as_ref()
            .is_some_and(|title| matches!(title.state, TitleState::Review))
            && ratatui::text::Span::raw(self.editor.text()).width() + 10 > width
    }

    pub(super) fn stop_suggestion(&mut self) -> bool {
        if let Some(title) = self.suggestion.as_mut().filter(|title| title.running()) {
            title.state = TitleState::Ready;
            true
        } else {
            false
        }
    }
}

impl Row {
    // Opening an editor needs an identity, never a synthetic paint receipt.
    // Enter still requires the actual, current-sized ActionFrame below.
    fn source(state: &AppState, id: Uuid) -> Option<Self> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let active = state.tabs.find(state.session_id?)?;
        let tab = state.tabs.find(id)?;
        if !state.tab_idle()
            || state.selection.active()
            || state.tab_link.is_some()
            || state.worker_parent.is_some()
            || state.picker_barrier
            || state.clipboard_barrier
            || state.history_barrier
            || !state.tabs.running.is_empty()
            || id.is_nil()
            || tab.parent.is_some()
            || active.parent.is_some()
            || tab.title == "Private chat"
            || tab.title.len() > 4096
        {
            return None;
        }
        let mut stamp = DefaultHasher::new();
        state.workspace_root.hash(&mut stamp);
        state.transcript_epoch.hash(&mut stamp);
        state.mode.as_str().hash(&mut stamp);
        state.active_agent.hash(&mut stamp);
        state.model_id.hash(&mut stamp);
        state.displayed_model().hash(&mut stamp);
        state.mini_replay.hash(&mut stamp);
        active.id.hash(&mut stamp);
        active.created.hash(&mut stamp);
        tab.created.hash(&mut stamp);
        tab.updated.hash(&mut stamp);
        tab.title.hash(&mut stamp);
        state
            .tabs
            .open
            .iter()
            .position(|other| other.id == id)?
            .hash(&mut stamp);
        Some(Self {
            id,
            stamp: stamp.finish(),
        })
    }

    pub(super) fn active(state: &AppState) -> Option<Self> {
        Self::source(state, state.session_id?)
    }

    pub(super) fn selected(state: &AppState) -> Option<Self> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Overlay::Tabs {
            closed: false,
            filter_rejected: false,
            selected,
            matches,
            query,
            ..
        } = &state.overlay
        else {
            return None;
        };
        let mut row = Self::source(state, *matches.get(*selected)?)?;
        let mut stamp = DefaultHasher::new();
        row.stamp.hash(&mut stamp);
        query.hash(&mut stamp);
        selected.hash(&mut stamp);
        matches.hash(&mut stamp);
        row.stamp = stamp.finish();
        Some(row)
    }
}

impl ActionFrame {
    pub(super) fn capture(state: &AppState, screen: ratatui::layout::Size) -> Option<Box<Self>> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let row = Row::selected(state)?;
        if screen.width < 56
            || screen.height < 10
            || !matches!(&state.overlay, Overlay::Tabs { painted: Some(id), .. } if *id == row.id)
        {
            return None;
        }
        let edit = if let Some(rename) = &state.tabs.rename {
            if rename.row != row {
                return None;
            }
            let mut stamp = DefaultHasher::new();
            rename.chat_draft.is_some().hash(&mut stamp);
            if let Some(title) = &rename.suggestion {
                title.revision.hash(&mut stamp);
                title.prompt.hash(&mut stamp);
                title.model.hash(&mut stamp);
                std::mem::discriminant(&title.state).hash(&mut stamp);
            }
            rename.editor.chars().hash(&mut stamp);
            rename.editor.cursor().hash(&mut stamp);
            Some(stamp.finish())
        } else {
            None
        };
        Some(Box::new(Self { screen, row, edit }))
    }
}

#[derive(Default)]
pub(super) struct Tabs {
    pub(super) memory: Option<persistence::Store>,
    pub(super) memory_ready: bool,
    pub(super) memory_frame: Option<SettingFrame>,
    pub(super) button_barrier: bool,
    pub(super) picker: Option<Box<super::render::tab_picker::Frame>>,
    pub(super) action_frame: Option<Box<ActionFrame>>,
    pub(super) rename: Option<Box<Rename>>,
    pub(super) open: Vec<Tab>,
    // Most recently focused first. Never include a foreign session.
    recent: Vec<Uuid>,
    pub(super) visits: Visits,
    closed: VecDeque<(usize, Tab)>,
    inputs: HashMap<Uuid, TabInput>,
    // Independent of draft lifetime. Losing an old position must never
    // lose a user's unstaged edits or require retaining an empty editor.
    places: VecDeque<(Identity, bookmark::Place)>,
    // Hidden primary chats only. Never retain request details here.
    pub(super) running: HashMap<Uuid, Activity>,
    pub(super) spinner: Spinner,
}

// All visible running tabs share a single clock. The clock has no task
// of its own and holds no tab IDs, labels or background request content.
#[derive(Default)]
pub(super) struct Spinner {
    pub(super) due: Option<Instant>,
    pub(super) frame: u64,
}

impl Spinner {
    const STEP: Duration = Duration::from_millis(80);

    pub(super) fn painted(&mut self, previous: Option<Instant>, now: Instant) {
        // A stream of input or foreground draws must not postpone a step.
        self.due = Some(previous.unwrap_or(now + Self::STEP));
    }

    pub(super) fn advance(&mut self, now: Instant) -> bool {
        if self.due.is_none_or(|due| now < due) {
            return false;
        }
        self.frame = self.frame.wrapping_add(1);
        // Rearm only after the next visible paint. A slow draw must not
        // keep this timer ready ahead of the hidden-turn poll.
        self.due = None;
        true
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
pub(super) enum Unread {
    Activity,
    Failed,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(super) enum TerminalResult {
    Done,
    Error,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(super) enum RunState {
    Running,
    Permission,
    Question,
    Input,
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(super) struct Activity {
    pub(super) state: RunState,
    pub(super) queued: usize,
}

impl Activity {
    pub(super) fn waiting(self) -> bool {
        self.state != RunState::Running
    }
}

impl fmt::Debug for Tabs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tabs")
            .field("open", &self.open.len())
            .field("closed", &self.closed.len())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct SettingFrame {
    pub screen: ratatui::layout::Size,
    owner: Identity,
    enabled: bool,
    search: bool,
}

impl AppState {
    pub(super) fn remembering_setting(&self) -> bool {
        use super::display::Setting;
        match &self.overlay {
            Overlay::Transcript { selected } => {
                Setting::ALL.get(*selected) == Some(&Setting::RememberTabs)
            }
            Overlay::Settings(menu) => menu.choice() == Some(Setting::RememberTabs),
            _ => false,
        }
    }

    pub(super) fn tab_setting_frame(&self, screen: ratatui::layout::Size) -> Option<SettingFrame> {
        let search = matches!(&self.overlay,Overlay::Settings(menu) if menu.visible);
        if !self.remembering_setting()
            || !self.tab_idle()
            || self.worker_parent.is_some()
            || (!search && !matches!(&self.overlay, Overlay::Transcript { .. }))
        {
            return None;
        }
        Some(SettingFrame {
            screen,
            owner: self.tabs.find(self.session_id?)?.identity(),
            enabled: self.view.remember_tabs,
            search,
        })
    }
}

impl Tab {
    pub(super) fn remembered(&self) -> Option<persistence::Entry> {
        self.parent.is_none().then_some(persistence::Entry {
            id: self.id,
            created: self.created,
        })
    }
}

impl Tabs {
    // The launch selection is authoritative. Restore the strip order only,
    // without treating a background tab as visited or reloading any input.
    pub(super) fn restore_order(&mut self, active: Uuid, rows: Vec<SessionRecord>) {
        if self.open.len() != 1 || self.open[0].id != active {
            return;
        }
        let mut current = self.open.pop();
        for row in rows {
            if row.id == active {
                self.open.extend(current.take());
            } else {
                self.open.push(Tab::from_record(&row));
            }
        }
        self.open.extend(current);
    }

    fn take_place(&mut self, id: Uuid) -> Option<(Identity, bookmark::Place)> {
        let index = self.places.iter().position(|(owner, _)| owner.id == id)?;
        self.places.remove(index)
    }

    pub(super) fn collapse_prompts(&mut self) {
        for (_, place) in &mut self.places {
            place.collapse_prompt();
        }
    }

    fn enter(&mut self, row: &SessionRecord) -> Option<TabInput> {
        let tab = Tab::from_record(row);
        let restored = self
            .closed
            .iter()
            .position(|(_, t)| t.id == row.id)
            .and_then(|index| self.closed.remove(index))
            .filter(|(_, t)| t.owns(row));
        if let Some(existing) = self.open.iter_mut().find(|t| t.id == row.id) {
            *existing = tab;
        } else {
            let index = restored.map_or(self.open.len(), |(index, _)| index.min(self.open.len()));
            self.open.insert(index, tab);
        }
        self.recent.retain(|&id| id != row.id);
        self.recent.insert(0, row.id);
        self.visits.record(row.id);
        self.inputs
            .remove(&row.id)
            .filter(|input| input.owner.owns(row))
    }

    /// A new handoff is open in the background but has never been visited.
    /// Do not consume a draft or change back/forward or recent ordering.
    pub(super) fn register_handoff(&mut self, row: &SessionRecord) -> bool {
        if self.find(row.id).is_some() || !self.accepts_chat(row) {
            return false;
        }
        self.open.push(Tab::from_record(row));
        true
    }

    pub(super) fn seed_fork(&mut self, row: &SessionRecord, history: Vec<String>) {
        let mut composer = Composer::default();
        for prompt in history {
            composer.inherit_prompt(&prompt);
        }
        self.inputs.insert(
            row.id,
            TabInput {
                owner: Tab::from_record(row),
                composer,
                files: PendingFiles::default(),
                scroll_back: 0,
            },
        );
    }

    // Moving slots does not focus a chat or take ownership of its input.
    pub(super) fn move_tab(&mut self, id: Uuid, anchor: Uuid) -> bool {
        let index = |id| self.open.iter().position(|tab| tab.id == id);
        let (Some(from), Some(to)) = (index(id), index(anchor)) else {
            return false;
        };
        if from != to {
            let tab = self.open.remove(from);
            self.open.insert(to, tab);
        }
        true
    }

    pub(super) fn close(&mut self, id: Uuid) {
        let Some(index) = self.open.iter().position(|t| t.id == id) else {
            return;
        };
        let mut tab = self.open.remove(index);
        tab.unread_kind = None;
        tab.terminal_result = None;
        self.recent.retain(|&other| other != id);
        self.visits.retain(|other| other != id);
        self.closed.retain(|(_, t)| t.id != id);
        self.closed.push_front((index, tab));
        // Bound only the shortcut stack. Older unsent drafts remain available
        // from /sessions and are never discarded just to make room.
        self.closed.truncate(CLOSED_LIMIT);
    }

    pub(super) fn forget(&mut self, id: Uuid) {
        self.open.retain(|t| t.id != id);
        self.closed.retain(|(_, t)| t.id != id);
        self.recent.retain(|&other| other != id);
        self.visits.retain(|other| other != id);
        self.inputs.remove(&id);
        self.take_place(id);
    }

    pub(super) fn closed(&self) -> impl Iterator<Item = &Tab> {
        self.closed.iter().map(|(_, t)| t)
    }

    pub(super) fn entries(&self, closed: bool) -> impl Iterator<Item = &Tab> {
        self.open
            .iter()
            .take(if closed { 0 } else { self.open.len() })
            .chain(
                self.closed()
                    .take(if closed { self.closed.len() } else { 0 }),
            )
    }

    pub(super) fn redact_titles(&mut self, safe: impl Fn(&str) -> bool) {
        for tab in self
            .open
            .iter_mut()
            .chain(self.closed.iter_mut().map(|(_, tab)| tab))
        {
            if !safe(&tab.title) {
                tab.title = "Private chat".to_owned();
            }
        }
    }

    pub(super) fn recently_closed(&self) -> Option<&Tab> {
        self.closed.front().map(|(_, t)| t)
    }

    pub(super) fn neighbor(&self, current: Uuid) -> Option<Uuid> {
        self.recent.iter().copied().find(|&id| id != current)
    }

    pub(super) fn cycle(&self, current: Uuid, reverse: bool, unread: bool) -> Option<Uuid> {
        let start = self.open.iter().position(|t| t.id == current)?;
        let len = self.open.len();
        (1..len)
            .map(|step| {
                let delta = if reverse { len - step } else { step };
                &self.open[(start + delta) % len]
            })
            .find(|t| !unread || t.unread())
            .map(|t| t.id)
    }

    pub(super) fn refresh(&mut self, rows: &[SessionRecord], active: Uuid) {
        let index: HashMap<_, _> = rows.iter().map(|row| (row.id, row)).collect();
        let update = |tab: &mut Tab, open: bool| {
            let Some(row) = index.get(&tab.id).filter(|row| tab.owns(row)) else {
                return false;
            };
            // A global auto_resume = false suppresses wake-ups. The user can
            // still find finished jobs without claiming their output.
            if !open || tab.id == active {
                tab.unread_kind = None;
            } else if !tab.unread()
                && (tab.updated < row.updated_at
                    || opencode_core::background_shells::BackgroundShells::global()
                        .list(tab.id)
                        .iter()
                        .any(|job| {
                            opencode_core::normalize_path(job.workspace_root())
                                == row.workspace_path
                                && !job.notice_claimed()
                                && job
                                    .completion()
                                    .is_some_and(|done| done.completed_at > tab.seen)
                        }))
            {
                tab.notify();
            }
            tab.title = title_text(&row.title);
            tab.updated = row.updated_at;
            true
        };
        self.open.retain_mut(|tab| update(tab, true));
        self.closed.retain_mut(|(_, tab)| update(tab, false));
        let available = |id| self.open.iter().any(|tab| tab.id == id);
        self.recent.retain(|&id| available(id));
        self.visits.retain(available);
    }

    pub(super) fn rename(&mut self, row: &SessionRecord) {
        if let Some(tab) = self.open.iter_mut().find(|tab| tab.owns(row)) {
            tab.title = title_text(&row.title);
            tab.updated = row.updated_at;
        }
    }

    pub(super) fn mark_unread(&mut self, id: Uuid) {
        if let Some(tab) = self.open.iter_mut().find(|tab| tab.id == id) {
            tab.notify();
        }
    }

    pub(super) fn settle_hidden_turn(&mut self, id: Uuid, failed: bool) {
        if let Some(tab) = self.open.iter_mut().find(|tab| tab.id == id) {
            tab.settled(failed);
        }
    }

    pub(super) fn observe(&mut self, event: &AgentEvent, current: Uuid, id: Uuid) {
        let Some(tab) = self.open.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if let AgentEvent::SessionUpdated {
            title, updated_at, ..
        } = event
        {
            if *updated_at >= tab.updated {
                if let Some(title) = title.as_deref().filter(|title| !title.trim().is_empty()) {
                    tab.title = title_text(title);
                }
                tab.updated = *updated_at;
            }
        }
        if id != current {
            match event {
                AgentEvent::TurnFinished { reason, .. } => {
                    tab.settled(*reason == TurnStopReason::Error)
                }
                AgentEvent::Error { fatal: true, .. } => tab.settled(true),
                AgentEvent::TextDelta { .. }
                | AgentEvent::ToolCallCompleted { .. }
                | AgentEvent::Error { .. } => tab.notify(),
                _ => {}
            }
        }
    }

    /// An old tab or draft can outlive a deletion followed by an import
    /// under the same UUID. Never restore or discard it on the new record.
    pub(super) fn accepts_chat(&self, row: &SessionRecord) -> bool {
        self.find(row.id).is_none_or(|tab| tab.owns(row))
            && self
                .closed
                .iter()
                .all(|(_, tab)| tab.id != row.id || tab.owns(row))
            && self
                .inputs
                .get(&row.id)
                .is_none_or(|input| input.owner.owns(row))
    }

    pub(super) fn find(&self, id: Uuid) -> Option<&Tab> {
        self.open.iter().find(|tab| tab.id == id)
    }

    fn filter(&self, query: &str, closed: bool) -> Vec<Uuid> {
        // A full ID targets one tab even when another tab uses it as a
        // title. Only explicit @session references exclude worker tabs.
        let reference = super::sessions::literal_id(query);
        if let Some(id) = reference.or_else(|| super::sessions::bare_id(query)) {
            return self
                .entries(closed)
                .find(|tab| {
                    tab.id == id && !id.is_nil() && (reference.is_none() || tab.parent.is_none())
                })
                .map(|tab| tab.id)
                .into_iter()
                .collect();
        }
        let query = query.to_lowercase();
        self.entries(closed)
            .filter(|tab| {
                let text = format!("{} {}", tab.title, tab.id).to_lowercase();
                query.split_whitespace().all(|token| text.contains(token))
            })
            .map(|tab| tab.id)
            .collect()
    }
}

impl AppState {
    pub(super) fn leave_tab(&mut self) {
        self.failure = None;
        self.park_tab_input(self.session_id, self.scroll_back);
        if let Some(owner) = self
            .session_id
            .and_then(|id| self.tabs.find(id))
            .map(Tab::identity)
        {
            if let Some(place) = bookmark::Place::capture(self) {
                self.tabs.places.push_front((owner, place));
                self.tabs.places.truncate(VISIT_LIMIT);
            }
        }
    }

    /// Stash the previously active destination tab before a moved chat takes focus.
    pub(super) fn park_tab_input(&mut self, session: Option<Uuid>, scroll_back: usize) {
        if let Some(id) = session {
            self.tabs.take_place(id);
        }
        let mut composer = std::mem::take(&mut self.composer);
        composer.invalidate_steer();
        let files = std::mem::take(&mut self.pending_files);
        if self.user_shell != UserShell::Off {
            // Shell editing, including secrets, never becomes chat input.
            composer.clear();
        }
        if composer.is_empty()
            && !composer.has_draft_edits()
            && composer.history().is_empty()
            && files.iter().len() == 0
            && scroll_back == 0
        {
            return;
        }
        let Some(owner) = session.and_then(|id| self.tabs.find(id)).cloned() else {
            return;
        };
        self.tabs.inputs.insert(
            owner.id,
            TabInput {
                owner,
                composer,
                files,
                scroll_back,
            },
        );
    }

    pub(super) fn enter_tab(&mut self, record: &SessionRecord) {
        self.leader_at = None;
        self.interrupted_leader = None;
        if let Some(saved) = self.tabs.enter(record) {
            self.composer = saved.composer;
            self.pending_files = saved.files;
            self.viewport_padding = 0;
            self.scroll_back = saved.scroll_back;
            self.follow_latest = self.scroll_back == 0;
        }
        if let Some((owner, place)) = self.tabs.take_place(record.id) {
            if self.session_id == Some(record.id)
                && self
                    .tabs
                    .find(record.id)
                    .is_some_and(|tab| tab.identity() == owner)
            {
                place.restore(self);
            }
        }
    }

    pub(super) fn tab_has_draft(&self, id: Uuid) -> bool {
        self.followups.has_direct(id)
            || self.followups.waiting(id)
            || self
                .tabs
                .running
                .get(&id)
                .is_some_and(|activity| activity.queued > 0)
            || if self.session_id == Some(id) {
                self.user_shell == UserShell::Off && (!self.composer.is_empty() || self.has_files())
            } else {
                self.tabs
                    .inputs
                    .get(&id)
                    .is_some_and(|input| !input.composer.is_empty() || input.files.iter().len() > 0)
            }
    }

    pub(super) fn tab_idle(&self) -> bool {
        !self.busy && self.prompt_available()
    }

    pub(super) fn prompt_available(&self) -> bool {
        !self.cancelling
            && self.user_shell == UserShell::Off
            && self.pending_question.is_none()
            && self.question_backlog.is_empty()
            && self.pending_secret.is_none()
            && self.secret_backlog.is_empty()
            && self.pending_permission.is_none()
            && self.permission_backlog.is_empty()
    }

    pub(super) fn tab_switch_ready(&self) -> bool {
        self.tab_idle()
            || (self.busy
                && self.live_tab_job.is_some()
                && self.mini_replay.is_none()
                && self.worker_parent.is_none()
                && self.prompt_available())
    }

    pub(super) fn animate_tabs(&self) -> bool {
        self.view.animations
            && !self.directory_blurred
            && self.overlay.is_none()
            && self.prompt_available()
            && self.mini_replay.is_none()
            && !self.selection.active()
    }

    pub(super) fn tab_request(&mut self, action: TabAction, slash: bool) -> Vec<Effect> {
        // F5 and switching lists must never rebuild from a rejected prefix.
        if matches!(
            self.overlay,
            Overlay::Tabs {
                filter_rejected: true,
                ..
            }
        ) {
            return Vec::new();
        }
        // Even requesting the already-active tab should bring it back into view.
        self.tab_pointer.clear();
        self.tabs.picker = None;
        // A reducer-only activation cannot prove the clicked source is
        // still visible and authorized. Only the host clears this guard.
        if self.tab_link.is_some() && matches!(action, TabAction::Select(_) | TabAction::Close(_)) {
            return Vec::new();
        }
        self.suppress_repeat = true;
        let Some(session) = self.session_id else {
            return Vec::new();
        };
        if !self.tab_switch_ready()
            || (self.busy && matches!(action, TabAction::Close(_)))
            || (self.overlay.is_modal() && !matches!(self.overlay, Overlay::Tabs { .. }))
        {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish or cancel it before changing tabs.",
            );
            return Vec::new();
        }
        if matches!(&self.overlay, Overlay::Tabs{query,..} if super::sessions::literal_id(query).is_some())
            && matches!(
                action,
                TabAction::Select(_) | TabAction::Restore(_) | TabAction::Close(_)
            )
        {
            if self.selected_mention_tab(&action).is_some() {
                // Retain the row until the host can recheck its current identity.
                let Some(ticket) = self.tab_lookup_ticket else {
                    return Vec::new();
                };
                return vec![Effect::MentionTab {
                    session,
                    ticket,
                    action,
                }];
            }
            return Vec::new();
        }
        if slash {
            self.composer.clear();
        }
        self.tab_link = None;
        self.overlay = Overlay::None;
        vec![Effect::Tab { session, action }]
    }

    pub(super) fn selected_mention_tab(&self, action: &TabAction) -> Option<&Tab> {
        let Overlay::Tabs {
            query,
            closed,
            filter_rejected: false,
            painted: Some(painted),
            matches,
            selected,
        } = &self.overlay
        else {
            return None;
        };
        let id = match action {
            TabAction::Select(id) | TabAction::Close(id) if !closed => *id,
            TabAction::Restore(id) if *closed => *id,
            _ => return None,
        };
        if id.is_nil()
            || *painted != id
            || matches.get(*selected) != Some(&id)
            || super::sessions::literal_id(query) != Some(id)
        {
            return None;
        }
        self.tabs
            .entries(*closed)
            .find(|tab| tab.id == id && tab.parent.is_none())
    }

    pub(super) fn tab_command(&mut self, args: &str) -> Vec<Effect> {
        let args = args.trim();
        if !super::sessions::plain_filter(args, FILTER_CHARS) {
            self.push_notice(NoticeKind::Warning, INVALID_QUERY);
            return Vec::new();
        }
        let action = match args.to_ascii_lowercase().as_str() {
            "close" => {
                let Some(id) = self.session_id else {
                    return Vec::new();
                };
                TabAction::Close(id)
            }
            "reopen" | "restore" => TabAction::Reopen,
            "closed" => TabAction::Closed {
                query: String::new(),
                focus: None,
            },
            "back" | "forward" => TabAction::History {
                forward: args.eq_ignore_ascii_case("forward"),
            },
            "next" => TabAction::Cycle {
                reverse: false,
                unread: false,
            },
            "prev" | "previous" => TabAction::Cycle {
                reverse: true,
                unread: false,
            },
            "unread" | "next-unread" => TabAction::Cycle {
                reverse: false,
                unread: true,
            },
            "prev-unread" => TabAction::Cycle {
                reverse: true,
                unread: true,
            },
            number if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => {
                let Some(index) = number.parse::<usize>().ok().and_then(|x| x.checked_sub(1))
                else {
                    self.push_notice(NoticeKind::Warning, "Use /tabs 1 for the first tab.");
                    return Vec::new();
                };
                TabAction::Slot(index)
            }
            _ => TabAction::Browse {
                query: args.to_owned(),
                focus: self.session_id,
            },
        };
        self.tab_request(action, true)
    }

    // Bind a mouse gesture to the exact owner, filter, highlight and visible
    // tab identities without keeping a second copy of chat titles or input.
    pub(super) fn picker_stamp(&self, visible: std::ops::Range<usize>) -> Option<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let Overlay::Tabs {
            closed,
            query,
            filter_rejected: false,
            matches,
            selected,
            painted: Some(id),
        } = &self.overlay
        else {
            return None;
        };
        if !self.view.mouse_capture
            || !self.tab_idle()
            || self.leader_at.is_some()
            || self.selection.active()
            || self.worker_parent.is_some()
            || self.picker_barrier
            || self.clipboard_barrier
            || self.history_barrier
            || self.tabs.rename.is_some()
            || !self.tabs.running.is_empty()
            || self.tab_link.is_some()
            || super::sessions::literal_id(query).is_some()
            || matches.get(*selected) != Some(id)
            || !visible.contains(selected)
        {
            return None;
        }
        let active = self.tabs.find(self.session_id?)?;
        let mut stamp = DefaultHasher::new();
        self.workspace_root.hash(&mut stamp);
        self.transcript_epoch.hash(&mut stamp);
        self.mode.as_str().hash(&mut stamp);
        self.active_agent.hash(&mut stamp);
        self.displayed_model().hash(&mut stamp);
        self.mini_replay.hash(&mut stamp);
        active.id.hash(&mut stamp);
        active.created.hash(&mut stamp);
        active.updated.hash(&mut stamp);
        query.hash(&mut stamp);
        selected.hash(&mut stamp);
        closed.hash(&mut stamp);
        matches.hash(&mut stamp);
        for id in matches.get(visible)? {
            let (index, tab) = self
                .tabs
                .entries(*closed)
                .enumerate()
                .find(|(_, tab)| tab.id == *id)?;
            index.hash(&mut stamp);
            tab.parent.hash(&mut stamp);
            tab.created.hash(&mut stamp);
            tab.updated.hash(&mut stamp);
            tab.title.hash(&mut stamp);
            tab.unread_kind.hash(&mut stamp);
            self.tab_has_draft(*id).hash(&mut stamp);
        }
        Some(stamp.finish())
    }

    pub(super) fn browse_tabs(&mut self, query: String, focus: Option<Uuid>, closed: bool) {
        self.tabs.picker = None;
        self.tab_link = None;
        self.tab_lookup_ticket = None;
        self.tabs.rename = None;
        self.tabs.action_frame = None;
        if !super::sessions::plain_filter(&query, FILTER_CHARS) {
            self.push_notice(NoticeKind::Warning, INVALID_QUERY);
            return;
        }
        let matches = self.tabs.filter(&query, closed);
        let selected = focus
            .and_then(|id| matches.iter().position(|&target| target == id))
            .unwrap_or_default();
        self.overlay = Overlay::Tabs {
            closed,
            painted: None,
            filter_rejected: false,
            query,
            matches,
            selected,
        };
    }

    pub(super) fn edit_tab_query(&mut self, text: Option<&str>) {
        self.update_tab_query(text, false);
    }

    pub(super) fn clear_tab_query(&mut self) {
        if self.tab_switch_ready()
            && self
                .session_id
                .is_some_and(|id| self.tabs.find(id).is_some())
            && self.tabs.rename.is_none()
            && matches!(&self.overlay, Overlay::Tabs { query, filter_rejected, .. }
                if *filter_rejected || !query.is_empty())
        {
            self.update_tab_query(None, true);
        }
    }

    fn update_tab_query(&mut self, text: Option<&str>, clear: bool) {
        // Pasted text is routed here independently of keyboard shortcuts.
        // The linked-chat review has a fixed list and no filter.
        if self
            .tab_link
            .as_deref()
            .is_some_and(|link| !link.choices.is_empty())
        {
            return;
        }
        self.tabs.picker = None;
        self.tab_lookup_ticket = None;
        self.tabs.action_frame = None;
        self.tab_mention = None;
        if let Some(rename) = &mut self.tabs.rename {
            rename.error = Some("Type the new name directly. Esc cancels.");
            return;
        }
        let Overlay::Tabs {
            closed,
            painted,
            query,
            filter_rejected,
            matches,
            selected,
        } = &mut self.overlay
        else {
            return;
        };
        match text {
            None if clear => query.clear(),
            None => {
                super::palette::erase_filter_grapheme(query);
            }
            Some("") => return,
            Some(text) => {
                let room = FILTER_CHARS.saturating_sub(query.chars().count());
                if !super::sessions::plain_filter(text, room) {
                    *painted = None;
                    matches.clear();
                    *selected = 0;
                    *filter_rejected = true;
                    return;
                }
                query.push_str(text);
            }
        }
        *painted = None;
        *matches = self.tabs.filter(query, *closed);
        *selected = 0;
        if std::mem::take(filter_rejected) || clear {
            self.await_picker_frame();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visits_bound_oldest_entries_and_skip_duplicate_or_missing_ids() {
        let ids = (0..VISIT_LIMIT + 5)
            .map(|_| Uuid::new_v4())
            .collect::<Vec<_>>();
        let mut visits = Visits::default();
        for &id in &ids {
            visits.record(id);
            visits.record(id);
        }
        assert_eq!(visits.entries, ids[5..]);
        for n in (6..ids.len()).rev() {
            let (id, next) = visits.step(ids[n], false).unwrap();
            assert_eq!(id, ids[n - 1]);
            visits = next;
        }
        assert!(visits.step(ids[5], false).is_none());
        visits.retain(|id| id != ids[6]);
        assert_eq!(visits.step(ids[5], true).unwrap().0, ids[7]);
        visits.record(ids[1]);
        assert_eq!(visits.entries, [ids[5], ids[1]]);
        visits.record(ids[5]);
        visits.retain(|id| id != ids[1]);
        assert!(visits.step(ids[5], false).is_none());
    }
}
