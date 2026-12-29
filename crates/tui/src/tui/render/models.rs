//! Searchable Copper Tide picker with a persistent favorite marker and a
//! highlighted route, release and cost details.
use super::{
    centered_rect, modal_block, tail_display, truncate_display, visible_window, AppState, Clear,
    Frame, Line, Modifier, Paragraph, Rect, Span, Style, Text, Theme,
};

pub(super) fn fits(area: Rect) -> bool {
    area.width >= 12 && area.height >= 6
}

/// A release name is a label, never a route. Keep the exact ID ahead
/// of the optional suffix, even when two catalog entries share a name.
pub(super) fn status_identity(state: &AppState, sep: &str, room: usize) -> Option<String> {
    if room < 4 {
        return None;
    }
    let effective = state.displayed_model();
    let mut routes = state
        .catalog_models
        .iter()
        .filter(|model| model.id == effective);
    let model = routes.next()?;
    if model.retired_replacement.is_some() || routes.next().is_some() {
        return None;
    }
    let release = &model.release.as_ref()?.name;
    let provider = crate::runtime::provider_name(&model.provider);
    let label = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s == s.trim()
            && s.chars()
                .all(|c| c.is_alphanumeric() || " -_.+()".contains(c))
    };
    if !label(provider) || !label(release) {
        return None;
    }
    let provider = format!("{sep}{provider}");
    if release != effective {
        let name = format!("{sep}{release}");
        let both = format!("{name}{provider}");
        if Span::raw(&both).width() <= room {
            return Some(both);
        }
        if Span::raw(&name).width() <= room {
            return Some(name);
        }
    }
    (Span::raw(&provider).width() <= room).then_some(provider)
}

fn route_width(width: usize) -> usize {
    if width >= 55 {
        width - 33
    } else {
        width.saturating_sub(5)
    }
}

// Leave the date intact when shortening a long display name. On tight
// layouts prefer the name itself over a fragment of a date or family.
fn release_text(release: &opencode_core::model::ModelRelease, width: usize) -> String {
    if width < 19 {
        return truncate_display(&release.name, width);
    }
    let budget = width.saturating_sub(13);
    let mut label = truncate_display(&release.name, budget);
    if let Some(family) = release.family.as_ref() {
        let both = format!("{label} · {family}");
        if Span::raw(&both).width() <= budget {
            label = both;
        }
    }
    format!("{label} · {}", release.released)
}

use crate::tui::models::ModelEffort;

fn effort_area(area: Rect, menu: &ModelEffort) -> Option<Rect> {
    let label_width = Span::raw(&menu.model.id)
        .width()
        .max(Span::raw(&menu.model.provider).width());
    let width = label_width.max(36).checked_add(4)?.try_into().ok()?;
    let height = (menu.choices.len() + 6).try_into().ok()?;
    if width > area.width
        || height > area.height
        || menu
            .model
            .id
            .chars()
            .chain(menu.model.provider.chars())
            .any(|ch| !crate::tui::find::safe_character(ch))
    {
        return None;
    }
    Some(centered_rect(area, width, height))
}

pub(super) fn ready(area: Rect, state: &AppState) -> bool {
    fits(area)
        && state.tab_idle()
        && !state.selection.active()
        && !state.directory_blurred
        && state
            .model_menu
            .effort
            .as_deref()
            .is_none_or(|menu| menu.current(state) && effort_area(area, menu).is_some())
}

