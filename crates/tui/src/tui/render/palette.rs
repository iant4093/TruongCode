//! Search results contain local action labels and shortcuts only. Templates,
//! drafts, and session metadata never appear in the palette.
use super::{
    centered_rect, truncate_display, visible_window, AppState, Clear, Frame, Line, Modifier,
    Paragraph, Rect, Span, Style, Text, Theme,
};
use crate::tui::palette::{Palette, INVALID};

fn layout(area: Rect) -> Rect {
    centered_rect(
        area,
        area.width.saturating_sub(2).min(94),
        area.height.saturating_sub(2).min(20),
    )
}

pub(super) fn page(area: Rect) -> usize {
    usize::from(layout(area).height.saturating_sub(6)).max(1)
}

/// Reserve a cell for the caret, then split the remaining budget around
/// it. At either end the other side can use the whole available width.
fn filter_line(menu: &Palette, width: usize, theme: &Theme) -> Line<'static> {
    let (left, right) = menu.query_sides();
    let prefix = if width >= 4 { "› " } else { "" };
    let room = width.saturating_sub(Span::raw(prefix).width() + 1);
    let before = Span::raw(left).width().min(
        room.div_ceil(2)
            .max(room.saturating_sub(Span::raw(right).width())),
    );
    let style = Style::new().fg(theme.accent_soft);
    Line::from(vec![
        Span::styled(prefix, style),
        Span::styled(near_caret(left, before, true), style),
        // Keep the trailing caret in the same terminal text run as the
        // query. Emphasize it only when separating editable characters.
        Span::styled(
            "▌",
            if right.is_empty() {
                style
            } else {
                Style::new().fg(theme.accent).add_modifier(Modifier::BOLD)
            },
        ),
        Span::styled(near_caret(right, room - before, false), style),
    ])
}

fn near_caret(text: &str, width: usize, before: bool) -> String {
    if width == 0 {
        return String::new();
    }
    let span = Span::raw(text);
    let mut parts = span
        .styled_graphemes(Style::new())
        .map(|g| g.symbol)
        .collect::<Vec<_>>();
    if before {
        parts.reverse();
    }
    let mut remaining = width;
    for index in 0..parts.len() {
        let cells = Span::raw(parts[index]).width();
        if cells + usize::from(index + 1 < parts.len()) > remaining {
            parts.truncate(index);
            parts.push("…");
            break;
        }
        remaining -= cells;
    }
    if before {
        parts.reverse();
    }
    parts.concat()
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &Palette,
    theme: &Theme,
) -> Option<crate::tui::tool_output::TranscriptCommand> {
    let rect = layout(area);
    let count = menu.rows.len();
    let plus = if menu.limited { "+" } else { "" };
    let selected = if count == 0 { 0 } else { menu.selected + 1 };
    let block = super::modal_block(
        format!("Commands · {selected}/{count}{plus} · Ctrl+P"),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    let width = usize::from(inner.width);
    let mut lines = vec![if menu.invalid {
        Line::styled(INVALID, Style::new().fg(theme.warning))
    } else if menu.query.is_empty() {
        Line::styled(
            "› Search commands, settings or a session ID",
            Style::new().fg(theme.accent_soft),
        )
    } else {
        filter_line(menu, width, theme)
    }];
    if count == 0 {
        lines.push(Line::styled(
            "No matches. Ctrl+U clears the filter.",
            theme.muted_style(),
        ));
    }
    let page = page(area);
    let mut visible_command = None;
    let start = visible_window(menu.selected, count, page);
    for (index, row) in menu.rows.iter().enumerate().skip(start).take(page) {
        let selected = index == menu.selected;
        let disabled = row.blocked(state).is_some();
        let marker = if selected { "› " } else { "  " };
        let base = if selected {
            Style::new()
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            theme.base()
        };
        let hint = row.shortcut_hint(state);
        let tail = if width >= 60 && !row.command.is_empty() && row.group != "Custom" {
            format!(" /{}  {}", row.command, hint)
        } else if width >= 36 && !hint.is_empty() {
            format!(" {hint}")
        } else {
            String::new()
        };
        let category = if width >= 70 {
            format!("{:<10}", row.group)
        } else {
            String::new()
        };
        let prefix = format!("{marker}{category}");
        let prefix_width = Span::raw(&prefix).width();
        let tail = truncate_display(&tail, width.saturating_sub(prefix_width + 8));
        let space = width.saturating_sub(prefix_width + Span::raw(&tail).width() + 1);
        let title = truncate_display(row.fitting_title(space), space);
        if selected
            && !disabled
            && !menu.invalid
            && title == row.title
            && lines.len() < usize::from(inner.height)
        {
            visible_command = row.transcript_command();
        }
        let padding = space.saturating_sub(Span::raw(&title).width());
        lines.push(Line::from(vec![
            Span::styled(
                prefix,
                base.fg(if selected { theme.accent } else { theme.muted }),
            ),
            Span::styled(
                title,
                base.fg(if disabled { theme.muted } else { theme.text }),
            ),
            Span::styled(" ".repeat(padding), base),
            Span::styled(
                format!("{tail} "),
                base.fg(if disabled {
                    theme.muted
                } else {
                    theme.secondary
                }),
            ),
        ]));
    }
    if let Some(row) = menu.rows.get(menu.selected) {
        lines.push(Line::default());
        let disabled = row.blocked(state);
        let hint = disabled.map_or_else(|| row.live_hint(state), std::borrow::Cow::Borrowed);
        let color = if disabled.is_some() {
            theme.warning
        } else {
            theme.accent_soft
        };
        lines.extend(
            super::render_text_block(&hint, width, Style::new().fg(color), &[])
                .into_iter()
                .take(2),
        );
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
    visible_command
}
