//! Immutable, workspace-owned draft copies. Only tickets cross the host
//! boundary. The in-memory picker never indexes this separate list.
use super::super::marks::{Marks, SavedReference};
use super::{filter::Filter, AppState, NoticeKind, Overlay, MAX_TEXT_BYTES};
use crate::tui::find::timeline::Page;
use crate::tui::{credentials, editor::sensitive_line, palette::unsafe_character, state::Effect};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Rect, Size};
use serde::{Deserialize, Serialize};
use std::{fmt, sync::Arc};
use uuid::Uuid;

pub(in crate::tui) const BLOCKED: &str =
    "Only plain text without commands, files or sensitive content can be saved. The memory draft was kept.";
pub(in crate::tui) const IDLE: &str = "Open saved drafts in an idle primary chat.";

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::tui) struct Entry {
    pub(in crate::tui) id: Uuid,
    pub(in crate::tui) created: i64,
    pub(in crate::tui) text: String,
    cursor: usize,
    anchor: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    references: Vec<SavedReference>,
}

impl Entry {
    pub(in crate::tui) fn marked(&self) -> bool {
        !self.references.is_empty()
    }

    pub(in crate::tui) fn labels(&self) -> impl Iterator<Item = (usize, bool, &str)> {
        self.references
            .iter()
            .filter_map(|reference| reference.label(&self.text))
    }

