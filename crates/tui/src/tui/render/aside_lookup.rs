//! Literal action and source review. Never interpret returned Markdown.
use super::*;
use crate::runtime::aside::{
    explore::{Exploration, MAX_LOOKUPS},
    lookup::LookupReview,
};

pub(super) fn literal(lines: &mut Vec<Line<'static>>, text: &str, columns: usize, style: Style) {
    for row in text.split('\n') {
        for range in wrap_ranges(row, columns, WrapMode::Word) {
            lines.push(Line::styled(row[range].to_owned(), style));
        }
    }
}

pub(super) fn policy(
    lines: &mut Vec<Line<'static>>,
    active: &Exploration,
    columns: usize,
    theme: &Theme,
) {
    let text = Style::new().fg(theme.text);
    let accent = Style::new().fg(theme.accent);
    if active.choices().is_empty() {
        lines.extend(render_text_block(
            "Final answer only. No further lookup proposals.",
            columns,
            accent,
            &[],
        ));
    } else {
        lines.extend(render_text_block(
            &format!(
                "Lookups on for this question · {}",
                active.choices().join(", ")
            ),
            columns,
            accent,
            &[],
        ));
        let description = format!(
            "The model may suggest a draft or up to {MAX_LOOKUPS} read-only lookups. \
             You approve each lookup and each paid request separately."
        );
        lines.extend(render_text_block(&description, columns, text, &[]));
    }
    if !active.is_empty() {
        let note = format!(
            "Quoted sources · {} of {MAX_LOOKUPS}. Sending shares the untrusted text below with the model.",
            active.len()
        );
        lines.extend(render_text_block(
            &note,
            columns,
            Style::new().fg(theme.warning),
            &[],
        ));
    }
    lines.extend(render_text_block(
        "By default only usage is saved. No attachments or changes to chat history.",
        columns,
        text,
        &[],
    ));
}

pub(super) fn review(
    lines: &mut Vec<Line<'static>>,
    plan: &LookupReview,
    columns: usize,
    theme: &Theme,
) -> &'static str {
    let (title, action) = if plan.uses_network() {
        (
            "Review network lookup",
            "Running contacts the exact external URL below. \
             The site will see the request and your network address.",
        )
    } else {
        (
            "Review local lookup",
            "Read-only workspace access. Review the proposed action, location and resolved path.",
        )
    };
    lines.extend(render_text_block(
        action,
        columns,
        Style::new().fg(theme.warning),
        &[],
    ));
    lines.extend(render_text_block(
        "No model call. You will review the result before deciding whether to share it.",
        columns,
        theme.muted_style(),
        &[],
    ));
    lines.push(Line::default());
    literal(
        lines,
        plan.description(),
        columns,
        Style::new().fg(theme.text),
    );
    title
}

pub(super) fn controls(menu: &Menu) -> &'static str {
    let Phase::Review(review) = &menu.phase else {
        return "Esc Decline and close";
    };
    match (
        menu.include,
        review.exploration.as_ref().map(Exploration::is_empty),
    ) {
        (true, None) => "Tab Omit chat · L Lookups · Esc Cancel",
        (false, None) => "Tab Include chat · L Lookups · Esc Cancel",
        (true, Some(true)) => "Tab Omit chat · L Turn off · Esc Cancel",
        (false, Some(true)) => "Tab Include chat · L Turn off · Esc Cancel",
        (true, Some(false)) => "Tab Omit chat · Esc Cancel",
        (false, Some(false)) => "Tab Include chat · Esc Cancel",
    }
}
