//! A group may only be forgotten after the list and the exact impact
//! have each fit completely on an interactive frame.
use super::{centered_rect, modal_block, render_text_block, Frame, Line, Paragraph, Style, Theme};
use crate::tui::app::approvals::Review;

pub(super) fn draw(frame: &mut Frame, menu: &Review) -> bool {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(65);
    let columns = usize::from(width.saturating_sub(4).max(1));
    let theme = Theme::default();
    let accent = Style::new().fg(theme.accent);
    let text = Style::new().fg(theme.text);
    let warning = Style::new().fg(theme.warning);
    let mut lines = Vec::new();
    let title;
    let controls;
    if menu.confirming() {
        title = "Forget project approvals?";
        let Some(group) = menu.groups().get(menu.selected()) else {
            return false;
        };
        let amount = if group.count == 1 {
            "1 saved approval".to_owned()
        } else {
            format!("all {} saved approvals", group.count)
        };
        lines.extend(render_text_block(group.label, columns, accent, &[]));
        lines.push(Line::default());
        lines.extend(render_text_block(
            &format!("Forget {amount} in this group for the current project?"),
            columns,
            warning,
            &[],
        ));
        lines.extend(render_text_block(
            "Future requests may ask again. Configured rules and automatic mode stay unchanged.",
            columns,
            text,
            &[],
        ));
        controls = "Ctrl+Y Forget · Esc Back";
    } else {
        title = "Saved project approvals";
        if menu.groups().is_empty() {
            lines.extend(render_text_block(
                "No saved approvals for this project.",
                columns,
                text,
                &[],
            ));
            controls = "Esc Close";
        } else {
            lines.extend(render_text_block(
                "Approvals saved for this project, grouped by action.",
                columns,
                text,
                &[],
            ));
            lines.push(Line::default());
            for (index, group) in menu.groups().iter().enumerate() {
                let (marker, style) = if index == menu.selected() {
                    ("›", accent)
                } else {
                    (" ", text)
                };
                lines.extend(render_text_block(
                    &format!("{marker} {} · {}", group.label, group.count),
                    columns,
                    style,
                    &[],
                ));
            }
            controls = "↑↓ Select · Enter Review · Esc Close";
        }
    }
    lines.push(Line::default());
    lines.extend(render_text_block(controls, columns, accent, &[]));
    if width < 32
        || lines.len() + 2 > usize::from(area.height)
        || lines.iter().any(|line| line.width() > columns)
    {
        frame.render_widget(
            Paragraph::new("Resize to review approvals · Esc Close").style(warning),
            area,
        );
        return false;
    }
    let rect = centered_rect(area, width, lines.len() as u16 + 2);
    let block = modal_block(title.to_owned(), theme.accent, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
    true
}
