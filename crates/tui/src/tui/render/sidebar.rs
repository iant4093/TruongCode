//! A right-hand column inside the transcript only. The main viewport
//! keeps responsibility for wrapping, tool selection and the real scrollbar.
use super::{AppState, Frame, Rect, Theme};
use crate::tui::sidebar::TaskCounts;
use ratatui::{
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Padding, Paragraph},
};

const WIDTH: u16 = 42;
const MIN_HEIGHT: u16 = 14;

pub(super) fn content_width(area: Rect, state: &AppState) -> u16 {
    if !state.view.sidebar
        || area.width <= 120
        || area.height < MIN_HEIGHT
        || state.session_id.is_none()
        || state.worker_parent.is_some()
        || state.mini_replay.is_some()
    {
        area.width
    } else {
        area.width - WIDTH
    }
}

pub(super) fn draw(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) -> Rect {
    let width = content_width(area, state);
    if width == area.width {
        return area;
    }
    let panel = Rect::new(area.right() - WIDTH, area.y, WIDTH, area.height);
    let style = Style::new().fg(theme.text).bg(theme.surface);
    let heading = style.fg(theme.accent).add_modifier(Modifier::BOLD);
    let muted = style.fg(theme.muted);
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_style(style.fg(theme.border))
        .padding(Padding::horizontal(2));
    let mut rows = vec![Line::styled("Session usage", heading)];
    if let Some(meter) = state.meter() {
        let context = if meter.context.ends_with('%') {
            meter.context
        } else {
            format!("{} tokens", meter.context)
        };
        let (mark, ink) = if meter.warning {
            (" !", style.fg(theme.warning))
        } else {
            ("", style.fg(theme.secondary))
        };
        rows.push(Line::styled(
            format!("Last context     {context}{mark}"),
            ink,
        ));
        rows.push(Line::raw(format!(
            "Cache read       {}",
            meter.cache.as_deref().unwrap_or("—")
        )));
    } else {
        rows.push(Line::styled("Last context     Not reported", muted));
        rows.push(Line::styled("Cache read       —", muted));
    }
    rows.push(Line::raw(format!(
        "Total            {}",
        state.token_label()
    )));
    // An unpriced model can yield a zero estimate. Never label that free.
    if state.tokens.cost_usd > 0.0 {
        rows.push(Line::raw(format!(
            "Tracked cost     {}",
            state.total_cost(4)
        )));
    } else {
        rows.push(Line::styled("Tracked cost     —", muted));
    }
    rows.push(Line::default());
    let todos = state.current_todos();
    if todos.is_empty() {
        rows.push(Line::styled("Tasks", heading));
        rows.push(Line::styled("No live task list", muted));
        rows.push(Line::default());
    } else {
        let tasks = TaskCounts::from_list(todos);
        rows.push(Line::styled(
            format!(
                "Tasks · {} of {} complete{}",
                tasks.completed,
                todos.len(),
                if state.todos_limited() {
                    " (limited)"
                } else {
                    ""
                }
            ),
            heading,
        ));
        rows.push(Line::raw(format!(
            "{} in progress · {} pending",
            tasks.active, tasks.pending
        )));
        rows.push(Line::styled(
            format!(
                "{} cancelled · {}",
                tasks.cancelled,
                if state.native_todos() {
                    "/todos"
                } else {
                    "Ctrl+P · Tasks"
                }
            ),
            muted,
        ));
    }
    rows.push(Line::default());
    rows.push(Line::styled("MCP servers", heading));
    match state
        .mcp_overview
        .as_ref()
        .filter(|overview| overview.workspace == state.workspace_root)
    {
        Some(overview) if overview.configured > 0 => {
            rows.push(Line::raw(format!(
                "{} of {} connected",
                overview.connected, overview.configured
            )));
            rows.push(Line::raw(format!(
                "Tools {} · Prompts {}",
                overview.tools, overview.prompts
            )));
        }
        Some(_) => rows.push(Line::styled("No configured servers", muted)),
        None => rows.push(Line::styled("Status unavailable", muted)),
    }
    rows.push(Line::styled("/mcps · Manage connections", muted));
    frame.render_widget(Paragraph::new(rows).style(style).block(block), panel);
    Rect { width, ..area }
}
