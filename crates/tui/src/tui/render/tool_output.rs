use super::{Frame, Line, Paragraph, Rect, Span, Style, Theme};
use crate::tui::{markdown::truncate_display, state::ToolStatus, tool_output::Menu};
use ratatui::widgets::Clear;

pub(super) fn draw(frame: &mut Frame, menu: &mut Menu) {
    let area = frame.area();
    frame.render_widget(Clear, area);
    let theme = Theme::default();
    let bar = theme.base().bg(theme.surface);
    let muted = bar.fg(theme.muted);
    if area.width < 22 || area.height < 6 {
        menu.invalidate_copy();
        frame.render_widget(Paragraph::new("Resize · Esc back").style(muted), area);
        return;
    }
    let row = |index| Rect::new(area.x, area.y + index, area.width, 1);
    let width = usize::from(area.width - 2);
    menu.reflow(width, usize::from(area.height - 3));
    let end = (menu.top + menu.page).min(menu.rows.len());
    let (status, color) = match menu.status {
        ToolStatus::Cancelled => ("cancelled", theme.warning),
        ToolStatus::Completed => ("done", theme.success),
        ToolStatus::Error => ("failed", theme.error),
        ToolStatus::Running | ToolStatus::Unknown => {
            menu.invalidate_copy();
            return;
        }
    };
    let title = Line::from(vec![
        Span::styled(" Tool output ", bar.fg(theme.accent)),
        Span::styled(status, bar.fg(color)),
    ]);
    frame.render_widget(Paragraph::new(title).style(bar), row(0));
    let count = format!("{}–{} / {}", menu.top + 1, end, menu.rows.len());
    let info = if menu.truncated {
        format!(" Truncated by tool · {count}")
    } else {
        format!(" {count} · PgUp/Dn · Home/End")
    };
    frame.render_widget(
        Paragraph::new(info).style(if menu.truncated {
            bar.fg(theme.warning)
        } else {
            muted
        }),
        row(1),
    );
    for (offset, range) in menu.rows[menu.top..end].iter().enumerate() {
        let selected = menu
            .hit
            .as_ref()
            .is_some_and(|hit| hit.start < range.end && hit.end > range.start);
        let style = if selected {
            Style::new().fg(theme.ink).bg(theme.accent)
        } else {
            theme.base()
        };
        let line = Line::from(vec![
            Span::styled(if selected { "› " } else { "  " }, theme.muted_style()),
            Span::styled(&menu.body[range.clone()], style),
        ]);
        frame.render_widget(Paragraph::new(line), row(offset as u16 + 2));
    }
    const COPY_HINT: &str = "/ Find · Esc back · o Copy page";
    let fits = Span::raw(COPY_HINT).width() <= width;
    if !fits {
        menu.invalidate_copy();
    }
    let hint = if menu.invalid {
        "One safe line up to 128 characters".to_owned()
    } else if menu.finding {
        let count = if menu.count == 0 {
            "0".to_owned()
        } else {
            format!("{}/{}", menu.occurrence + 1, menu.count)
        };
        let keys = if width >= 60 {
            " · Enter next · Shift+Enter prev · Esc"
        } else {
            " · Esc"
        };
        let room = width.saturating_sub(5 + count.len() + Span::raw(keys).width());
        let query = super::file_paths::tail(&menu.query, room);
        format!("{count} / {query}▏{keys}")
    } else if let Some(note) = menu.copy_note {
        format!("{note} · Esc back")
    } else if fits && menu.paint_copy(area.as_size()) {
        COPY_HINT.to_owned()
    } else {
        "/ Find · Esc back".to_owned()
    };
    frame.render_widget(
        Paragraph::new(format!(" {}", truncate_display(&hint, width))).style(bar.fg(
            if menu.copy_note.is_some() {
                theme.text
            } else {
                theme.accent_soft
            },
        )),
        row(area.height - 1),
    );
}
