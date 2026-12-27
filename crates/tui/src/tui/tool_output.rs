//! Inspect one completed, painted tool result. Neither the request nor the
//! viewer follows spill handles, opens files, or interprets tool arguments.
use super::{
    display::TranscriptDisplay,
    find,
    markdown::{wrap_ranges, WrapMode},
    state::{AppState, Effect, NoticeKind, Overlay, ToolCard, ToolStatus, TranscriptEntry},
    tabs::Identity,
};
use crate::runtime::aside::Guard;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Rect, Size};
use std::{
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::{Arc, Weak},
};
use zeroize::Zeroizing;

const MAX_BYTES: usize = 128 * 1024;
const MAX_LINES: usize = 8_192;
const MAX_QUERY: usize = 128;
pub(super) const STALE: &str =
    "Select a visible, finished tool with ↑ or ↓, then inspect its output.";
const PRIVATE: &str = "Output withheld because it contains protected values or unsafe controls.";
const TOO_LONG: &str = "Tool output exceeds 128 KiB or 8,192 lines.";

/// No tool text or arguments travel through the effect dispatcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    owner: Identity,
    epoch: u64,
    entry: usize,
    ordinal: usize,
    selected: Option<usize>,
    viewport: (Option<usize>, usize, usize),
    display: TranscriptDisplay,
    stamp: u64,
}

impl Source {
    pub(super) fn painted(state: &AppState, entry: usize, ordinal: usize) -> Option<Self> {
        if state
            .selected_tool
            .is_some_and(|selected| selected != ordinal)
        {
            return None;
        }
        Self::snapshot(state, entry, ordinal)
    }

    fn candidate(state: &AppState, entry: usize) -> Option<(Identity, &ToolCard, uuid::Uuid)> {
        if !state.tab_idle()
            || state.worker_parent.is_some()
            || !state.bookmark_rows_valid
            || state.quiet_mini()
            || state.view.hide_tool_details
        {
            return None;
        }
        let owner = state.tabs.find(state.session_id?)?.identity();
        let TranscriptEntry::Tool(card) = state.transcript.get(entry)? else {
            return None;
        };
        let message = card.message_id?;
        if state.paired_outputs.get(&entry) != Some(&message)
            || message.is_nil()
            || card.call_id.is_empty()
            || card.name == "request_secret"
            || !card.status.has_result()
            || card.output.is_empty()
        {
            return None;
        }
        Some((owner, card, message))
    }

    pub(super) fn can_offer_inspection(state: &AppState, entry: usize) -> bool {
        Self::candidate(state, entry).is_some_and(|(_, card, _)| {
            card.output.len() <= MAX_BYTES && card.output.split('\n').nth(MAX_LINES).is_none()
        })
    }

    fn snapshot(state: &AppState, entry: usize, ordinal: usize) -> Option<Self> {
        let (owner, card, message) = Self::candidate(state, entry)?;
        let mut stamp = DefaultHasher::new();
        message.hash(&mut stamp);
        card.call_id.hash(&mut stamp);
        card.name.hash(&mut stamp);
        std::mem::discriminant(&card.status).hash(&mut stamp);
        card.is_error.hash(&mut stamp);
        card.exit_code.hash(&mut stamp);
        card.truncated.hash(&mut stamp);
        card.argument_label.hash(&mut stamp);
        card.expanded.hash(&mut stamp);
        if let Some(diff) = &card.diff {
            diff.len().hash(&mut stamp);
            if diff.len() <= MAX_BYTES {
                diff.hash(&mut stamp);
            }
        }
        state.follow_latest.hash(&mut stamp);
        state.mini_replay.hash(&mut stamp);
        card.output.len().hash(&mut stamp);
        if card.output.len() <= MAX_BYTES {
            card.output.hash(&mut stamp);
        }
        state.transcript.len().hash(&mut stamp);
        state.mode.as_str().hash(&mut stamp);
        state.active_agent.hash(&mut stamp);
        state.displayed_model().hash(&mut stamp);
        Some(Self {
            owner,
            epoch: state.transcript_epoch,
            entry,
            ordinal,
            selected: state.selected_tool,
            viewport: (state.viewport_entry, state.viewport_line, state.scroll_back),
            display: state.view,
            stamp: stamp.finish(),
        })
    }

