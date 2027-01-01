//! Full-screen goal reviews arm only after all rows were visibly painted.
use super::{centered_rect, modal_block, render_text_block, Frame, Line, Paragraph, Style, Theme};
use crate::tui::{
    aside::Paint,
    goal::{Menu, Phase},
    markdown::{sanitize, wrap_ranges, WrapMode},
};
use serde_json::json;

// Status is ordinary multiline text. Approval and removal also show
// the exact escapes and delimiters, including any literal backslashes.
// Break at real newlines only, never the two ordinary characters "\n".
fn objective_rows(value: &str, columns: usize, style: Style, exact: bool) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let mut lines = value.split('\n').peekable();
    while let Some(raw) = lines.next() {
        let line = if exact {
            let encoded = json!(raw).to_string();
            let start = usize::from(!rows.is_empty());
            if lines.peek().is_some() {
                format!("{}\\n", &encoded[start..encoded.len() - 1])
            } else {
                encoded[start..].to_owned()
            }
        } else {
            sanitize(raw)
        };
        let ranges = wrap_ranges(&line, columns, WrapMode::Word);
        if ranges.len() == 1 {
            rows.push(Line::styled(line, style));
        } else {
            rows.extend(
                ranges
                    .into_iter()
                    .map(|range| Line::styled(line[range].to_owned(), style)),
            );
        }
    }
    rows
}

pub(super) fn draw(frame: &mut Frame, menu: &Menu, mouse: bool) -> Paint {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(94);
    let status_page = matches!(menu.phase, Phase::Status);
    let height = if status_page {
        // Leave some margin around a read-only status card. A 24-row
        // terminal has ten body rows. Paid reviews get all available rows.
        let body = (area.height.saturating_mul(3) / 5)
            .min(area.height.saturating_sub(area.height.div_ceil(4) + 8))
            .max(3);
        (body + 4).min(area.height.saturating_sub(2))
    } else {
        area.height.saturating_sub(2)
    };
    let theme = Theme::default();
    let accent = Style::new().fg(theme.accent);
    let warning = Style::new().fg(theme.warning);
    let text = Style::new().fg(theme.text);
    let (min_width, min_height) = if status_page { (30, 7) } else { (50, 10) };
    if width < min_width || height < min_height {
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
                lines.extend(block_text("Objective", accent));
            }
            if let Some(status) = &menu.status {
                lines.extend(objective_rows(&status.objective, columns, text, clearing));
                lines.push(Line::default());
                lines.extend(block_text(
                    &format!("{} checks · {} stalls", status.rounds, status.stalls),
                    accent,
                ));
                if !active && !status.reason.is_empty() {
                    lines.extend(block_text(&status.reason, text));
                }
            } else {
                lines.extend(block_text("Current goal details are unavailable.", text));
            }
            if clearing {
                ("Clear goal", "Esc Cancel")
            } else if active {
                ("Goal running · /goal", "P Pause · Esc Close")
            } else if complete {
                (
                    "Goal complete · /goal",
                    if columns >= 32 {
                        "N New · C Clear (X) · Esc Close"
                    } else {
                        "N New · C Clear · Esc Close"
                    },
                )
            } else if columns < 38 {
                ("Goal paused · /goal", "R Resume · N New · C Clear")
            } else {
                (
                    "Goal paused · /goal",
                    if columns >= 43 {
                        "R Resume · N New · C Clear (X) · Esc Close"
                    } else {
                        "R Resume · N New · C Clear · Esc Close"
                    },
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
            lines.extend(objective_rows(review.objective(), columns, text, true));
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

    // Bind each contiguous review to the actual screen. The dialog's
    // capped width alone cannot distinguish two wide terminal sizes.
    let mut paint = if (area.width, area.height) == (menu.paint.width, menu.paint.height) {
        menu.paint
    } else {
        Paint::default()
    };
    paint.width = area.width;
    paint.height = area.height;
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
        Phase::Status if paint.max > 0 && columns >= 44 && mouse => {
            "↑↓ j/k · PgUp/PgDn · Home/End · Wheel"
        }
        Phase::Status if paint.max > 0 && columns >= 38 => "↑↓ j/k · PgUp/PgDn · Home/End",
        Phase::Status if paint.max > 0 => "↑↓ j/k · PgUp/PgDn · Esc",
        Phase::Status if columns < 38 => "Esc Close",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_wrapping_preserves_graphemes_indent_empty_lines_and_exact_escapes() {
        let value = "  Check e\u{301}💡🙂字  \n\n\"Use \\\\n\"\\n\n";
        for exact in [false, true] {
            let rows = objective_rows(value, 7, Style::new(), exact);
            assert!(rows.iter().all(|line| line.width() <= 7));
            assert!(rows
                .iter()
                .all(|line| !line.to_string().starts_with('\u{301}')));
            let reconstructed = rows.iter().map(ToString::to_string).collect::<String>();
            if exact {
                assert_eq!(reconstructed, json!(value).to_string());
            } else {
                assert_eq!(reconstructed, value.replace('\n', ""));
                assert_eq!(rows.iter().filter(|line| line.width() == 0).count(), 2);
            }
        }
    }
}