fn draw_effort(frame: &mut Frame, area: Rect, state: &AppState, menu: &ModelEffort, theme: &Theme) {
    let Some(rect) = effort_area(area, menu).filter(|_| menu.current(state)) else {
        let warning = if menu.current(state) {
            "Enlarge for effort · Esc Back"
        } else {
            "Model changed · Esc Back"
        };
        let rect = centered_rect(area, 40, 3);
        frame.render_widget(Clear, rect);
        frame.render_widget(
            Paragraph::new(warning)
                .style(Style::new().fg(theme.warning))
                .block(modal_block(
                    "Reasoning effort".to_owned(),
                    theme.warning,
                    theme,
                )),
            rect,
        );
        return;
    };
    let mut lines = vec![
        Line::styled(
            format!(" {}", menu.model.id),
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Line::styled(format!(" {}", menu.model.provider), theme.muted_style()),
        Line::default(),
    ];
    for (index, choice) in menu.choices.iter().enumerate() {
        let selected = index == menu.selected;
        let active =
            state.displayed_model() == menu.model.id && state.model_menu.current_effort == *choice;
        let label = choice.map_or("Default", opencode_core::ReasoningEffort::label);
        let style = if selected {
            theme.base().bg(theme.selection_bg)
        } else {
            theme.base()
        };
        lines.push(Line::from(vec![
            Span::styled(if selected { " ▸ " } else { "   " }, style.fg(theme.accent)),
            Span::styled(label, style),
            Span::styled(
                if active { "   current" } else { "" },
                style.fg(theme.success),
            ),
        ]));
    }
    lines.push(Line::styled(
        " Enter Apply model and effort · ← Back",
        theme.muted_style(),
    ));
    let block = modal_block("Reasoning effort".to_owned(), theme.accent, theme);
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(block), rect);
}