    fn card<'a>(&self, state: &'a AppState) -> Option<&'a ToolCard> {
        if Self::snapshot(state, self.entry, self.ordinal)? != *self {
            return None;
        }
        let TranscriptEntry::Tool(card) = state.transcript.get(self.entry)? else {
            return None;
        };
        Some(card)
    }

    fn unique_card<'a>(&self, state: &'a AppState) -> Result<&'a ToolCard, &'static str> {
        let card = self.card(state).ok_or(STALE)?;
        let duplicates = state.transcript.iter().filter(|entry|
            matches!(entry, TranscriptEntry::Tool(other) if other.message_id == card.message_id && other.call_id == card.call_id)
        ).take(2).count();
        if duplicates != 1
            || !state
                .tool_card(self.ordinal)
                .is_some_and(|actual| std::ptr::eq(card, actual))
        {
            return Err(STALE);
        }
        Ok(card)
    }

    pub(super) fn disclose(
        &self,
        state: &mut AppState,
        check: impl FnOnce() -> Result<Guard, &'static str>,
    ) -> Result<(), &'static str> {
        self.toggle_checked(state, check)?;
        // The arrow is still the user's reading position. The keyboard's
        // automatic scroll to the end of a selected result would hide it.
        state.selected_tool = None;
        state.follow_latest = false;
        Ok(())
    }

    pub(super) fn open_stopped_shell(
        &self,
        state: &mut AppState,
        check: impl FnOnce() -> Result<Guard, &'static str>,
    ) -> Result<(), &'static str> {
        if self
            .card(state)
            .is_none_or(|card| !card.stopped_shell() || card.expanded)
        {
            return Err(STALE);
        }
        self.toggle_checked(state, check)
    }

    fn toggle_checked(
        &self,
        state: &mut AppState,
        check: impl FnOnce() -> Result<Guard, &'static str>,
    ) -> Result<(), &'static str> {
        let card = self.unique_card(state)?;
        if !card.expanded {
            let guard = check()?;
            // The inline renderer cannot replace private lines as the reader
            // does. Leave the disclosure closed if it cannot be shown safely.
            for text in std::iter::once(card.output.as_str()).chain(card.diff.as_deref()) {
                if checked(text, &guard)?.split('\n').any(private_line) {
                    return Err(PRIVATE);
                }
            }
        }
        if !state.toggle_reviewed_tool_card(self.ordinal) {
            return Err(STALE);
        }
        state.output_target = None;
        Ok(())
    }
}

fn checked(text: &str, guard: &Guard) -> Result<Zeroizing<String>, &'static str> {
    if text.len() > MAX_BYTES || text.split('\n').nth(MAX_LINES).is_some() {
        return Err(TOO_LONG);
    }
    let normalized = Zeroizing::new(text.replace("\r\n", "\n"));
    if crate::questions::has_forbidden_control(&normalized, true)
        || !guard.safe(&normalized)
        || !guard.safe(&Zeroizing::new(normalized.replace(['\n', '\t'], "")))
    {
        return Err(PRIVATE);
    }
    Ok(normalized)
}

fn private_line(line: &str) -> bool {
    super::editor::sensitive_line(line)
        || line
            .chars()
            .any(|ch| ch != '\t' && !find::safe_character(ch))
}

/// Cell coordinates of a disclosure arrow or a complete, generated
/// inspection shortcut. No argument or output text is matched on screen.
pub(super) struct Region {
    pub entry: usize,
    pub cells: Rect,
    pub control: Control,
}

pub(super) enum Control {
    Tool { ordinal: usize, inspect: bool },
    Summary { fold: bool },
}

/// Only transcript coordinates and an identity check survive the frame.
/// Compaction entries do not have tool-call IDs, so also pin their text.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Summary {
    owner: Identity,
    epoch: u64,
    entry: usize,
    fold: bool,
    stamp: u64,
    display: TranscriptDisplay,
}

impl Summary {
    fn capture(state: &AppState, entry: usize, fold: bool) -> Option<Self> {
        let owner = state.tabs.find(state.session_id?)?.identity();
        let TranscriptEntry::Compaction { summary } = state.transcript.get(entry)? else {
            return None;
        };
        if state.summary_reflow_pending
            || !state.bookmark_rows_valid
            || summary.len() > MAX_BYTES
            || summary.trim().is_empty()
        {
            return None;
        }
        let mut stamp = DefaultHasher::new();
        summary.hash(&mut stamp);
        state.summary_folded(entry).hash(&mut stamp);
        state.summary_preview(entry).hash(&mut stamp);
        state.transcript.len().hash(&mut stamp);
        state.transcript_width.hash(&mut stamp);
        state.viewport_entry.hash(&mut stamp);
        state.viewport_line.hash(&mut stamp);
        state.scroll_back.hash(&mut stamp);
        state.follow_latest.hash(&mut stamp);
        state.mini_replay.hash(&mut stamp);
        state.mode.as_str().hash(&mut stamp);
        state.active_agent.hash(&mut stamp);
        state.displayed_model().hash(&mut stamp);
        state.workspace_root.hash(&mut stamp);
        Some(Self {
            owner,
            epoch: state.transcript_epoch,
            entry,
            fold,
            stamp: stamp.finish(),
            display: state.view,
        })
    }

