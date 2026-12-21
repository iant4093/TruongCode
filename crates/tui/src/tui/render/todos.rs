//! A keyboard and wheel accessible task view. Wrap only labels already
//! checked by the host, and keep every row off Mini's primary screen.
use super::{
    render_text_block, AppState, Block, Borders, Clear, Frame, Line, Modifier, Overlay, Paragraph,
    Span, Style, Theme, TodoStatus,
};
use crate::tui::{sidebar::TaskCounts, todos::Layout};

pub(super) fn draw(frame: &mut Frame, state: &AppState) -> Option<Layout> {
    let Overlay::Todos(view) = &state.overlay else {
        return None;
    };
    if state.pending_permission.is_some()
        || state.pending_question.is_some()
        || state.pending_secret.is_some()
    {
        return None;
    }
    let area = frame.area();
    let theme = Theme::default();
    frame.render_widget(Clear, area);
    if area.width < 18
        || area.height < 5
        || state.session_id != Some(view.session)
        || !state.prompt_available()
    {
        let hint = if area.width < 18 || area.height < 5 {
            "Esc back · Resize to view tasks"
        } else {
            "Esc back · Tasks paused"
        };
        frame.render_widget(Paragraph::new(hint).style(theme.base()), area);
        return Some(Layout::default());
    }
    let tasks = state.current_todos();
    let progress = TaskCounts::from_list(tasks);
    let title = if state.todos_limited() {
        format!(" Tasks · First {} ", tasks.len())
    } else if tasks.is_empty() {
        " Tasks ".to_owned()
    } else {
        format!(" Tasks · {}/{} done ", progress.completed, tasks.len())
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .style(theme.base())
        .border_style(theme.focus_border())
        .title(title);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let width = usize::from(inner.width);
    let page = usize::from(inner.height).saturating_sub(1);
    let mut lines = Vec::new();
    for task in tasks {
        let (marker, status, color) = match task.status {
            TodoStatus::Pending => ("[ ]", "Pending", theme.muted),
            TodoStatus::InProgress => ("[>]", "In progress", theme.warning),
            TodoStatus::Completed => ("[x]", "Completed", theme.success),
            TodoStatus::Cancelled => ("[-]", "Cancelled", theme.muted),
        };
        let style = Style::new().fg(color).add_modifier(Modifier::BOLD);
        let prefix = format!("{marker} {status:<11} ");
        let mut text = Style::new().fg(theme.text);
        if task.status == TodoStatus::Cancelled {
            text = theme.muted_style().add_modifier(Modifier::CROSSED_OUT);
        }
        if width < 34 {
            lines.push(Line::styled(prefix, style));
            lines.extend(render_text_block(&task.content, width, text, &[]));
        } else {
            let indent = prefix.len();
            let mut rows = render_text_block(&task.content, width - indent, text, &[]);
            for (i, row) in rows.iter_mut().enumerate() {
                let label = if i == 0 {
                    prefix.clone()
                } else {
                    " ".repeat(indent)
                };
                row.spans.insert(0, Span::styled(label, style));
            }
            lines.extend(rows);
        }
    }
    if lines.is_empty() {
        lines.extend(render_text_block(
            "No tasks in this chat.",
            width,
            theme.muted_style(),
            &[],
        ));
    }
    let limit = lines.len().saturating_sub(page);
    let offset = view.layout.offset.min(limit);
    let mut visible: Vec<_> = lines.into_iter().skip(offset).take(page).collect();
    visible.resize(page, Line::default());
    let help = if limit > 0 {
        format!(
            "Esc back · ↑↓ {}/{} · PgUp/Dn · Home/End",
            offset + 1,
            limit + 1
        )
    } else {
        "Esc back".into()
    };
    visible.push(Line::styled(help, theme.muted_style()));
    frame.render_widget(Paragraph::new(visible), inner);
    Some(Layout {
        offset,
        page,
        limit,
    })
}
