//! Workspace selection is live only when the complete selected path fits.
//! A long, identical prefix must not make two sibling checkouts ambiguous.
use super::*;
use crate::tui::{
    palette::unsafe_character,
    workspace::{WorkspaceList, WorkspaceMenu, WorkspaceRow},
};

struct Layout {
    rect: Rect,
    rows: usize,
    path: Vec<Line<'static>>,
}

fn hidden(c: char) -> bool {
    unsafe_character(c)
        || matches!(
            c,
            '\u{00ad}' | '\u{200b}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fffd}'
        )
}

fn path_text(row: &WorkspaceRow) -> Option<&str> {
    row.target
        .path
        .to_str()
        .filter(|s| !s.is_empty() && !s.chars().any(hidden))
}

// Underline blanks where they could blend into row padding. Preserve
// the actual path characters so copying still produces the same spaces.
pub(super) fn path_line(text: &str) -> Line<'static> {
    let middle = text.trim_start();
    let prefix = &text[..text.len() - middle.len()];
    let body = middle.trim_end();
    let suffix = &middle[body.len()..];
    let mark = Style::new().add_modifier(Modifier::UNDERLINED);
    Line::from(vec![
        Span::styled(prefix.to_owned(), mark),
        Span::raw(body.to_owned()),
        Span::styled(suffix.to_owned(), mark),
    ])
}

fn layout(area: Rect, menu: &WorkspaceMenu) -> Layout {
    let width = area.width.saturating_sub(2).min(100);
    let inner = usize::from(width.saturating_sub(2));
    let room = usize::from(area.height.saturating_sub(4));
    let mut path = menu
        .selection()
        .and_then(path_text)
        .filter(|_| inner >= 24 && room >= 4)
        .map(|text| {
            // A closing quote makes trailing blanks distinguishable from padding.
            let display = if text.ends_with(char::is_whitespace) {
                format!("“{text}”")
            } else {
                text.to_owned()
            };
            markdown::wrap_ranges(&display, inner, WrapMode::Hard)
                .into_iter()
                .map(|part| path_line(&display[part]))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    // Reserve a query, selected label and hint around the complete path.
    if path.len() + 3 > room || path.iter().any(|line| line.width() > inner) {
        path.clear();
    }
    let extra = path.len().saturating_sub(1);
    let rows = menu
        .matches
        .len()
        .min(7)
        .min(room.saturating_sub(2 + extra) / 2);
    let height = (2 + rows * 2 + extra).min(room) as u16;
    Layout {
        rect: centered_rect(area, width, height + 2),
        rows,
        path,
    }
}

pub(super) fn fits(area: Rect, menu: &WorkspaceMenu) -> bool {
    !layout(area, menu).path.is_empty()
}

// Show the first parent that distinguishes same-named folders. Compare
// the loaded paths directly without resolving or reading a directory.
fn label(menu: &WorkspaceMenu, row: &WorkspaceRow) -> String {
    let target = &row.target.path;
    let common = menu
        .rows
        .iter()
        .map(|other| &other.target.path)
        .filter(|path| *path != target)
        .map(|path| {
            path.components()
                .rev()
                .zip(target.components().rev())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(0);
    if common != 0 {
        if let Some(parent) = target.components().rev().nth(common) {
            let gap = if common > 1 { " › … › " } else { " › " };
            return format!("{}{gap}{}", parent.as_os_str().to_string_lossy(), row.label);
        }
    }
    row.label.clone()
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &WorkspaceMenu,
    theme: &Theme,
) -> Option<Box<tab_picker::Frame>> {
    let Layout { rect, rows, path } = layout(area, menu);
    let ready = !path.is_empty();
    let title = format!("{} · {}", menu.title(), menu.matches.len());
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let query = if menu.query.is_empty() {
        "Type to filter".to_owned()
    } else {
        format!("{}▌", markdown::sanitize(&menu.query).replace(hidden, "�"))
    };
    let query = format!("› {query}");
    let mut lines = vec![Line::styled(
        truncate_display(&query, width),
        Style::new().fg(theme.accent),
    )];
    let first = visible_window(menu.selected, menu.matches.len(), rows);
    let mut picker = workspace_pointer::capture(state, area, inner, first, rows, &query);
    for (pos, &index) in menu.matches.iter().enumerate().skip(first).take(rows) {
        let Some(row) = menu.rows.get(index) else {
            continue;
        };
        let selected = pos == menu.selected;
        let (marker, style) = if selected {
            ("›", Style::new().fg(theme.text).bg(theme.selection_bg))
        } else {
            (" ", Style::new().fg(theme.text))
        };
        let current = if row.current { " [current]" } else { "" };
        let title = format!("{marker} {}{current}  ·  {}", label(menu, row), row.resume);
        if let Some(picker) = picker
            .as_mut()
            .filter(|_| path_text(row).is_some() && !title.chars().any(hidden))
        {
            picker.add_workspace(pos, inner, lines.len(), &title);
        }
        let title = title.replace(hidden, "�");
        lines.push(Line::styled(truncate_display(&title, width), style));
        if selected && ready {
            lines.extend(
                path.iter()
                    .cloned()
                    .map(|line| line.style(theme.muted_style())),
            );
        } else {
            let text = path_text(row).unwrap_or("Path has hidden characters");
            lines.push(Line::styled(tail_display(text, width), theme.muted_style()));
        }
    }
    let worktree_hint;
    let hint = if menu.loading() {
        "Checking project worktrees · Esc cancels"
    } else if let Some(error) = menu.scope_error {
        error
    } else if menu.matches.is_empty() {
        "No matching folders"
    } else if menu.selection().and_then(path_text).is_none() {
        "Cannot safely show this folder path"
    } else if !ready {
        "Enlarge terminal to review the full path"
    } else if menu.list == WorkspaceList::Move {
        "Enter to review the move. Files stay in place."
    } else if menu.list == WorkspaceList::Projects {
        "→ project worktrees · Ctrl+F searches chats across projects · /open <folder> opens another project"
    } else if menu.projects.is_some() {
        worktree_hint = state
            .picker_submit_hint()
            .map(|key| format!("← or Esc returns to projects · {key} opens the selected checkout"))
            .unwrap_or_else(|| "← or Esc returns to projects".to_owned());
        &worktree_hint
    } else if menu.list == WorkspaceList::Worktrees {
        use crate::tui::keymap::Action;
        let mut keys = Vec::new();
        if let Some(stage) = state.keymap.modal_hint(Action::WorktreeNew) {
            keys.push(format!("{stage} stage"));
        }
        keys.push("Ctrl+N create".to_owned());
        if let Some(remove) = state.keymap.modal_hint(Action::WorktreeDelete) {
            keys.push(format!("{remove} review removal"));
        }
        worktree_hint = keys.join(" · ");
        &worktree_hint
    } else {
        "Drafts and attachments stay with each project"
    };
    lines.push(Line::styled(
        truncate_display(hint, width),
        theme.muted_style(),
    ));
    frame.render_widget(Paragraph::new(lines), inner);
    picker
}
