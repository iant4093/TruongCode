//! Searchable Copper Tide picker with a persistent favorite marker and a
//! single detail row for the highlighted model.
use super::{
    centered_rect, modal_block, tail_display, truncate_display, visible_window, AppState, Clear,
    Frame, Line, Modifier, Paragraph, Rect, Span, Style, Text, Theme,
};

pub(super) fn fits(area: Rect) -> bool {
    area.width >= 12 && area.height >= 6
}

pub(super) fn render_picker(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: usize,
    theme: &Theme,
) {
    if !fits(area) {
        return;
    }
    let models = state.model_picker_rows();
    let width = area.width.saturating_sub(2).min(92);
    let height = u16::try_from(models.len().max(1))
        .unwrap_or(u16::MAX)
        .saturating_add(5)
        .min(area.height.saturating_sub(2));
    let rect = centered_rect(area, width, height);
    let current = state.displayed_model();
    let block = modal_block(
        format!("switch model · current {current}"),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let height = usize::from(inner.height);
    let query = if state.model_menu.query.is_empty() {
        "Type to filter models or providers".to_owned()
    } else {
        tail_display(&state.model_menu.query, width.saturating_sub(3))
    };
    let mut lines = vec![Line::styled(
        format!("› {query}▌"),
        Style::new().fg(theme.accent),
    )];
    let rows = height.saturating_sub(3).max(1);
    let start = visible_window(selected, models.len(), rows);
    if models.is_empty() {
        lines.push(Line::styled("No matching models", theme.muted_style()));
    }
    for (index, model) in models.iter().enumerate().skip(start).take(rows) {
        let focused = selected == index;
        let active = current == model.id;
        let star = state.favorites.position(model).is_some();
        let name_width = if width >= 55 {
            width - 33
        } else {
            width.saturating_sub(5)
        };
        let mut title = Line::from(vec![
            Span::styled(
                if focused { "▸ " } else { "  " },
                Style::new().fg(theme.accent),
            ),
            Span::styled(
                if star { "★ " } else { "  " },
                Style::new().fg(theme.accent_soft),
            ),
            Span::styled(
                truncate_display(&model.id, name_width),
                Style::new()
                    .fg(if active { theme.success } else { theme.text })
                    .add_modifier(Modifier::BOLD),
            ),
        ]);
        if width >= 55 {
            title.spans.push(Span::raw(
                " ".repeat((name_width + 5).saturating_sub(title.width())),
            ));
            title.spans.push(Span::styled(
                truncate_display(&model.provider, 15),
                theme.muted_style(),
            ));
            if active {
                title
                    .spans
                    .push(Span::styled("  ● current", Style::new().fg(theme.success)));
            } else if state.recent_models.contains(&model.id) && !star {
                title
                    .spans
                    .push(Span::styled("  recent", Style::new().fg(theme.accent_soft)));
            }
        }
        if focused {
            title
                .spans
                .push(Span::raw(" ".repeat(width.saturating_sub(title.width()))));
            title.style = Style::new().bg(theme.selection_bg);
        }
        lines.push(title);
    }
    let focused = models.get(selected);
    let hint = state.model_menu.notice.or_else(|| {
        state
            .model_menu
            .load_failed
            .then_some("Could not read favorites. F5 to retry.")
    });
    let (action, color) = if let Some(warning) = hint {
        (warning, theme.warning)
    } else if focused.is_none() {
        ("Edit the filter to find a model", theme.secondary)
    } else if focused.is_some_and(|model| state.favorites.position(model).is_some()) {
        (
            "Ctrl+A Connect · Ctrl+F Remove favorite · Ctrl+X . / , Cycle favorites",
            theme.secondary,
        )
    } else {
        (
            "Ctrl+A Connect · Ctrl+F Add favorite · Ctrl+X . / , Cycle favorites",
            theme.secondary,
        )
    };
    lines.push(Line::styled(
        truncate_display(action, width),
        Style::new().fg(color),
    ));
    if let Some(model) = focused {
        let mut detail = format!(
            "{} · {} ctx · {} output",
            model.provider, model.context_window, model.max_output
        );
        if model.supports_tools == Some(false) {
            detail.insert_str(0, "Chat only · ");
        }
        if model.input_cost_per_mtok > 0.0 || model.output_cost_per_mtok > 0.0 {
            detail.push_str(&format!(
                " · ${:.2} in / ${:.2} out per 1M tokens",
                model.input_cost_per_mtok, model.output_cost_per_mtok
            ));
        }
        lines.push(Line::styled(
            truncate_display(&detail, width),
            theme.muted_style(),
        ));
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}
