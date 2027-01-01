use super::{
    centered_rect, modal_block, render_text_block, Clear, Frame, Line, Paragraph, Rect, Style,
    Text, Theme,
};
use super::{Modifier, Span};
use crate::tui::excerpt::{Phase, Review};
use std::ops::Range;

/// Produce one set of UTF-8 offsets for the preview text, including every
/// space in code and the word separator at a soft break. The heading, path
/// and action hint are outside the searchable body.
struct Body {
    text: zeroize::Zeroizing<String>,
    rows: Vec<Range<usize>>,
}

impl Body {
    fn new(text: &str, width: usize) -> Self {
        let text = zeroize::Zeroizing::new(super::markdown::sanitize(text));
        let mut rows = Vec::new();
        let mut at = 0;
        for raw in text.split('\n') {
            let parts = super::markdown::wrap_ranges(raw, width, super::WrapMode::Word);
            rows.extend(parts.into_iter().map(|r| at + r.start..at + r.end));
            at += raw.len() + 1;
        }
        Self { text, rows }
    }

    fn line(&self, row: &Range<usize>, hit: Option<&Range<usize>>, theme: &Theme) -> Line<'static> {
        let style = Style::new().fg(theme.text);
        let text = &self.text[row.clone()];
        let Some(hit) = hit.filter(|h| h.start < row.end && row.start < h.end) else {
            return Line::styled(text.to_owned(), style);
        };
        // A literal character can be one member of a grapheme. Highlight
        // the full cell so the match does not split a combining sequence.
        let (mut start, mut end, mut byte) = (text.len(), 0, 0);
        for grapheme in Span::raw(text).styled_graphemes(style) {
            let next = byte + grapheme.symbol.len();
            if row.start + byte < hit.end && hit.start < row.start + next {
                start = start.min(byte);
                end = next;
            }
            byte = next;
        }
        if end <= start {
            return Line::styled(text.to_owned(), style);
        }
        Line::from(vec![
            Span::styled(text[..start].to_owned(), style),
            Span::styled(
                text[start..end].to_owned(),
                style
                    .fg(theme.ink)
                    .bg(theme.accent)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            ),
            Span::styled(text[end..].to_owned(), style),
        ])
    }
}

fn confirmation(review: &Review) -> &'static str {
    let request = review.ticket.reference.as_ref();
    let global = request
        .is_some_and(|target| target.scope() == opencode_integrations::config::ConfigScope::Global);
    if request.is_some_and(|target| target.ranged()) {
        return if global {
            "This global file may be outside the project. Enter checks the full file. Only selected lines appear in the preview. Ctrl+Y adds them to your draft. Nothing is sent."
        } else {
            "Enter checks the full file. Only selected lines appear in the preview. Ctrl+Y adds them to your draft. Nothing is sent."
        };
    }
    if global {
        return if review.ticket.source.directory() {
            "This global folder may be outside the project. Enter previews names only. Tab chooses an entry. Ctrl+Y adds the listing to your draft. Nothing is sent."
        } else {
            "This global file may be outside the project. Enter previews text. Ctrl+Y adds it to your draft. Nothing is sent."
        };
    }
    if review.ticket.source.directory() {
        "Enter previews visible names only. Tab chooses an entry. Ctrl+Y adds the listing to your draft. Nothing is sent."
    } else {
        "Enter previews text. Ctrl+Y adds the full preview to your draft. Nothing is sent."
    }
}

fn layout(area: Rect, review: &Review) -> (Rect, Vec<Line<'static>>, usize) {
    // Use extra space for long alias-relative names. The entire source
    // and confirmation must fit before Enter can authorize a read.
    let (columns, rows) = if review.ticket.reference.is_some() && review.ticket.path.len() > 200 {
        (180, 42)
    } else {
        (102, 24)
    };
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(columns),
        area.height.saturating_sub(2).min(rows),
    );
    let width = usize::from(rect.width.saturating_sub(2));
    if width < 36 {
        return (rect, Vec::new(), 0);
    }
    let label = review.ticket.label();
    let path = if review.ticket.named() {
        super::markdown::wrap_ranges(&label, width, super::WrapMode::Hard)
            .into_iter()
            .map(|range| super::workspace_paths::path_line(&label[range]))
            .collect()
    } else {
        render_text_block(&label, width, Style::new(), &[])
    };
    let page = usize::from(rect.height.saturating_sub(5)).saturating_sub(path.len());
    if review.ticket.source.context()
        && matches!(review.phase, Phase::Confirm)
        && page < render_text_block(confirmation(review), width, Style::new(), &[]).len()
    {
        return (rect, path, 0);
    }
    (rect, path, page)
}

