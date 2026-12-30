//! Review the exact loaded prompt, not its clipped Timeline snippet.
//! A page counts only when all its rows and the action footer fit.
use super::{markdown, modal_block, workspace_paths, Theme, WrapMode};
use crate::tui::find::timeline::{actions::QUERY_LIMIT, Page, Redo, Review, Rewind};
use opencode_storage::snapshots::RewindAction;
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
    if let Some(menu) = &review.actions {
        if !review.can_search() || !review.page.complete() || review.screen != Some(area.as_size())
        {
            return small(frame);
        }
        // Leave room for both borders and the title glyph. The filter
        // only retains printable ASCII, so each byte needs one cell.
        let room = usize::from(area.width.saturating_sub(4));
        const SEARCH: &str = "Search actions · ";
        let title = if menu.rejected {
            format!("{SEARCH}{QUERY_LIMIT} ASCII chars max")
        } else if menu.query.is_empty() {
            "Message actions · Search actions".to_string()
        } else if menu.query.len() + SEARCH.chars().count() > room {
            format!("Find · {}", menu.query)
        } else {
            format!("{SEARCH}{}", menu.query)
        };
        let block = modal_block(title, theme.accent, &theme);
        let inner = block.inner(area);
        frame.render_widget(block, area);
        let count = menu.matches().count();
        let rows = usize::from(inner.height.saturating_sub(1)).min(7);
        let start = super::visible_window(menu.index, count, rows);
        let mut lines = Vec::with_capacity(rows + 1);
        for (i, action) in menu.matches().enumerate().skip(start).take(rows) {
            lines.push(if menu.index == i {
                Line::styled(
                    format!("› {}", action.label()),
                    Style::new().fg(theme.accent),
                )
            } else {
                Line::styled(format!("  {}", action.label()), theme.base())
            });
        }
        if lines.is_empty() {
            lines.push(Line::styled("No matching actions", theme.muted_style()));
        }
        lines.resize(rows, Line::default());
        let hint = if count == 0 {
            "Ctrl+U Clear · Esc Back"
        } else if start + rows < count {
            "↑↓ Select · Enter Open · Esc Back · ↓ More"
        } else if !menu.query.is_empty() {
            "↑↓ · Enter Open · Ctrl+U Clear · Esc Back"
        } else {
            "↑↓ Select · Enter Open · Esc Back"
        };
        let mut hint = Line::styled(hint, theme.muted_style());
        let edges = Span::styled(" · Home / End", theme.muted_style());
        if count > 1 && hint.width() + edges.width() <= usize::from(inner.width) {
            hint.push_span(edges);
        }
        lines.push(hint);
        frame.render_widget(Paragraph::new(lines), inner);
        return Some(review.page.clone());
    }
    if let Some(rewind) = &review.rewind {
        return match rewind {
            Rewind::Checking(_) => {
                frame.render_widget(
                    Paragraph::new(if review.reuse.is_some() {
                        "Checking turn undo… · Esc Back"
                    } else {
                        "Checking rewind… · Esc Back"
                    })
                    .style(theme.muted_style()),
                    area,
                );
                Some(Page::default())
            }
            Rewind::Ready(preview) => draw_scope(
                frame,
                &theme,
                Scope::Undo(review),
                preview.review().removed_messages(),
                preview.files(),
            )
            .or_else(|| small(frame)),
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
        let hint = if review.can_search() && page.complete() {
            " · / Actions"
        } else {
            ""
        };
        format!("Timeline · Prompt {}{hint}", review.source.index + 1)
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
            if width >= 65 {
                "⇥ Tab · ↵ Line break · U Undo · R Rewind · J Jump · K Keep files"
            } else if width >= 50 {
                "⇥ Tab · ↵ Line break · U Undo · R Rewind · J Jump"
            } else {
                "⇥ Tab ↵ Line break  U Undo R Rewind J Jump"
            }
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

pub(super) fn draw_redo(frame: &mut Frame, review: &Redo) -> Option<Page> {
    let theme = Theme::default();
    let area = frame.area();
    frame.render_widget(Clear, area);
    frame.render_widget(Block::new().style(theme.base()), area);
    let files = review
        .files
        .iter()
        .map(|(path, action)| (path.as_str(), *action));
    draw_scope(frame, &theme, Scope::Redo(review), review.messages, files).or_else(|| {
        frame.render_widget(
            Paragraph::new("Enlarge for preview · Esc Back")
                .wrap(Wrap { trim: true })
                .style(theme.muted_style()),
            area,
        );
        None
    })
}

#[derive(Clone, Copy)]
enum Scope<'a> {
    Undo(&'a Review),
    Redo(&'a Redo),
}

fn draw_scope<'a>(
    frame: &mut Frame,
    theme: &Theme,
    scope: Scope<'_>,
    messages: usize,
    files: impl ExactSizeIterator<Item = (&'a str, RewindAction)>,
) -> Option<Page> {
    use std::fmt::Write;
    let area = frame.area();
    if area.width < 50 || area.height < 10 {
        return None;
    }
    let width = usize::from(area.width - 2);
    let size = usize::from(area.height - 7);
    let mut changes = String::new();
    let paths = files.len();
    for (name, action) in files {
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
    let (previous, blocked, title, verb, option, warning, confirm) = match scope {
        Scope::Undo(review) if review.reuse.is_some() => {
            let keep_files =
                matches!(&review.rewind, Some(Rewind::Ready(preview)) if preview.keeps_files());
            (
                &review.page,
                review.paste_blocked,
                if keep_files {
                    "Undo messages and keep files?"
                } else {
                    "Undo from this prompt?"
                },
                "Undo",
                if !review.source.reusable_prompt() {
                    "Attached or forwarded data stays out of drafts."
                } else if review.reuse == Some(true) {
                    "D Reuse prompt as unsent draft [on]"
                } else {
                    "D Reuse prompt as unsent draft [off]"
                },
                "Redo until new work, scope change or exit",
                if keep_files {
                    "Ctrl+K Undo messages · Esc Back"
                } else {
                    "Ctrl+U Undo · PgUp/Dn Review · Esc Back"
                },
            )
        }
        Scope::Undo(review) => (
            &review.page,
            review.paste_blocked,
            "Rewind from this prompt?",
            "Remove",
            "Keep this prompt as an unsent draft.",
            "Permanent · /redo cannot restore this history",
            "Ctrl+R Rewind · PgUp/Dn Review · Esc Back",
        ),
        Scope::Redo(review) => (
            &review.page,
            review.paste_blocked,
            "Redo the undone turn?",
            "Restore",
            if review.clear {
                "Clear the unchanged draft from Undo."
            } else {
                "Keep the current draft."
            },
            "Restore saved changes without rerunning tools",
            "Ctrl+Y Redo · PgUp/Dn Review · Esc Back",
        ),
    };
    let (rows, page) = prompt_page(&changes, width, size, previous, theme)?;
    let end = (page.top + size).min(page.total);
    let block = modal_block(title.into(), theme.warning, theme);
    let inner = block.inner(area);
    let plural = |n| if n == 1 { "" } else { "s" };
    let summary = format!(
        "{verb} {messages} message{} · {paths} file path{}",
        plural(messages),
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
    body.push(Line::styled(option, theme.muted_style()));
    body.push(Line::styled(warning, Style::new().fg(theme.warning)));
    let hint = if blocked {
        "Paste ignored · Home Review · Esc Back"
    } else if page.complete() {
        confirm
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
