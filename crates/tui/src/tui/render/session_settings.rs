//! Only a fully displayed review can arm the next step.
use super::{centered_rect, modal_block, render_text_block, Frame, Line, Paragraph, Style, Theme};
use crate::tui::app::session_settings::Review;

pub(super) fn draw(frame: &mut Frame, menu: &Review) -> bool {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(68);
    let columns = usize::from(width.saturating_sub(4).max(1));
    let theme = Theme::default();
    let accent = Style::new().fg(theme.accent);
    let text = Style::new().fg(theme.text);
    let warning = Style::new().fg(theme.warning);
    let title = if menu.confirming {
        "Confirm terminal handoffs"
    } else {
        "Terminal handoffs"
    };
    let label = match (menu.enabled(), menu.confirming) {
        (true, true) => "Turn off for all projects?",
        (false, true) => "Turn on for all projects?",
        (true, false) => "Global setting · On",
        (false, false) => "Global setting · Off",
    };
    let mut lines = render_text_block(label, columns, accent, &[]);
    if menu.veto() {
        lines.extend(render_text_block(
            "This project blocks terminal handoffs.",
            columns,
            warning,
            &[],
        ));
    }
    lines.push(Line::default());
    for detail in [
        "Applies to all projects in the full terminal. Desktop consent stays separate.",
        "Build can create, rename or move chats and list, create or remove managed worktrees.",
        "Every action needs one-time approval. Forwarding can steer a turn or start a paid turn now or after the current turn. This can incur model costs.",
        "Interrupting can stop a turn, its workers and its running commands.",
        "Use /reload after saving to apply the change.",
    ] {
        lines.extend(render_text_block(detail, columns, text, &[]));
        lines.push(Line::default());
    }
    let controls = match (menu.can_change(), menu.enabled(), menu.confirming) {
        (false, _, _) => "Esc Close",
        (true, true, true) => "Ctrl+Y Turn off globally · Esc Cancel",
        (true, false, true) => "Ctrl+Y Turn on globally · Esc Cancel",
        (true, true, false) => "Enter Review turning off · Esc Close",
        (true, false, false) => "Enter Review turning on · Esc Close",
    };
    lines.extend(render_text_block(controls, columns, accent, &[]));
    if width < 32
        || lines.len() + 2 > usize::from(area.height)
        || lines.iter().any(|line| line.width() > columns)
    {
        frame.render_widget(
            Paragraph::new("Resize to review handoffs · Esc Close").style(warning),
            area,
        );
        return false;
    }
    let rect = centered_rect(area, width, lines.len() as u16 + 2);
    let block = modal_block(title.to_owned(), theme.accent, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(lines), inner);
    true
}