    fn disclose(
        self,
        state: &mut AppState,
        check: impl FnOnce() -> Result<Guard, &'static str>,
    ) -> Result<(), &'static str> {
        if !self.fold {
            let Some(TranscriptEntry::Compaction { summary }) = state.transcript.get(self.entry)
            else {
                return Err(STALE);
            };
            let guard = check()?;
            if checked(summary, &guard)?.split('\n').any(private_line) {
                return Err(PRIVATE);
            }
        }
        state.set_summary_folded(self.entry, self.fold);
        // Keep the painted header under the pointer by retaining the
        // viewport's first entry and its wrapped line. If only the expand
        // hint was visible, jump back to the start of the summary.
        if state.viewport_entry.is_some_and(|top| top < self.entry) {
            state.pending_jump = None;
        }
        state.output_target = None;
        state.activity_target = None;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TranscriptCommand {
    Summary,
    OpenGroup,
    CollapseGroup,
}

/// Only the invoking transcript can supply these targets. Never adopt newly
/// exposed rows behind the palette or keep a copy of a summary or result.
pub(super) struct PaletteTranscript {
    summary: Option<Summary>,
    group: Option<ActivityTarget>,
    pub(super) screen: Size,
    pub(super) reviewed: Option<TranscriptCommand>,
    pub(super) owner: Weak<()>,
}

impl fmt::Debug for PaletteTranscript {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaletteTranscript").finish_non_exhaustive()
    }
}

impl PaletteTranscript {
    fn eligible(state: &AppState) -> bool {
        state.tab_idle()
            && state.worker_parent.is_none()
            && state.tabs.running.is_empty()
            && state.stream_assistant.is_none()
            && state.stream_reasoning.is_none()
            && !state.quiet_mini()
            && !state.terminals.visible()
            && !state.selection.active()
            && !state.debug.panel
            && !state.quit_armed
            && !state.leader_pending()
            && !state.composer.rejected_setup
            && state.status_location().is_none()
            && state.restored_review().is_none()
            && (state.overlay.is_none() || matches!(state.overlay, Overlay::Palette(_)))
    }

    pub(super) fn painted(
        state: &AppState,
        screen: Size,
        summary: Option<(usize, bool)>,
        single_group: Option<GroupLine>,
    ) -> Option<Box<Self>> {
        if !state.overlay.is_none() || !Self::eligible(state) {
            return None;
        }
        let summary = summary.and_then(|(entry, fold)| Summary::capture(state, entry, fold));
        let group = state
            .activity_target
            .as_deref()
            .filter(|target| {
                target.screen == screen
                    && (target.opened || single_group == Some(target.line))
                    && target.palette_ready(state)
            })
            .cloned();
        if summary.is_none() && group.is_none() {
            return None;
        }
        Some(Box::new(Self {
            summary,
            group,
            screen,
            reviewed: None,
            owner: Weak::new(),
        }))
    }

    pub(super) fn review(
        &mut self,
        command: Option<TranscriptCommand>,
        single_group: Option<GroupLine>,
    ) {
        // A changed viewport may withdraw a candidate but never supply
        // one the user didn't see before invoking the palette.
        if self
            .group
            .as_ref()
            .is_some_and(|group| !group.opened && single_group != Some(group.line))
        {
            self.group = None;
        }
        self.reviewed = command;
    }

    pub(super) fn current(&self, state: &AppState) -> bool {
        Self::eligible(state)
            && self.summary.as_ref().is_none_or(|source| {
                Summary::capture(state, source.entry, source.fold).as_ref() == Some(source)
            })
            && self
                .group
                .as_ref()
                .is_none_or(|group| group.palette_ready(state))
    }

    pub(super) fn offers(&self, command: TranscriptCommand, state: &AppState) -> bool {
        let present = match command {
            TranscriptCommand::Summary => self.summary.is_some(),
            TranscriptCommand::OpenGroup => self.group.as_ref().is_some_and(|group| !group.opened),
            TranscriptCommand::CollapseGroup => {
                self.group.as_ref().is_some_and(|group| group.opened)
            }
        };
        present && self.current(state)
    }

    fn approved(&self, command: TranscriptCommand, state: &AppState, owner: &Arc<()>) -> bool {
        self.reviewed == Some(command)
            && self.owner.ptr_eq(&Arc::downgrade(owner))
            && state.overlay.is_none()
            && self.offers(command, state)
    }

    pub(super) fn take_group(self, state: &AppState, owner: &Arc<()>) -> Option<ActivityTarget> {
        let command = if self.group.as_ref()?.opened {
            TranscriptCommand::CollapseGroup
        } else {
            TranscriptCommand::OpenGroup
        };
        if !self.approved(command, state, owner) {
            return None;
        }
        self.group
    }

    pub(super) fn disclose(
        self,
        state: &mut AppState,
        owner: &Arc<()>,
        check: impl FnOnce() -> Result<Guard, &'static str>,
    ) -> Result<(), &'static str> {
        const STALE: &str = "Reopen the command palette from the visible summary.";
        if !self.approved(TranscriptCommand::Summary, state, owner) {
            return Err(STALE);
        }
        self.summary.ok_or(STALE)?.disclose(state, check)
    }
}

