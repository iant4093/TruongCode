//! A right-hand column inside the transcript only. The main viewport
//! keeps responsibility for wrapping, tool selection and the real scrollbar.
use super::{AppState, Frame, Rect, Theme};
use crate::tui::{
    markdown::{wrap_line, WrapMode},
    sidebar::{Action, Folds, Overview, Panel, Picker, Setup, TaskCounts},
};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph},
};

const WIDTH: u16 = 42;
const MIN_HEIGHT: u16 = 14;

pub(super) fn can_dock(area: Rect, state: &AppState) -> bool {
    area.width > 120
        && area.height >= MIN_HEIGHT
        && state.session_id.is_some()
        && state.worker_parent.is_none()
        && state.mini_replay.is_none()
}

pub(super) fn content_width(area: Rect, state: &AppState) -> u16 {
    if state.view.sidebar && can_dock(area, state) {
        area.width - WIDTH
    } else {
        area.width
    }
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> (Rect, Option<Box<Panel>>) {
    let width = content_width(area, state);
    if width == area.width {
        return (area, None);
    }
    let panel = Rect::new(area.right() - WIDTH, area.y, WIDTH, area.height);
    let style = Style::new().fg(theme.text).bg(theme.surface);
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(style.fg(theme.border))
        .padding(Padding::horizontal(2));
    let mut controls = Panel::new(state, block.inner(panel), frame.area().as_size());
    frame.render_widget(
        Paragraph::new(rows(
            state,
            theme,
            style,
            state.sidebar_folds(),
            controls.as_deref_mut(),
        ))
        .style(style)
        .block(block),
        panel,
    );
    (Rect { width, ..area }, controls)
}

// The folded heading is a single pointer target. Keep even a very
// large catalog within the 37 available cells, leaving the exact totals
// in the read-only inspector.
fn connections(status: &crate::tui::sidebar::McpOverview, folded: bool) -> String {
    let count = |n: usize| {
        if n > 99 {
            "99+".to_owned()
        } else {
            n.to_string()
        }
    };
    let active = count(status.connected);
    let total = count(status.configured);
    let mut label = if folded {
        format!("{active}/{total}")
    } else {
        format!("{active} of {total} connected")
    };
    if status.issues != 0 {
        let issues = count(status.issues);
        let noun = if status.issues == 1 {
            "issue"
        } else {
            "issues"
        };
        label.push_str(&format!(" · {issues} {noun}"));
    } else if folded {
        label.push_str(" connected");
    }
    label
}

// The four cells of the status marker leave 33 cells for a label.
// Use the same grapheme boundaries as the transcript. Never reflow into
// the separate MCP controls. Larger lists remain available under View tasks.
fn task_line(task: &opencode_core::todo::TodoItem, theme: &Theme, style: Style) -> Line<'static> {
    use super::TodoStatus;
    let (marker, color) = match task.status {
        TodoStatus::InProgress => ("[>]", theme.warning),
        TodoStatus::Completed => ("[x]", theme.success),
        TodoStatus::Pending => ("[ ]", theme.text),
        TodoStatus::Cancelled => ("[-]", theme.muted),
    };
    let label = &task.content;
    let text = if ratatui::text::Span::raw(label.as_str()).width() <= 33 {
        format!("{marker} {label}")
    } else {
        let ranges = super::markdown::wrap_ranges(label, 32, WrapMode::Hard);
        let lead = ranges
            .first()
            .and_then(|first| label.get(first.clone()))
            .unwrap_or_default();
        format!("{marker} {lead}…")
    };
    Line::styled(text, style.fg(color))
}

