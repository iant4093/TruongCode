//! Searchable Copper Tide picker with a persistent favorite marker and a
//! highlighted route, release and cost details.
use super::{
    centered_rect, modal_block, modal_frame, tail_display, truncate_display, visible_window,
    AppState, Clear, Frame, Line, Modifier, Paragraph, Rect, Span, Style, Text, Theme,
};
use crate::tui::models::PickerRow;

mod gateway;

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

fn group_fits(label: &str, width: usize) -> bool {
    label.chars().all(crate::tui::find::safe_character) && Span::raw(label).width() + 2 <= width
}

pub(super) fn ready(area: Rect, state: &AppState) -> bool {
    if let Some(menu) = state.model_menu.gateway.as_deref() {
        return menu.current(state) && gateway::fits(area, menu);
    }
    fits(area)
        && state.selected_group().is_none_or(|group| {
            area.height >= 8
                && group_fits(
                    &group.label(),
                    usize::from(picker_width(area, state).0.saturating_sub(2)),
                )
        })
        && (!state.model_menu.revealing || area.height >= 8)
        && state.tab_idle()
        && !state.selection.active()
        && !state.directory_blurred
        && state
            .model_menu
            .effort
            .as_deref()
            .is_none_or(|menu| menu.current(state) && effort_area(area, menu).is_some())
}

fn staged_warning(
    state: &AppState,
    model: &opencode_core::model::ModelSpec,
    width: usize,
    theme: &Theme,
) -> Option<Line<'static>> {
    let (full, short, tiny) = state.draft_model_warning(model)?;
    let hint = [full.as_str(), short, tiny, "Files!"]
        .into_iter()
        .find(|label| Span::raw(*label).width() <= width)?;
    Some(Line::styled(
        hint.to_owned(),
        Style::new().fg(theme.warning),
    ))
}

// Omitted media flags mean unknown support. Keep format qualifiers
// intact on narrow screens instead of promising generic image support.
fn input_facts(
    model: &opencode_core::model::ModelSpec,
    width: usize,
    show_filters: bool,
    theme: &Theme,
) -> Line<'static> {
    use opencode_core::{ImageInput, PdfInput, RecordingInput};
    let mut line = String::new();
    let mut add = |fact: &str| {
        let sep = if line.is_empty() { "" } else { " · " };
        if Span::raw(&line).width() + Span::raw(sep).width() + Span::raw(fact).width() <= width {
            line.push_str(sep);
            line.push_str(fact);
        }
    };
    if let Some(input) = &model.input_media {
        if let Some(kind) = input.pdf {
            match kind {
                PdfInput::Native => add("Native PDF"),
                PdfInput::Parsed => add("Parsed PDF"),
                PdfInput::Gateway => add("PDF via gateway"),
                PdfInput::Unsupported => {}
            }
        }
        if let Some(formats) = input.images.as_ref().filter(|set| !set.is_empty()) {
            let formats = formats
                .iter()
                .map(|format| match format {
                    ImageInput::Png => "PNG",
                    ImageInput::Jpeg => "JPEG",
                    ImageInput::Gif => "GIF",
                    ImageInput::Webp => "WebP",
                })
                .collect::<Vec<_>>()
                .join("/");
            add(&formats);
        }
        if let Some(recordings) = input.recordings {
            add(match recordings {
                RecordingInput::Audio => "Audio except FLAC",
                RecordingInput::AudioVideo => "Audio and video",
            });
        }
    }
    if show_filters {
        add("Filters  is:image  is:pdf  is:audio  is:video  is:free");
    }
    Line::styled(line, theme.muted_style())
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
    let width = usize::from(rect.width.saturating_sub(2));
    let mut lines = vec![
        Line::styled(
            format!(" {}", menu.model.id),
            Style::new().fg(theme.text).add_modifier(Modifier::BOLD),
        ),
        Line::styled(format!(" {}", menu.model.provider), theme.muted_style()),
        staged_warning(state, &menu.model, width, theme)
            .unwrap_or_else(|| input_facts(&menu.model, width, false, theme)),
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
    if let Some(key) = state
        .keymap
        .modal_hint(crate::tui::keymap::Action::ModelConnect)
    {
        add(&format!("{key} Connect"));
    }
    let [next, previous] = state.favorite_cycle_keys();
    match (next, previous) {
        (Some(next), Some(prev)) => add(&format!("Chat ★ {next} next / {prev} prev")),
        (Some(next), None) => add(&format!("In chat {next} next favorite")),
        (None, Some(prev)) => add(&format!("In chat {prev} previous favorite")),
        _ => {}
    }
    text
}

