use super::{
    centered_rect, modal_block, render_text_block, tail_display, truncate_display, visible_window,
    Clear, Frame, Line, Modifier, Paragraph, Rect, Style, Text, Theme,
};
use crate::tui::fork_picker::{Picker, Preview};

fn layout(area: Rect) -> (Rect, usize) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(102),
        area.height.saturating_sub(2).min(28),
    );
    let page = if rect.width >= 48 {
        usize::from(rect.height.saturating_sub(8))
    } else {
        0
    };
    (rect, page)
}

fn preview_lines(preview: &Preview, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    for name in &preview.files {
        rows.extend(render_text_block(
            name,
            width,
            Style::new().fg(theme.secondary),
            &[],
        ));
    }
    if !preview.files.is_empty() {
        rows.push(Line::default());
    }
    let text = if preview.text.trim().is_empty() {
        "Attachments only"
    } else {
        &preview.text
    };
    rows.extend(render_text_block(
        text,
        width,
        Style::new().fg(theme.text),
        &[],
    ));
    rows
}

pub(super) fn prepare(area: Rect, menu: &mut Picker, unobscured: bool) {
    let (rect, page) = layout(area);
    menu.visible = unobscured && page >= 3;
    menu.armed = None;
    menu.page = page.max(1);
    if let Some(preview) = &menu.preview {
        if menu.visible {
            menu.height = preview_lines(
                preview,
                usize::from(rect.width.saturating_sub(2)),
                &Theme::default(),
            )
            .len();
            menu.offset = menu.offset.min(menu.height.saturating_sub(page));
        }
    }
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Picker, theme: &Theme) {
    let (rect, page) = layout(area);
    let title = match &menu.preview {
        Some(p) if p.before.is_none() => "Fork full session?".to_owned(),
        Some(p) => format!("Fork before prompt #{}?", p.number),
        None => format!(
            "Fork session · {} {}",
            menu.matches.len(),
            if menu.matches.len() == 1 {
                "option"
            } else {
                "options"
            }
        ),
    };
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if page < 3 {
        frame.render_widget(
            Paragraph::new("Enlarge to review the selected prompt. Esc cancels.")
                .wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
        return;
    }
    let width = usize::from(inner.width);
    let accent = Style::new()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let mut rows = Vec::new();
    if let Some(preview) = &menu.preview {
        let header = if preview.before.is_some() {
            let n = preview.files.len();
            format!(
                "Restore an unsent draft · {n} {}",
                if n == 1 { "file" } else { "files" }
            )
        } else {
            "Keep every saved turn".to_owned()
        };
        rows.push(Line::styled(header, accent));
        rows.push(Line::default());
        let body = preview_lines(preview, width, theme);
        let count = body.len();
        let start = menu.offset.min(count.saturating_sub(page));
        rows.extend(body.into_iter().skip(start).take(page));
        rows.resize(page + 2, Line::default());
        rows.push(Line::default());
        let hint = if count > page {
            format!("Rows {}–{} of {count} · PgUp/Dn", start + 1, start + page)
        } else {
            "Original chat remains unchanged.".into()
        };
        rows.push(Line::styled(hint, theme.muted_style()));
        rows.push(Line::styled(
            "Ctrl+Y fork   Backspace back   Esc cancel",
            accent,
        ));
    } else {
        let title = if menu.query.is_empty() {
            "› Filter prompts or enter #number".to_owned()
        } else {
            format!("› {}▌", tail_display(&menu.query, width.saturating_sub(4)))
        };
        rows.push(Line::styled(title, accent));
        rows.push(Line::default());
        let start = visible_window(menu.selected, menu.matches.len(), page);
        for (index, &position) in menu.matches.iter().enumerate().skip(start).take(page) {
            let Some(row) = menu.rows.get(position) else {
                continue;
            };
            let marker = if index == menu.selected { "› " } else { "  " };
            let number = if row.before.is_none() {
                String::new()
            } else {
                format!("#{}  ", row.number)
            };
            let suffix = match row.files {
                0 => String::new(),
                1 => " · 1 file".to_owned(),
                n => format!(" · {n} files"),
            };
            let prefix = format!("{marker}{number}");
            let space = width.saturating_sub(prefix.chars().count() + suffix.chars().count());
            let text = format!("{prefix}{}{suffix}", truncate_display(&row.label, space));
            let mut style = if row.available {
                Style::new().fg(theme.text)
            } else {
                theme.muted_style()
            };
            if index == menu.selected {
                style = style.bg(theme.selection_bg).add_modifier(Modifier::BOLD);
            }
            rows.push(Line::styled(text, style));
        }
        if menu.matches.is_empty() {
            rows.push(Line::styled(
                "No matching prompts. Ctrl+U clears.",
                theme.muted_style(),
            ));
        }
        rows.resize(page + 2, Line::default());
        let footer = if let Some(warning) = menu.warning {
            render_text_block(warning, width, Style::new().fg(theme.warning), &[])
        } else {
            let hint = if menu.limited {
                "Newest prompts in this view · up to 200"
            } else {
                "Pick a prompt to edit it in a new chat."
            };
            vec![Line::default(), Line::styled(hint, theme.muted_style())]
        };
        rows.extend(footer.into_iter().take(3));
        rows.push(Line::styled(
            "↑/↓ select   Enter preview   Esc cancel",
            accent,
        ));
    }
    frame.render_widget(Paragraph::new(Text::from(rows)), inner);
}
