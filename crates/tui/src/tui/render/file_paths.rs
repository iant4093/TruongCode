//! Disambiguate clipped completion rows and let the user inspect every
//! grapheme of the current choice. Work only with the visible search result.
use super::{markdown, workspace_paths, FileMatch, Line, PathPage, Span, Style, WrapMode};
use std::borrow::Cow;

/// Find the longest suffix that fits without slicing a combining sequence.
pub(super) fn tail(text: &str, width: usize) -> Cow<'_, str> {
    let line = Span::raw(text);
    let total = line.width();
    if total <= width {
        return Cow::Borrowed(text);
    }
    let mut start = 0;
    let mut left = total;
    for grapheme in line.styled_graphemes(Style::new()) {
        start += grapheme.symbol.len();
        left = left.saturating_sub(Span::raw(grapheme.symbol).width());
        if left < width {
            break;
        }
    }
    Cow::Owned(format!("…{}", &text[start..]))
}

// Keep a section where the names differ, plus the filename tail.
// A component can itself be much wider than the terminal.
fn distinct(path: &str, differing_byte: usize, width: usize) -> String {
    let text = Span::raw(path);
    let (mut start, mut end, mut used) = (0, 0, 0);
    for grapheme in text.styled_graphemes(Style::new()) {
        let next = end + grapheme.symbol.len();
        if next <= differing_byte {
            start = next;
        } else {
            let cells = Span::raw(grapheme.symbol).width();
            if used + cells > width / 2 {
                break;
            }
            used += cells;
        }
        end = next;
    }
    let mark = if start == 0 { "" } else { "…" };
    let head = &path[start..end];
    let rest = tail(
        &path[end..],
        width.saturating_sub(used + usize::from(start != 0)),
    );
    format!("{mark}{head}{rest}")
}

pub(super) struct Layout<'a> {
    pub(super) labels: Vec<Cow<'a, str>>,
    pub(super) page: Option<PathPage>,
    pub(super) lines: Vec<Line<'static>>,
}

impl<'a> Layout<'a> {
    pub(super) fn new(
        rows: &'a [FileMatch],
        active: usize,
        width: usize,
        height: usize,
        index: usize,
    ) -> Self {
        let mut labels: Vec<_> = rows.iter().map(|row| tail(&row.path, width)).collect();
        let clipped = labels.iter().any(|name| matches!(name, Cow::Owned(_)));
        if !clipped {
            return Self {
                labels,
                page: None,
                lines: Vec::new(),
            };
        }
        let original = labels.clone();
        for (i, label) in labels.iter_mut().enumerate() {
            if matches!(label, Cow::Borrowed(_)) {
                continue;
            }
            let path = &rows[i].path;
            let common = original
                .iter()
                .enumerate()
                .filter(|(j, other)| *j != i && **other == original[i])
                .map(|(j, _)| {
                    path.bytes()
                        .zip(rows[j].path.bytes())
                        .take_while(|(a, b)| a == b)
                        .count()
                })
                .max();
            if let Some(difference) = common {
                *label = Cow::Owned(distinct(path, difference, width));
            }
        }
        // Two branches can also contain the same pair of subfolders.
        // Give every row a stable number in that case, keeping the full
        // choice in the preview regardless of the compressed label.
        if labels
            .iter()
            .enumerate()
            .any(|(i, label)| labels[..i].contains(label))
        {
            for (i, label) in labels.iter_mut().enumerate() {
                let number = format!("{} ", i + 1);
                *label = Cow::Owned(format!(
                    "{number}{}",
                    tail(label, width.saturating_sub(number.len()))
                ));
            }
        }
        // The row describes the file in the list. Keep at least that row
        // even in the smallest supported picker. Pages expose the full path.
        let mut page = PathPage { index: 0, count: 1 };
        let mut lines = Vec::new();
        if let Some(row) = rows
            .get(active)
            .filter(|_| matches!(labels[active], Cow::Owned(_)))
        {
            let ranges = markdown::wrap_ranges(&row.path, width, WrapMode::Hard);
            let reserve = rows.len().min(3).min(height / 2);
            let per_page = height.saturating_sub(reserve).max(1);
            page.count = ranges.len().div_ceil(per_page).max(1);
            page.index = index.min(page.count - 1);
            for range in ranges
                .into_iter()
                .skip(page.index * per_page)
                .take(per_page)
            {
                let mut line = workspace_paths::path_line(&row.path[range]);
                line.spans.insert(0, Span::raw("│ "));
                lines.push(line);
            }
        }
        Self {
            labels,
            page: Some(page),
            lines,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(path: String) -> FileMatch {
        FileMatch {
            path,
            score: 0,
            indices: Vec::new(),
        }
    }

    #[test]
    fn shared_suffixes_keep_the_distinguishing_grapheme_and_exact_paged_path() {
        let rows = ["e\u{301}", "e\u{302}", "猫"].map(|label| {
            row(format!(
                "{}{label}/{}shared.rs",
                "part/".repeat(10),
                "猫 abc  x/".repeat(9)
            ))
        });
        for width in [16, 19, 37, 70] {
            for active in 0..rows.len() {
                let mut raw = String::new();
                for index in 0..128 {
                    let layout = Layout::new(&rows, active, width, 3, index);
                    let page = layout.page.unwrap();
                    assert_eq!(page.index, index);
                    assert!(layout.labels[0].contains("e\u{301}"));
                    assert!(layout.labels[1].contains("e\u{302}"));
                    assert_ne!(layout.labels[0], layout.labels[1]);
                    for label in &layout.labels {
                        assert!(Span::raw(label.as_ref()).width() <= width);
                    }
                    for line in layout.lines {
                        assert!(line.width() <= width + 2);
                        for span in line.spans.iter().skip(1) {
                            raw.push_str(&span.content);
                        }
                    }
                    if page.index + 1 == page.count {
                        break;
                    }
                }
                assert_eq!(raw, rows[active].path);
            }
        }
    }

    #[test]
    fn repeated_subtrees_still_have_distinct_bounded_rows() {
        let rows = ["alpha/a", "alpha/b", "bravo/a", "bravo/b"]
            .map(|p| row(format!("{p}/{}x.rs", "same/".repeat(26))));
        let layout = Layout::new(&rows, 1, 20, 18, 0);
        for (i, label) in layout.labels.iter().enumerate() {
            assert!(!layout.labels[..i].contains(label));
            assert!(Span::raw(label.as_ref()).width() <= 20);
        }
    }

    #[test]
    fn compact_paths_keep_combining_clusters_and_reset_out_of_range_pages() {
        let rows = [
            row("短い.txt".into()),
            row(format!("root/{}", "a\u{301}".repeat(1021))),
        ];
        let compact = Layout::new(&rows, 0, 16, 3, 4000);
        assert!(compact.lines.is_empty());
        assert_eq!(compact.labels[0], "短い.txt");
        assert_eq!(compact.labels[1], format!("…{}", "a\u{301}".repeat(15)));
        assert_eq!(compact.page.unwrap().index, 0);
        let long = Layout::new(&rows, 1, 16, 2, 4000);
        let page = long.page.unwrap();
        assert_eq!(page.index + 1, page.count);
        assert_eq!(long.lines.len(), 1);
        assert!(Layout::new(&rows[..1], 0, 16, 2, 100).page.is_none());
    }
}
