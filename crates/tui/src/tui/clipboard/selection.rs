//! Selection is scoped to one message on one unobscured paint. Only a
//! matching drag release or a manual copy key can authorize the clipboard.

#[path = "selection_text.rs"]
mod text;

use super::{Guard, MAX_BYTES, PRIVATE};
use crate::tui::{
    display::TranscriptDisplay,
    state::{AppState, TranscriptEntry},
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    Frame,
};
use std::{fmt, path::PathBuf};
use uuid::Uuid;
use zeroize::Zeroizing;

const GUTTER: &str = "  │ ";
const HEADER: &str = "  ╭─ ";
const FOOTER: &str = "  ╰─";
const STALE: &str = "Select text in the current chat again.";

#[derive(PartialEq)]
struct Row {
    entry: usize,
    reply: Option<Uuid>,
    code: bool,
    line: usize,
    y: u16,
    x: u16,
    text: Zeroizing<String>,
}

#[derive(Clone, Copy, PartialEq)]
struct Hit {
    row: usize,
    x: u16,
    end: u16,
    from: usize,
    to: usize,
}

impl Row {
    fn hit(&self, row: usize, column: u16) -> Option<Hit> {
        let mut x = self.x;
        let mut from = 0;
        let span = Span::raw(self.text.as_str());
        for unit in span.styled_graphemes(Style::new()) {
            let to = from + unit.symbol.len();
            let end = x.saturating_add(Span::raw(unit.symbol).width() as u16);
            if (x..end).contains(&column) {
                return Some(Hit {
                    row,
                    x,
                    end,
                    from,
                    to,
                });
            }
            x = end;
            from = to;
        }
        None
    }
}

#[derive(PartialEq)]
pub(in crate::tui) struct Projection {
    session: Uuid,
    workspace: PathBuf,
    epoch: u64,
    count: usize,
    area: Rect,
    top: usize,
    back: usize,
    view: TranscriptDisplay,
    mini: Option<usize>,
    quiet: bool,
    rows: Vec<Row>,
}

impl AppState {
    pub(in crate::tui) fn selectable_chat(&self) -> bool {
        self.view.mouse_capture
            && self.tab_idle()
            && self.overlay.is_none()
            && self.stream_assistant.is_none()
            && !self.leader_pending()
            && !self.quit_armed
            && !self.composer.rejected_setup
            && self.tabs.running.is_empty()
            && !self.debug.panel
    }

    pub(in crate::tui) fn selection_action(&mut self, event: &Event) -> Action {
        let mut selection = std::mem::take(&mut self.selection);
        let action = selection.action(self, event);
        self.selection = selection;
        action
    }
}