// A group may refer to completed cards and folded thoughts. A disclosure
// enumerates headings only, never their results or the text of a thought.
const MAX_ACTIVITY: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct GroupLine {
    pub entry: usize,
    pub ordinal: usize,
    pub end: usize,
    pub content: Rect,
    pub cells: Rect,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ActivityTarget {
    pub(super) screen: Size,
    line: GroupLine,
    owner: Identity,
    epoch: u64,
    stamp: u64,
    display: TranscriptDisplay,
    viewport: (Option<usize>, usize, usize),
    opened: bool,
}

impl fmt::Debug for ActivityTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActivityTarget").finish_non_exhaustive()
    }
}

impl ActivityTarget {
    fn capture(state: &AppState, screen: Size, line: GroupLine) -> Option<Self> {
        use opencode_core::agent::MAX_TOOL_IDENTITY_BYTES;
        if !state.tab_idle()
            || !state.bookmark_rows_valid
            || state.worker_parent.is_some()
            || state.quiet_mini()
            || state.view.hide_tool_details
            || !state.tabs.running.is_empty()
            || state.stream_assistant.is_some()
            || state.selected_tool.is_some()
            || state.quit_armed
            || state.debug.panel
            || state.status_location().is_some()
            || state.restored_review().is_some()
            || line.end.checked_sub(line.entry)? > MAX_ACTIVITY
        {
            return None;
        }
        let owner = state.tabs.find(state.session_id?)?.identity();
        let entries = state.transcript.get(line.entry..line.end)?;
        let mut stamp = DefaultHasher::new();
        let mut ids = std::collections::HashSet::new();
        for (offset, entry) in entries.iter().enumerate() {
            let index = line.entry + offset;
            match entry {
                TranscriptEntry::Tool(card) => {
                    let message = card.message_id?;
                    if message.is_nil()
                        || state.paired_outputs.get(&index) != Some(&message)
                        || card.call_id.is_empty()
                        || card.call_id.len() > MAX_TOOL_IDENTITY_BYTES
                        || card.name.len() > MAX_TOOL_IDENTITY_BYTES
                        || card.expanded
                        || card.is_error
                        || card.status != ToolStatus::Completed
                        || state.active_worker_at(index)
                        || matches!(
                            card.name.as_str(),
                            "question" | "request_secret" | "task" | "subagent"
                        )
                        || !ids.insert((message, card.call_id.as_str()))
                    {
                        return None;
                    }
                    message.hash(&mut stamp);
                    card.call_id.hash(&mut stamp);
                    card.name.hash(&mut stamp);
                    card.argument_label.hash(&mut stamp);
                }
                TranscriptEntry::Reasoning { message_id, .. } if !state.view.thought_visible() => {
                    message_id.hash(&mut stamp);
                }
                _ => return None,
            }
        }
        if ids.is_empty() {
            return None;
        }
        state.workspace_root.hash(&mut stamp);
        state.transcript.len().hash(&mut stamp);
        state.mini_replay.hash(&mut stamp);
        state.mode.as_str().hash(&mut stamp);
        state.active_agent.hash(&mut stamp);
        state.displayed_model().hash(&mut stamp);
        let opened = state
            .open_activity
            .as_ref()
            .is_some_and(|current| current.line.entry == line.entry);
        Some(Self {
            screen,
            line,
            owner,
            epoch: state.transcript_epoch,
            stamp: stamp.finish(),
            display: state.view,
            viewport: (state.viewport_entry, state.viewport_line, state.scroll_back),
            opened,
        })
    }

    fn fresh(&self, state: &AppState) -> bool {
        state.overlay.is_none() && self.unchanged(state)
    }

    fn palette_ready(&self, state: &AppState) -> bool {
        if state.transcript_width != usize::from(self.line.content.width)
            || state.viewport_rows != usize::from(self.line.content.height)
            || !self.unchanged(state)
        {
            return false;
        }
        let Some(open) = &state.open_activity else {
            return !self.opened;
        };
        self.opened
            && self.line.cells.y == self.line.content.y
            && open.covers(
                state,
                self.screen,
                self.line.content,
                self.line.entry,
                self.line.ordinal,
                self.line.end,
            )
    }

    fn unchanged(&self, state: &AppState) -> bool {
        !state.selection.active()
            && Self::capture(state,self.screen,self.line).as_ref()==Some(self)
            && state.activity_group(self.line.entry,self.line.ordinal).is_some_and(|group|group.end==self.line.end)
            // A previously separate leading card could have finished after
            // the frame. Do not open just the old suffix of a merged group.
            && self.line.entry.checked_sub(1).is_none_or(|before|state
                .activity_group(before,self.line.ordinal.saturating_sub(1))
                .is_none_or(|previous|previous.end<=self.line.entry))
    }

    pub(super) fn covers(
        &self,
        state: &AppState,
        screen: Size,
        content: Rect,
        entry: usize,
        ordinal: usize,
        end: usize,
    ) -> bool {
        if self.screen != screen
            || self.line.content != content
            || self.line.entry != entry
            || self.line.ordinal != ordinal
            || self.line.end != end
        {
            return false;
        }
        // Scrolling the revealed rows should not close the group. Keep the
        // viewport and old toggle state out of the open group's identity.
        Self::capture(state, screen, self.line).is_some_and(|mut current| {
            current.viewport = self.viewport;
            current.opened = self.opened;
            current == *self
        })
    }

