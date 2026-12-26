//! Full private view. A clipped path cannot leave an actionable receipt.
use super::{
    centered_rect, markdown, modal_block, workspace_paths, Block, Clear, Frame, Line, Paragraph,
    Text, Theme, WrapMode,
};
use crate::tui::attachments::Review;

pub(super) fn draw(frame: &mut Frame, current: Option<&Review>) -> bool {
    let area = frame.area();
    let theme = Theme::default();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let Some(menu) = current else {
        frame.render_widget(
            Paragraph::new("Review expired · Esc cancels").style(theme.muted_style()),
            area,
        );
        return false;
    };

    let room = usize::from(area.width.saturating_sub(2));
    let path = menu.selection.path.as_str();
    let rows = markdown::wrap_ranges(path, room.max(1), WrapMode::Hard);
    let mut offset = 0;
    let mut lines = vec![Line::styled("Project-relative path", theme.muted_style())];
    for range in rows {
        if range.start != offset {
            break;
        }
        offset = range.end;
        lines.push(workspace_paths::path_line(&path[range]));
    }
    lines.push(Line::styled(
        format!("{} · {} bytes", menu.selection.mime, menu.file.length),
        theme.muted_style(),
    ));
    lines.push(Line::raw(if menu.selection.paste.is_some() {
        "Keeps prompt. Stages pasted file."
    } else {
        "Replaces path with a staged file."
    }));
    lines.push(Line::raw("Ctrl+Y Read and stage   Esc Cancel"));
    if offset != path.len()
        || lines.len() + 2 > usize::from(area.height)
        || lines.iter().any(|line| line.width() > room)
    {
        frame.render_widget(
            Paragraph::new("Enlarge to review · Esc cancels").style(theme.muted_style()),
            area,
        );
        return false;
    }
    let rect = centered_rect(area, area.width, (lines.len() + 2) as u16);
    let block = modal_block("Review attachment".into(), theme.accent, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(Text::from(lines)).style(theme.base()), inner);
    true
}
