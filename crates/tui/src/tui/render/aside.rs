//! A side answer replaces the review in the same private surface. Only
//! contiguous, fully painted pages of the exact request enable sending.
#[path = "aside_lookup.rs"]
mod lookup;
#[path = "aside_saved.rs"]
mod saved;

use super::{centered_rect, modal_block, render_text_block, Frame, Line, Paragraph, Style, Theme};
use crate::tui::{
    aside::{escaped_source, AnswerView, Menu, Paint, Phase},
    keymap::{Action, Keymap},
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

fn block(title: String, expanded: bool, theme: &Theme, keymap: &Keymap) -> super::Block<'static> {
    let frame = modal_block(title, theme.accent, theme);
    let close = keymap
        .modal_hint(Action::AsideClose)
        .unwrap_or_else(|| "Ctrl+C".to_owned());
    let hint = if let Some(key) = keymap.modal_hint(Action::AsideFullscreen) {
        let verb = if expanded { "Restore" } else { "Full screen" };
        format!(" {key} {verb} · {close} Close thread ")
    } else {
        format!(" {close} Close thread ")
    };
    frame.title_bottom(Line::styled(hint, theme.keycap()))
}

pub(super) fn draw(frame: &mut Frame, menu: &Menu, blurred: bool, keymap: &Keymap) -> Paint {
    let area = frame.area();
    let (width, height) = if menu.expanded {
        (area.width, area.height)
    } else {
        (
            area.width.saturating_sub(2).min(94),
            area.height.saturating_sub(2),
        )
    };
    let theme = Theme::default();
    let text = Style::new().fg(theme.text);
    let accent = Style::new().fg(theme.accent);
    let warning = Style::new().fg(theme.warning);
    if width < 50 || height < 10 {
        let hint = if !menu.expanded && area.width >= 50 && area.height >= 10 {
            keymap.modal_hint(Action::AsideFullscreen)
        } else {
            None
        };
        let message = hint.map_or_else(
            || "Resize for /btw · Esc Close".to_owned(),
            |key| format!("Resize for /btw · {key} Full screen · Esc Close"),
        );
        frame.render_widget(Paragraph::new(message).style(warning), area);
        return Paint::default();
    }
    let columns = usize::from(width - 4);
    let rows = usize::from(height - 4);
    if blurred {
        frame.render_widget(
            Paragraph::new("Focus this terminal to review /btw").style(accent),
            area,
        );
        return Paint::default();
    }
    if let Some(panel) = menu.saved.panel.as_deref() {
        return saved::draw(frame, menu, panel, width, height, &theme, keymap);
    }
    let mut cursor = None;
    let mut lines = Vec::new();
    let title = match &menu.phase {
        Phase::Edit => {
            let hint = if menu.selection.is_some() {
                "Ask about the selected passage only. Enter reviews the exact text and cost. No other messages, files or tools are included."
            } else if menu.saved.origin.is_some() {
                "Continuing a saved copy. Enter reviews the request. Only another explicit save replaces the copy. Ctrl+N starts fresh."
            } else if menu.history.is_empty() {
                "Ask about this chat without adding a turn. Review the exact text and cost before sending. Closing discards unsaved answers."
            } else {
                "Recent side answers will be quoted for review. Ctrl+N removes them. Closing discards unsaved exchanges."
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
            if menu.selection.is_some() {
                "Ask about selection · /btw"
            } else if menu.history.is_empty() {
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
            if let Some(error) = menu.error {
                lines.extend(render_text_block(error, columns, warning, &[]));
            }
            if let Some(active) = &review.exploration {
                lookup::policy(&mut lines, active, columns, &theme);
            } else {
                lines.extend(render_text_block("No tools or attachments. By default TruongCode saves usage only. The question and answer stay out of chat history.",columns,text,&[]));
            }
            if menu.turn.is_some() {
                lines.extend(render_text_block("Separate request. Context stops at the main prompt and excludes its streaming reply.", columns,text,&[]));
            }
            lines.push(Line::default());
            let heading = if review.selection.is_some() {
                "Text to send · Selected passage".to_owned()
            } else {
                format!("Text to send · {} chat excerpts", review.entries)
            };
            lines.extend(render_text_block(&heading, columns, accent, &[]));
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
            if review.exploration.is_some() || review.selection.is_some() {
                lookup::literal(&mut lines, &review.body, columns, text);
            } else {
                lines.extend(render_text_block(&review.body, columns, text, &[]));
            }
            "Review side question"
        }
        Phase::Lookup(_, plan) => lookup::review(&mut lines, &plan.request, columns, &theme),
        Phase::Looking(..) => {
            lines.extend(render_text_block(
                "Waiting for the approved source. A separate review is required to send the result.",
                columns, text, &[],
            ));
            "Reading source · /btw"
        }
        Phase::Waiting(review, _) => {
            lines.extend(render_text_block(
                if review.exploration.as_ref().is_some_and(|active| !active.choices().is_empty()) {
                    "Waiting for an answer or a proposed lookup. Cancelling does not reverse charges already incurred."
                } else if menu.turn.is_some() {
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

    let mut paint = if menu.paint.screen == Some(area.as_size())
        && menu.paint.saved.is_none()
        && menu.paint.width == width
        && menu.paint.height == height
    {
        menu.paint
    } else {
        Paint::default()
    };
    paint.screen = Some(area.as_size());
    paint.empty_edit = menu.can_browse();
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
            if menu.can_browse() {
                "Enter Review · Ctrl+S Saved · Esc Close"
            } else if menu.history.is_empty() && menu.saved.origin.is_none() {
                "Enter Review · Esc Close"
            } else {
                "Enter Review · Ctrl+N New · Esc Close"
            },
        ),
        Phase::Review(_) | Phase::Lookup(..) => {
            let status = if !paint.visible {
                "Resize to review"
            } else if paint.complete && matches!(menu.phase, Phase::Lookup(..)) {
                "Ctrl+L Run once"
            } else if paint.complete {
                "Ctrl+Y Send once"
            } else if paint.offset > paint.reviewed {
                "Home to review"
            } else {
                "PgDn to review"
            };
            let controls = if menu.selection.is_some() {
                "Selection only · Esc Cancel"
            } else {
                lookup::controls(menu)
            };
            (format!("{status}   {scroll}"), controls)
        }
        Phase::Waiting(_, _) => ("".to_owned(), "Esc Cancel request"),
        Phase::Looking(..) => ("".to_owned(), "Esc Cancel lookup"),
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
    let title = if matches!(menu.phase, Phase::Answer(..)) {
        let draft = if menu.destination.is_some() && paint.complete {
            " · H Draft"
        } else {
            ""
        };
        let full = format!("{title} · Ctrl+S Save{draft}");
        if super::Span::raw(&full).width() <= columns {
            full
        } else {
            format!("Escaped tabs and \\ · Ctrl+S Save{draft}")
        }
    } else {
        title.to_owned()
    };
    let block = block(title, menu.expanded, &theme, keymap);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let mut visible = visible;
    visible.resize_with(rows, Line::default);
    let detail = if matches!(menu.phase, Phase::Answer(..)) {
        menu.error
            .map_or(detail, |note| super::truncate_display(note, columns))
    } else {
        detail
    };
    visible.push(Line::styled(detail, accent));
    visible.push(Line::styled(controls, theme.muted_style()));
    frame.render_widget(Paragraph::new(visible), inner);
    paint
}
