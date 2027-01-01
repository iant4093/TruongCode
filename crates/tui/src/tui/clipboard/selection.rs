//! Selection is scoped to one message on one unobscured paint. Only a
//! matching drag release or a manual copy key can authorize the clipboard.

#[path = "selection_text.rs"]
mod text;

use super::{Guard, MAX_BYTES, PRIVATE};
use crate::tui::{
    app::EditorField,
    display::TranscriptDisplay,
    find::timeline::Source,
    media,
    state::{AppState, TranscriptEntry},
    tabs::{Destination, Link},
    thumbnail::{session::Painted, Thumbnail},
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::{
    layout::{Rect, Size},
    style::{Modifier, Style},
    text::{Line, Span},
    Frame,
};
use std::{fmt, path::PathBuf, sync::Arc};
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
    reply_time: Option<i64>,
    prompt: Option<(Uuid, i64)>,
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

fn saved_prompt(state: &AppState, entry: usize) -> Option<(Uuid, i64)> {
    let id = *state.prompt_rows.get(&entry)?;
    let (row, created) = *state.prompt_times.get(&id)?;
    (row == entry && !id.is_nil() && !state.partial_prompts.contains(&entry))
        .then_some((id, created))
}

impl Row {
    // Leave links to the terminal. The clicked piece can be just one
    // soft-wrapped fragment of the URL, without the scheme in this row.
    fn link(&self, hit: Hit, raw: &str) -> bool {
        let left = self.text[..hit.from]
            .trim_end_matches(|c: char| !c.is_whitespace())
            .len();
        let right = self.text[hit.to..]
            .find(char::is_whitespace)
            .map_or(self.text.len(), |n| n + hit.to);
        let fragment = &self.text[left..right];
        raw.split_whitespace().any(|part| {
            (part.contains("://") || part.contains("www.") || part.contains("mailto:"))
                && part.contains(fragment)
        })
    }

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

pub(in crate::tui) fn ask_key(key: crossterm::event::KeyEvent) -> bool {
    key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('b' | 'B'))
}

impl AppState {
    pub(in crate::tui) fn selectable_chat(&self) -> bool {
        self.view.mouse_capture && self.chat_frame_ready()
    }

    pub(in crate::tui) fn chat_frame_ready(&self) -> bool {
        self.overlay.is_none() && self.passage_frame_ready()
    }

    pub(in crate::tui) fn passage_frame_ready(&self) -> bool {
        self.tab_idle()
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
        // A new chat can have only a staged preview. Keep its viewport
        // identity even with no transcript rows to select or copy.
        if !state.chat_frame_ready()
            || (!state.view.mouse_capture && state.completed_reply.is_none())
            || area.width < 4
            || starts.is_empty()
                && state
                    .prompt_images
                    .as_ref()
                    .is_none_or(|images| images.ready.is_empty())
        {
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
                    if state.view.mouse_capture
                        && !state.prompt_folded(index)
                        && !state.media_history.contains(index) =>
                {
                    None
                }
                Some(TranscriptEntry::Assistant { message_id, .. })
                    if state.view.mouse_capture
                        || state
                            .completed_reply
                            .is_some_and(|(id, _)| id == *message_id) =>
                {
                    Some(*message_id)
                }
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
                reply_time: state
                    .completed_reply
                    .filter(|(id, _)| Some(*id) == reply)
                    .map(|(_, time)| time),
                prompt: saved_prompt(state, index),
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
        state.view.mouse_capture && self.same_frame(state)
    }

    fn same_frame(&self, state: &AppState) -> bool {
        state.chat_frame_ready()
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
    // Both hover labels and click reviews require the same, completely
    // visible literal. A hover receipt is never a click authorization.
    fn reply_target(&self, state: &AppState, hit: Hit, expected: Option<&str>) -> Option<Action> {
        let row = self.rows.get(hit.row)?;
        let message = row.reply?;
        let created = row.reply_time?;
        if state.completed_reply != Some((message, created)) || row.code || state.directory_blurred
        {
            return None;
        }
        let raw = source(state, row)?;
        if expected.is_some_and(|text| text != raw) {
            return None;
        }
        let targets = crate::tui::tabs::reply_targets(raw, state.view.markdown_source)?;
        if row.link(hit, raw) {
            return None;
        }
        let width = usize::from(self.area.right().saturating_sub(row.x));
        let body = crate::tui::render::message_body(state, raw, width, &Default::default());
        let shown = Zeroizing::new(raw.replace('`', ""));
        let click = text::aligned_range(
            &shown,
            &body,
            (row.line, hit.from),
            (row.line, hit.to),
            false,
        )?;
        let token = targets.into_iter().find(|t| {
            t.id != self.session && t.visible.start <= click.start && click.end <= t.visible.end
        })?;
        self.complete_token(hit, click, token.visible, &body)?;
        Some(Action::ReplyLink {
            index: row.entry,
            message,
            created,
            target: token.id,
        })
    }

    // Only resolve an already visible, complete literal. A
    // hidden prefix, a second occurrence on a different row or a Unicode
    // lookalike must never become a destination.
    fn clicked_mention(&self, hit: Hit, raw: &str) -> Option<Uuid> {
        use crate::tui::{
            markdown,
            tabs::{mention_at, MENTION_LEN},
        };
        if !raw.contains("@session:") {
            return None;
        }
        let row = self.rows.get(hit.row)?;
        let expanded = Zeroizing::new(raw.replace('\t', "    "));
        let width = usize::from(self.area.right().saturating_sub(row.x));
        let body = markdown::render_text_block(raw, width, Style::default(), &[]);
        let click = text::aligned_range(
            &expanded,
            &body,
            (row.line, hit.from),
            (row.line, hit.to),
            false,
        )?;
        let start = expanded.get(..click.end)?.rfind('@')?;
        let id = mention_at(&expanded[start..])?;
        if id == self.session
            || click.end > start + MENTION_LEN
            || expanded.as_bytes()[..start].last().is_some_and(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'/' | b':' | b'@' | b'-')
            })
        {
            return None;
        }

        self.complete_token(hit, click, start..start + MENTION_LEN, &body)?;
        Some(id)
    }

    // Wrapping never removes non-whitespace bytes. Once aligned, every
    // ASCII byte of the token must fit on contiguous painted rows.
    fn complete_token(
        &self,
        hit: Hit,
        click: std::ops::Range<usize>,
        token: std::ops::Range<usize>,
        body: &[Line<'_>],
    ) -> Option<()> {
        let row = self.rows.get(hit.row)?;
        let before = click.start.checked_sub(token.start)?;
        let after = token.end.checked_sub(click.end)?;
        let mut first = hit.row;
        let mut left = hit.from;
        while left < before {
            first = first.checked_sub(1)?;
            left += self.rows.get(first)?.text.len();
        }
        let mut last = hit.row;
        let mut right = row.text.len().checked_sub(hit.to)?;
        while right < after {
            last += 1;
            right += self.rows.get(last)?.text.len();
        }
        for (n, part) in self.rows[first..=last].iter().enumerate() {
            let printed = Zeroizing::new(body.get(part.line)?.to_string());
            if part.entry != row.entry
                || part.prompt != row.prompt
                || part.reply != row.reply
                || part.reply_time != row.reply_time
                || part.code
                || part.line != self.rows[first].line + n
                || usize::from(part.y) != usize::from(self.rows[first].y) + n
                || printed.as_str() != part.text.as_str()
            {
                return None;
            }
        }
        Some(())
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
    painted_release: bool,
    field: Option<Box<EditorField>>,
    moved: bool,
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

/// Retain the chosen bytes and the painted identity, never the entire
/// answer. A new question must select its own passage.
pub(in crate::tui) struct Passage {
    entry: usize,
    pub message: Uuid,
    pub role: &'static str,
    pub prompt_time: Option<i64>,
    pub text: Zeroizing<String>,
}

impl Passage {
    /// The Find projection can omit Markdown or render synthetic labels.
    /// Offer only literal saved rows and the original spelling of the hit.
    pub(in crate::tui) fn found(
        state: &AppState,
        entry: usize,
        projected: &str,
        matched: &str,
    ) -> Option<Self> {
        let (message, role, prompt_time) = match state.transcript.get(entry)? {
            TranscriptEntry::User { .. } => {
                let (id, time) = saved_prompt(state, entry)?;
                (id, "user", Some(time))
            }
            TranscriptEntry::Assistant { message_id, .. } => (*message_id, "assistant", None),
            _ => return None,
        };
        let passage = Self {
            entry,
            message,
            role,
            prompt_time,
            text: Zeroizing::new(matched.to_owned()),
        };
        (passage.source(state)? == projected
            && crate::tui::app::complete_selection(projected, matched))
        .then_some(passage)
    }

    /// Credentials can rotate after the drag. Check the surrounding
    /// reply again without ever including those other parts in the request.
    pub(in crate::tui) fn checked_source<'a>(
        &self,
        state: &'a AppState,
        guard: &Guard,
    ) -> Result<&'a str, &'static str> {
        let source = self.source(state).ok_or(STALE)?;
        text::check_source(state, self.entry, guard, text::Purpose::Ask)?;
        Ok(source)
    }

    pub(in crate::tui) fn source<'a>(&self, state: &'a AppState) -> Option<&'a str> {
        let (role, text) = super::VisibleText::new(state).part(self.entry)?;
        if role != self.role || self.message.is_nil() {
            return None;
        }
        match state.transcript.get(self.entry)? {
            TranscriptEntry::User { .. }
                if saved_prompt(state, self.entry) == Some((self.message, self.prompt_time?)) =>
            {
                Some(text)
            }
            TranscriptEntry::Assistant { message_id, .. }
                if *message_id == self.message && self.prompt_time.is_none() =>
            {
                Some(text)
            }
            _ => None,
        }
    }
}

struct ImagePress {
    index: usize,
    point: (u16, u16),
    painted: bool,
}

pub(in crate::tui) type ReplyHover = Link<(i64, u64)>;

#[derive(Default)]
pub(in crate::tui) struct Selection {
    map: Option<Projection>,
    gesture: Option<Gesture>,
    screen: Option<Size>,
    images: Vec<Painted>,
    image_press: Option<ImagePress>,
    // Retain only the checked identities and geometry. The private status
    // row uses the current tab title, never a cached copy of the message.
    pub(in crate::tui) hover: Option<Box<ReplyHover>>,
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
    Prompt(Source, i64, Option<Uuid>),
    ReplyLink {
        index: usize,
        message: Uuid,
        created: i64,
        target: Uuid,
    },
    Image(media::Source, Arc<Thumbnail>),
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

pub(in crate::tui) struct ReplyReferences {
    pub index: usize,
    pub message: Uuid,
    pub created: i64,
    pub targets: Vec<Uuid>,
    pub visible_reply: Option<blake3::Hash>,
}

impl Selection {
    // Keyboard review uses exactly the same hit and wrap checks as a click.
    // Search the rendered fragments only after a gesture, never on paint.
    pub(in crate::tui) fn reply_references(&self, state: &AppState) -> Option<ReplyReferences> {
        let map = self.map.as_ref()?;
        if self.gesture.is_some()
            || self.image_press.is_some()
            || !map.same_frame(state)
            || state.directory_blurred
        {
            return None;
        }
        let (message, created) = state.completed_reply?;
        let mut rows = map
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.reply == Some(message))
            .peekable();
        let (_, first) = *rows.peek()?;
        let index = first.entry;
        let text = source(state, first)?;
        let tokens = crate::tui::tabs::reply_targets(text, state.view.markdown_source)?;
        let mut painted = Zeroizing::new(String::new());
        let mut offsets = Vec::new();
        for (n, row) in rows {
            if row.entry != index || row.reply_time != Some(created) {
                return None;
            }
            offsets.push((painted.len(), n));
            painted.push_str(&row.text);
        }
        let shown = Zeroizing::new(text.replace('`', ""));
        // Paragraph separators have no cells. Only a complete projection
        // can bind a repeated ID to its standalone occurrence instead of a
        // command argument. Never infer that position from a clipped suffix.
        let complete = shown.chars().filter(|c| *c != '\n').eq(painted.chars());
        let mut targets = Vec::new();
        for token in tokens {
            let literal = shown.get(token.visible.clone())?;
            let offset = if complete {
                let prefix = shown.get(..token.visible.start)?;
                prefix.len() - prefix.bytes().filter(|b| *b == b'\n').count()
            } else {
                if shown.match_indices(literal).nth(1).is_some() {
                    continue;
                }
                let Some(offset) = painted.find(literal) else {
                    continue;
                };
                offset
            };
            let Some(&(start, n)) = offsets.iter().rev().find(|(at, _)| *at <= offset) else {
                continue;
            };
            // The token starts on ASCII. reply_target checks the full source
            // alignment and refuses missing intermediate rows and code blocks.
            let from = offset - start;
            let row = map.rows.get(n)?;
            let prefix = row.text.get(..from)?;
            let x = row
                .x
                .checked_add(Span::raw(prefix).width().try_into().ok()?)?;
            let Some(hit) = row.hit(n, x) else { continue };
            if hit.from == from
                && matches!(map.reply_target(state,hit,Some(text)),
                Some(Action::ReplyLink{target,..}) if target==token.id)
            {
                targets.push(token.id);
            }
        }
        (!targets.is_empty()).then_some(ReplyReferences {
            index,
            message,
            created,
            targets,
            // Empty paragraph separators have no cells. Any other difference
            // (e.g. clipped prose at either edge) keeps only the target list.
            visible_reply: complete.then(|| blake3::hash(text.as_bytes())),
        })
    }

    pub(in crate::tui) fn clear(&mut self) {
        *self = Self::default();
    }
    pub(in crate::tui) fn hover_title<'a>(
        &self,
        state: &'a AppState,
        size: Size,
    ) -> Option<&'a str> {
        let link = self.hover.as_ref()?;
        if self.screen != Some(size)
            || state.directory_blurred
            || !self.map.as_ref()?.current(state)
            || state.completed_reply != Some((link.message, link.created))
            || self.gesture.is_some()
            || self.image_press.is_some()
            || Destination::capture(state, link.destination.target.id)? != link.destination
        {
            return None;
        }
        Some(&state.tabs.find(link.destination.target.id)?.title)
    }

    pub(in crate::tui) fn active(&self) -> bool {
        self.gesture.as_ref().is_some_and(|g| g.start != g.end)
    }
    pub(in crate::tui) fn bind(
        &mut self,
        map: Option<Projection>,
        images: Vec<Painted>,
        screen: Size,
    ) {
        if map != self.map || self.screen != Some(screen) {
            self.hover = None;
            self.gesture = None;
            self.image_press = None;
        } else {
            if let Some(gesture) = &mut self.gesture {
                gesture.painted = true;
                gesture.painted_release = gesture.released;
            }
            // A different thumbnail becoming ready need not disturb a
            // text drag. The pressed image itself must still be identical.
            if let Some(press) = &mut self.image_press {
                if self
                    .images
                    .get(press.index)
                    .zip(images.get(press.index))
                    .is_some_and(|(a, b)| a.same(b))
                {
                    press.painted = true;
                } else {
                    self.image_press = None;
                }
            }
        }
        self.screen = map.as_ref().map(|_| screen);
        self.map = map;
        self.images = images;
    }

    pub(in crate::tui) fn moved_screen(&mut self, physical: Size) -> bool {
        if self.screen.is_some_and(|drawn| drawn != physical) {
            self.clear();
            return true;
        }
        false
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
        self.hover = None;
        let Some(map) = &self.map else {
            return Action::Skip;
        };
        if !map.current(state) {
            self.clear();
            return Action::Skip;
        }
        if let (Some(press), Event::Mouse(mouse)) = (self.image_press.take(), event) {
            if mouse.kind == Up(MouseButton::Left) {
                if mouse.modifiers.is_empty()
                    && press.painted
                    && press.point == (mouse.column, mouse.row)
                {
                    if let Some((source, image)) = self
                        .images
                        .get(press.index)
                        .and_then(|target| target.current(state))
                    {
                        return Action::Image(source, image);
                    }
                }
                return Action::Changed;
            }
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
            Event::Mouse(mouse) if mouse.kind == Moved => {
                if let Some(gesture) = &mut self.gesture {
                    gesture.moved = true;
                } else if mouse.modifiers.is_empty() && state.completed_reply.is_some() {
                    if let Some(action) = map
                        .hit(mouse.column, mouse.row)
                        .and_then(|hit| map.reply_target(state, hit, None))
                    {
                        return action;
                    }
                }
                Action::Skip
            }
            Event::Mouse(mouse)
                if mouse.kind == Down(MouseButton::Left) && mouse.modifiers.is_empty() =>
            {
                self.gesture = None;
                let point = (mouse.column, mouse.row);
                if let Some(index) = self
                    .images
                    .iter()
                    .position(|target| target.contains(point) && target.current(state).is_some())
                {
                    self.image_press = Some(ImagePress {
                        index,
                        point,
                        painted: false,
                    });
                    return Action::Changed;
                }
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
                    painted_release: false,
                    field: None,
                    moved: false,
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
                    g.moved = true;
                    g.painted = false;
                } else {
                    if !g.moved && g.painted && hit == g.start && row.reply.is_some() {
                        if let Some(action) = map.reply_target(state, hit, Some(&g.raw)) {
                            return action;
                        }
                    }
                    if !g.moved && g.painted && hit == g.start && row.reply.is_none() {
                        if let Some((message, created)) = row.prompt.filter(|&prompt| {
                            Some(prompt) == saved_prompt(state, row.entry)
                                && source(state, row) == Some(g.raw.as_str())
                                && !row.link(hit, &g.raw)
                        }) {
                            let mention = map.clicked_mention(hit, &g.raw);
                            return Action::Prompt(
                                Source {
                                    index: row.entry,
                                    message: Some(message),
                                    text: g.raw,
                                },
                                created,
                                mention,
                            );
                        }
                    }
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

    fn released(&self, state: &AppState) -> Result<(&Projection, &Gesture), &'static str> {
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
        Ok((map, gesture))
    }

    // Bind a possible side question to the same checkout and primary
    // input that owned the initial press. Copying needs no editor proof.
    pub(in crate::tui) fn bind_field(&mut self, field: EditorField) {
        if let Some(gesture) = &mut self.gesture {
            gesture.field = Some(Box::new(field));
        }
    }

    pub(in crate::tui) fn take_field(&mut self) -> Option<EditorField> {
        Some(*self.gesture.as_mut()?.field.take()?)
    }

    pub(in crate::tui) fn can_ask(&self, state: &AppState) -> bool {
        !state.view.copy_on_select
            && self.released(state).is_ok_and(|(map, gesture)| {
                let row = &map.rows[gesture.start.row];
                gesture.field.is_some()
                    && (row.reply.is_some_and(|id| !id.is_nil()) || row.prompt.is_some())
            })
    }

    pub(in crate::tui) fn passage(
        &self,
        state: &AppState,
        guard: &Guard,
    ) -> Result<Passage, &'static str> {
        let (map, gesture) = self.released(state)?;
        if state.view.copy_on_select || !gesture.painted_release {
            return Err(STALE);
        }
        let row = &map.rows[gesture.start.row];
        let (message, role, prompt_time) = match (row.reply, row.prompt) {
            (Some(id), None) => (id, "assistant", None),
            (None, Some((id, time))) => (id, "user", Some(time)),
            _ => return Err(STALE),
        };
        let passage = Passage {
            entry: row.entry,
            message,
            role,
            prompt_time,
            text: text::selected(state, map, gesture, guard, text::Purpose::Ask)?,
        };
        let current = passage.source(state).ok_or(STALE)?;
        guard.check_selection(role, current, &passage.text)?;
        Ok(passage)
    }

    pub(in crate::tui) fn checked(
        &self,
        state: &AppState,
        guard: &Guard,
    ) -> Result<Zeroizing<String>, &'static str> {
        let (map, gesture) = self.released(state)?;
        let payload = text::selected(state, map, gesture, guard, text::Purpose::Copy)?;
        if payload.trim().is_empty() || payload.len() > MAX_BYTES || !guard.safe(&payload) {
            return Err(PRIVATE);
        }
        Ok(payload)
    }
}
