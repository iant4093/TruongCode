//! The exact selected folder and ID must fit before Enter can open a chat.
use super::*;
use crate::tui::workspace::{WorkspaceMenu, RECENT_CHAT_LIMIT};

struct Layout {
    rect: Rect,
    rows: usize,
    path: Vec<Line<'static>>,
    id: Option<uuid::Uuid>,
}

fn layout(area: Rect, menu: &WorkspaceMenu) -> Layout {
    let width = area.width.saturating_sub(2).min(100);
    let inner = usize::from(width.saturating_sub(2));
    let available = area.height.saturating_sub(4) as usize;
    let selected = menu.selection().and_then(|row| row.target.chat.as_ref());
    let path = if let Some(chat) = selected.filter(|_| inner >= 46) {
        markdown::wrap_line(
            Line::raw(chat.destination.workspace_path.clone()),
            inner,
            WrapMode::Hard,
            &[],
        )
    } else {
        Vec::new()
    };
    // Header, one result, ID and the full path must all be visible. Never
    // arm a switch based only on a possibly duplicated truncated chat title.
    let id = selected
        .filter(|_| {
            !menu.loading()
                && menu.scope_error.is_none()
                && !path.is_empty()
                && available >= 3 + path.len()
        })
        .map(|chat| chat.destination.id);
    let detail = if id.is_some() { 1 + path.len() } else { 1 };
    let rows = menu
        .matches
        .len()
        .clamp(1, 10)
        .min(available.saturating_sub(1 + detail));
    let height = (1 + rows + detail).min(available) as u16;
    Layout {
        rect: centered_rect(area, width, height + 2),
        rows,
        path,
        id,
    }
}

pub(super) fn visible(area: Rect, menu: &WorkspaceMenu) -> Option<uuid::Uuid> {
    layout(area, menu).id
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &WorkspaceMenu,
    theme: &Theme,
) -> Option<Box<tab_picker::Frame>> {
    let Layout {
        rect,
        rows,
        path,
        id,
    } = layout(area, menu);
    let mut title = format!("{} · {}", menu.title(), menu.matches.len());
    if menu.loading() {
        title.push_str(" · Searching older chats…");
    } else if menu.older.as_ref().is_some_and(|page| page.searched) {
        if menu.older_available() {
            title.push_str(" · Older page · Ctrl+G more");
        } else {
            title.push_str(" · End of older chats");
        }
    } else if menu.older_available() {
        title.push_str(" · Ctrl+G search older");
    }
    if menu
        .rows
        .first()
        .and_then(|row| row.target.chat.as_ref())
        .is_some_and(|chat| chat.pin.is_some())
    {
        title.push_str(" · local pins first");
    }
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    let width = usize::from(inner.width);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let hint = if let Some(error) = menu.scope_error {
        error.to_owned()
    } else if menu.query.is_empty() && width < 72 {
        // Keep the entire hint visible so narrow pointer-enabled pickers
        // that can display the reviewed folder still accept clicks.
        format!("› Title, ID, project:folder · {RECENT_CHAT_LIMIT} recent")
    } else if menu.query.is_empty() && width >= 94 {
        format!("› Title, folder or ID · project:\"folder name\" · up to {RECENT_CHAT_LIMIT} recent chats · @session:ID for older")
    } else if menu.query.is_empty() {
        format!("› Title, folder or ID · project:\"folder name\" · up to {RECENT_CHAT_LIMIT} recent chats")
    } else {
        format!("› {}▌", markdown::sanitize(&menu.query))
    };
    let mut lines = vec![Line::styled(
        truncate_display(&hint, width),
        Style::new().fg(theme.accent),
    )];
    let first = visible_window(menu.selected, menu.matches.len(), rows.max(1));
    let mut picker = workspace_pointer::capture(state, area, inner, first, rows, &hint);
    for (pos, &index) in menu.matches.iter().enumerate().skip(first).take(rows) {
        let Some(row) = menu.rows.get(index) else {
            continue;
        };
        let (marker, style) = if pos == menu.selected {
            ("›", Style::new().fg(theme.text).bg(theme.selection_bg))
        } else {
            (" ", theme.base())
        };
        let current = if row.current { "[current] " } else { "" };
        let pin = if row
            .target
            .chat
            .as_ref()
            .is_some_and(|chat| chat.pin.is_some())
        {
            "[pinned] "
        } else {
            ""
        };
        let title = format!("{marker} {current}{pin}{}  ·  {}", row.resume, row.label);
        if let Some(picker) = &mut picker {
            picker.add_workspace(pos, inner, lines.len(), &title);
        }
        lines.push(Line::styled(truncate_display(&title, width), style));
    }
    if let Some(id) = id {
        let mode = menu
            .selection()
            .and_then(|row| row.target.chat.as_ref())
            .map_or("", |chat| chat.destination.mode.as_str());
        lines.push(Line::styled(format!("{id} · {mode}"), theme.muted_style()));
        lines.extend(path.into_iter().map(|line| line.style(theme.muted_style())));
    } else {
        let message = if menu.loading() {
            "Searching older chats…"
        } else if menu.matches.is_empty() && menu.older_available() {
            "No matching chats on this page · Ctrl+G search older"
        } else if menu.matches.is_empty() {
            "No matching chats"
        } else {
            "Enlarge the terminal to review the chat ID and folder"
        };
        lines.push(Line::styled(
            truncate_display(message, width),
            theme.muted_style(),
        ));
    }
    frame.render_widget(Paragraph::new(lines), inner);
    picker
}
