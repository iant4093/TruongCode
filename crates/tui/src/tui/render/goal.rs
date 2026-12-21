//! Full-screen goal reviews arm only after all rows were visibly painted.
use super::{centered_rect, modal_block, render_text_block, Frame, Line, Paragraph, Style, Theme};
use crate::tui::{
    aside::Paint,
    goal::{Menu, Phase},
};
use serde_json::json;

pub(super) fn draw(frame: &mut Frame, menu: &Menu) -> Paint {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(94);
    let height = area.height.saturating_sub(2);
    let theme = Theme::default();
    let accent = Style::new().fg(theme.accent);
    let warning = Style::new().fg(theme.warning);
    let text = Style::new().fg(theme.text);
    if width < 50 || height < 10 {
        frame.render_widget(
            Paragraph::new("Resize for /goal · Esc Close").style(warning),
            area,
        );
        return Paint::default();
    }

    let columns = usize::from(width - 4);
    let rows = usize::from(height - 4);
    let block_text = |s: &str, style| render_text_block(s, columns, style, &[]);
    let mut lines = Vec::new();
    let mut cursor = None;
    let (title, keys) = match &menu.phase {
        Phase::Status | Phase::Clear => {
            let clearing = matches!(menu.phase, Phase::Clear);
            let active = menu.active.is_some();
            let complete = menu.status.as_ref().is_some_and(|s| s.complete);
            if clearing {
                lines.extend(block_text("Remove the saved goal from this chat? Previous prompts, replies and usage stay in history.",warning));
            }
            if let Some(status) = &menu.status {
                lines.extend(block_text(
                    &format!("{} checks · {} stalls", status.rounds, status.stalls),
                    accent,
                ));
                if !active && !status.reason.is_empty() {
                    lines.extend(block_text(&status.reason, text));
                }
                lines.push(Line::default());
                lines.extend(block_text("Objective", accent));
                lines.extend(block_text(&json!(status.objective).to_string(), text));
            } else {
                lines.extend(block_text("Current goal details are unavailable.", text));
            }
            if clearing {
                ("Clear goal", "Esc Cancel")
            } else if active {
                ("Goal running · /goal", "P Pause · Esc Close")
            } else if complete {
                ("Goal complete · /goal", "N New · C Clear · Esc Close")
            } else {
                (
                    "Goal paused · /goal",
                    "R Resume · N New · C Clear · Esc Close",
                )
            }
        }
        Phase::Edit => {
            lines.extend(block_text("Describe the result you want and how to verify it. Review the extra model costs before starting.",theme.muted_style()));
            lines.push(Line::default());
            let (before, after) = menu.text.split_at(menu.cursor);
            cursor = Some(lines.len() + block_text(&format!("{before}▏"), text).len());
            lines.extend(block_text(&format!("{before}▏{after}"), text));
            ("New goal · /goal", "Enter Review · Esc Cancel")
        }
        Phase::Review(review, resume) => {
            lines.extend(block_text(
                &format!(
                    "{} · {} · agent {}",
                    review.model_id(),
                    menu.mode.as_str(),
                    menu.agent.as_deref().unwrap_or("build")
                ),
                accent,
            ));
            if review.replaces() {
                lines.extend(block_text(
                    "This replaces the saved goal in this chat.",
                    warning,
                ));
            }
            lines.extend(block_text(&format!("Start a paid turn and up to {} additional tool-free checks of this objective and the final answers. Checks use the same model and may incur extra charges.",review.max_checks()),warning));
            lines.extend(block_text("Tools use the usual permissions. The objective is saved in this chat.\nNo scheduling or automatic resume.\nEach resume needs a new approval and starts a fresh budget.",text));
            lines.push(Line::default());
            lines.extend(block_text("Exact objective to send", accent));
            lines.extend(block_text(&json!(review.objective()).to_string(), text));
            (
                if *resume {
                    "Resume goal · review"
                } else {
                    "Start goal · review"
                },
                "Esc Cancel",
            )
        }
    };

    let mut paint = if (width, height) == (menu.paint.width, menu.paint.height) {
        menu.paint
    } else {
        Paint::default()
    };
    paint.width = width;
    paint.height = height;
    paint.max = lines.len().saturating_sub(rows);
    paint.page = rows.saturating_sub(1).max(1);
    paint.offset = cursor
        .map_or(paint.offset, |row| row.saturating_sub(rows))
        .min(paint.max);
    let count = lines.len();
    let mut page = lines
        .into_iter()
        .skip(paint.offset)
        .take(rows)
        .collect::<Vec<_>>();
    paint.visible = page.iter().all(|line| line.width() <= columns);
    if paint.visible && paint.offset <= paint.reviewed {
        paint.reviewed = paint.reviewed.max(paint.offset + page.len());
    }
    paint.complete = paint.visible && paint.reviewed >= count;
    let details = match menu.phase {
        Phase::Edit => menu.error.unwrap_or("Shift+Enter New line · Ctrl+U Clear"),
        Phase::Status if paint.max > 0 => "PgUp/PgDn Scroll",
        Phase::Status => "",
        _ if !paint.visible => "Resize to review",
        _ if paint.offset > paint.reviewed => "Home to review skipped lines",
        _ if !paint.complete => "PgDn to review",
        Phase::Clear => "Ctrl+Y Clear saved goal",
        Phase::Review(_, true) => "Ctrl+Y Resume once",
        Phase::Review(_, false) => "Ctrl+Y Start once",
    };
    page.resize_with(rows, Line::default);
    page.push(Line::styled(details, accent));
    page.push(Line::styled(keys, theme.muted_style()));
    let rect = centered_rect(area, width, height);
    let block = modal_block(title.into(), theme.accent, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(page), inner);
    paint
}
