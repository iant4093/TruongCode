//! Only host-checked local copies appear in this modal. No saved text is
//! added to the transcript, memory stash previews or Mini's inline footer.
use super::{
    centered_rect, modal_block, render_text_block, truncate_display, visible_window, Clear, Frame,
    Line, Paragraph, Rect, Style, Theme,
};
use crate::tui::{
    app::draft_pointer::Frame as DraftFrame,
    find::timeline::Page,
    markdown::{wrap_line, WrapMode},
    sessions::format_session_age,
    state::{
        stash::{
            filter::{preview, Filter},
            saved::{Entry, Mode, Panel},
        },
        AppState,
    },
};

pub(super) fn preview_width(area: Rect) -> usize {
    usize::from(area.width.saturating_sub(4))
        .min(90)
        .saturating_sub(2)
}

fn filtered_rows(
    area: Rect,
    filter: &Filter,
    selected: usize,
    theme: &Theme,
    keys: &str,
    indices: &mut Vec<usize>,
    mut sample: impl FnMut(usize, usize) -> Option<String>,
) -> Option<Vec<Line<'static>>> {
    let width = preview_width(area);
    let height = usize::from(area.height.saturating_sub(4)).min(16);
    if width < 36 || height < 3 || !filter.fits(width) {
        return None;
    }
    let rows = filter.rows();
    let mut lines = vec![Line::styled(filter.label(), Style::new().fg(theme.accent))];
    if rows.is_empty() {
        lines.push(Line::styled("No matching drafts", theme.muted_style()));
    } else {
        let first = visible_window(filter.rank(selected)?, rows.len(), height - 2);
        for &i in rows.iter().skip(first).take(height - 2) {
            indices.push(i);
            let (marker, style) = if i == selected {
                ("›", Style::new().fg(theme.accent).bg(theme.selection_bg))
            } else {
                (" ", Style::new().fg(theme.text))
            };
            lines.push(Line::styled(
                format!("{marker} {}", sample(i, width)?),
                style,
            ));
        }
    }
    let help = if rows.is_empty() {
        "Esc Clear · Ctrl+U Edit"
    } else {
        keys
    };
    lines.push(Line::styled(
        truncate_display(help, width + 2),
        theme.muted_style(),
    ));
    lines
        .iter()
        .all(|line| line.width() <= width + 2)
        .then_some(lines)
}

pub(super) fn memory_removal_title(state: &AppState) -> String {
    state
        .keymap
        .modal_hint(crate::tui::keymap::Action::StashDelete)
        .map_or_else(
            || "Press Del again to remove".to_owned(),
            |key| format!("Press Del or {key} again to remove"),
        )
}

pub(super) fn draw_memory_search(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    selected: usize,
    theme: &Theme,
    list: &mut Option<Box<DraftFrame>>,
) -> bool {
    let mut indices = Vec::new();
    let filter = state.memory_filter();
    let deleting = state.reviewing_delete();
    let lines = filtered_rows(
        area,
        filter,
        selected,
        theme,
        if deleting {
            "Del again to remove · Esc Cancel"
        } else if state.memory_only_draft(selected) {
            "Memory only · Esc Clear · Enter Restore · Tab Saved"
        } else if state.offer_memory_read(selected, area) {
            "Right Read · Esc Clear · Enter Restore · Ctrl+S Save · Tab Saved"
        } else {
            "Esc Clear · Enter Restore · Ctrl+S Save · Tab Saved"
        },
        &mut indices,
        |i, width| state.memory_sample(i, width),
    );
    let visible =
        lines.is_some() && filter.rank(selected).is_some() && !state.draft_picker_blurred();
    let lines = lines.unwrap_or_else(|| vec![Line::raw("Enlarge to find · Esc Clear")]);
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(92),
        lines.len() as u16 + 2,
    );
    let title = if deleting {
        memory_removal_title(state)
    } else {
        format!(
            "Memory · Find · {} of {}",
            filter.rows().len(),
            state.stash_len()
        )
    };
    let block = modal_block(
        title,
        if deleting {
            theme.warning
        } else {
            theme.accent
        },
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if visible && !deleting {
        *list = DraftFrame::capture(state, frame.area().as_size(), inner, &indices, &lines);
    }
    frame.render_widget(Paragraph::new(lines), inner);
    visible
}