fn rows(
    state: &AppState,
    theme: &Theme,
    style: Style,
    folds: Folds,
    mut panel: Option<&mut Panel>,
) -> Vec<Line<'static>> {
    let heading = style.fg(theme.accent).add_modifier(Modifier::BOLD);
    let muted = style.fg(theme.muted);
    let (scope, total) = state.sidebar_usage_scope();
    let mut rows = vec![Line::styled(scope, heading)];
    if let Some(meter) = state.meter() {
        let (mark, ink) = if meter.warning {
            (" !", style.fg(theme.warning))
        } else {
            ("", style.fg(theme.secondary))
        };
        let context = if meter.context.ends_with('%') {
            let reading = format!("{}{mark}", meter.context);
            let paired = format!("{reading} · {} tok", meter.tokens);
            if paired.chars().count() <= 19 {
                paired
            } else {
                reading
            }
        } else {
            format!("{} tokens{mark}", meter.context)
        };
        rows.push(Line::styled(format!("Last context     {context}"), ink));
        let cache = match meter.cache.as_deref() {
            Some("0%") => "0% · no hits",
            Some(rate) => rate,
            None => "—",
        };
        rows.push(Line::raw(format!("Cache read       {cache}")));
    } else {
        rows.push(Line::styled("Last context     Not reported", muted));
        rows.push(Line::styled("Cache read       —", muted));
    }
    rows.push(Line::raw(format!("{total:<17}{}", state.token_label())));
    if let Some(cost) = state.sidebar_cost() {
        rows.push(Line::raw(format!("Tracked cost     {cost}")));
    } else {
        rows.push(Line::styled("Tracked cost     —", muted));
    }
    for target in state.usage_targets() {
        let ink = if target.reached {
            style.fg(theme.warning)
        } else {
            muted
        };
        rows.push(Line::styled(target.sidebar(), ink));
    }
    rows.push(Line::default());
    // Losing focus or opening the palette retires buttons without
    // expanding a section. The transient drawer always uses open folds.
    let interactive = panel.is_some();
    let arrow = |folded| {
        if folded {
            "▸ "
        } else if interactive {
            "▾ "
        } else {
            ""
        }
    };
    // The expanded dock needs at most fourteen rows including server
    // status. Reserve those and a toggle before admitting any labels.
    let task_room = panel.as_ref().and_then(|panel| {
        let count = usize::from(panel.area.height.saturating_sub(15)).min(7);
        (count > 0 && !state.view.hide_tool_details).then_some((panel.screen, count))
    });
    let mut push = |line: Line<'static>, action: Option<Action>| {
        if let (Some(panel), Some(action)) = (panel.as_deref_mut(), action) {
            panel.add(rows.len(), line.width(), action);
        }
        rows.push(line);
    };
    let todos = state.current_todos();
    let tasks = TaskCounts::from_list(todos);
    let summary = if todos.is_empty() {
        String::new()
    } else {
        format!(
            " · {} of {} complete{}",
            tasks.completed,
            todos.len(),
            if state.todos_limited() {
                " (limited)"
            } else {
                ""
            }
        )
    };
    push(
        Line::styled(format!("{}Tasks{summary}", arrow(folds.tasks)), heading),
        Some(Action::FoldTasks),
    );
    if !folds.tasks {
        if todos.is_empty() {
            push(Line::styled("No live task list", muted), None);
            if interactive {
                push(
                    Line::styled("View tasks →", style.fg(theme.secondary)),
                    Some(Action::Tasks),
                );
            } else {
                push(Line::default(), None);
            }
        } else {
            push(
                Line::raw(format!(
                    "{} in progress · {} pending",
                    tasks.active, tasks.pending
                )),
                None,
            );
            let link = if interactive {
                "View tasks →"
            } else if state.native_todos() {
                "/todos"
            } else {
                "Ctrl+P · Tasks"
            };
            push(
                Line::styled(
                    format!("{} cancelled · {link}", tasks.cancelled),
                    if interactive {
                        style.fg(theme.secondary)
                    } else {
                        muted
                    },
                ),
                Some(Action::Tasks),
            );
            if let Some((screen, limit)) = task_room {
                let show = !state.labels_visible(screen);
                let caption = if show {
                    "Show task labels".to_owned()
                } else if todos.len() > limit {
                    format!("Hide task labels · +{} more", todos.len() - limit)
                } else {
                    "Hide task labels".to_owned()
                };
                push(
                    Line::styled(caption, style.fg(theme.secondary)),
                    Some(Action::TaskLabels { screen, show }),
                );
                if !show {
                    for item in todos.iter().take(limit) {
                        push(task_line(item, theme, style), None);
                    }
                }
            }
        }
    }
    push(Line::default(), None);
    let status = state
        .mcp_overview
        .as_ref()
        .filter(|overview| overview.workspace == state.workspace_root);
    let summary = if folds.servers {
        status
            .map(|s| format!(" · {}", connections(s, true)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    push(
        Line::styled(
            format!("{}MCP servers{summary}", arrow(folds.servers)),
            heading,
        ),
        Some(Action::FoldServers),
    );
    if !folds.servers {
        match status {
            Some(overview) if overview.configured > 0 => {
                push(Line::raw(connections(overview, false)), None);
                push(
                    Line::raw(format!(
                        "Tools {} · Prompts {}",
                        overview.tools, overview.prompts
                    )),
                    None,
                );
            }
            Some(_) => push(Line::styled("No configured servers", muted), None),
            None => push(Line::styled("Status unavailable", muted), None),
        }
        if interactive {
            push(
                Line::styled("View server status →", style.fg(theme.secondary)),
                Some(Action::Servers),
            );
        } else {
            push(Line::styled("/mcps · Manage connections", muted), None);
        }
        if let (Some(panel), Some(overview)) = (panel.as_deref_mut(), status) {
            let room = usize::from(panel.area.height).saturating_sub(rows.len() + 1);
            let count = room
                .min(crate::tui::sidebar::SERVER_LIMIT)
                .min(overview.configured);
            if count > 0 && panel.bind_servers(state) {
                let screen = panel.screen;
                let preview = state.server_labels(screen);
                let show = preview.is_none();
                let mut label = if show {
                    "Show server labels".to_owned()
                } else {
                    "Hide server labels".to_owned()
                };
                if overview.configured > count {
                    label.push_str(&format!(" · +{} more", overview.configured - count));
                }
                let link = Line::styled(label, style.fg(theme.secondary));
                panel.add(
                    rows.len(),
                    link.width(),
                    Action::ServerLabels { screen, show },
                );
                rows.push(link);
                if let Some(labels) = preview {
                    rows.extend(labels.iter().take(count).cloned().map(Line::raw));
                }
            }
        }
    }
    if let Some(panel) = panel {
        if let Some(setup) = Setup::capture(state) {
            let items = [
                ("/model   Choose a model", Picker::Model),
                ("/agent   Choose an agent", Picker::Agent),
            ];
            // Keep all established controls and their hit areas in place.
            if rows.len() + items.len() + 3 <= usize::from(panel.area.height) {
                rows.push(Line::default());
                rows.push(Line::styled("Getting started", heading));
                for (text, picker) in items {
                    let label = Line::styled(text, style.fg(theme.secondary));
                    panel.add(rows.len(), label.width(), Action::Setup(setup, picker));
                    rows.push(label);
                }
                rows.push(Line::styled("Ctrl+A in Models opens Connect.", muted));
            }
        }
    }
    rows
}

#[derive(Default)]
pub(super) struct DrawerLayout {
    pub(super) paging: (usize, usize),
    pub(super) links: Option<Box<Panel>>,
}

/// Return the page and maximum scroll for this exact frame. Do not
/// change the transcript width when inspecting a narrow chat.
pub(super) fn drawer(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &Overview,
    theme: &Theme,
) -> DrawerLayout {
    if !menu.current(state) || area.is_empty() {
        return DrawerLayout::default();
    }
    let width = WIDTH.min(area.width);
    let panel = Rect::new(area.right() - width, area.y, width, area.height);
    let style = Style::new().fg(theme.text).bg(theme.surface);
    frame
        .buffer_mut()
        .set_style(area, Style::new().add_modifier(Modifier::DIM));
    frame.render_widget(Clear, panel);
    if width < 12 || area.height < 3 {
        frame.render_widget(Paragraph::new("Esc · Close").style(style), panel);
        return DrawerLayout::default();
    }
    let block = Block::bordered()
        .border_style(style.fg(theme.border))
        .style(style)
        .padding(Padding::horizontal(u16::from(width >= 24)))
        .title(if width >= 24 {
            " Session overview "
        } else {
            " Session "
        });
    let body = block.inner(panel);
    let page = usize::from(body.height);
    let lines: Vec<_> = rows(state, theme, style, Folds::default(), None)
        .into_iter()
        .flat_map(|line| wrap_line(line, usize::from(body.width), WrapMode::Word, &[]))
        .collect();
    let end = lines.len().saturating_sub(page);
    let first = menu.offset.min(end);
    let mut links = None;
    let hint: Line<'static> = if end == 0 && width >= 36 {
        let mut line = Line::from(vec![
            Span::raw(" "),
            Span::raw("t Tasks"),
            Span::raw(" · "),
            Span::raw("m Servers"),
            Span::raw(" · Esc close "),
        ]);
        // The title starts after the lower left corner. Only the two
        // complete action spans are clickable, never their separators.
        let bar = Rect::new(panel.x + 1, panel.bottom() - 1, width - 2, 1);
        if line.width() <= usize::from(bar.width) {
            let target = |i: usize| {
                Rect::new(
                    bar.x + line.spans[..i].iter().map(Span::width).sum::<usize>() as u16,
                    bar.y,
                    line.spans[i].width() as u16,
                    1,
                )
            };
            links = Panel::links(state, frame.area().as_size(), bar, target(1), target(3));
            if links.is_some() {
                let link = Style::new()
                    .fg(theme.accent)
                    .add_modifier(Modifier::UNDERLINED);
                line.spans[1].style = link;
                line.spans[3].style = link;
            }
        }
        line
    } else if end != 0 && width >= 34 {
        format!(" ↑↓ {}/{} · Esc close ", first + page, lines.len()).into()
    } else if end != 0 && width >= 16 {
        " ↑↓ · Esc ".into()
    } else if width >= 16 {
        " Esc close ".into()
    } else {
        " Esc ".into()
    };
    frame.render_widget(block.title_bottom(hint), panel);
    frame.render_widget(
        Paragraph::new(lines).style(style).scroll((first as u16, 0)),
        body,
    );
    DrawerLayout {
        paging: (page, end),
        links,
    }
}
