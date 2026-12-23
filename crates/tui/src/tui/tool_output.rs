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
use std::{
    fmt,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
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
        if !state.tab_idle()
            || state.worker_parent.is_some()
            || !state.bookmark_rows_valid
            || state.quiet_mini()
            || state.view.hide_tool_details
            || state
                .selected_tool
                .is_some_and(|current| current != ordinal)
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
            || card.status == ToolStatus::Running
            || card.output.is_empty()
        {
            return None;
        }
        let mut stamp = DefaultHasher::new();
        message.hash(&mut stamp);
        card.call_id.hash(&mut stamp);
        card.name.hash(&mut stamp);
        std::mem::discriminant(&card.status).hash(&mut stamp);
        card.is_error.hash(&mut stamp);
        card.truncated.hash(&mut stamp);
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
        if Self::painted(state, self.entry, self.ordinal)? != *self {
            return None;
        }
        let TranscriptEntry::Tool(card) = state.transcript.get(self.entry)? else {
            return None;
        };
        Some(card)
    }
}

#[derive(Clone, PartialEq)]
pub struct Menu {
    source: Source,
    pub(super) body: Zeroizing<String>,
    pub(super) failed: bool,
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
        let card = source.card(state).ok_or(STALE)?;
        let duplicates = state.transcript.iter().filter(|entry|
            matches!(entry, TranscriptEntry::Tool(other) if other.message_id == card.message_id && other.call_id == card.call_id)
        ).take(2).count();
        if duplicates != 1 {
            return Err(STALE);
        }
        if card.output.len() > MAX_BYTES || card.output.split('\n').nth(MAX_LINES).is_some() {
            return Err(TOO_LONG);
        }
        let normalized = Zeroizing::new(card.output.replace("\r\n", "\n"));
        if crate::questions::has_forbidden_control(&normalized, true)
            || !guard.safe(&normalized)
            || !guard.safe(&Zeroizing::new(normalized.replace(['\n', '\t'], "")))
        {
            return Err(PRIVATE);
        }
        let mut body = Zeroizing::new(String::new());
        for (i, line) in normalized.split('\n').enumerate() {
            if i != 0 {
                body.push('\n');
            }
            if super::editor::sensitive_line(line)
                || line
                    .chars()
                    .any(|ch| ch != '\t' && !find::safe_character(ch))
            {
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
            failed: card.is_error,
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
        })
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