fn sample(row: &Entry, width: usize) -> String {
    let before = row
        .text
        .lines()
        .find(|s| !s.trim().is_empty())
        .unwrap_or_default()
        .trim();
    truncate_display(before, width)
}

fn body(
    area: Rect,
    panel: &Panel,
    theme: &Theme,
    indices: &mut Vec<usize>,
    page: &mut Page,
) -> Option<Vec<Line<'static>>> {
    let width = usize::from(area.width.saturating_sub(4)).min(90);
    let marked = panel.marked() && (panel.shows_text() || panel.mode == Mode::Restore);
    let max_height = usize::from(area.height.saturating_sub(4));
    let height = if marked || panel.shows_text() {
        max_height
    } else {
        max_height.min(16)
    };
    if width < 38 || height < 3 {
        return None;
    }
    let mut lines = Vec::new();
    let accent = Style::new().fg(theme.accent);
    if panel.mode == Mode::List {
        if panel.filter.active() {
            return filtered_rows(
                area,
                &panel.filter,
                panel.selected,
                theme,
                if panel.marked() {
                    "Esc Clear · Enter Review · Right Read · Tab Memory · F5 Refresh"
                } else {
                    "Esc Clear · Enter Copy · Right Read · Tab Memory · F5 Refresh"
                },
                indices,
                |i, width| Some(preview(&panel.rows.get(i)?.text, width)),
            );
        }
        let page = height.saturating_sub(2);
        let start = visible_window(panel.selected, panel.rows.len(), page);
        let now = opencode_core::now_millis();
        for (i, row) in panel.rows.iter().enumerate().skip(start).take(page) {
            indices.push(i);
            let (marker, style) = if i == panel.selected {
                ("›", accent.bg(theme.selection_bg))
            } else {
                (" ", Style::new().fg(theme.text))
            };
            let age = format_session_age(row.created, now);
            let count = crate::tui::state::stash::line_badge(&row.text);
            lines.push(Line::styled(
                truncate_display(
                    &format!("{marker} {age}{count}  {}", sample(row, width)),
                    width,
                ),
                style,
            ));
        }
        if panel.rows.is_empty() {
            lines.push(Line::styled(
                "No saved drafts in this project.",
                theme.muted_style(),
            ));
        } else {
            let enter = if panel.marked() { "Review" } else { "Copy" };
            let delete = if width >= 46 {
                "Review removal"
            } else {
                "Review"
            };
            let keys = format!("Enter {enter} · Right Read · Del {delete}");
            lines.push(Line::styled(keys, accent));
        }
        lines.push(Line::styled(
            truncate_display("Tab Memory · F5 Refresh · Esc Close · / Find", width),
            theme.muted_style(),
        ));
    } else {
        let entry = panel.rows.get(panel.selected)?;
        if !panel.shows_text() {
            lines.push(Line::styled(
                sample(entry, width),
                Style::new().fg(theme.text),
            ));
        }
        lines.push(Line::styled(
            format!(
                "{} characters · {} lines",
                entry.text.chars().count(),
                if panel.shows_text() {
                    entry.text.split('\n').count()
                } else {
                    entry.text.lines().count()
                }
            ),
            theme.muted_style(),
        ));
        if marked {
            if !entry.valid() {
                return None;
            }
            for (position, worker, label) in entry.labels() {
                let kind = if worker { "Worker" } else { "File" };
                let text = format!("{kind} {label} · character {position}");
                lines.extend(wrap_line(
                    Line::styled(text, accent),
                    width,
                    WrapMode::Hard,
                    &[],
                ));
                if lines.len() > height {
                    return None;
                }
            }
        }
        let (notice, keys) = if panel.reading() {
            ("Your prompt stays unchanged.", "Esc Back")
        } else if panel.mode == Mode::Restore {
            if !marked {
                return None;
            }
            (
                "Keep these selections in the prompt. No files are read and nothing is sent.",
                "Y Copy to prompt · Esc Cancel",
            )
        } else if panel.mode == Mode::Save && marked {
            ("The draft and these selections stay in local app data until deleted. Other terminals in this project can open the copy. No file contents are saved.",
             "Y Save copy · Esc Cancel")
        } else if panel.mode == Mode::Save {
            ("A plain text copy stays in local app data until deleted. Other terminals in this project can open it. Your memory draft stays here.",
             "Y Save copy · Esc Cancel")
        } else {
            ("Remove this saved copy from local app data for all terminals in this project? Memory drafts stay unchanged.",
             "Y Delete saved copy · Esc Cancel")
        };
        lines.extend(render_text_block(notice, width, theme.muted_style(), &[]));
        lines.push(Line::styled(
            keys,
            if panel.mode == Mode::Delete {
                Style::new().fg(theme.warning)
            } else {
                accent
            },
        ));
        if panel.shows_text() {
            // The passive row may have been folded or clipped. The explicit
            // review must present the whole literal text and all labels.
            let room = height.saturating_sub(lines.len());
            // Use every row for a short review. Only a longer prompt
            // needs to reserve an extra row for its position.
            let size = room.saturating_sub(usize::from(page.width == width && page.total > room));
            let layout = |size| super::timeline::prompt_page(&entry.text, width, size, page, theme);
            let (mut rows, mut next) = layout(size)?;
            if next.total > room {
                if size == room {
                    (rows, next) = layout(room.saturating_sub(1))?;
                }
                let first = next.top + 1;
                let last = (next.top + next.size).min(next.total);
                rows.truncate(last);
                rows.drain(..next.top);
                rows.push(Line::styled(
                    format!("Rows {first}–{last} of {} · PgUp/PgDn", next.total),
                    theme.muted_style(),
                ));
                if panel.mode == Mode::Save && !next.complete() {
                    *lines.last_mut()? = Line::styled("PgDn to review more · Esc Cancel", accent);
                }
            }
            *page = next;
            rows.append(&mut lines);
            lines = rows;
        }
    }
    (lines.len() <= height && lines.iter().all(|line| line.width() <= width)).then_some(lines)
}