    pub(in crate::tui) fn valid(&self) -> bool {
        if self.id.is_nil()
            || self.created <= 0
            || self.text.len() > MAX_TEXT_BYTES
            || self.text.trim().is_empty()
            || self.text.lines().count() > 1000
        {
            return false;
        }
        let count = self.text.chars().count();
        self.cursor <= count
            && Marks::from_saved(&self.text, &self.references).is_some()
            && self
                .labels()
                .all(|(_, _, label)| !credentials::reserved(label) && !sensitive_line(label))
            && self.anchor.is_none_or(|n| n <= count)
            && !self.text.chars().any(|c| {
                c != '\n'
                    && (unsafe_character(c) || matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}'))
            })
            && !opencode_core::agent::contains_background_result(&self.text)
            && !self.text.contains("(untrusted reference data only)")
            && !self.text.lines().any(|line| {
                line.trim_start().starts_with(['/', '!'])
                    || credentials::reserved(line)
                    || sensitive_line(line)
            })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Mode {
    List,
    Read,
    MemoryRead,
    Save,
    Restore,
    Delete,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum Action {
    Load,
    Read,
    ReadPage(bool),
    Review,
    Save,
    Preview,
    Copy,
    Delete,
}

impl Action {
    pub(in crate::tui) fn reading(self) -> bool {
        matches!(self, Self::Read | Self::ReadPage(_))
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Paint {
    session: Uuid,
    epoch: u64,
    mode: Mode,
    index: usize,
    memory: usize,
    memory_id: Option<Uuid>,
    screen: Size,
    area: Rect,
    rows: Arc<[Entry]>,
}

/// A session-owned modal, dropped on every interrupt or workspace change.
#[derive(Clone, PartialEq, Eq)]
pub struct Panel {
    pub(in crate::tui) session: Uuid,
    pub(in crate::tui) memory: usize,
    pub(in crate::tui) memory_id: Option<Uuid>,
    pub(in crate::tui) mode: Mode,
    pub(in crate::tui) rows: Arc<[Entry]>,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) visible: bool,
    pub(in crate::tui) pending: Option<(Uuid, Action)>,
    pub(in crate::tui) filter: Filter,
    returning: bool,
    painted: Option<Paint>,
    page: Page,
}

impl fmt::Debug for Panel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SavedDrafts")
            .field("mode", &self.mode)
            .field("count", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl Panel {
    fn new(session: Uuid, memory: usize, memory_id: Option<Uuid>) -> Box<Self> {
        Box::new(Self {
            session,
            memory,
            memory_id,
            mode: Mode::List,
            rows: Arc::default(),
            selected: 0,
            visible: false,
            pending: None,
            filter: Filter::default(),
            returning: false,
            painted: None,
            page: Page::default(),
        })
    }

    pub(in crate::tui) fn reading(&self) -> bool {
        matches!(self.mode, Mode::Read | Mode::MemoryRead)
    }

    pub(in crate::tui) fn marked(&self) -> bool {
        self.rows.get(self.selected).is_some_and(Entry::marked)
    }

    fn receipt(&self, epoch: u64, screen: Size, area: Rect) -> Option<Paint> {
        self.filter.rank(self.selected)?;
        self.rows.get(self.selected)?;
        Some(Paint {
            session: self.session,
            epoch,
            mode: self.mode,
            index: self.selected,
            memory: self.memory,
            memory_id: self.memory_id,
            screen,
            area,
            rows: self.rows.clone(),
        })
    }

    pub(in crate::tui) fn shows_text(&self) -> bool {
        self.mode == Mode::Save || self.reading()
    }

    // Only the host can promote the exact painted list selection after
    // rechecking its ownership, privacy and immutable contents on disk.
    pub(in crate::tui) fn begin_read(&mut self) {
        if let Some(paint) = &mut self.painted {
            paint.mode = Mode::Read;
            self.mode = Mode::Read;
            self.visible = false;
            self.page = Page::default();
        }
    }

    pub(in crate::tui) fn begin_memory_read(
        &mut self,
        row: Entry,
        epoch: u64,
        screen: Size,
        area: Rect,
    ) {
        self.rows = vec![row].into();
        self.painted = self.receipt(epoch, screen, area);
    }

    pub(in crate::tui) fn readable(&self, epoch: u64, screen: Size, area: Rect) -> bool {
        !self.reading()
            || self.painted.is_some() && self.painted == self.receipt(epoch, screen, area)
    }

    /// A page request preserves the last target, but never its authority
    /// to save. A different owner, entry or viewport restarts the review.
    pub(in crate::tui) fn review_page(&self, epoch: u64, screen: Size, area: Rect) -> Page {
        if self.shows_text()
            && self.painted.is_some()
            && self.painted == self.receipt(epoch, screen, area)
        {
            self.page.clone()
        } else {
            Page::default()
        }
    }

    pub(in crate::tui) fn paint(
        &mut self,
        visible: bool,
        epoch: u64,
        screen: Size,
        area: Rect,
        page: Page,
    ) {
        self.returning = false;
        self.visible = visible && self.readable(epoch, screen, area);
        let next = self
            .visible
            .then(|| self.receipt(epoch, screen, area))
            .flatten();
        if self.painted.is_some() && (self.painted != next || self.page != page) {
            self.pending = None;
        }
        self.painted = next;
        self.page = if self.visible { page } else { Page::default() };
    }

    fn current(&self, epoch: u64) -> bool {
        self.visible
            && self
                .painted
                .as_ref()
                .is_some_and(|paint| self.painted == self.receipt(epoch, paint.screen, paint.area))
    }

    pub(in crate::tui) fn armed(&self, epoch: u64) -> bool {
        !self.reading() && self.current(epoch) && (self.mode != Mode::Save || self.page.complete())
    }

    pub(in crate::tui) fn paged(&self) -> bool {
        self.shows_text() && self.page.total > self.page.size
    }

    pub(in crate::tui) fn can_read_page(&self, epoch: u64) -> bool {
        self.reading() && self.current(epoch) && self.paged()
    }

    pub(in crate::tui) fn turn_page(&mut self, epoch: u64, down: bool) {
        if !self.paged() || !self.current(epoch) {
            return;
        }
        let page = &mut self.page;
        let next = if down {
            (page.top + page.size).min(page.total.saturating_sub(page.size))
        } else {
            page.top.saturating_sub(page.size)
        };
        if next != page.top {
            page.top = next;
            self.visible = false;
            self.pending = None;
        }
    }

    pub(in crate::tui) fn disarm(&mut self) {
        self.visible = false;
        self.painted = None;
        self.page = Page::default();
        self.pending = None;
    }

    pub(in crate::tui) fn step(&mut self, delta: isize) {
        if self.mode == Mode::List {
            self.selected = self.filter.step(self.selected, self.rows.len(), delta);
            self.disarm();
        }
    }

    pub(in crate::tui) fn choose(&mut self, epoch: u64) -> Vec<Effect> {
        if self.mode != Mode::List || !self.armed(epoch) {
            return Vec::new();
        }
        self.issue(if self.marked() {
            Action::Preview
        } else {
            Action::Copy
        })
    }

    fn issue(&mut self, action: Action) -> Vec<Effect> {
        if self.pending.is_some() {
            return Vec::new();
        }
        let ticket = Uuid::new_v4();
        self.pending = Some((ticket, action));
        vec![Effect::SavedDraft(ticket)]
    }
}

impl AppState {
    pub(in crate::tui) fn draft_filter_active(&self) -> bool {
        match &self.overlay {
            Overlay::Stash {
                deleting: false, ..
            } => self.memory_filter().active(),
            Overlay::SavedDrafts(panel) => panel.mode == Mode::List && panel.filter.active(),
            _ => false,
        }
    }

    pub(in crate::tui) fn edit_saved_filter(&mut self, key: KeyEvent) -> bool {
        let Overlay::SavedDrafts(panel) = &mut self.overlay else {
            return false;
        };
        if self.session_id != Some(panel.session)
            || panel.mode != Mode::List
            || panel.returning
            || !panel.filter.edit(key)
        {
            return false;
        }
        panel.disarm();
        true
    }

    pub(in crate::tui) fn memory_candidate(&self, index: usize) -> Option<Entry> {
        let draft = self.stash.entries.get(index)?;
        if draft.memory_only() {
            return None;
        }
        let entry = Entry {
            id: draft.id,
            text: draft.text.as_str().to_owned(),
            created: draft.created,
            cursor: draft.cursor,
            anchor: draft.selection.anchor,
            references: draft.marks.save_references(&draft.text)?,
        };
        entry.valid().then_some(entry)
    }

    pub(in crate::tui) fn copy_saved(&mut self, entry: &Entry) -> Result<(), &'static str> {
        if !self.composer.is_empty()
            || self.composer.has_recall_draft()
            || self.has_files()
            || self.composer.rejected_setup
        {
            return Err("Stash your current draft and attachments before restoring.");
        }
        if !entry.valid() {
            return Err(BLOCKED);
        }
        let marks = Marks::from_saved(&entry.text, &entry.references).ok_or(BLOCKED)?;
        self.composer.set_text(&entry.text);
        self.composer.marks = marks;
        self.composer.cursor = entry.cursor;
        self.composer.edit.selection.anchor = entry.anchor;
        self.suppress_repeat = true;
        Ok(())
    }

    pub(in crate::tui) fn open_memory_read(&mut self) -> Vec<Effect> {
        let Some(row) = self.memory_row() else {
            return vec![];
        };
        if self.stash.painted.as_ref() != Some(&row)
            || !self
                .stash
                .screen
                .is_some_and(|(_, area)| self.offer_memory_read(row.position, area))
        {
            return vec![];
        }
        let mut panel = Panel::new(row.owner, row.position, Some(row.id));
        panel.mode = Mode::MemoryRead;
        self.suppress_repeat = true;
        let effects = panel.issue(Action::Read);
        self.overlay = Overlay::SavedDrafts(panel);
        effects
    }

    // A delayed ticket must still refer to the physical chooser paint.
    // After admission the panel carries its own receipt for each page.
    pub(in crate::tui) fn memory_read_source(&self, panel: &Panel) -> Option<(Size, Rect)> {
        let row = self.stash.painted.as_ref()?;
        let (screen, area) = self.stash.screen?;
        (panel.rows.is_empty()
            && panel.selected == 0
            && panel.memory == row.position
            && Some(row.id) == panel.memory_id
            && panel.session == row.owner
            && row.epoch == self.transcript_epoch
            && self.offer_memory_read(panel.memory, area))
        .then_some((screen, area))
    }

    pub(in crate::tui) fn memory_read_current(&self, panel: &Panel) -> bool {
        if panel.mode != Mode::MemoryRead {
            return true;
        }
        let ([entry], Some(row)) = (panel.rows.as_ref(), self.stash.entries.get(panel.memory))
        else {
            return false;
        };
        panel.selected == 0
            && panel.memory_id == Some(row.id)
            && entry.id == row.id
            && entry.text == *row.text
            && self.memory_readable(panel.memory)
    }

    pub(in crate::tui) fn open_saved_drafts(&mut self, save: bool) -> Vec<Effect> {
        let Overlay::Stash {
            selected,
            deleting: false,
        } = self.overlay
        else {
            return vec![];
        };
        let Some(session) = self.session_id else {
            return vec![];
        };
        if save && self.paged_draft_waiting() {
            return vec![];
        }
        self.suppress_repeat = true;
        if !self.stash_available() || !self.tab_idle() || (save && self.stash_len() == 0) {
            self.close_overlay();
            self.push_notice(
                NoticeKind::Warning,
                if save && self.stash_len() == 0 {
                    "Stash a draft first to keep it in memory."
                } else {
                    IDLE
                },
            );
            return vec![];
        }
        self.stash.filter.reset();
        self.stash.paging &= !self.stash.entries.is_empty();
        self.interrupt_drafts(None);
        let mut panel = Panel::new(session, selected, self.stash_id(selected));
        let effects = panel.issue(if save { Action::Review } else { Action::Load });
        self.overlay = Overlay::SavedDrafts(panel);
        effects
    }

    pub(in crate::tui) fn saved_draft_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let ready = self.stash_available() && self.tab_idle();
        if ready && self.edit_saved_filter(key) {
            return vec![];
        }
        let Overlay::SavedDrafts(panel) = &mut self.overlay else {
            return Vec::new();
        };
        let press = key.kind == KeyEventKind::Press;
        if !ready || self.session_id != Some(panel.session) {
            self.picker_barrier |= panel.reading() || panel.returning;
            self.close_overlay();
            self.push_notice(NoticeKind::Warning, IDLE);
            return vec![];
        }
        if panel.returning {
            // Discard typeahead until the original list and search have repainted.
            return vec![];
        }
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if press
            && (key.code == KeyCode::Esc || ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.suppress_repeat = true;
            match panel.mode {
                Mode::List => self.close_overlay(),
                Mode::Save => {
                    self.overlay = Overlay::Stash {
                        selected: panel.memory,
                        deleting: false,
                    }
                }
                Mode::MemoryRead => {
                    let (index, id) = (panel.memory, panel.memory_id);
                    if id.is_some() && self.stash_id(index) == id {
                        self.page_stash(index);
                        self.stash.returning = true;
                    } else {
                        self.close_overlay();
                        self.picker_barrier = true;
                    }
                }
                Mode::Delete | Mode::Restore | Mode::Read => {
                    panel.returning = panel.mode == Mode::Read;
                    panel.disarm();
                    panel.mode = Mode::List;
                }
            }
        } else if panel.shows_text()
            && press
            && plain
            && matches!(key.code, KeyCode::PageDown | KeyCode::PageUp)
        {
            self.suppress_repeat = true;
            let down = key.code == KeyCode::PageDown;
            if panel.can_read_page(self.transcript_epoch) {
                return panel.issue(Action::ReadPage(down));
            }
            if panel.mode == Mode::Save {
                panel.turn_page(self.transcript_epoch, down);
            }
        } else if panel.mode != Mode::List {
            if press
                && (key.modifiers - KeyModifiers::SHIFT).is_empty()
                && panel.armed(self.transcript_epoch)
                && matches!(key.code, KeyCode::Char('y' | 'Y'))
            {
                self.suppress_repeat = true;
                return panel.issue(match panel.mode {
                    Mode::Save => Action::Save,
                    Mode::Restore => Action::Copy,
                    Mode::Delete => Action::Delete,
                    Mode::List | Mode::Read | Mode::MemoryRead => return vec![],
                });
            }
        } else if press && plain && key.code == KeyCode::Tab {
            self.suppress_repeat = true;
            self.overlay = Overlay::Stash {
                selected: panel.memory,
                deleting: false,
            };
        } else if press && plain && key.code == KeyCode::F(5) {
            return panel.issue(Action::Load);
        } else if plain && matches!(key.code, KeyCode::Up | KeyCode::Down) {
            panel.step(if key.code == KeyCode::Up { -1 } else { 1 });
        } else if let Some(next) = panel.filter.jump(panel.selected, panel.rows.len(), key) {
            panel.selected = next;
            panel.disarm();
        } else if press && panel.armed(self.transcript_epoch) {
            self.suppress_repeat = true;
            if plain && key.code == KeyCode::Right {
                return panel.issue(Action::Read);
            }
            if plain && key.code == KeyCode::Enter {
                return panel.choose(self.transcript_epoch);
            }
            if plain && key.code == KeyCode::Delete
                || ctrl && matches!(key.code, KeyCode::Char('d' | 'D'))
            {
                panel.disarm();
                panel.mode = Mode::Delete;
            }
        }
        vec![]
    }
}