// Keep each shortcut and its meaning together. Model cycling is a
// prompt command, so label the context even when it shares a picker key.
fn picker_controls(
    state: &AppState,
    model: &opencode_core::model::ModelSpec,
    width: usize,
) -> String {
    let mut text = String::new();
    let mut add = |item: &str| {
        let sep = if text.is_empty() { "" } else { " · " };
        if Span::raw(&text).width() + Span::raw(sep).width() + Span::raw(item).width() <= width {
            text.push_str(sep);
            text.push_str(item);
        }
    };
    if let Some(key) = state.keymap.model_favorite_hint() {
        let favorite = state.favorites.position(model).is_some();
        let action = if favorite {
            "Remove favorite"
        } else {
            "Add favorite"
        };
        let hint = format!("{key} {action}");
        if Span::raw(&hint).width() <= width {
            add(&hint);
        } else {
            add(&format!("{key} {}★", if favorite { "-" } else { "+" }));
        }
    }
    if !model.reasoning_efforts().is_empty() {
        add("→ Effort");
    }
    add("Ctrl+A Connect");
    let [next, previous] = state.favorite_cycle_keys();
    match (next, previous) {
        (Some(next), Some(prev)) => add(&format!("Chat ★ {next} next / {prev} prev")),
        (Some(next), None) => add(&format!("In chat {next} next favorite")),
        (None, Some(prev)) => add(&format!("In chat {prev} previous favorite")),
        _ => {}
    }
    text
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
    if let Some(menu) = state.model_menu.effort.as_deref() {
        draw_effort(frame, area, state, menu, theme);
        return;
    }
    let models = state.model_picker_rows();
    let releases = state
        .catalog_models
        .iter()
        .any(|model| model.retired_replacement.is_none() && model.release.is_some());
    let width = area
        .width
        .saturating_sub(2)
        .min(if releases { 106 } else { 92 });
    let name_width = route_width(usize::from(width.saturating_sub(2)));
    // Reserve a stable amount of space as the highlight moves. Keep a
    // model row, the controls and context/cost hints on every resize.
    let show_release = releases && area.height >= 9;
    let show_route = show_release
        && area.height >= 10
        && models
            .iter()
            .any(|model| Span::raw(&model.id).width() > name_width);
    let extra = u16::from(show_release) + u16::from(show_route);
    // Allow one complete price line on smaller terminals. Never present
    // a prefix of a number as the quoted rate.
    let separate_rates = width < 90 && area.height >= 9 + extra;
    let extra = extra + u16::from(separate_rates);
    let height = u16::try_from(models.len().max(1))
        .unwrap_or(u16::MAX)
        .saturating_add(5 + extra)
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
        if releases {
            "Type to filter by model, provider, family or date".to_owned()
        } else {
            "Type to filter models or providers".to_owned()
        }
    } else {
        tail_display(&state.model_menu.query, width.saturating_sub(3))
    };
    let mut lines = vec![Line::styled(
        format!("› {query}▌"),
        Style::new().fg(theme.accent),
    )];
    let rows = height.saturating_sub(3 + usize::from(extra)).max(1);
    let start = visible_window(selected, models.len(), rows);
    if models.is_empty() {
        lines.push(Line::styled("No matching models", theme.muted_style()));
    }
    for (index, model) in models.iter().enumerate().skip(start).take(rows) {
        let focused = selected == index;
        let active = current == model.id;
        let star = state.favorites.position(model).is_some();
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
        // Never shorten an exact route to make room for a friendly label.
        if let Some(release) = &model.release {
            let room = (name_width + 4).saturating_sub(title.width());
            if release.name != model.id && room >= 8 {
                title.spans.push(Span::styled(
                    format!(" · {}", truncate_display(&release.name, room - 3)),
                    theme.muted_style(),
                ));
            }
        }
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
        (warning.to_owned(), theme.warning)
    } else if state.model_menu.show_favorite_tip {
        let detail = match state.keymap.model_favorite_hint() {
            Some(key) => format!("Press {key} to add one."),
            None => "Set a favorite shortcut in /settings keys.".to_owned(),
        };
        let mut warning = "No available favorites.".to_owned();
        if Span::raw(&detail).width() + warning.len() < width {
            warning.push(' ');
            warning.push_str(&detail);
        }
        (warning, theme.warning)
    } else if let Some(row) = focused {
        (picker_controls(state, row, width), theme.secondary)
    } else {
        (
            "Edit the filter to find a model".to_owned(),
            theme.secondary,
        )
    };
    lines.push(Line::styled(
        truncate_display(&action, width),
        Style::new().fg(color),
    ));
    if let Some(model) = focused {
        if show_route && Span::raw(&model.id).width() > name_width {
            // The list shows the route prefix. Preserve its suffix here
            // too when an unusually long ID cannot fit even a whole line.
            lines.push(Line::styled(
                tail_display(&model.id, width),
                Style::new().fg(theme.text),
            ));
        }
        if show_release {
            if let Some(release) = &model.release {
                lines.push(Line::styled(
                    release_text(release, width),
                    Style::new().fg(theme.accent_soft),
                ));
            }
        }
        let input = model.input_cost_per_mtok;
        let output = model.output_cost_per_mtok;
        let rates = if input == 0.0
            && output == 0.0
            && state.usage.free_routes.get(&model.id) == Some(&model.provider)
        {
            "Free".to_owned()
        } else if ![input, output].iter().all(|v| v.is_finite() && *v >= 0.0)
            || (input == 0.0 && output == 0.0)
        {
            "Pricing unavailable".to_owned()
        } else {
            let input = crate::runtime::catalog_rate(input);
            let output = crate::runtime::catalog_rate(output);
            let long = format!("${input} in / ${output} out per 1M tokens");
            let short = format!("${input} in / ${output} out per 1M");
            if long.len() <= width {
                long
            } else if short.len() <= width {
                short
            } else {
                "Widen for prices".to_owned()
            }
        };
        let budget = width.saturating_sub(rates.len() + 3);
        let available = if separate_rates || budget < 12 {
            width
        } else {
            budget
        };
        let label = if model.supports_tools == Some(false) {
            "Chat only · "
        } else {
            ""
        };
        let mut detail = if model.max_input.is_some() {
            let context = model.context_window;
            let input = model.input_window();
            let output = model.max_output;
            // Drop complete fields as the terminal shrinks. Never show a
            // clipped numeric bound that could look like a smaller limit.
            [
                format!(
                    "{label}{} · {context} ctx · {input} input · {output} output",
                    model.provider
                ),
                format!("{label}{context} ctx · {input} in · {output} out"),
                format!("{label}{input} in · {output} out"),
                format!("{label}{input} in"),
            ]
            .into_iter()
            .find(|text| Span::raw(text.as_str()).width() <= available)
            .unwrap_or_else(|| format!("{label}Widen for limits"))
        } else {
            format!(
                "{label}{} · {} ctx · {} output",
                model.provider, model.context_window, model.max_output
            )
        };
        if separate_rates {
            lines.push(Line::styled(
                truncate_display(&detail, width),
                theme.muted_style(),
            ));
            lines.push(Line::styled(
                truncate_display(&rates, width),
                theme.muted_style(),
            ));
        } else {
            if budget >= 12 {
                detail = truncate_display(&detail, budget);
                detail.push_str(" · ");
                detail.push_str(&rates);
            }
            lines.push(Line::styled(
                truncate_display(&detail, width),
                theme.muted_style(),
            ));
        }
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}