pub(super) fn prepare(
    area: Rect,
    screen: ratatui::layout::Size,
    panel: &mut Panel,
    epoch: u64,
    ready: bool,
) {
    let mut page = panel.review_page(epoch, screen, area);
    let visible = ready
        && panel.readable(epoch, screen, area)
        && body(area, panel, &Theme::default(), &mut Vec::new(), &mut page).is_some();
    panel.paint(visible, epoch, screen, area, page);
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    panel: &Panel,
    theme: &Theme,
) -> Option<Box<DraftFrame>> {
    let mut indices = Vec::new();
    let mut page = panel.review_page(state.transcript_epoch, frame.area().as_size(), area);
    let readable = state.memory_read_current(panel)
        && panel.readable(state.transcript_epoch, frame.area().as_size(), area);
    let rows = readable
        .then(|| body(area, panel, theme, &mut indices, &mut page))
        .flatten()
        .unwrap_or_else(|| {
            indices.clear();
            vec![
                Line::styled(
                    if readable {
                        "Enlarge to review"
                    } else {
                        "Reopen to read · Enlarge if needed"
                    },
                    Style::new().fg(theme.warning),
                ),
                Line::raw("Esc Back"),
            ]
        });
    let title = match panel.mode {
        Mode::List if panel.filter.active() => format!(
            "Saved drafts · Find · {} of {}",
            panel.filter.rows().len(),
            panel.rows.len()
        ),
        Mode::List => format!("Saved drafts · This project · {}", panel.rows.len()),
        Mode::Save => format!("Save memory draft {}?", panel.memory + 1),
        Mode::Read => format!("Saved draft {} · Read only", panel.selected + 1),
        Mode::MemoryRead => format!("Memory draft {} · Read only", panel.memory + 1),
        Mode::Restore => "Copy saved references?".to_owned(),
        Mode::Delete => "Delete saved draft?".to_owned(),
    };
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(92),
        rows.len() as u16 + 2,
    );
    let block = modal_block(
        title,
        if panel.mode == Mode::Delete {
            theme.warning
        } else {
            theme.accent
        },
        theme,
    );
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    let list = DraftFrame::capture(state, frame.area().as_size(), inner, &indices, &rows);
    frame.render_widget(Paragraph::new(rows), inner);
    list
}