    pub(super) fn resume_after_collapse(
        &self,
        state: &AppState,
        screen: Size,
        content: Rect,
    ) -> bool {
        self.screen == screen
            && self.line.content == content
            && state.pending_jump.is_none()
            && state.navigation_cursor.is_none()
            && state.find_focus.is_none()
            && state.offers_latest()
            && self.fresh(state)
    }

    pub(super) fn toggle(mut self, state: &mut AppState) -> bool {
        if state.activity_target.take().as_deref() != Some(&self) || !self.fresh(state) {
            return false;
        }
        // A collapsed group shares one line for all its members. Keep the
        // first row anchored when the old top referred to its final member.
        let range = self.line.entry..self.line.end;
        if state
            .viewport_entry
            .is_some_and(|index| range.contains(&index))
        {
            state.viewport_entry = Some(self.line.entry);
            state.viewport_line = 0;
        }
        state.follow_latest = false;
        state.tool_pointer = None;
        state.output_target = None;
        if self.opened {
            // Only the next measured frame knows whether all the remaining
            // content fits. Bind the decision to this exact folded anchor.
            self.opened = false;
            self.viewport = (state.viewport_entry, state.viewport_line, state.scroll_back);
            state.open_activity = None;
            state.collapsed_activity = Some(Box::new(self));
        } else {
            state.open_activity = Some(Box::new(self));
            state.collapsed_activity = None;
        }
        true
    }
}

impl AppState {
    pub(super) fn close_activity(&mut self) {
        self.activity_target = None;
        self.open_activity = None;
        self.collapsed_activity = None;
    }

    pub(super) fn request_activity(&mut self) -> Vec<Effect> {
        if let Some(target) = self
            .activity_target
            .as_ref()
            .filter(|target| target.fresh(self))
        {
            return vec![Effect::ToggleActivity(target.clone())];
        }
        self.push_notice(
            NoticeKind::Info,
            "Show a finished Explored or Activity group to toggle its headings.",
        );
        Vec::new()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Target {
    Tool(Source, bool),
    Group(ActivityTarget),
    Summary(Summary),
}

impl Target {
    pub(super) fn disclose(
        self,
        state: &mut AppState,
        check: impl FnOnce() -> Result<Guard, &'static str>,
    ) -> Result<(), &'static str> {
        match self {
            Self::Tool(source, false) => source.disclose(state, check),
            Self::Summary(summary) => summary.disclose(state, check),
            _ => Err(STALE),
        }
    }

    fn fresh(&self, state: &AppState) -> bool {
        match self {
            Self::Tool(source, inspect) => source.card(state).is_some_and(|card| {
                !state.active_worker_at(source.entry) && (*inspect || card.images.is_empty())
            }),
            Self::Group(target) => target.fresh(state),
            Self::Summary(target) => {
                Summary::capture(state, target.entry, target.fold).as_ref() == Some(target)
            }
        }
    }
}

#[derive(PartialEq, Eq)]
struct Hit {
    cells: Rect,
    target: Target,
}

struct Press {
    index: usize,
    point: (u16, u16),
    owner: Weak<()>,
}

pub(super) struct Pointer {
    pub screen: Size,
    hits: Vec<Hit>,
    press: Option<Press>,
}

/// The generated hint and the post-layout hit map must see the same limit
/// in the same order, including disclosure arrows on other cards. Checking
/// space here does not hash, retain, or authorize any output.
#[derive(Clone, Copy)]
pub(super) struct PointerBudget(usize);

impl PointerBudget {
    pub(super) fn new() -> Self {
        Self(8 * MAX_BYTES)
    }

    pub(super) fn after(self, state: &AppState, entry: usize, inspect: bool) -> Option<Self> {
        let (_, card, _) = Source::candidate(state, entry)?;
        if card.call_id.len() > opencode_core::agent::MAX_TOOL_IDENTITY_BYTES
            || card.name.len() > opencode_core::agent::MAX_TOOL_IDENTITY_BYTES
            || card.output.len() > MAX_BYTES
            || card.diff.as_ref().is_some_and(|d| d.len() > MAX_BYTES)
            || state.active_worker_at(entry)
            || (!inspect && !card.images.is_empty())
        {
            return None;
        }
        let size = card
            .output
            .len()
            .saturating_add(card.diff.as_ref().map_or(0, String::len));
        self.0.checked_sub(size).map(Self)
    }
}

impl fmt::Debug for Pointer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolPointer").finish_non_exhaustive()
    }
}

impl Pointer {
    pub(super) fn available(state: &AppState) -> bool {
        state.selectable_chat()
            && !state.selection.active()
            && !state.quiet_mini()
            && state.worker_parent.is_none()
            && state.status_location().is_none()
            && state.restored_review().is_none()
    }