impl Projection {
    pub(in crate::tui) fn capture(
        state: &AppState,
        area: Rect,
        top: usize,
        starts: &[usize],
        lines: &[Line<'_>],
    ) -> Option<Self> {
        if !state.selectable_chat() || starts.is_empty() || area.width < 4 {
            return None;
        }
        let session = state.session_id?;
        let mini = state.mini_replay;
        let mut rows = Vec::new();
        let mut budget = MAX_BYTES;
        let height = usize::from(area.height);
        for (y, line) in lines.iter().skip(top).take(height).enumerate() {
            let number = top + y;
            let Some(index) = starts
                .partition_point(|&start| start <= number)
                .checked_sub(1)
            else {
                continue;
            };
            let reply = match state.transcript.get(index) {
                Some(TranscriptEntry::User { .. })
                    if !state.prompt_folded(index) && !state.media_history.contains(index) =>
                {
                    None
                }
                Some(TranscriptEntry::Assistant { message_id, .. }) => Some(*message_id),
                _ => continue,
            };
            let header = usize::from(mini.is_none());
            let Some(body) = number.checked_sub(starts[index] + header) else {
                continue;
            };
            for span in &line.spans {
                budget = budget.checked_sub(span.content.len())?;
            }
            if line.width() > usize::from(area.width) {
                continue;
            }
            let mut text = Zeroizing::new(line.to_string());
            let mut x = area.x;
            if reply.is_none() || mini.is_some() {
                if let Some(end) = text.char_indices().nth(2).map(|(n, _)| n) {
                    text.drain(..end);
                } else {
                    text.clear();
                }
                x += 2;
            }

            let mut code = false;
            if reply.is_some() && !state.view.markdown_source {
                let prefix = line
                    .spans
                    .get(usize::from(mini.is_some()))
                    .map(|span| span.content.as_ref());
                match prefix {
                    Some(HEADER | FOOTER) => continue,
                    Some(GUTTER) => {
                        text.drain(..GUTTER.len());
                        x += 4;
                        code = true;
                    }
                    _ => {}
                }
            }
            rows.push(Row {
                entry: index,
                reply,
                code,
                line: body,
                y: area.y + y as u16,
                x,
                text,
            });
        }
        Some(Self {
            session,
            workspace: state.workspace_root.clone(),
            epoch: state.transcript_epoch,
            count: state.transcript.len(),
            area,
            top,
            back: lines.len().saturating_sub(top + height),
            view: state.view,
            mini,
            quiet: state.quiet_mini(),
            rows,
        })
    }

    fn current(&self, state: &AppState) -> bool {
        state.selectable_chat()
            && state.session_id == Some(self.session)
            && self.workspace == state.workspace_root
            && self.epoch == state.transcript_epoch
            && self.count == state.transcript.len()
            && self.view == state.view
            && self.mini == state.mini_replay
            && self.quiet == state.quiet_mini()
            && self.back == state.scroll_back
            && state.pending_jump.is_none()
    }
    fn hit(&self, x: u16, y: u16) -> Option<Hit> {
        let i = self.rows.binary_search_by_key(&y, |row| row.y).ok()?;
        self.rows[i].hit(i, x)
    }
}

struct Gesture {
    start: Hit,
    end: Hit,
    released: bool,
    painted: bool,
    raw: Zeroizing<String>,
}

impl Gesture {
    fn ordered(&self) -> (Hit, Hit) {
        if (self.start.row, self.start.x) <= (self.end.row, self.end.x) {
            (self.start, self.end)
        } else {
            (self.end, self.start)
        }
    }
}

#[derive(Default)]
pub(in crate::tui) struct Selection {
    map: Option<Projection>,
    gesture: Option<Gesture>,
}

impl fmt::Debug for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Selection")
            .field("active", &self.active())
            .finish_non_exhaustive()
    }
}

pub(in crate::tui) enum Action {
    Skip,
    Changed,
    Copy,
}

fn source<'a>(state: &'a AppState, row: &Row) -> Option<&'a str> {
    let entry = state.transcript.get(row.entry)?;
    let id = match entry {
        TranscriptEntry::User { .. } => None,
        TranscriptEntry::Assistant { message_id, .. } => Some(*message_id),
        _ => return None,
    };
    if id != row.reply {
        return None;
    }
    super::VisibleText::new(state)
        .part(row.entry)
        .map(|(_, text)| text)
}

impl Selection {
    pub(in crate::tui) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(in crate::tui) fn active(&self) -> bool {
        self.gesture.as_ref().is_some_and(|g| g.start != g.end)
    }
    pub(in crate::tui) fn bind(&mut self, map: Option<Projection>) {
        if map != self.map {
            self.gesture = None;
        } else if let Some(gesture) = &mut self.gesture {
            gesture.painted = true;
        }
        self.map = map;
    }
    pub(in crate::tui) fn highlight(&self, state: &AppState, frame: &mut Frame, map: &Projection) {
        let Some(gesture) = &self.gesture else { return };
        if self.map.as_ref() != Some(map)
            || !self.active()
            || source(state, &map.rows[gesture.start.row]) != Some(gesture.raw.as_str())
        {
            return;
        }
        let (start, end) = gesture.ordered();
        for index in start.row..=end.row {
            let row = &map.rows[index];
            let left = if index == start.row { start.x } else { row.x };
            let right = if index == end.row {
                end.end
            } else {
                row.x + Span::raw(row.text.as_str()).width() as u16
            };
            frame.buffer_mut().set_style(
                Rect::new(left, row.y, right.saturating_sub(left), 1),
                Style::new().add_modifier(Modifier::REVERSED | Modifier::UNDERLINED),
            );
        }
    }

