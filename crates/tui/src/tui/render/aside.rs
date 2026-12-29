//! A side answer replaces the review in the same private surface. Only
//! contiguous, fully painted pages of the exact request enable sending.
use super::{centered_rect, modal_block, render_text_block, Frame, Line, Paragraph, Style, Theme};
use crate::tui::{
    aside::{escaped_source, AnswerView, Menu, Paint, Phase},
    markdown::{wrap_ranges, WrapMode},
};

fn literal_layout(view: AnswerView, answer: &str) -> bool {
    match view {
        AnswerView::Markdown => false,
        AnswerView::Source => true,
        // A plain answer can be copied directly. Keep meaningful blank
        // rows and indentation that ordinary paragraph wrapping trims.
        AnswerView::Plain => {
            answer.ends_with('\n')
                || answer.contains("  ")
                || answer
                    .lines()
                    .any(|row| row.is_empty() || row.trim() != row)
        }
    }
}

pub(super) fn draw(frame: &mut Frame, menu: &Menu) -> Paint {
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(94);
    let height = area.height.saturating_sub(2);
    let theme = Theme::default();
    let text = Style::new().fg(theme.text);
    let accent = Style::new().fg(theme.accent);
    let warning = Style::new().fg(theme.warning);
    if width < 50 || height < 10 {
        frame.render_widget(
            Paragraph::new("Resize for /btw · Esc Close").style(warning),
            area,
        );
        return Paint::default();
    }
    let columns = usize::from(width - 4);
    let rows = usize::from(height - 4);
    let mut cursor = None;
    let mut lines = Vec::new();
    let title = match &menu.phase {
        Phase::Edit => {
            let hint = if menu.history.is_empty() {
                "Ask about this chat without adding a turn. Review the exact text and cost before sending."
            } else {
                "Recent side answers will be quoted for review. Ctrl+N removes them. Closing forgets this conversation."
            };
            lines.extend(render_text_block(hint, columns, theme.muted_style(), &[]));
            lines.push(Line::default());
            let (before, after) = menu.question.split_at(menu.cursor);
            cursor = Some(lines.len() + render_text_block(before, columns, text, &[]).len());
            lines.extend(render_text_block(
                &format!("{before}▏{after}"),
                columns,
                text,
                &[],
            ));
            if menu.history.is_empty() {
                "Side question · /btw"
            } else {
                "Follow up · /btw"
            }
        }
        Phase::Review(review) => {
            let model = &review.model;
            lines.extend(render_text_block(
                &format!("{} / {}", model.provider, model.id),
                columns,
                accent,
                &[],
            ));
            lines.extend(render_text_block(
                &format!(
                    "One request may incur model costs. Output cap {} tokens.",
                    review.limit
                ),
                columns,
                warning,
                &[],
            ));
            let rates = if review.pricing_known {
                format!(
                    "Catalog USD per million tokens · {} input · {} output",
                    model.input_cost_per_mtok, model.output_cost_per_mtok
                )
            } else {
                "Catalog pricing is unavailable. Provider charges or plan limits may apply."
                    .to_owned()
            };
            lines.extend(render_text_block(&rates, columns, theme.muted_style(), &[]));
            lines.extend(render_text_block("No tools or attachments. TruongCode saves usage only. The question and answer stay out of chat history.",columns,text,&[]));
            if menu.turn.is_some() {
                lines.extend(render_text_block("Separate request. Context stops at the main prompt and excludes its streaming reply.", columns,text,&[]));
            }
            lines.push(Line::default());
            lines.extend(render_text_block(
                &format!("Text to send · {} chat excerpts", review.entries),
                columns,
                accent,
                &[],
            ));
            if review.exchanges > 0 {
                lines.extend(render_text_block(
                    &format!(
                        "Recent side exchanges · {} of {}",
                        review.exchanges,
                        menu.history.len()
                    ),
                    columns,
                    accent,
                    &[],
                ));
            }
            lines.extend(render_text_block(&review.body, columns, text, &[]));
            "Review side question"
        }
        Phase::Waiting(_, _) => {
            lines.extend(render_text_block(
                if menu.turn.is_some() {
                    "Waiting for a text answer. Esc cancels only this request. Charges already incurred still apply."
                } else {
                    "Waiting for a text answer. Cancelling does not reverse charges already incurred."
                },
                columns,
                text,
                &[],
            ));
            "Asking · /btw"
        }
        Phase::Answer(_, answer, view) if literal_layout(*view, answer) => {
            let escaped = escaped_source(answer);
            let source = escaped.as_deref().unwrap_or(answer);
            for row in source.split('\n') {
                for range in wrap_ranges(row, columns, WrapMode::Word) {
                    lines.push(Line::styled(row[range].to_owned(), text));
                }
            }
            if *view == AnswerView::Plain {
                "Side answer · /btw"
            } else if escaped.is_some() {
                "Answer source · tabs and backslashes escaped"
            } else {
                "Answer source · /btw"
            }
        }
        Phase::Answer(_, answer, _) => {
            lines.extend(crate::tui::markdown::render_markdown(
                answer, columns, &theme,
            ));
            "Side answer · /btw"
        }
        Phase::Failed(reason) => {
            lines.extend(render_text_block(reason, columns, warning, &[]));
            "Side question unavailable"
        }
    };

    let mut paint = if menu.paint.width == width && menu.paint.height == height {
        menu.paint
    } else {
        Paint::default()
    };
    paint.width = width;
    paint.height = height;
    paint.max = lines.len().saturating_sub(rows);
    paint.page = rows.saturating_sub(1).max(1);
    paint.offset = cursor
        .map_or(paint.offset, |position| position.saturating_sub(rows))
        .min(paint.max);
    let count = lines.len();
    let end = (paint.offset + rows).min(count);
    let visible = lines
        .into_iter()
        .skip(paint.offset)
        .take(rows)
        .collect::<Vec<_>>();
    paint.visible = visible.iter().all(|line| line.width() <= columns);
    if paint.visible && paint.offset <= paint.reviewed {
        paint.reviewed = paint.reviewed.max(end);
    }
    paint.complete = paint.visible && paint.reviewed >= count;
    let scroll = if paint.max > 0 {
        format!("PgUp/Dn · {}/{}", paint.offset + 1, paint.max + 1)
    } else {
        String::new()
    };
    let (detail, controls) = match &menu.phase {
        Phase::Edit => (
            menu.error
                .unwrap_or("Shift+Enter New line · Ctrl+U Clear")
                .to_owned(),
            if menu.history.is_empty() {
                "Enter Review · Esc Close"
            } else {
                "Enter Review · Ctrl+N New · Esc Close"
            },
        ),
        Phase::Review(_) => {
            let status = if !paint.visible {
                "Resize to review"
            } else if paint.complete {
                "Ctrl+Y Send once"
            } else if paint.offset > paint.reviewed {
                "Home to review"
            } else {
                "PgDn to review"
            };
            let hint = if menu.include {
                "Tab Omit chat · Esc Cancel"
            } else {
                "Tab Include chat · Esc Cancel"
            };
            (format!("{status}   {scroll}"), hint)
        }
        Phase::Waiting(_, _) => ("".to_owned(), "Esc Cancel request"),
        Phase::Answer(_, _, AnswerView::Markdown) => (
            if scroll.is_empty() {
                "Review the source before copying".to_owned()
            } else {
                scroll
            },
            "F Follow up · S Source · C Review · R Edit · Esc Close",
        ),
        Phase::Answer(_, _, view) => {
            let detail = if !paint.visible {
                "Resize to review".to_owned()
            } else if paint.offset > paint.reviewed {
                "Home to read skipped lines".to_owned()
            } else if !paint.complete {
                "PgDn to read before copying".to_owned()
            } else {
                menu.error.map_or(scroll, str::to_owned)
            };
            let keys = match (view, paint.complete) {
                (AnswerView::Source, true) => {
                    "F Follow up · C Copy · S Markdown · R Edit · Esc Close"
                }
                (AnswerView::Source, false) => "F Follow up · S Markdown · R Edit · Esc Close",
                (_, true) => "F Follow up · C Copy · R Edit · Esc Close",
                (_, false) => "F Follow up · R Edit · Esc Close",
            };
            (detail, keys)
        }
        Phase::Failed(_) => (scroll, "Esc Close"),
    };
    let rect = centered_rect(area, width, height);
    let block = modal_block(title.to_owned(), theme.accent, &theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let mut visible = visible;
    visible.resize_with(rows, Line::default);
    visible.push(Line::styled(detail, accent));
    visible.push(Line::styled(controls, theme.muted_style()));
    frame.render_widget(Paragraph::new(visible), inner);
    paint
}