    pub(super) fn bind(
        state: &mut AppState,
        screen: Size,
        regions: Vec<Region>,
        groups: Vec<GroupLine>,
    ) {
        let mut pointer = Self::paint(state, screen, regions);
        if !groups.is_empty() && !state.selection.active() {
            let clickable = Self::available(state);
            for line in groups.into_iter().rev().take(MAX_ACTIVITY) {
                let Some(target) = ActivityTarget::capture(state, screen, line) else {
                    continue;
                };
                if state.activity_target.is_none() || target.opened {
                    state.activity_target = Some(Box::new(target.clone()));
                }
                if clickable {
                    let map = pointer.get_or_insert_with(|| {
                        Box::new(Self {
                            screen,
                            hits: Vec::new(),
                            press: None,
                        })
                    });
                    map.hits.push(Hit {
                        cells: line.cells,
                        target: Target::Group(target),
                    });
                }
            }
        }
        state.tool_pointer = pointer;
    }

    fn paint(state: &AppState, screen: Size, regions: Vec<Region>) -> Option<Box<Self>> {
        if !Self::available(state) || regions.is_empty() {
            return None;
        }
        let mut hits = Vec::new();
        // Bound fingerprinting across an entire viewport, even when a huge
        // terminal shows a long run of collapsed tool results.
        let mut remaining = PointerBudget::new();
        for region in regions {
            let (ordinal, inspect) = match region.control {
                Control::Summary { fold } => {
                    let Some(TranscriptEntry::Compaction { summary }) =
                        state.transcript.get(region.entry)
                    else {
                        continue;
                    };
                    if summary.len() <= remaining.0 {
                        if let Some(target) = Summary::capture(state, region.entry, fold) {
                            remaining.0 -= summary.len();
                            hits.push(Hit {
                                cells: region.cells,
                                target: Target::Summary(target),
                            });
                        }
                    }
                    continue;
                }
                Control::Tool { ordinal, inspect } => (ordinal, inspect),
            };
            let Some(after) = remaining.after(state, region.entry, inspect) else {
                continue;
            };
            let Some(source) = Source::snapshot(state, region.entry, ordinal) else {
                continue;
            };
            remaining = after;
            hits.push(Hit {
                cells: region.cells,
                target: Target::Tool(source, inspect),
            });
        }
        (!hits.is_empty()).then(|| {
            Box::new(Self {
                screen,
                hits,
                press: None,
            })
        })
    }

    pub(super) fn keep_press(&mut self, previous: Option<Box<Self>>) {
        let Some(mut old) = previous.filter(|old| old.screen == self.screen) else {
            return;
        };
        let Some(mut press) = old.press.take() else {
            return;
        };
        let Some(prior) = old.hits.get(press.index) else {
            return;
        };
        if let Some(index) = self.hits.iter().position(|h| h == prior) {
            press.index = index;
            self.press = Some(press);
        }
    }

    pub(super) fn cancel(&mut self) {
        self.press = None;
    }

    pub(super) fn down(&mut self, state: &AppState, point: (u16, u16), owner: &Arc<()>) -> bool {
        if !Self::available(state) {
            return false;
        }
        let Some(index) = self
            .hits
            .iter()
            .position(|h| h.cells.contains(point.into()) && h.target.fresh(state))
        else {
            return false;
        };
        self.press = Some(Press {
            index,
            point,
            owner: Arc::downgrade(owner),
        });
        true
    }

    pub(super) fn release(
        &mut self,
        state: &AppState,
        point: (u16, u16),
        owner: &Arc<()>,
    ) -> Option<Target> {
        let press = self.press.take()?;
        if !Self::available(state)
            || press.point != point
            || !press.owner.ptr_eq(&Arc::downgrade(owner))
        {
            return None;
        }
        let hit = self.hits.get(press.index)?;
        (hit.cells.contains(point.into()) && hit.target.fresh(state)).then(|| hit.target.clone())
    }
}

// Only the most recent complete paint can authorize copying. Retain
// positions and a change detector here, never a second copy of the text.
#[derive(Clone, PartialEq)]
struct PaintedPage {
    screen: Size,
    range: Range<usize>,
    stamp: u64,
}

#[derive(Clone, PartialEq)]
pub struct Menu {
    source: Source,
    pub(super) body: Zeroizing<String>,
    pub(super) status: ToolStatus,
    pub(super) truncated: bool,
    pub(super) rows: Vec<Range<usize>>,
    pub(super) top: usize,
    pub(super) page: usize,
    width: usize,
    pub(super) finding: bool,
    pub(super) query: Zeroizing<String>,
    pub(super) hit: Option<Range<usize>>,
    pub(super) occurrence: usize,
    pub(super) count: usize,
    pub(super) invalid: bool,
    copy: Option<PaintedPage>,
    pub(super) copy_note: Option<&'static str>,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolOutput").finish_non_exhaustive()
    }
}

