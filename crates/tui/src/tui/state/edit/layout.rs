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
    pub(in crate::tui::state) fn valid_anchors(&self, positions: &[usize]) -> bool {
        if positions.iter().any(|&pos| pos > self.chars.len()) {
            return false;
        }
        // An edit near a caret can merge graphemes, even when its old
        // character index is still in bounds. Validate the complete source
        // in one pass, then check both new edges of each inserted label.
        // A pair of ASCII neighbours always splits here. Avoid an extra
        // scan of long drafts when Unicode occurs only away from a label.
        if positions.iter().all(|&pos| {
            (pos == 0 || self.chars[pos - 1].is_ascii())
                && self.chars.get(pos).is_none_or(char::is_ascii)
        }) {
            return true;
        }
        let mut points = positions.to_vec();
        points.sort_unstable();
        points.dedup();
        let mut remaining = points.as_slice();
        clusters(&self.chars, |span, _| {
            if remaining.first() == Some(&span.start) {
                remaining = &remaining[1..];
            }
        });
        let separate = |a, b| {
            let mut count = 0;
            clusters(&[a, b], |_, _| count += 1);
            count == 2
        };
        (remaining.is_empty() || remaining == [self.chars.len()])
            && points.iter().all(|&pos| {
                (pos == 0 || separate(self.chars[pos - 1], '['))
                    && self.chars.get(pos).is_none_or(|&ch| separate(']', ch))
            })
    }

    /// Do not make an atomic range from a filename that joins the
    /// adjacent separator, for example one starting with a combining mark.
    pub(in crate::tui::state) fn whole_graphemes(&self, span: &Range<usize>) -> bool {
        let start = span
            .start
            .checked_sub(1)
            .filter(|&index| self.chars[index] != '\n')
            .unwrap_or(span.start);
        let end = span.end + usize::from(self.chars.get(span.end).is_some_and(|&c| c != '\n'));
        let mut begins = false;
        let mut ends = false;
        clusters(&self.chars[start..end], |part, _| {
            begins |= start + part.start == span.start;
            ends |= start + part.end == span.end;
        });
        begins && ends
    }

    // A wrapped row boundary has two visually distinct positions at
    // the same source offset. Preserve affinity and the intended column.
    pub(in crate::tui) fn wheel_caret(&self) -> Option<(usize, bool, Option<usize>)> {
        let selection = &self.edit.selection;
        (selection.anchor.is_none() && !self.edit.private && !self.rejected_setup).then_some((
            self.cursor,
            selection.wrap_end,
            selection.column,
        ))
    }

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
        let mut preview = self.projected_draft();
        self.project_attachments(width, &mut preview);
        let mut markers = preview.attachments.iter().peekable();
        let mut rows = Vec::new();
        let mut start = 0;
        let width = width.max(1);
        let mut used = 0;
        for line in preview.chars.split(|&ch| ch == '\n') {
            let mut row_start = start;
            used = 0;
            clusters(line, |span, mut cells| {
                let position = start + span.start;
                if let Some(file) = markers.peek() {
                    let label = &file.label;
                    if label.contains(&position) {
                        if position + 1 == label.end {
                            markers.next();
                            return;
                        }
                        if position != label.start {
                            return;
                        }
                        cells = label.len();
                    }
                }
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
        let target = self.composer.file_edge(offset, end);
        let wrap_end = end && !row.is_empty() && target == offset;
        let right = layout
            .preview
            .label_right(if end { row.end } else { row.start }, end);
        self.composer.place(target, extend);
        self.composer.edit.selection.right = right;
        self.composer.edit.selection.wrap_end = wrap_end;
    }

    /// An unmodified arrow can transfer to prompt history only at a boundary.
    pub(in crate::tui) fn vertical(&mut self, down: bool, extend: bool) -> bool {
        self.move_row(down, extend, true)
    }

    /// Plain Down has no forward history destination on a fresh draft.
    /// Use the source end, including any folded ranges, never the display
    /// column. Up and Down while browsing retain one-key history access.
    pub(in crate::tui) fn down_to_draft_end(&mut self) -> bool {
        if self.composer.history_pos.is_some() || self.composer.cursor == self.composer.chars.len()
        {
            return false;
        }
        self.composer.buffer_edge(true, false);
        true
    }

    /// One wheel notch steps one projected row, including soft wraps.
    /// At the first or last row the column stays put. In particular,
    /// this never falls through to prompt recall or command completion.
    pub(in crate::tui) fn wheel_prompt(&mut self, down: bool) {
        if self.composer.wheel_caret().is_some() {
            self.move_row(down, false, false);
        }
    }

    fn move_row(&mut self, down: bool, extend: bool, land_on_edge: bool) -> bool {
        let layout = self.visible_draft();
        let preferred = self.composer.edit.selection.column.unwrap_or(layout.column);
        let row = if down {
            (layout.row + 1 < layout.rows.len()).then_some(layout.row + 1)
        } else {
            layout.row.checked_sub(1)
        };
        let Some(row) = row else {
            if !land_on_edge {
                return false;
            }
            let edge = if down { self.composer.chars.len() } else { 0 };
            // Keep one-key history on single-line prompts. On wrapped or
            // multiline prompts, land on the buffer edge before switching.
            if !extend
                && self.composer.selection().is_none()
                && (layout.rows.len() == 1 || self.composer.cursor == edge)
            {
                return false;
            }
            self.composer.buffer_edge(down, extend);
            return true;
        };
        let offset = layout.at_column(row, preferred);
        let source = layout.preview.source_offset(offset, down);
        let right = layout.preview.label_right(offset, down);
        let target = self.composer.file_edge(source, down);
        let wrap_end =
            target == source && offset == layout.rows[row].end && offset != layout.rows[row].start;
        self.composer.place(target, extend);
        self.composer.edit.selection.right = right;
        self.composer.edit.selection.column = Some(preferred);
        self.composer.edit.selection.wrap_end = wrap_end;
        true
    }
}
