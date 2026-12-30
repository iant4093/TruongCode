//! Search results contain local action labels and shortcuts only. Templates,
//! drafts, and session metadata never appear in the palette.
use super::{
    centered_rect, truncate_display, visible_window, AppState, Clear, Frame, Line, Modifier,
    Paragraph, Rect, Span, Style, Text, Theme,
};
use crate::tui::palette::{Palette, INVALID, RESULT_LIMIT};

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
    let empty = menu.invalid || menu.query.is_empty();
    let prefix = if width < 4 {
        ""
    } else if empty {
        "◆ "
    } else {
        "› "
    };
    let room = width.saturating_sub(Span::raw(prefix).width() + 1);
    let heading = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    if empty {
        let placeholder = [
            "Search commands, settings or a session ID",
            "Search commands",
            "Search",
        ]
        .into_iter()
        .find(|label| Span::raw(*label).width() <= room)
        .unwrap_or_default();
        return Line::from(vec![
            Span::styled(prefix, heading),
            Span::styled("▌", heading),
            Span::styled(placeholder, Style::new().fg(theme.accent_soft)),
        ]);
    }
    let (left, right) = menu.query_sides();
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
        Span::styled("▌", if right.is_empty() { style } else { heading }),
        Span::styled(near_caret(right, room - before, false), style),
    ])
}

pub(super) fn near_caret(text: &str, width: usize, before: bool) -> String {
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

#[derive(Default)]
pub(super) struct Paint {
    pub(super) history: Option<crate::tui::palette::PromptHistory>,
    pub(super) command: Option<crate::tui::tool_output::TranscriptCommand>,
    pub(super) pointer: Option<Box<crate::tui::app::palette_pointer::Frame>>,
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &Palette,
    theme: &Theme,
) -> Paint {
    let rect = layout(area);
    let count = menu.rows.len();
    let plus = if menu.limited { "+" } else { "" };
    let selected = if count == 0 { 0 } else { menu.selected + 1 };
    let block = super::modal_frame(theme.accent, theme);
    let inner = block.inner(rect);
    let width = usize::from(inner.width);
    let progress = format!("{selected}/{count}{plus}");
    let summary = |progress: &str| format!("Commands · {progress} · Ctrl+P");
    // Reserve the largest counter as a unit. Filtering and wrapping the
    // selection must not move the prompt or send a half shortcut to the border.
    let reserved = Span::raw(summary(&format!("{RESULT_LIMIT}/{RESULT_LIMIT}+"))).width() + 2;
    let inline = width >= reserved + Span::raw("◆ ▌Search commands").width();
    let field = if inline { width - reserved } else { width };
    let mut block = block.title(filter_line(menu, field, theme));
    let label = summary(&progress);
    let info = Style::new().fg(theme.accent).add_modifier(Modifier::BOLD);
    if inline {
        block = block.title(Line::styled(label.clone(), info).right_aligned());
    }
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if inner.width == 0 || inner.height == 0 {
        return Paint::default();
    }
    // Preserve the first result's position, the scroll window and the
    // painted-command checks even across a compact resize.
    let mut lines = vec![if menu.invalid {
        Line::styled(INVALID, Style::new().fg(theme.warning))
    } else if inline {
        Line::default()
    } else {
        let compact = [label, format!("Commands · {progress}"), progress]
            .into_iter()
            .find(|part| Span::raw(part).width() <= width)
            .unwrap_or_default();
        Line::styled(compact, info)
    }];
    if count == 0 {
        lines.push(Line::styled(
            "No matches. Ctrl+U clears the filter.",
            theme.muted_style(),
        ));
    }
    let page = page(area);
    let mut paint = Paint::default();
    let pointer = !menu.invalid && state.view.mouse_capture && state.prompt_available();
    let mut rows = Vec::new();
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
        let complete = title == row.title && lines.len() < usize::from(inner.height);
        if pointer {
            rows.push(complete.then(|| row.clone()));
        }
        if selected && !disabled && !menu.invalid && complete {
            paint.history = row.prompt_history();
            paint.command = row.transcript_command();
            if pointer
                && inline
                && state
                    .palette_pointer
                    .opens_on_click(menu, row, frame.area().as_size())
                && !state.busy
                && state.worker_parent.is_none()
                && menu.pointer_owner(state)
            {
                lines[0] = Line::styled(
                    "Enter or click again to open",
                    Style::new().fg(theme.accent_soft),
                );
            }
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
    if !rows.is_empty() {
        let area = Rect::new(
            inner.x,
            inner.y + 1,
            inner.width,
            inner.height.saturating_sub(1),
        );
        paint.pointer = Some(Box::new(crate::tui::app::palette_pointer::Frame::new(
            frame.area().as_size(),
            state.mini_replay,
            menu,
            area,
            start,
            rows,
        )));
    }
    paint
}
