//! Transient shell pane. Only sanitized plain spans reach the screen.
use super::{
    centered_rect, modal_block, truncate_display, Clear, Frame, Line, Modifier, Paragraph, Rect,
    Span, Style, Theme,
};
use crate::tui::{
    app::job_pointer,
    markdown::{wrap_ranges, WrapMode},
    state::jobs::{Menu, OutputLayout, Page, Tail},
};

use std::sync::Arc;

pub(super) fn geometry(area: Rect) -> Option<Rect> {
    if area.width < 52 || area.height < 11 {
        return None;
    }
    Some(centered_rect(
        area,
        area.width.saturating_sub(4).min(104),
        area.height.saturating_sub(2).min(30),
    ))
}

// Keep pause and follow shortcuts intact at the minimum panel width.
fn output_summary(tail: &Tail, width: usize) -> &'static str {
    match (tail.earlier, tail.pending_line) {
        (true, true) => {
            const FULL: &str = "Older output omitted · Incomplete line withheld";
            if Span::raw(FULL).width() <= width {
                FULL
            } else {
                "Truncated · Line pending"
            }
        }
        (true, false) => "Older output omitted",
        (false, true) => "Incomplete line withheld",
        (false, false) if tail.clipped => "Filtered or partial output",
        (false, false) => "Recent output",
    }
}

impl OutputLayout {
    fn new(tail: &Tail, width: usize) -> Self {
        // Shell output is literal. Preserve indentation and continuation
        // spaces without allocating a styled string for each grapheme.
        let rows = tail
            .lines
            .iter()
            .enumerate()
            .flat_map(|(index, line)| {
                wrap_ranges(line, width, WrapMode::Word)
                    .into_iter()
                    .map(move |range| (index, range))
            })
            .collect();
        Self {
            source: Arc::downgrade(&tail.lines),
            width,
            rows,
        }
    }

    fn for_view(menu: &Menu, tail: &Tail, width: usize) -> Arc<Self> {
        menu.layout
            .as_ref()
            .filter(|layout| {
                layout.width == width && layout.source.ptr_eq(&Arc::downgrade(&tail.lines))
            })
            .cloned()
            .unwrap_or_else(|| Arc::new(Self::new(tail, width)))
    }

    fn page<'a, 'b: 'a>(
        &'a self,
        tail: &'b Tail,
        offset: usize,
        count: usize,
    ) -> impl Iterator<Item = &'b str> + 'a {
        self.rows
            .iter()
            .skip(offset)
            .take(count)
            .map(move |(index, range)| &tail.lines[*index][range.clone()])
    }
}

fn has_text(line: &str) -> bool {
    !line.trim().is_empty() && line != "[line hidden]"
}

/// Reconstruct the exact displayed rows. A wrapped line cut off above or
/// below the viewport must never bring unseen text to the clipboard.
pub(in crate::tui) fn copy_page(page: &Page) -> Option<zeroize::Zeroizing<String>> {
    let layout = OutputLayout::new(&page.snapshot, page.width);
    let mut text = zeroize::Zeroizing::new(String::new());
    let mut visible = false;
    for (i, line) in layout
        .page(&page.snapshot, page.offset, page.rows)
        .enumerate()
    {
        if i != 0 {
            text.push('\n');
        }
        visible |= has_text(line);
        text.push_str(line);
    }
    visible.then_some(text)
}

