//! Relative positions inside the bounded, pre-match preview from tools.
//! Anchors are submitted text. They cannot identify verified file offsets.

use super::{markdown, render_text_block, Line, Span, Style, Theme, WrapMode};

const LEGEND: &str = "  Relative lines  - old  + new  old/new";
const BOUNDARIES: [&str; 6] = [
    "@@ ",
    "Create ",
    "Delete ",
    "Update ",
    "Move from ",
    "Move to ",
];

/// One label per input line. Metadata and preview annotations have no
/// position. Unknown formats keep their existing unnumbered presentation.
fn labels(description: &str) -> Option<Vec<String>> {
    if description.len() > 12 * 1024 + 128 {
        return None;
    }
    let mut rows = description.lines();
    let title = rows.next()?.strip_prefix("Proposed file change · ")?;
    let title = title.strip_suffix(" · Preview truncated").unwrap_or(title);
    let patch = title == "Apply patch";
    let edit = matches!(title, "Replace one match" | "Replace every match");
    let write = title
        .strip_prefix("Write entire file (")
        .and_then(|s| s.strip_suffix(" bytes)"))
        .is_some_and(|size| !size.is_empty() && size.bytes().all(|b| b.is_ascii_digit()));
    if !(patch || edit || write) {
        return None;
    }
    let mut labels = vec![String::new()];
    let (mut old, mut new) = (0usize, 0usize);
    for row in rows {
        if labels.len() > 144 {
            return None;
        }
        let label = match row {
            "  [no final newline]" => String::new(),
            "  [remove matched text]" if edit => String::new(),
            "  [end of file]" if patch => String::new(),
            _ if row.starts_with("- ") && (edit || patch) => {
                old += 1;
                old.to_string()
            }
            _ if row.starts_with("+ ") => {
                new += 1;
                new.to_string()
            }
            _ if patch && row.starts_with("  ") => {
                old += 1;
                new += 1;
                format!("{old}/{new}")
            }
            _ if patch
                && (row == "@@" || BOUNDARIES.iter().any(|prefix| row.starts_with(prefix))) =>
            {
                (old, new) = (0, 0);
                String::new()
            }
            _ => return None,
        };
        labels.push(label);
    }
    Some(labels)
}

pub(super) fn lines(description: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let labels = labels(description).unwrap_or_default();
    let digits = labels.iter().map(String::len).max().unwrap_or(0);
    let numbered = digits > 0 && width >= LEGEND.len();
    let mut lines = Vec::new();
    for (index, row) in description.lines().enumerate() {
        let color = if row.starts_with("+ ") {
            theme.diff_add
        } else if row.starts_with("- ") {
            theme.diff_remove
        } else if row.starts_with("@@") {
            theme.diff_hunk
        } else if row.starts_with("Proposed file change · ") {
            theme.warning
        } else {
            theme.text
        };
        let style = Style::new().fg(color);
        let Some(label) = labels.get(index).filter(|s| !s.is_empty()) else {
            lines.extend(render_text_block(row, width, style, &[Span::raw("  ")]));
            if index == 0 && numbered {
                lines.push(Line::styled(LEGEND, theme.muted_style()));
            }
            continue;
        };

        // Hard-wrap signed rows without losing indentation or spaces at
        // a break. Continuation cells must not look like another edit.
        let text = markdown::sanitize(row);
        let gutter = if numbered { digits + 1 } else { 2 };
        let available = width.saturating_sub(gutter);
        for range in markdown::wrap_ranges(&text, available, WrapMode::Hard) {
            let prefix = if !numbered {
                "  ".to_owned()
            } else {
                let mark = if range.start == 0 {
                    label.as_str()
                } else {
                    "│"
                };
                format!("{mark:>digits$} ")
            };
            lines.push(Line::from(vec![
                Span::styled(prefix, theme.muted_style()),
                Span::styled(text[range].to_owned(), style),
            ]));
        }
    }
    lines
}
