//! Reflow keeps byte ranges into the authorized snapshot, never a second
//! copy of a patch. The scanner already limits bytes, lines and files.
use super::{File, Kind, Menu, Row};
use crate::tui::markdown::{wrap_ranges, WrapMode};
use std::{borrow::Cow, ops::Range};

impl Row {
    pub(in crate::tui) fn gutter(&self, width: usize, before: bool) -> String {
        let tag = match self.kind {
            Kind::Add => '+',
            Kind::Remove => '-',
            _ => ' ',
        };
        let number = if before {
            self.old
        } else {
            self.new.or(self.old)
        };
        match number {
            Some(n) if width >= 24 => format!("{n:>4} {tag} "),
            Some(_) => format!("{tag} "),
            None => String::new(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Part {
    pub row: usize,
    pub bytes: Range<usize>,
}

#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Line {
    pub lane: usize,
    pub before: Option<Part>,
    pub after: Option<Part>,
}

impl Line {
    // Stay on the same side of the edit while it has a continuation.
    // Moving onto an unmatched tail must anchor its actual source row.
    pub(super) fn selection(&self, cursor: usize) -> Option<&Part> {
        let first = self.before.as_ref();
        let last = self.after.as_ref();
        first
            .filter(|p| p.row == cursor)
            .or_else(|| last.filter(|p| p.row == cursor))
            .or(first)
            .or(last)
    }
}

#[derive(Clone, PartialEq, Default)]
struct Section {
    starts: Vec<usize>,
    lines: Vec<Line>,
}

#[derive(Clone, PartialEq, Default)]
pub(in crate::tui) struct Flow {
    width: usize,
    split: bool,
    files: Vec<Section>,
}

pub(in crate::tui) fn columns(width: usize) -> (usize, usize) {
    let left = width.saturating_sub(1) / 2;
    (left, width.saturating_sub(1 + left))
}

impl Section {
    fn new(file: &File, width: usize, split: bool) -> Self {
        let mut section = Self::default();
        for lane in 0..file.length(split) {
            section.starts.push(section.lines.len());
            let (a, b) = if split {
                file.pairs[lane]
            } else {
                (None, Some(lane))
            };
            let hunk = a.is_some_and(|i| file.rows[i].kind == Kind::Hunk);
            let (left, right) = if split && !hunk {
                columns(width)
            } else {
                (width, width)
            };
            let available = |index: usize, cols: usize, before| {
                cols.saturating_sub(file.rows[index].gutter(cols, before).len())
            };
            let mut old = a.map_or(0, |n| available(n, left, true));
            let mut new = b.map_or(0, |n| available(n, right, false));
            // Context on both sides must break in the same place even
            // with an odd width or a change in line-number digit count.
            if a == b {
                old = old.min(new);
                new = old;
            }
            let parts = |source: Option<usize>, cols| {
                source
                    .into_iter()
                    .flat_map(|row| {
                        wrap_ranges(&file.rows[row].text, cols, WrapMode::Word)
                            .into_iter()
                            .map(move |bytes| Part { row, bytes })
                    })
                    .collect::<Vec<_>>()
            };
            let mut before = parts(a, old).into_iter();
            let mut after = parts(if hunk { None } else { b }, new).into_iter();
            for _ in 0..before.len().max(after.len()) {
                section.lines.push(Line {
                    lane,
                    before: before.next(),
                    after: after.next(),
                });
            }
        }
        section
    }
}

impl Flow {
    pub(in crate::tui) fn line(&self, section: usize, position: usize) -> Option<&Line> {
        self.files.get(section)?.lines.get(position)
    }

    pub(in crate::tui) fn len(&self, index: usize, file: &File, split: bool) -> usize {
        self.files
            .get(index)
            .map_or_else(|| file.length(split), |f| f.lines.len())
            .max(1)
    }

    pub(in crate::tui) fn position(&self, menu: &Menu, split: bool) -> usize {
        let Some(file) = menu.current() else { return 0 };
        let lane = file.position(split, menu.cursor);
        let Some(section) = self.files.get(menu.selected) else {
            return lane;
        };
        let Some(&start) = section.starts.get(lane) else {
            return 0;
        };
        let end = section
            .starts
            .get(lane + 1)
            .copied()
            .unwrap_or(section.lines.len());
        // Retain the original byte anchor through resizes and mode switches.
        let offset = section.lines[start..end]
            .iter()
            .position(|line| {
                line.selection(menu.cursor).is_some_and(|part| {
                    part.row == menu.cursor && part.bytes.contains(&menu.anchor)
                })
            })
            .unwrap_or(0);
        start + offset
    }
}

impl Menu {
    pub(in crate::tui) fn reflow(&self, width: usize, split: bool) -> Cow<'_, Flow> {
        if !self.wrap || width == 0 || self.files.is_empty() {
            if self.flow.files.is_empty() {
                return Cow::Borrowed(&self.flow);
            }
            return Cow::Owned(Flow::default());
        }
        // Files in one menu are immutable once loaded. Changing source
        // constructs a fresh menu. Review marks never affect line lengths.
        if self.flow.width == width
            && self.flow.split == split
            && self.flow.files.len() == self.files.len()
        {
            return Cow::Borrowed(&self.flow);
        }
        Cow::Owned(Flow {
            width,
            split,
            files: self
                .files
                .iter()
                .map(|file| Section::new(file, width, split))
                .collect(),
        })
    }

    pub(super) fn toggle_wrap(&mut self) {
        self.wrap = !self.wrap;
        self.page = 0;
        self.flow = Flow::default();
        if self.wrap && self.anchor == 0 && self.offset > 0 {
            if let Some(row) = self.current().and_then(|file| file.rows.get(self.cursor)) {
                let span = ratatui::text::Span::raw(&row.text);
                let mut byte = 0;
                for (index, glyph) in span
                    .styled_graphemes(ratatui::style::Style::new())
                    .enumerate()
                {
                    if index == self.offset {
                        break;
                    }
                    byte += glyph.symbol.len();
                }
                if byte < row.text.len() {
                    self.anchor = byte;
                }
            }
        }
    }
}