fn picker_width(area: Rect, state: &AppState) -> (u16, bool) {
    let releases = state
        .catalog_models
        .iter()
        .any(|model| model.retired_replacement.is_none() && model.release.is_some());
    let width = area
        .width
        .saturating_sub(2)
        .min(if releases { 106 } else { 92 });
    (width, releases)
}

// The same complete label controls paint and activation. A shortened
// route would make two similarly named models indistinguishable.
pub(super) fn named_label(area: Rect, state: &AppState) -> Option<String> {
    let level = state.model_menu.requested_effort()?;
    if state.model_menu.effort.is_some() || area.height < 7 {
        return None;
    }
    let model = state.selected_model()?;
    let label = format!(
        "Enter Apply {}/{} · {}",
        model.provider,
        model.id,
        level.label()
    );
    let room = usize::from(picker_width(area, state).0.saturating_sub(2));
    (label.chars().all(crate::tui::find::safe_character) && Span::raw(&label).width() <= room)
        .then_some(label)
}

struct Layout {
    rect: Rect,
    name_width: usize,
    releases: bool,
    show_route: bool,
    show_release: bool,
    show_effort: bool,
    separate_rates: bool,
    show_inputs: bool,
    start: usize,
    rows: usize,
}

fn layout(
    area: Rect,
    state: &AppState,
    selected: usize,
    models: &[PickerRow<&opencode_core::model::ModelSpec>],
) -> Layout {
    let (width, releases) = picker_width(area, state);
    let name_width = route_width(usize::from(width.saturating_sub(2)));
    // Reserve a stable amount of space as the highlight moves. Keep a
    // model row, the controls and context/cost hints on every resize.
    let show_release = releases && area.height >= 9;
    let show_route = show_release
        && area.height >= 10
        && models
            .iter()
            .filter_map(PickerRow::model)
            .any(|model| Span::raw(&model.id).width() > name_width);
    let show_effort =
        state.model_menu.requested_effort().is_some() && models.get(selected).is_some();
    let extra = u16::from(show_release) + u16::from(show_route) + u16::from(show_effort);
    // Allow one complete price line on smaller terminals. Never present
    // a prefix of a number as the quoted rate.
    let separate_rates = width < 90 && area.height >= 9 + extra;
    let extra = extra + u16::from(separate_rates);
    let show_inputs = area.height >= 9 + extra
        && state.catalog_models.iter().any(|model| {
            model.retired_replacement.is_none()
                && (model.input_media.is_some() || state.free_model(model))
        });
    let extra = extra + u16::from(show_inputs);
    let height = u16::try_from(models.len().max(1))
        .unwrap_or(u16::MAX)
        .saturating_add(5 + extra)
        .min(area.height.saturating_sub(2));
    let rect = centered_rect(area, width, height);

    let height = usize::from(rect.height.saturating_sub(2));
    let rows = height.saturating_sub(3 + usize::from(extra)).max(1);
    let start = visible_window(selected, models.len(), rows);
    Layout {
        rect,
        name_width,
        releases,
        show_route,
        show_release,
        show_effort,
        separate_rates,
        show_inputs,
        start,
        rows,
    }
}

fn switch_label(model: &opencode_core::model::ModelSpec, width: usize) -> Option<String> {
    let label = format!("Enter Switch {}/{}", model.provider, model.id);
    (label.chars().all(crate::tui::find::safe_character) && Span::raw(&label).width() <= width)
        .then_some(label)
}