impl Menu {
    pub(super) fn prepare(
        state: &AppState,
        source: Source,
        guard: &Guard,
    ) -> Result<Self, &'static str> {
        let card = source.unique_card(state)?;
        let normalized = checked(&card.output, guard)?;
        let mut body = Zeroizing::new(String::new());
        for (i, line) in normalized.split('\n').enumerate() {
            if i != 0 {
                body.push('\n');
            }
            if private_line(line) {
                body.push_str("[private line omitted]");
            } else {
                for ch in line.chars() {
                    if ch == '\t' {
                        body.push_str("    ");
                    } else {
                        body.push(ch);
                    }
                }
            }
            if body.len() > MAX_BYTES {
                return Err(TOO_LONG);
            }
        }
        if !guard.safe(&body) {
            return Err(PRIVATE);
        }
        Ok(Self {
            source,
            body,
            status: card.status,
            truncated: card.truncated,
            rows: Vec::new(),
            top: 0,
            page: 1,
            width: 0,
            finding: false,
            query: Zeroizing::new(String::new()),
            hit: None,
            occurrence: 0,
            count: 0,
            invalid: false,
            copy: None,
            copy_note: None,
        })
    }

    fn visible_page(&self, screen: Size) -> Option<PaintedPage> {
        if self.finding
            || self.invalid
            || self.copy_note.is_some()
            || self.width + 2 != usize::from(screen.width)
            || self.page + 3 != usize::from(screen.height)
        {
            return None;
        }
        let end = self.top.checked_add(self.page)?.min(self.rows.len());
        let rows = self.rows.get(self.top..end)?;
        let range = rows.first()?.start..rows.last()?.end;
        let text = self.body.get(range.clone())?;
        if text.len() > super::clipboard::MAX_BYTES || text.trim().is_empty() {
            return None;
        }
        // Soft wraps are contiguous. The only bytes between hard lines
        // may be their actual newline. Never include a clipped row.
        let mut last = range.start;
        for row in rows {
            let line = self.body.get(row.clone())?;
            if !matches!(self.body.get(last..row.start)?, "" | "\n")
                || line.contains('\n')
                || ratatui::text::Span::raw(line).width() > self.width
            {
                return None;
            }
            last = row.end;
        }
        let mut stamp = DefaultHasher::new();
        self.source.stamp.hash(&mut stamp);
        rows.hash(&mut stamp);
        text.hash(&mut stamp);
        Some(PaintedPage {
            screen,
            range,
            stamp: stamp.finish(),
        })
    }

    pub(super) fn paint_copy(&mut self, screen: Size) -> bool {
        self.copy = self.visible_page(screen);
        self.copy.is_some()
    }

    pub(super) fn invalidate_copy(&mut self) {
        self.copy = None;
        self.copy_note = None;
    }

    pub(super) fn check_screen(&mut self, size: Size) {
        if self
            .copy
            .as_ref()
            .is_some_and(|receipt| receipt.screen != size)
        {
            self.invalidate_copy();
        }
    }

    pub(super) fn awaiting_copy_frame(&self) -> bool {
        self.copy.is_none() && !self.finding && !self.invalid && self.copy_note.is_none()
    }

    pub(super) fn copy_key(&self, key: KeyEvent) -> bool {
        self.copy.is_some()
            && !self.finding
            && key.kind == KeyEventKind::Press
            && key.code == KeyCode::Char('o')
            && key.modifiers.is_empty()
    }

    pub(super) fn reviewed_page(
        &self,
        state: &AppState,
        guard: &Guard,
    ) -> Result<Zeroizing<String>, &'static str> {
        let shown = self.copy.as_ref().ok_or(STALE)?;
        if self.visible_page(shown.screen).as_ref() != Some(shown) {
            return Err(STALE);
        }
        // Re-run the original, bounded disclosure against the same in-memory
        // pair and current protection rules. No spill or history fetch.
        let current = Self::prepare(state, self.source.clone(), guard)?;
        if current.body != self.body {
            return Err(STALE);
        }
        let text = self.body.get(shown.range.clone()).ok_or(STALE)?;
        if !guard.safe(text) || !guard.safe(&Zeroizing::new(text.replace('\n', ""))) {
            return Err(PRIVATE);
        }
        Ok(Zeroizing::new(text.to_owned()))
    }

    fn max(&self) -> usize {
        self.rows.len().saturating_sub(self.page)
    }

    fn row_for(&self, byte: usize) -> usize {
        self.rows
            .partition_point(|range| range.start <= byte)
            .saturating_sub(1)
    }

    pub(super) fn reflow(&mut self, width: usize, height: usize) {
        if self.width == width && self.page == height {
            return;
        }
        let was_visible = self
            .hit
            .as_ref()
            .is_some_and(|hit| (self.top..self.top + self.page).contains(&self.row_for(hit.start)));
        let anchor = self.rows.get(self.top).map_or(0, |r| r.start);
        let end = self.top > 0 && self.top == self.max();
        if self.width != width {
            self.width = width;
            self.rows.clear();
            let mut base = 0;
            for line in self.body.split('\n') {
                self.rows.extend(
                    wrap_ranges(line, width, WrapMode::Hard)
                        .into_iter()
                        .map(|range| range.start + base..range.end + base),
                );
                base += line.len() + 1;
            }
        }
        self.page = height.max(1);
        self.top = if end {
            self.max()
        } else {
            self.row_for(anchor).min(self.max())
        };
        if was_visible {
            self.reveal();
        }
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        self.invalidate_copy();
        self.top = self.top.saturating_add_signed(delta).min(self.max());
    }

    fn reveal(&mut self) {
        if let Some(hit) = &self.hit {
            self.top = self
                .row_for(hit.start)
                .saturating_sub(self.page / 3)
                .min(self.max());
        }
    }

    fn update(&mut self, next: isize) {
        let pattern = find::Pattern::new(&self.query);
        if next == 0 {
            self.occurrence = 0;
            self.count = pattern.ranges(&self.body).count();
        } else if self.count != 0 {
            self.occurrence =
                (self.occurrence + self.count).saturating_add_signed(next) % self.count;
        }
        self.hit = pattern.ranges(&self.body).nth(self.occurrence);
        self.invalid = false;
        self.reveal();
    }

    pub(super) fn append(&mut self, text: &str) {
        self.invalidate_copy();
        if !self.finding {
            return;
        }
        if text.len() > 4 * MAX_QUERY
            || self.query.chars().count() + text.chars().count() > MAX_QUERY
            || crate::questions::has_forbidden_control(text, false)
            || !text.chars().all(find::safe_character)
        {
            self.invalid = true;
            return;
        }
        self.query.push_str(text);
        self.update(0);
    }
}