pub(super) fn prepare(area: Rect, review: &mut Review, unobscured: bool) {
    if let Phase::Choosing(menu) = &review.phase {
        let page = super::reference::page(area, menu);
        review.visible = unobscured && page > 0;
        review.armed = None;
        review.page = page;
        return;
    }
    let (rect, _, page) = layout(area, review);
    review.visible = unobscured && page >= 3;
    review.armed = None;
    review.page = page;
    if let Some(text) = review.phase.text() {
        if review.visible {
            let width = usize::from(rect.width.saturating_sub(2));
            let body = Body::new(text, width);
            review.total = body.rows.len();
            review.offset = if let Some(find) = &mut review.find {
                find.locate(&body.text, &body.rows, page)
            } else {
                review.offset.min(review.total.saturating_sub(page))
            };
            review.page_start = body.rows.get(review.offset).map_or(0, |row| row.start);
        }
    }
}

pub(super) fn draw(frame: &mut Frame, area: Rect, review: &Review, theme: &Theme) {
    if let Phase::Choosing(menu) = &review.phase {
        return super::reference::draw(frame, area, menu, theme, review.can_ascend());
    }
    let (rect, path, page) = layout(area, review);
    let source = review.ticket.source;
    let title = match review.phase {
        _ if review.find.is_some() => "Find in preview",
        Phase::Confirm if source.directory() => "List this folder?",
        Phase::Confirm if source.context() => "Read this file?",
        Phase::Confirm => "Read file lines?",
        Phase::Reading if review.ticket.named() => "Checking local reference",
        Phase::Reading if source.directory() => "Checking folder access",
        Phase::Catalog(_) | Phase::Choosing(_) => "Named references",
        Phase::Reference(_) => "Preview reference",
        Phase::Reading => "Checking file access",
        Phase::Preview(_) if source.context() => "Preview local context",
        Phase::Preview(_) => "Preview selected lines",
        Phase::Failed(_) => "No text added",
    };
    let title = super::reference::navigation_title(title, rect, review.can_ascend());
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if page < 3 {
        frame.render_widget(
            Paragraph::new("Enlarge this window to review the path and action. Esc to cancel.")
                .wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
        return;
    }
    let mut lines = path
        .into_iter()
        .map(|line| line.style(Style::new().fg(theme.accent_soft)))
        .collect::<Vec<_>>();
    lines.push(Line::default());
    let width = usize::from(inner.width);
    let normal = Style::new().fg(theme.text);
    match &review.phase {
        Phase::Choosing(_) => return,
        Phase::Confirm if source.context() => {
            let message = confirmation(review);
            lines.extend(render_text_block(message, width, normal, &[]));
        }
        Phase::Confirm => {
            lines.extend(render_text_block("Read the selected lines for a local preview. Nothing is sent. Use Ctrl+Y on the preview to add the text to your draft.",width,normal,&[]));
        }
        Phase::Reading => {
            let what = if review.ticket.named() {
                "Checking reference…"
            } else if source.directory() {
                "Checking folder access…"
            } else {
                "Waiting for the file…"
            };
            lines.push(Line::styled(what, theme.muted_style()));
        }
        Phase::Failed(error) => {
            lines.extend(render_text_block(
                error,
                width,
                Style::new().fg(theme.warning),
                &[],
            ));
        }
        Phase::Preview(_) | Phase::Reference(_) | Phase::Catalog(_) => {
            let Some(text) = review.phase.text() else {
                return;
            };
            let body = Body::new(text, width);
            let count = body.rows.len();
            let find = review.find.as_ref();
            let start = find
                .map_or(review.offset, |f| f.top)
                .min(count.saturating_sub(page));
            let hit = find.and_then(|f| f.hit.as_ref());
            lines.extend(
                body.rows
                    .iter()
                    .skip(start)
                    .take(page)
                    .map(|row| body.line(row, hit, theme)),
            );
            let status = if let Some(find) = find {
                let label = if find.query.trim().is_empty() {
                    "Type to find".to_owned()
                } else if find.count == 0 {
                    "No matches".to_owned()
                } else {
                    format!("{}/{}", find.number + 1, find.count)
                };
                let room = width.saturating_sub(label.len() + 3);
                format!("{label} › {}", super::tail_display(&find.query, room))
            } else if review.can_browse() {
                if count > page {
                    format!(
                        "Tab choose entry · Rows {}–{} of {count}",
                        start + 1,
                        start + page
                    )
                } else {
                    "Tab choose entry · Ctrl+Y add list".to_owned()
                }
            } else if matches!(review.phase, Phase::Catalog(_)) {
                if count > page {
                    format!("Rows {}–{} of {count} · PgUp/PgDn", start + 1, start + page)
                } else {
                    "Esc to return to your draft".to_owned()
                }
            } else if count > page {
                format!(
                    "Rows {}–{} of {count} · insert all",
                    start + 1,
                    start + page
                )
            } else if review.ticket.source.inline() {
                "Ctrl+Y appends to your draft".to_owned()
            } else {
                "Insert as editable prompt text".to_owned()
            };
            lines.push(Line::default());
            lines.push(Line::styled(status, Style::new().fg(theme.secondary)));
        }
    }
    frame.render_widget(Paragraph::new(Text::from(lines)), inner);
}
