//! Alias rows and typed paths stay inside the private chooser. Never
//! truncate a long selection into an ambiguous or actionable prefix.
use super::*;
use crate::tui::excerpt::Chooser;

fn rows(text: &str, width: usize) -> Vec<Line<'static>> {
    markdown::wrap_ranges(text, width, WrapMode::Hard)
        .into_iter()
        .map(|range| workspace_paths::path_line(&text[range]))
        .collect()
}

fn layout(area: Rect, menu: &Chooser) -> (Rect, Vec<Line<'static>>, usize) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(108),
        area.height.saturating_sub(2).min(36),
    );
    let width = usize::from(rect.width.saturating_sub(2));
    if width < 36 {
        return (rect, Vec::new(), 0);
    }
    let mut query = menu
        .parent()
        .map(|path| rows(path, width))
        .unwrap_or_default();
    query.extend(rows(&format!("> {}", menu.query()), width));
    let space = usize::from(rect.height).saturating_sub(6 + query.len());
    (rect, query, space)
}

fn window(menu: &Chooser, width: usize, space: usize) -> (usize, usize) {
    if menu.count() == 0 {
        return (0, space.min(1));
    }
    let size = |i| {
        menu.label(i)
            .map_or(0, |label| rows(&format!("> {label}"), width).len())
    };
    let mut start = menu.selected();
    let mut used = size(start);
    if used > space {
        return (0, 0);
    }
    let mut end = start + 1;
    while used < space {
        let before = used;
        let down = (end < menu.count()).then(|| size(end));
        let up = (start > 0).then(|| size(start - 1));
        if let Some(height) = down.filter(|h| used + h <= space) {
            used += height;
            end += 1;
        }
        if let Some(height) = up.filter(|h| used + h <= space) {
            used += height;
            start -= 1;
        }
        if used == before {
            break;
        }
    }
    (start, end - start)
}

pub(super) fn page(area: Rect, menu: &Chooser) -> usize {
    let (rect, _, space) = layout(area, menu);
    if space == 0 {
        return 0;
    }
    window(menu, usize::from(rect.width - 2), space).1
}

pub(super) fn navigation_title(title: &str, rect: Rect, parent: bool) -> String {
    if parent && rect.width >= 48 {
        format!("{title} · Left parent folder")
    } else {
        title.to_owned()
    }
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Chooser, theme: &Theme, parent: bool) {
    let (rect, query, space) = layout(area, menu);
    let directory = menu.parent().is_some();
    let title = if directory {
        "Choose an entry"
    } else {
        "Choose reference"
    };
    let block = modal_block(navigation_title(title, rect, parent), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let (start, count) = if space > 0 {
        window(menu, width, space)
    } else {
        (0, 0)
    };
    if count == 0 {
        frame.render_widget(
            Paragraph::new("Enlarge this window to see the full reference. Esc to cancel.")
                .wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
        return;
    }
    let accent = Style::new().fg(theme.accent_soft);
    let mut lines = vec![Line::styled(
        if directory {
            "Filter entries · Tab for listing"
        } else {
            "NAME · NAME/file#7-12 · NAME/dir/"
        },
        theme.muted_style(),
    )];
    lines.extend(query.into_iter().map(|line| line.style(accent)));
    lines.push(Line::default());
    if menu.count() == 0 {
        let message = if directory {
            "No matching entries"
        } else if menu.query().contains('/') {
            "Only the typed path is checked"
        } else {
            "No matching visible references"
        };
        lines.push(Line::styled(message, theme.muted_style()));
    } else {
        for index in start..start + count {
            let Some(label) = menu.label(index) else {
                continue;
            };
            let (marker, style) = if index == menu.selected() {
                ("›", accent)
            } else {
                (" ", Style::new().fg(theme.text))
            };
            lines.extend(
                rows(&format!("{marker} {label}"), width)
                    .into_iter()
                    .map(|line| line.style(style)),
            );
        }
    }
    let prompt = if directory {
        if menu.count() == 0 {
            "Backspace to edit the filter"
        } else {
            "Enter reviews the selected entry"
        }
    } else if menu.spec().is_none() {
        "Type an alias to continue"
    } else if menu.use_row() {
        "Enter reviews the selected folder"
    } else {
        "Enter reviews the typed name"
    };
    lines.push(Line::default());
    lines.push(Line::styled(prompt, theme.muted_style()));
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}
