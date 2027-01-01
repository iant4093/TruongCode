//! Search results and reset review share one layout with the confirmation gate.
use super::{
    centered_rect, modal_block, render_text_block, tail_display, truncate_display, visible_window,
    Clear, Frame, Line, Paragraph, Rect, Span, Style, Theme,
};
use crate::tui::display::{
    settings::{Labels, Menu},
    Setting, TranscriptDisplay,
};

pub(super) fn row(
    option: Setting,
    active: bool,
    view: TranscriptDisplay,
    labels: &Labels,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let value = view.value(option);
    let room = width.saturating_sub(value.len() + 4);
    let left = truncate_display(option.fitting_label(labels.get(option), room), room);
    let gap = width.saturating_sub(Span::raw(&left).width() + value.len() + 3);
    let marker = if active { "› " } else { "  " };
    let style = if active {
        Style::new().fg(theme.text).bg(theme.selection_bg)
    } else {
        theme.base()
    };
    Line::from(vec![
        Span::styled(marker, style.fg(theme.accent)),
        Span::styled(left, style),
        Span::styled(" ".repeat(gap), style),
        Span::styled(
            format!("{value} "),
            style.fg(if active {
                theme.accent
            } else {
                theme.secondary
            }),
        ),
    ])
}

fn width(area: Rect) -> usize {
    usize::from(area.width.saturating_sub(4).clamp(1, 66))
}

// modal_block reserves two cells for its diamond and space. Move the
// entire field, including the caret, below the title if it would be clipped.
fn heading(area: Rect, menu: &Menu) -> (String, Option<String>) {
    if menu.shortcuts.is_some() {
        return ("Keyboard shortcuts".into(), None);
    }
    if menu.review.is_some() {
        return ("Reset one setting".into(), None);
    }
    let width = width(area);
    let count = menu.matches.len();
    let mut title = if menu.themes.is_some() {
        "Search themes".to_owned()
    } else if count == 1 {
        "Search settings · 1 match".to_owned()
    } else {
        format!("Search settings · {count} matches")
    };
    let field = format!(
        "Find › {}▏",
        tail_display(&menu.query, width.saturating_sub(8))
    );
    let inline = format!("{title} · {field}");
    if Span::raw(&inline).width() + 2 <= width {
        return (inline, None);
    }
    if menu.themes.is_none() && Span::raw(&title).width() + 2 > width {
        title = format!("Search settings · {count}");
    }
    (title, Some(field))
}

fn content(
    area: Rect,
    menu: &Menu,
    view: TranscriptDisplay,
    theme: &Theme,
    field: Option<String>,
) -> Vec<Line<'static>> {
    let width = width(area);
    if let Some(editor) = menu.shortcuts.as_deref() {
        return super::keymap::content(editor, area, width, theme);
    }
    let accent = Style::new().fg(theme.accent);
    if let Some((setting, before)) = menu.review {
        if before != view {
            return vec![Line::raw("Setting changed · Esc Back")];
        }
        let label = setting.fitting_label(menu.labels.get(setting), width);
        let mut lines = render_text_block(label, width, accent, &[]);
        let current = before.value(setting);
        let default = TranscriptDisplay::default().value(setting);
        lines.push(Line::raw(format!("Current · {current}")));
        lines.push(Line::raw(format!("Default · {default}")));
        lines.push(Line::default());
        lines.extend(render_text_block(
            menu.labels.hint(setting, view),
            width,
            theme.muted_style(),
            &[],
        ));
        lines.push(Line::default());
        lines.extend(render_text_block(
            if current == default {
                "Already at default · Enter Back"
            } else {
                "Enter Reset this setting · Esc Cancel"
            },
            width,
            accent,
            &[],
        ));
        return lines;
    }
    let mut lines = Vec::new();
    if let Some(field) = field {
        lines.push(Line::styled(field, accent));
    }
    if menu.invalid {
        lines.extend(render_text_block(
            "Use one line of up to 96 characters. Edit the search or press Ctrl+U.",
            width,
            Style::new().fg(theme.warning),
            &[],
        ));
        return lines;
    }
    if let Some(choices) = menu.themes {
        use crate::tui::theme::ColorMode;
        if menu.matches.is_empty() {
            lines.extend(render_text_block(
                "No matching themes. Ctrl+U clears the search.",
                width,
                theme.muted_style(),
                &[],
            ));
            return lines;
        }
        for (index, &item) in menu.matches.iter().enumerate() {
            let Some(&mode) = ColorMode::THEMES.get(item) else {
                continue;
            };
            let selected = index == menu.selected;
            let marker = if selected { "› " } else { "  " };
            let style = if selected {
                theme.base().bg(theme.selection_bg)
            } else {
                theme.base()
            };
            let saved = if mode == view.colors {
                "  · saved"
            } else {
                ""
            };
            lines.push(Line::from(vec![
                Span::styled(marker, style.fg(theme.accent)),
                Span::styled(mode.label(), style),
                Span::styled(saved, style.fg(theme.secondary)),
            ]));
        }
        let hint = if let Some(mode) = choices.launch {
            format!(
                "Launch override · {} stays active until you quit.",
                mode.label()
            )
        } else if menu.theme_choice() == Some(ColorMode::Auto) {
            format!(
                "Auto follows NO_COLOR and COLORFGBG · {}",
                choices.automatic.label()
            )
        } else if menu.theme_choice() == Some(ColorMode::System) {
            "Preview · Uses your terminal colors. Enter saves. Esc cancels.".to_owned()
        } else {
            "Preview · Enter saves this theme. Esc cancels.".to_owned()
        };
        lines.push(Line::default());
        lines.extend(render_text_block(&hint, width, theme.muted_style(), &[]));
        return lines;
    }
    let Some(choice) = menu.choice() else {
        lines.extend(render_text_block(
            "No matching settings. Ctrl+U clears the search.",
            width,
            theme.muted_style(),
            &[],
        ));
        return lines;
    };
    let details = render_text_block(
        menu.labels.hint(choice, view),
        width,
        theme.muted_style(),
        &[],
    );
    let rows = usize::from(area.height)
        .saturating_sub(details.len() + lines.len() + 6)
        .clamp(1, 12);
    let start = visible_window(menu.selected, menu.matches.len(), rows);
    for (i, &index) in menu.matches.iter().enumerate().skip(start).take(rows) {
        if let Some(&option) = Setting::ALL.get(index) {
            lines.push(row(
                option,
                i == menu.selected,
                view,
                &menu.labels,
                width,
                theme,
            ));
        }
    }
    lines.push(Line::default());
    lines.push(Line::styled(
        format!("Default · {}", TranscriptDisplay::default().value(choice)),
        accent,
    ));
    lines.extend(details);
    lines
}

fn full(area: Rect, lines: &[Line<'_>]) -> bool {
    area.width >= 32
        && lines.len() + 4 <= usize::from(area.height)
        && lines
            .iter()
            .all(|line| line.width() <= usize::from(area.width.saturating_sub(4).min(66)))
}

pub(super) fn fits(area: Rect, menu: &Menu, view: TranscriptDisplay) -> bool {
    let (_, field) = heading(area, menu);
    full(area, &content(area, menu, view, &Theme::default(), field))
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    menu: &Menu,
    view: TranscriptDisplay,
    theme: &Theme,
) {
    let (title, field) = heading(area, menu);
    let mut lines = content(area, menu, view, theme, field);
    if !full(area, &lines) {
        lines = vec![Line::raw("Enlarge window · Esc Back")];
    }
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(68),
        (lines.len() as u16 + 2).min(area.height),
    );
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
}
