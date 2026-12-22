//! Literal search is local to the current, already filtered review.
//! Keep one cumulative count per matching row, even for a one-letter
//! query over a large patch. Only the selected occurrence needs a range.
use super::{
    parse::unsafe_text, wrap, AppState, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, Menu,
    Overlay,
};
use crate::tui::find::Pattern;
use ratatui::{style::Style, text::Span};
use std::ops::Range;
use zeroize::Zeroizing;

const LIMIT: usize = 192;

#[derive(Clone, PartialEq)]
struct Anchor {
    file: usize,
    row: usize,
    byte: usize,
    offset: usize,
}

impl Anchor {
    fn restore(&self, menu: &mut Menu) {
        menu.selected = self.file;
        menu.cursor = self.row;
        menu.anchor = self.byte;
        menu.offset = self.offset;
    }
}

#[derive(Clone, PartialEq)]
struct Matches {
    file: usize,
    row: usize,
    through: usize,
}

#[derive(Clone, PartialEq)]
struct Hit {
    bytes: Range<usize>,
    column: usize,
    through: usize,
}

impl Hit {
    fn new(text: &str, range: Range<usize>) -> Self {
        // A case-folded match may start at a combining mark. Keep both
        // paint and pan on whole display clusters.
        let mut byte = 0;
        let mut bytes = range.clone();
        let mut column = 0;
        for (index, piece) in Span::raw(text)
            .styled_graphemes(Style::default())
            .enumerate()
        {
            let end = byte + piece.symbol.len();
            if byte <= range.start && range.start < end {
                bytes.start = byte;
                column = index;
            }
            if end >= range.end {
                bytes.end = end;
                break;
            }
            byte = end;
        }
        let through = Span::raw(&text[..bytes.end]).width() + usize::from(bytes.end < text.len());
        Self {
            bytes,
            column,
            through,
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Find {
    pub(in crate::tui) query: Zeroizing<String>,
    pub(in crate::tui) number: usize,
    home: Anchor,
    rows: Vec<Matches>,
    hit: Option<Hit>,
}

impl Find {
    fn new(menu: &Menu) -> Self {
        Self {
            query: Zeroizing::default(),
            number: 0,
            home: Anchor {
                file: menu.selected,
                row: menu.cursor,
                byte: menu.anchor,
                offset: menu.offset,
            },
            rows: Vec::new(),
            hit: None,
        }
    }

    pub(in crate::tui) fn count(&self) -> usize {
        self.rows.last().map_or(0, |row| row.through)
    }

    fn scan(&mut self, menu: &mut Menu) {
        self.rows.clear();
        self.number = 0;
        let query = self.query.trim();
        if !query.is_empty() {
            let pattern = Pattern::new(query);
            let mut first = None;
            let mut through = 0;
            let start = (self.home.file, self.home.row, self.home.byte);
            for (file, section) in menu.files.iter().enumerate() {
                for (row, line) in section.rows.iter().enumerate() {
                    if line.searchable == 0 {
                        continue;
                    }
                    let before = through;
                    for range in pattern.ranges(&line.text[..line.searchable]) {
                        if first.is_none() && (file, row, range.start) >= start {
                            first = Some(through);
                        }
                        through += 1;
                    }
                    if before < through {
                        self.rows.push(Matches { file, row, through });
                    }
                }
            }
            self.number = first.unwrap_or(0);
        }
        self.reveal(menu);
    }

    fn reveal(&mut self, menu: &mut Menu) {
        self.hit = None;
        self.home.restore(menu);
        let index = self.rows.partition_point(|row| row.through <= self.number);
        let Some(target) = self.rows.get(index) else {
            return;
        };
        let previous = index.checked_sub(1).map_or(0, |i| self.rows[i].through);
        let line = &menu.files[target.file].rows[target.row];
        let pattern = Pattern::new(&self.query);
        let Some(range) = pattern
            .ranges(&line.text[..line.searchable])
            .nth(self.number - previous)
        else {
            return;
        };
        let hit = Hit::new(&line.text, range);
        menu.selected = target.file;
        menu.cursor = target.row;
        menu.anchor = hit.bytes.start;
        menu.offset = 0;
        self.hit = Some(hit);
    }

    fn step(&mut self, menu: &mut Menu, reverse: bool) {
        let count = self.count();
        if count > 0 {
            self.number = (self.number + if reverse { count - 1 } else { 1 }) % count;
            self.reveal(menu);
        }
    }

    fn append(&mut self, menu: &mut Menu, text: &str) {
        if text.is_empty()
            || text.len() > LIMIT.saturating_sub(self.query.len())
            || unsafe_text(text)
            || text.chars().any(char::is_control)
        {
            return;
        }
        self.query.push_str(text);
        self.scan(menu);
    }

    fn key(&mut self, menu: &mut Menu, key: KeyEvent) {
        use KeyCode::*;
        match (key.code, key.modifiers) {
            (Up, KeyModifiers::NONE) | (F(3) | Enter, KeyModifiers::SHIFT) => self.step(menu, true),
            (Down | Enter | F(3), KeyModifiers::NONE) => self.step(menu, false),
            (Char('u' | 'U'), KeyModifiers::CONTROL) => {
                self.query = Zeroizing::default();
                self.scan(menu);
            }
            (Backspace, KeyModifiers::NONE) => {
                self.query.pop();
                self.scan(menu);
            }
            (Char(c), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
                self.append(menu, c.encode_utf8(&mut [0; 4]))
            }
            _ => {}
        }
    }
}

impl Menu {
    pub(in crate::tui) fn fit_find(&mut self, width: usize, split: bool) {
        let Some(hit) = self.find.as_ref().and_then(|find| find.hit.as_ref()) else {
            return;
        };
        let Some(row) = self.current().and_then(|file| file.rows.get(self.cursor)) else {
            return;
        };
        let columns = if split { wrap::columns(width).0 } else { width };
        let room = columns.saturating_sub(row.gutter(columns, false).len());
        self.offset = if self.wrap || hit.through <= room {
            0
        } else {
            hit.column.saturating_sub(4)
        };
    }

    pub(in crate::tui) fn highlight(
        &self,
        file: usize,
        row: Option<usize>,
    ) -> Option<&Range<usize>> {
        if file != self.selected || row != Some(self.cursor) {
            return None;
        }
        Some(&self.find.as_ref()?.hit.as_ref()?.bytes)
    }

    pub(super) fn paste_find(&mut self, text: &str) {
        if self.page == 0 {
            return;
        }
        if let Some(mut find) = self.find.take() {
            find.append(self, text);
            self.find = Some(find);
        }
    }

    fn can_find(&self) -> bool {
        self.page > 0
            && !self.help
            && self.choice.is_none()
            && self.bases.is_none()
            && self.filter.is_none()
            && self.confirm.is_none()
            && self.pending.is_none()
            && self.loading.is_none()
            && !self.files.is_empty()
    }
}

impl AppState {
    /// Text takes precedence over every review shortcut, including B
    /// (opening the branch picker would otherwise start a metadata read).
    pub(in crate::tui) fn diff_find_key(&mut self, key: KeyEvent) -> bool {
        let Some(view) = self.displayed_diff() else {
            return false;
        };
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        let opening = plain && key.code == KeyCode::Char('F')
            || key.modifiers == KeyModifiers::SHIFT && matches!(key.code, KeyCode::Char('f' | 'F'));
        if view.find.is_none() && (!opening || !view.can_find()) {
            return false;
        }
        if plain && key.code == KeyCode::F(7)
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'))
        {
            return false;
        }
        let Overlay::Diff(menu) = &mut self.overlay else {
            return false;
        };
        let Some(mut find) = menu.find.take() else {
            if press {
                menu.painted = Default::default();
                menu.first_g = false;
                menu.find = Some(Box::new(Find::new(menu)));
                self.suppress_repeat = true;
            }
            return true;
        };
        if press
            && plain
            && (key.code == KeyCode::Esc || key.code == KeyCode::Tab && menu.painted.hit)
        {
            if key.code == KeyCode::Esc {
                find.home.restore(menu);
            }
            menu.invalidate_files();
            self.suppress_repeat = true;
        } else {
            if menu.can_find() {
                menu.painted = Default::default();
                find.key(menu, key);
            }
            menu.find = Some(find);
        }
        true
    }
}
