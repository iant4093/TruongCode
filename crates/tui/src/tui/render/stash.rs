//! Only host-checked local copies appear in this modal. No saved text is
//! added to the transcript, memory stash previews or Mini's inline footer.
use super::{
    centered_rect, modal_block, render_text_block, truncate_display, visible_window, Clear, Frame,
    Line, Paragraph, Rect, Style, Theme,
};
use crate::tui::{
    sessions::format_session_age,
    state::stash::saved::{Entry, Mode, Panel},
};

fn sample(row: &Entry, width: usize) -> String {
    let before = row
        .text
        .lines()
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default()
        .trim();
    truncate_display(before, width)
}

fn body(area: Rect, panel: &Panel, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let width = usize::from(area.width.saturating_sub(4)).min(90);
    let height = usize::from(area.height.saturating_sub(4)).min(16);
    if width < 38 || height < 3 {
        return None;
    }
    let mut lines = Vec::new();
    let accent = Style::new().fg(theme.accent);
    if panel.mode == Mode::List {
        let page = height.saturating_sub(2);
        let start = visible_window(panel.selected, panel.rows.len(), page);
        let now = opencode_core::now_millis();
        for (i, row) in panel.rows.iter().enumerate().skip(start).take(page) {
            let (marker, style) = if i == panel.selected {
                ("›", accent.bg(theme.selection_bg))
            } else {
                (" ", Style::new().fg(theme.text))
            };
            let age = format_session_age(row.created, now);
            let count = crate::tui::state::stash::line_badge(&row.text);
            lines.push(Line::styled(
                truncate_display(
                    &format!("{marker} {age}{count}  {}", sample(row, width)),
                    width,
                ),
                style,
            ));
        }
        if panel.rows.is_empty() {
            lines.push(Line::styled(
                "No saved drafts in this project.",
                theme.muted_style(),
            ));
        } else {
            lines.push(Line::styled("Enter Copy · Del Review removal", accent));
        }
        lines.push(Line::styled(
            "Tab Memory · F5 Refresh · Esc Close",
            theme.muted_style(),
        ));
    } else {
        let entry = panel.rows.get(panel.selected)?;
        lines.push(Line::styled(
            sample(entry, width),
            Style::new().fg(theme.text),
        ));
        lines.push(Line::styled(
            format!(
                "{} characters · {} lines",
                entry.text.chars().count(),
                entry.text.lines().count()
            ),
            theme.muted_style(),
        ));
        let (notice, keys) = if panel.mode == Mode::Save {
            ("A plain text copy stays in local app data until deleted. Other terminals in this project can open it. Your memory draft stays here.",
             "Y Save copy · Esc Cancel")
        } else {
            ("Remove this saved copy from local app data for all terminals in this project? Memory drafts stay unchanged.",
             "Y Delete saved copy · Esc Cancel")
        };
        lines.extend(render_text_block(notice, width, theme.muted_style(), &[]));
        lines.push(Line::styled(
            keys,
            if panel.mode == Mode::Delete {
                Style::new().fg(theme.warning)
            } else {
                accent
            },
        ));
    }
    (lines.len() <= height && lines.iter().all(|line| line.width() <= width)).then_some(lines)
}

pub(super) fn fits(area: Rect, panel: &Panel) -> bool {
    body(area, panel, &Theme::default()).is_some()
}

pub(super) fn draw(frame: &mut Frame, area: Rect, panel: &Panel, theme: &Theme) {
    let rows = body(area, panel, theme).unwrap_or_else(|| {
        vec![
            Line::styled("Enlarge to review", Style::new().fg(theme.warning)),
            Line::raw("Esc Back"),
        ]
    });
    let title = match panel.mode {
        Mode::List => format!("Saved drafts · This project · {}", panel.rows.len()),
        Mode::Save => format!("Save memory draft {}?", panel.memory + 1),
        Mode::Delete => "Delete saved draft?".to_owned(),
    };
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(92),
        rows.len() as u16 + 2,
    );
    let block = modal_block(
        title,
        if panel.mode == Mode::Delete {
            theme.warning
        } else {
            theme.accent
        },
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(rows), inner);
}