impl AppState {
    pub(super) fn toggle_tool_from_key(
        &mut self,
        selected: Option<usize>,
        key: KeyEvent,
    ) -> Vec<Effect> {
        let Some(ordinal) = selected.or_else(|| self.tool_count().checked_sub(1)) else {
            return Vec::new();
        };
        if self.view.hide_tool_details
            || self.toggle_tool_card(ordinal)
            || key.kind != KeyEventKind::Press
            || !self.overlay.is_none()
        {
            return Vec::new();
        }
        self.suppress_repeat = true;
        if let Some(source) = self.output_target.as_ref().filter(|source| {
            source.ordinal == ordinal
                && source
                    .card(self)
                    .is_some_and(|card| card.stopped_shell() && !card.expanded)
        }) {
            return vec![Effect::ExpandStoppedShell(source.clone())];
        }
        self.push_notice(NoticeKind::Info, STALE);
        Vec::new()
    }

    pub(super) fn can_inspect_output(&self) -> bool {
        self.output_target
            .as_ref()
            .is_some_and(|source| source.card(self).is_some())
    }

    pub(super) fn request_tool_output(&mut self) -> Vec<Effect> {
        self.suppress_repeat = true;
        if self.overlay.is_none() && self.can_inspect_output() {
            if let Some(source) = self.output_target.clone() {
                return vec![Effect::InspectToolOutput(source)];
            }
        }
        self.push_notice(NoticeKind::Info, STALE);
        Vec::new()
    }

    pub(super) fn displayed_tool_output(&self) -> Option<&Menu> {
        let Overlay::ToolOutput(menu) = &self.overlay else {
            return None;
        };
        menu.source.card(self)?;
        Some(menu)
    }

    pub(super) fn tool_output_key(&mut self, key: KeyEvent) {
        if self.displayed_tool_output().is_none() {
            self.close_overlay();
            return;
        }
        let Overlay::ToolOutput(menu) = &mut self.overlay else {
            return;
        };
        menu.invalidate_copy();
        let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let press = key.kind == KeyEventKind::Press;
        match key.code {
            KeyCode::Esc if menu.finding && press => {
                menu.query.clear();
                menu.finding = false;
                menu.update(0);
                self.suppress_repeat = true;
            }
            KeyCode::Esc if press => self.close_overlay(),
            KeyCode::Char('c' | 'C') if ctrl && press => self.close_overlay(),
            KeyCode::Char('f' | 'F') if ctrl && press => menu.finding = true,
            KeyCode::Char(ch) if plain && menu.finding => menu.append(ch.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace if menu.finding && plain => {
                menu.query.pop();
                menu.update(0);
            }
            KeyCode::Enter if menu.finding && plain => {
                menu.update(if key.modifiers.is_empty() { 1 } else { -1 })
            }
            KeyCode::Char('/') if plain && press => menu.finding = true,
            KeyCode::Char('q') if plain && press => self.close_overlay(),
            KeyCode::Up | KeyCode::Char('k') if plain => menu.scroll(-1),
            KeyCode::Down | KeyCode::Char('j') if plain => menu.scroll(1),
            KeyCode::PageUp if plain => menu.scroll(-(menu.page as isize)),
            KeyCode::PageDown if plain => menu.scroll(menu.page as isize),
            KeyCode::Home if plain => menu.top = 0,
            KeyCode::End if plain => menu.top = menu.max(),
            _ => {}
        }
    }
}
