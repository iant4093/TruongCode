//! Use Ratatui's own grapheme boundaries and widths for drawing and editing.
//! Hard newlines have source indices. Soft wraps do not.
use super::super::{marks::Preview, AppState, Composer};
use ratatui::{style::Style, text::Span};
use std::ops::Range;

pub(in crate::tui) struct Layout<'a> {
    pub(in crate::tui) preview: Preview<'a>,
    pub(in crate::tui) rows: Vec<Range<usize>>,
    pub(in crate::tui) row: usize,
    pub(in crate::tui) column: usize,
}

fn clusters(line: &[char], mut visit: impl FnMut(Range<usize>, usize)) {
    if line.iter().all(char::is_ascii) {
        for index in 0..line.len() {
            visit(index..index + 1, 1);
        }
        return;
    }
    // A recalled prompt can contain tabs or other controls filtered out by
    // styled_graphemes. Give each a safe single cell to preserve indices.
    let text = line
        .iter()
        .map(|&ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>();
    let span = Span::raw(text);
    let mut start = 0;
    for cluster in span.styled_graphemes(Style::default()) {
        let end = start + cluster.symbol.chars().count();
        visit(start..end, Span::raw(cluster.symbol).width());
        start = end;
    }
}

impl Composer {
    pub(super) fn cluster_boundary(&self, forward: bool) -> usize {
        let edge = if forward {
            self.cursor
        } else {
            self.cursor.saturating_sub(1)
        };
        if !forward && self.cursor == 0 {
            return 0;
        }
        let Some(ch) = self.chars.get(edge) else {
            return self.cursor;
        };
        if *ch == '\n' || (ch.is_ascii() && self.chars.get(edge + 1).is_none_or(char::is_ascii)) {
            return edge + usize::from(forward);
        }
        let line = self.logical_line();
        let mut dest = self.cursor;
        clusters(&self.chars[line.clone()], |span, _| {
            if span.contains(&(edge - line.start)) {
                dest = line.start + if forward { span.end } else { span.start };
            }
        });
        dest
    }
}

impl Layout<'_> {
    fn at_column(&self, row: usize, wanted: usize) -> usize {
        let span = &self.rows[row];
        let mut offset = span.start;
        let mut column = 0;
        clusters(&self.preview.chars[span.clone()], |cluster, cells| {
            column += cells;
            if column <= wanted {
                offset = span.start + cluster.end;
            }
        });
        offset
    }
}

impl AppState {
    pub(in crate::tui) fn editor_layout(&self, width: usize) -> Layout<'_> {
        let preview = self.projected_draft();
        let mut rows = Vec::new();
        let mut start = 0;
        let width = width.max(1);
        let mut used = 0;
        for line in preview.chars.split(|&ch| ch == '\n') {
            let mut row_start = start;
            used = 0;
            clusters(line, |span, cells| {
                if used > 0 && used + cells > width {
                    let split = start + span.start;
                    rows.push(row_start..split);
                    row_start = split;
                    used = 0;
                }
                used += cells;
            });
            rows.push(row_start..start + line.len());
            start += line.len() + 1;
        }
        let len = preview.chars.len();
        if used >= width {
            rows.push(len..len);
        }
        let mut row = rows
            .partition_point(|span| span.start <= preview.cursor)
            .saturating_sub(1);
        if self.composer.edit.selection.wrap_end && row > 0 && rows[row - 1].end == preview.cursor {
            row -= 1;
        }
        let mut column = 0;
        clusters(
            &preview.chars[rows[row].start..preview.cursor],
            |_, cells| column += cells,
        );
        Layout {
            preview,
            rows,
            row,
            column,
        }
    }

    fn visible_draft(&self) -> Layout<'_> {
        self.editor_layout(self.composer_width)
    }

    pub(in crate::tui) fn visual_edge(&mut self, end: bool, extend: bool) {
        let layout = self.visible_draft();
        let row = &layout.rows[layout.row];
        let offset = layout
            .preview
            .source_offset(if end { row.end } else { row.start }, end);
        let wrap_end = end && !row.is_empty();
        self.composer.place(offset, extend);
        self.composer.edit.selection.wrap_end = wrap_end;
    }

    /// An unmodified arrow can transfer to prompt history only at a boundary.
    pub(in crate::tui) fn vertical(&mut self, down: bool, extend: bool) -> bool {
        let layout = self.visible_draft();
        let preferred = self.composer.edit.selection.column.unwrap_or(layout.column);
        let row = if down {
            (layout.row + 1 < layout.rows.len()).then_some(layout.row + 1)
        } else {
            layout.row.checked_sub(1)
        };
        let Some(row) = row else {
            let edge = if down { self.composer.chars.len() } else { 0 };
            // Keep one-key history on single-line prompts. On wrapped or
            // multiline prompts, land on the buffer edge before switching.
            if !extend
                && self.composer.selection().is_none()
                && (layout.rows.len() == 1 || self.composer.cursor == edge)
            {
                return false;
            }
            self.composer.place(edge, extend);
            return true;
        };
        let offset = layout.at_column(row, preferred);
        let wrap_end = offset == layout.rows[row].end && offset != layout.rows[row].start;
        let target = layout.preview.source_offset(offset, down);
        self.composer.place(target, extend);
        self.composer.edit.selection.column = Some(preferred);
        self.composer.edit.selection.wrap_end = wrap_end;
        true
    }
}