pub(super) fn prepare(area: Rect, screen: ratatui::layout::Size, menu: &mut Menu, clear: bool) {
    // Reflow the copy page inside the dialog, but check for resize
    // against the physical terminal that produced the frame.
    menu.check_screen(screen);
    menu.reviewed = None;
    let Some(rect) = geometry(area).filter(|_| clear && menu.focused) else {
        menu.disarm();
        return;
    };
    menu.screen = menu.pending.is_none().then_some(screen);
    menu.page = usize::from(rect.height.saturating_sub(6)).max(1);
    if let Some(tail) = &menu.output {
        let width = usize::from(rect.width.saturating_sub(2));
        let layout = OutputLayout::for_view(menu, tail, width);
        menu.layout = Some(layout.clone());
        // Keep a reader at the end of the same reviewed output when a
        // resize wraps its final lines. Preserve an earlier scroll position.
        let at_end = menu.offset >= menu.limit;
        menu.limit = layout.rows.len().saturating_sub(menu.page);
        menu.offset = if at_end {
            menu.limit
        } else {
            menu.offset.min(menu.limit)
        };
        if menu.screen.is_some()
            && menu.follow.is_none()
            && menu.confirm.is_none()
            && tail.captured
            && layout.page(tail, menu.offset, menu.page).any(has_text)
        {
            menu.reviewed = menu.row().map(|row| Page {
                key: row.key.clone(),
                snapshot: tail.clone(),
                offset: menu.offset,
                rows: menu.page,
                width,
            });
        }
    }
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &crate::tui::state::AppState,
    menu: &Menu,
    theme: &Theme,
    keys: &crate::tui::keymap::ActivityHints,
) -> Option<Box<job_pointer::Frame>> {
    let Some(rect) = geometry(area) else {
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new("Enlarge to 52×11 to review jobs. Esc closes.").style(theme.base()),
            area,
        );
        return None;
    };
    let mut pointer = job_pointer::Frame::new(state, menu, frame.area().as_size(), rect);
    frame.render_widget(Clear, rect);
    let block = modal_block(
        "Background jobs · current chat".to_owned(),
        theme.accent,
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let width = usize::from(inner.width);
    let page = usize::from(inner.height.saturating_sub(4)).max(1);
    let heading = Style::new()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let danger = Style::new().fg(theme.warning).add_modifier(Modifier::BOLD);
    let mut lines = Vec::new();
    if let Some(target) = &menu.confirm {
        lines.push(Line::styled(format!("Stop {}?", target.id), danger));
        lines.push(Line::from("This asks the running process group to stop."));
        lines.push(Line::from("Unfinished work may be lost."));
        lines.push(Line::from(""));
        lines.push(Line::styled("Ctrl+Y  Stop this shell    Esc  Back", danger));
    } else if menu.pending.is_some() {
        lines.push(Line::styled("Checking shell permissions…", heading));
        lines.push(Line::from("Esc  Cancel"));
    } else if let (Some(tail), Some(row)) = (&menu.output, menu.row()) {
        let following = menu.follow.is_some();
        let heading_text = if following {
            "Following output"
        } else {
            "output snapshot"
        };
        let mut title = format!("{} · {}", row.key.id, row.label());
        if let Some(outcome) = row.outcome() {
            title.push_str(" · ");
            title.push_str(&outcome);
        }
        // Preserve the entire ID and numeric result at the minimum width.
        // The snapshot suffix may shorten, never the last digit of a code.
        let room = width.saturating_sub(Span::raw(&title).width() + 3);
        if heading_text.len() <= room {
            title.push_str(" · ");
            title.push_str(heading_text);
        } else if room >= "snapshot".len() {
            title.push_str(" · snapshot");
        }
        lines.push(Line::styled(title, heading));
        let controls = if following {
            "↑ pauses"
        } else if row.can_stop() && menu.focused {
            "Home · End follow"
        } else {
            "Home · End"
        };
        let summary = output_summary(tail, width.saturating_sub(Span::raw(controls).width() + 3));
        lines.push(Line::styled(
            format!("{summary} · {controls}"),
            theme.muted_style(),
        ));
        let body = OutputLayout::for_view(menu, tail, width);
        lines.extend(body.page(tail, menu.offset, page).map(Line::from));
        if let Some(notice) = menu.notice {
            lines.push(Line::styled(
                truncate_display(notice, width),
                theme.muted_style(),
            ));
        }
        lines.push(Line::styled(
            if following {
                "Home pause  ↑↓ Scroll  F5 Refresh  Esc Back"
            } else if menu.reviewed.is_some() {
                "↑↓ Scroll  o Copy page  F5 Refresh  Esc Back"
            } else {
                "↑↓  Scroll    F5  Refresh    Esc  Back"
            },
            heading,
        ));
    } else {
        // A shell ID occupies eleven cells, the longest state nine and
        // "signal " plus a positive i32 at most seventeen.
        let elapsed = if width >= 49 { "Elapsed" } else { "Age" };
        lines.push(Line::styled(
            format!(
                "  {:<11} {:<9} {:<17} {elapsed}",
                "Shell ID", "State", "Result"
            ),
            heading,
        ));
        let top = menu.selected.saturating_sub(page - 1);
        for (i, row) in menu.rows.iter().enumerate().skip(top).take(page) {
            let (prefix, style) = if menu.selected == i {
                (
                    "›",
                    Style::new()
                        .fg(theme.text)
                        .bg(theme.selection_bg)
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                (" ", theme.base())
            };
            let text = format!(
                "{prefix} {:<11} {:<9} {:<17} {}s",
                row.key.id,
                row.label(),
                row.outcome().unwrap_or_default(),
                row.elapsed_ms / 1000
            );
            let cells = Span::raw(&text).width();
            if let Some(frame) = pointer
                .as_deref_mut()
                .filter(|_| cells <= width && keys.select.is_some())
            {
                let area = Rect::new(inner.x, inner.y + lines.len() as u16, cells as u16, 1);
                frame.add(area, i, row);
            }
            lines.push(Line::from(Span::styled(
                truncate_display(&text, width),
                style,
            )));
        }
        if menu.rows.is_empty() && menu.notice.is_none() {
            lines.push(Line::from("No active or unreported background shells."));
        }
        if let Some(notice) = menu.notice {
            lines.push(Line::styled(truncate_display(notice, width), danger));
        }
        let mut controls = keys.select.as_ref().map_or_else(
            || "F5  Refresh    Esc  Close".to_owned(),
            |key| format!("{key}  Output    F5  Refresh    Esc  Close"),
        );
        if pointer
            .as_deref()
            .is_some_and(|frame| menu.pointer.again(frame))
        {
            let hint = "   Click again";
            if Span::raw(&controls).width() + hint.len() <= width {
                controls.push_str(hint);
            } else if let Some(key) = &keys.select {
                let short = format!("Click again or {key}  Output  F5  Esc");
                if Span::raw(&short).width() <= width {
                    controls = short;
                }
            }
        }
        lines.push(Line::styled(controls, heading));
        if menu.row().is_some_and(|r| r.can_stop()) {
            if let Some(key) = &keys.stop {
                lines.push(Line::styled(
                    format!("{key}  Review stop"),
                    theme.muted_style(),
                ));
            }
        }
    }
    frame.render_widget(Paragraph::new(lines).style(theme.base()), inner);
    pointer
}