    fn action(&mut self, state: &AppState, event: &Event) -> Action {
        use MouseEventKind::{Down, Drag, Moved, Up};
        let Some(map) = &self.map else {
            return Action::Skip;
        };
        if !map.current(state) {
            self.clear();
            return Action::Skip;
        }
        match event {
            Event::Key(key) if key.kind == KeyEventKind::Release => Action::Skip,
            Event::Key(key)
                if self.active() && key.code == KeyCode::Esc && key.modifiers.is_empty() =>
            {
                self.clear();
                Action::Changed
            }
            Event::Key(key)
                if self.active()
                    && key.modifiers == KeyModifiers::CONTROL
                    && matches!(key.code, KeyCode::Char('y' | 'Y')) =>
            {
                if key.kind == KeyEventKind::Press
                    && self
                        .gesture
                        .as_ref()
                        .is_some_and(|g| g.painted && g.released)
                {
                    Action::Copy
                } else {
                    Action::Changed
                }
            }
            Event::Mouse(mouse) if mouse.kind == Moved => Action::Skip,
            Event::Mouse(mouse)
                if mouse.kind == Down(MouseButton::Left) && mouse.modifiers.is_empty() =>
            {
                self.gesture = None;
                let Some(hit) = map.hit(mouse.column, mouse.row) else {
                    return Action::Skip;
                };
                let Some(raw) = source(state, &map.rows[hit.row]).filter(|s| s.len() <= MAX_BYTES)
                else {
                    return Action::Skip;
                };
                self.gesture = Some(Gesture {
                    start: hit,
                    end: hit,
                    released: false,
                    painted: false,
                    raw: Zeroizing::new(raw.to_owned()),
                });
                Action::Changed
            }
            Event::Mouse(mouse)
                if self.gesture.as_ref().is_some_and(|g| !g.released)
                    && matches!(mouse.kind, Drag(MouseButton::Left) | Up(MouseButton::Left)) =>
            {
                let Some(mut g) = self.gesture.take() else {
                    return Action::Skip;
                };
                let Some(hit) = map.hit(mouse.column, mouse.row) else {
                    return Action::Changed;
                };
                let anchor = &map.rows[g.start.row];
                let row = &map.rows[hit.row];
                if !mouse.modifiers.is_empty()
                    || row.entry != anchor.entry
                    || row.code != anchor.code
                    || row.line.abs_diff(anchor.line) != hit.row.abs_diff(g.start.row)
                {
                    return Action::Changed;
                }
                if matches!(mouse.kind, Drag(_)) {
                    g.end = hit;
                    g.painted = false;
                } else {
                    if hit != g.end || g.start == g.end || !g.painted {
                        return Action::Changed;
                    }
                    g.released = true;
                }
                let copy = g.released && state.view.copy_on_select;
                self.gesture = Some(g);
                if copy {
                    Action::Copy
                } else {
                    Action::Changed
                }
            }
            // A release outside the original message can follow a canceled
            // drag. No redraw is required, so retain the painted row map.
            Event::Mouse(mouse)
                if self.gesture.is_none() && matches!(mouse.kind, Drag(_) | Up(_)) =>
            {
                Action::Skip
            }
            _ => {
                self.clear();
                Action::Skip
            }
        }
    }

    pub(in crate::tui) fn checked(
        &self,
        state: &AppState,
        guard: &Guard,
    ) -> Result<Zeroizing<String>, &'static str> {
        let map = self
            .map
            .as_ref()
            .filter(|map| map.current(state))
            .ok_or(STALE)?;
        let gesture = self
            .gesture
            .as_ref()
            .filter(|g| g.painted && g.released && g.start != g.end)
            .ok_or(STALE)?;
        let row = &map.rows[gesture.start.row];
        if source(state, row) != Some(gesture.raw.as_str()) {
            return Err(STALE);
        }
        let payload = text::selected(state, map, gesture, guard)?;
        if payload.trim().is_empty() || payload.len() > MAX_BYTES || !guard.safe(&payload) {
            return Err(PRIVATE);
        }
        Ok(payload)
    }
}