use crate::tui::app::model_pointer::Frame as PointerFrame;

// Use the same window, extra rows and border geometry as the painter.
// Neither the query nor the hints, title or cost rows are clickable.
pub(super) fn pointer_frame(
    area: Rect,
    screen: ratatui::layout::Size,
    state: &AppState,
) -> Option<PointerFrame> {
    if !state.view.mouse_capture {
        return None;
    }
    if let Some(menu) = state.model_menu.effort.as_deref() {
        let rect = effort_area(area, menu)?;
        let bounds = Rect::new(
            rect.x + 1,
            rect.y + 4,
            rect.width.saturating_sub(2),
            menu.choices.len().try_into().ok()?,
        );
        return PointerFrame::new(state, screen, bounds, 0, Vec::new(), true);
    }
    let super::Overlay::Model { selected } = state.overlay else {
        return None;
    };
    let models = state.model_picker_entries();
    let focused = models.get(selected)?;
    let menu = layout(area, state, selected, &models);
    let width = menu.rect.width.saturating_sub(2);
    let y = menu.rect.y + 2 + u16::from(menu.show_effort);
    let limit = menu.rect.bottom().saturating_sub(1);
    let count = menu.rows.min(usize::from(limit.saturating_sub(y)));
    let shown = models
        .iter()
        .skip(menu.start)
        .take(count)
        .map(PickerRow::snapshot)
        .collect::<Vec<_>>();
    if shown.is_empty() {
        return None;
    }
    let bounds = Rect::new(menu.rect.x + 1, y, width, shown.len().try_into().ok()?);
    let complete = if menu.show_effort {
        named_label(area, state).is_some()
    } else {
        bounds.bottom() < limit
            && match focused {
                PickerRow::Model(model) => switch_label(model, usize::from(width)).is_some(),
                PickerRow::More(group) => group_fits(&group.label(), usize::from(width)),
            }
    };
    PointerFrame::new(state, screen, bounds, menu.start, shown, complete)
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
    if let Some(menu) = state.model_menu.gateway.as_deref() {
        gateway::draw(frame, area, menu, state, theme);
        return;
    }
    if let Some(menu) = state.model_menu.effort.as_deref() {
        draw_effort(frame, area, state, menu, theme);
        return;
    }
    let models = state.model_picker_entries();
    let Layout {
        rect,
        name_width,
        releases,
        show_route,
        show_release,
        show_effort,
        separate_rates,
        show_inputs,
        start,
        rows,
    } = layout(area, state, selected, &models);
    let current = state.displayed_model();
    let mut block = modal_frame(theme.accent, theme);
    if let Some(crossterm::event::KeyCode::F(n)) =
        state.gateway_shortcut().filter(|_| rect.width >= 31)
    {
        block = block.title_bottom(
            Line::styled(
                format!(" F{n} Find gateway models "),
                Style::new().fg(theme.accent_soft),
            )
            .right_aligned(),
        );
    }
    let inner = block.inner(rect);
    let width = usize::from(inner.width);
    let title = format!("switch model · current {current}");
    let prefix = format!("◆ {title}   ");
    let inline = Span::raw(&prefix).width() + Span::raw("▌Search models").width() <= width;
    let prefix = if inline { prefix } else { "◆ ".to_owned() };
    let room = width.saturating_sub(Span::raw(&prefix).width());
    let field = if state.model_menu.query.is_empty() {
        truncate_display("▌Search models", room)
    } else {
        let query =
            super::palette::near_caret(&state.model_menu.query, room.saturating_sub(3), true);
        format!("› {query}▌")
    };
    let block = block.title(Line::from(vec![
        Span::styled(
            prefix,
            Style::new().fg(theme.accent).add_modifier(Modifier::BOLD),
        ),
        Span::styled(field, Style::new().fg(theme.accent_soft)),
    ]));
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let hint = if !inline {
        truncate_display(&title, width)
    } else if state.model_menu.query.is_empty() {
        let mut prompt = if releases {
            "Type to filter by model, provider, family or date".to_owned()
        } else {
            "Type to filter models or providers".to_owned()
        };
        let tip = " · Add an effort like high";
        if prompt.len() + tip.len() + 3 <= width
            && models.iter().filter_map(PickerRow::model).any(|row| {
                row.reasoning_efforts()
                    .contains(&opencode_core::ReasoningEffort::High)
            })
        {
            prompt.push_str(tip);
        }
        prompt
    } else {
        match models.len() {
            1 => "1 match".to_owned(),
            n => format!("{n} matches"),
        }
    };
    let focused = models.get(selected).and_then(PickerRow::model);
    let mut lines = vec![focused
        .and_then(|model| staged_warning(state, model, width, theme))
        .unwrap_or_else(|| Line::styled(hint, theme.muted_style()))];
    if let Some(warning) = state.model_menu.search_warning() {
        lines.push(Line::styled(
            truncate_display(warning, width),
            Style::new().fg(theme.warning),
        ));
    } else if models.is_empty() {
        let message = if state.model_menu.requested_effort().is_some() {
            "No matching models support that effort"
        } else {
            "No matching models"
        };
        lines.push(Line::styled(message, theme.muted_style()));
    } else if show_effort {
        if let Some(label) = named_label(area, state) {
            lines.push(Line::styled(label, Style::new().fg(theme.accent_soft)));
        } else {
            lines.push(Line::styled(
                "Enlarge for model and effort · → Adjust",
                Style::new().fg(theme.warning),
            ));
        }
    }
    for (index, row) in models.iter().enumerate().skip(start).take(rows) {
        let focused = selected == index;
        let model = match row {
            PickerRow::Model(model) => *model,
            PickerRow::More(group) => {
                let prefix = if focused { "▸ " } else { "  " };
                let label = truncate_display(&group.label(), width.saturating_sub(2));
                let mut line = Line::styled(
                    format!("{prefix}{label}"),
                    Style::new().fg(theme.accent_soft),
                );
                if focused {
                    line.spans
                        .push(Span::raw(" ".repeat(width.saturating_sub(line.width()))));
                    line.style = Style::new().bg(theme.selection_bg);
                }
                lines.push(line);
                continue;
            }
        };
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
    let hint = state.model_menu.notice.or_else(|| {
        state
            .model_menu
            .load_failed
            .then_some("Could not read favorites. F5 to retry.")
    });
    let (action, color) = if let Some(PickerRow::More(group)) = models.get(selected) {
        if !group_fits(&group.label(), width) || area.height < 8 {
            ("Enlarge for provider".to_owned(), theme.warning)
        } else {
            let key = state
                .picker_submit_hint()
                .unwrap_or_else(|| "Click".to_owned());
            let full = format!("{key} Show older models");
            let mut action = if full.len() <= width {
                full
            } else {
                format!("{key} Expand")
            };
            let extra = " · or click again";
            if state.model_menu.pointer.can_click_again()
                && action.len() + Span::raw(extra).width() <= width
            {
                action.push_str(extra);
            }
            (action, theme.accent_soft)
        }
    } else if state.model_menu.pointer.reviewing() && !show_effort {
        match focused.and_then(|model| switch_label(model, width)) {
            Some(mut label) => {
                let extra = " · or click again";
                if state.model_menu.pointer.can_click_again()
                    && Span::raw(&label).width() + Span::raw(extra).width() <= width
                {
                    label.push_str(extra);
                }
                (label, theme.accent_soft)
            }
            None => (
                "Enlarge for full model · Esc Cancel".to_owned(),
                theme.warning,
            ),
        }
    } else if let Some(warning) = hint {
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
    } else if state.model_menu.requested_effort().is_some() {
        ("Edit the model or effort".to_owned(), theme.secondary)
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
        if show_inputs {
            lines.push(input_facts(model, width, true, theme));
        }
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
        let rates = if state.free_model(model) {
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
