//! Review the exact loaded prompt, not its clipped Timeline snippet.
//! A page counts only when all its rows and the action footer fit.
use super::{markdown, modal_block, workspace_paths, Theme, WrapMode};
use crate::tui::find::timeline::{Page, Review, Rewind};
use opencode_storage::snapshots::{RewindAction, RewindPreview};
use ratatui::{
    style::Style,
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
    Frame,
};
use std::borrow::Cow;

pub(super) fn draw(frame: &mut Frame, review: &Review) -> Option<Page> {
    let area = frame.area();
    let theme = Theme::default();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let small = |frame: &mut Frame| {
        frame.render_widget(
            Paragraph::new("Enlarge for preview · Esc Back")
                .wrap(Wrap { trim: true })
                .style(theme.muted_style()),
            area,
        );
        None
    };
    if area.width < 44 || area.height < 8 {
        return small(frame);
    }
    if let Some(rewind) = &review.rewind {
        return match rewind {
            Rewind::Checking(_) => {
                frame.render_widget(
                    Paragraph::new("Checking rewind… · Esc Back").style(theme.muted_style()),
                    area,
                );
                Some(Page::default())
            }
            Rewind::Ready(preview) => {
                draw_rewind(frame, review, preview, &theme).or_else(|| small(frame))
            }
        };
    }
    let width = usize::from(area.width - 2);
    let size = usize::from(area.height - 6);
    let Some((rows, page)) = prompt_page(&review.source.text, width, size, &review.page, &theme)
    else {
        return small(frame);
    };
    let end = (page.top + size).min(page.total);
    let title = if let Some(picker) = &review.fork {
        let preview = picker.preview.as_ref()?;
        format!("Fork before prompt #{}?", preview.number)
    } else {
        format!("Timeline · Prompt {}", review.source.index + 1)
    };
    let block = modal_block(title, theme.accent, &theme);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut body = Vec::with_capacity(size + 4);
    body.push(Line::styled(
        format!("Rows {}–{} of {}", page.top + 1, end, page.total),
        theme.muted_style(),
    ));
    body.extend(rows.into_iter().skip(page.top).take(size));
    body.resize(size + 1, Line::default());
    body.push(Line::styled(
        if review.paste_blocked {
            "Paste ignored"
        } else if review.fork.is_none() && review.source.message.is_some() && page.complete() {
            "⇥ Tab · ↵ Line break · R Rewind · J Jump"
        } else {
            "⇥ Tab · ↵ Line break"
        },
        theme.muted_style(),
    ));
    body.push(Line::styled(
        if review.fork.is_some() {
            "Copy earlier chat · draft stays unsent"
        } else {
            "Other apps can read the clipboard"
        },
        Style::new().fg(theme.warning),
    ));
    let hint = if page.complete() {
        if review.fork.is_some() {
            "PgUp/Dn · Ctrl+Y Fork · Esc Back"
        } else if review.source.message.is_some() {
            "PgUp/Dn · F Fork · Ctrl+Y Copy · Esc Back"
        } else {
            "PgUp/PgDn · Ctrl+Y Copy · Esc Back"
        }
    } else if end == page.total && page.seen < end {
        "Home to review skipped pages · Esc Back"
    } else {
        "PgDn to review more · Esc Back"
    };
    body.push(Line::styled(hint, Style::new().fg(theme.accent_soft)));
    frame.render_widget(Paragraph::new(body), inner);
    Some(page)
}

fn draw_rewind(
    frame: &mut Frame,
    review: &Review,
    preview: &RewindPreview,
    theme: &Theme,
) -> Option<Page> {
    use std::fmt::Write;
    let area = frame.area();
    if area.width < 50 || area.height < 10 {
        return None;
    }
    let width = usize::from(area.width - 2);
    let size = usize::from(area.height - 7);
    let mut changes = String::new();
    for (name, action) in preview.files() {
        let verb = match action {
            RewindAction::Restore => "Replace",
            RewindAction::Recreate => "Recreate",
            RewindAction::Remove => "Delete",
            RewindAction::AlreadyAbsent => "Keep absent",
        };
        if !changes.is_empty() {
            changes.push('\n');
        }
        write!(changes, "{verb} · {name}").ok()?;
    }
    if changes.is_empty() {
        changes.push_str("No workspace files will change.")
    }
    let (rows, page) = prompt_page(&changes, width, size, &review.page, theme)?;
    let end = (page.top + size).min(page.total);
    let block = modal_block("Rewind from this prompt?".into(), theme.warning, theme);
    let inner = block.inner(area);
    let removed = preview.review().removed_messages();
    let paths = preview.files().len();
    let plural = |n| if n == 1 { "" } else { "s" };
    let summary = format!(
        "Remove {removed} message{} · {paths} file path{}",
        plural(removed),
        plural(paths)
    );
    if summary.len() > width {
        return None;
    }
    let mut body = Vec::with_capacity(size + 5);
    body.push(Line::styled(summary, theme.muted_style()));
    body.push(Line::styled(
        format!("Rows {}–{} of {}", page.top + 1, end, page.total),
        theme.muted_style(),
    ));
    body.extend(rows.into_iter().skip(page.top).take(size));
    body.resize(size + 2, Line::default());
    body.push(Line::styled(
        "Keep this prompt as an unsent draft.",
        theme.muted_style(),
    ));
    body.push(Line::styled(
        "Permanent · /redo cannot restore this history",
        Style::new().fg(theme.warning),
    ));
    let hint = if review.paste_blocked {
        "Paste ignored · Home Review · Esc Back"
    } else if page.complete() {
        "Ctrl+R Rewind · PgUp/Dn Review · Esc Back"
    } else if end == page.total && page.seen < end {
        "Home to review skipped pages · Esc Back"
    } else {
        "PgDn to review files · Esc Back"
    };
    body.push(Line::styled(hint, Style::new().fg(theme.accent_soft)));
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(body), inner);
    Some(page)
}

/// Preserve literal wrap boundaries and count only contiguously viewed pages.
pub(super) fn prompt_page(
    prompt: &str,
    width: usize,
    size: usize,
    previous: &Page,
    theme: &Theme,
) -> Option<(Vec<Line<'static>>, Page)> {
    if width < 2 || size == 0 {
        return None;
    }
    let mut rows = Vec::new();
    let mut lines = prompt.split('\n').peekable();
    while let Some(line) = lines.next() {
        let text = if line.contains('\t') {
            Cow::Owned(line.replace('\t', "⇥"))
        } else {
            Cow::Borrowed(line)
        };
        for range in markdown::wrap_ranges(&text, width - 1, WrapMode::Hard) {
            let end = range.end == text.len();
            let mut shown = workspace_paths::path_line(&text[range]);
            if end && lines.peek().is_some() {
                shown.spans.push(Span::styled("↵", theme.muted_style()));
            }
            if shown.width() > width {
                return None;
            }
            rows.push(shown);
        }
    }
    let mut page =
        if previous.width == width && previous.size == size && previous.total == rows.len() {
            previous.clone()
        } else {
            Page {
                width,
                size,
                total: rows.len(),
                ..Default::default()
            }
        };
    page.top = page.top.min(page.total.saturating_sub(size));
    let end = (page.top + size).min(page.total);
    if page.top <= page.seen {
        page.seen = page.seen.max(end);
    }
    Some((rows, page))
}
