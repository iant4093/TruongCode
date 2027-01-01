use super::{
    centered_rect, modal_block, render_text_block, session_display_title, truncate_display, Clear,
    Frame, Line, Modifier, Paragraph, Style, Theme,
};
use crate::tui::saved_search::Panel;
use opencode_core::Role;

/// The exact typed query and a selectable message must be on the same
/// painted page. A resize or focus change revokes the previous receipt.
pub(super) fn draw(frame: &mut Frame, panel: &Panel, theme: &Theme) -> bool {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(94);
    let height = area.height.saturating_sub(2).min(26);
    let rect = centered_rect(area, width, height);
    let block = modal_block("Find in saved messages".into(), theme.accent, theme);
    let inner = block.inner(rect);
    let cols = usize::from(inner.width);
    let rows = usize::from(inner.height);
    let text = Style::new().fg(theme.text);
    let accent = Style::new()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let muted = theme.muted_style();
    let warning = Style::new().fg(theme.warning);
    if cols < 36 || rows < 9 {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Resize for search · Esc Back").style(warning),
            area,
        );
        return false;
    }
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let mut lines = render_text_block(&format!("› {}▏", panel.query.as_str()), cols, text, &[]);
    if lines.len() + 7 > rows || lines.iter().any(|line| line.width() > cols) {
        lines.truncate(rows - 1);
        lines.push(Line::styled("Shorten query or enlarge · Esc Back", warning));
        frame.render_widget(Paragraph::new(lines), inner);
        return false;
    }
    let scope = match panel.scope.replay {
        Some(n) => format!("This project · Mini · last {n}/chat"),
        None => "This project · saved chats only".to_owned(),
    };
    lines.push(Line::styled(scope, muted));
    // Reuse the spacer so a short terminal still has room for the exact
    // selected message. Never offer a page while checking a previous one.
    let paging = panel
        .page
        .as_ref()
        .filter(|_| !panel.detail && panel.pending.is_none());
    let older_results = paging.is_some_and(|page| !page.newer.is_empty());
    let controls = if let Some(page) = paging {
        let keys = match (page.older.is_some(), older_results) {
            (true, true) => "Ctrl+O Older · Ctrl+N Newer",
            (true, false) => "Ctrl+O Older",
            _ => "Ctrl+N Newer",
        };
        let number = page.newer.len() + 1;
        let mut label = format!("Page {number} · {keys}");
        if label.chars().count() > cols {
            label = format!("{keys} · #{number}");
        }
        if label.chars().count() + " · F5 Refresh".chars().count() <= cols {
            label.push_str(" · F5 Refresh");
        }
        label
    } else if panel.detail || panel.pending.is_some() {
        String::new()
    } else {
        "F5 Refresh".to_owned()
    };
    lines.push(Line::styled(controls, accent));
    let mut ready = false;
    let hint;
    if panel.pending.is_some() {
        lines.push(Line::styled(
            if panel.hits.is_empty() {
                "Searching saved text…"
            } else {
                "Checking selection…"
            },
            accent,
        ));
        hint = "Esc Cancel";
    } else if panel.hits.is_empty() {
        if panel.status.is_empty() {
            lines.extend(render_text_block("Find a literal phrase in visible prompts and replies. Skips archived chats, workers, tools and attachments.", cols, muted, &[]));
        } else {
            lines.extend(render_text_block(panel.status, cols, warning, &[]));
        }
        ready = true;
        hint = "Enter Search · Esc Back";
    } else {
        let total = panel.hits.len();
        let slots = (rows - lines.len() - 2) / 2;
        let count = if panel.detail { 1 } else { slots.min(total) };
        let start = panel.selected.saturating_sub(count / 2).min(total - count);
        for index in start..start + count {
            let row = &panel.hits[index];
            let current = index == panel.selected;
            let cursor = if current { "›" } else { " " };
            let who = if row.role == Role::User {
                "You"
            } else {
                "Reply"
            };
            let label = format!(
                "{cursor} {who} · {:.8} · {}",
                row.owner.id.to_string(),
                session_display_title(&row.owner.title)
            );
            lines.push(Line::styled(
                truncate_display(&label, cols),
                if current { accent } else { text },
            ));
            let snippet = format!("  {}", row.snippet.as_str());
            lines.push(Line::styled(
                truncate_display(&snippet, cols),
                if current { text } else { muted },
            ));
            ready |= current;
        }
        if panel.detail {
            lines.extend(render_text_block(
                "Preview only. Press Esc twice, then open this chat from Sessions.",
                cols,
                warning,
                &[],
            ));
            hint = "Esc Back to matches";
            ready = false;
        } else {
            let note = if panel.status.is_empty() {
                ""
            } else if older_results {
                " · limited results"
            } else {
                " · recent matches"
            };
            lines.push(Line::styled(
                format!("{} of {total}{note}", panel.selected + 1),
                muted,
            ));
            hint = "↑↓ Move · Enter Visit · Esc Back";
        }
    }
    lines.truncate(rows - 1);
    lines.resize(rows - 1, Line::default());
    lines.push(Line::styled(hint, accent));
    frame.render_widget(Paragraph::new(lines), inner);
    ready
}
