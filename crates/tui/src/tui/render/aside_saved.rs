//! The same private alternate screen as /btw. No saved answer is rendered
//! as markup. Saving or continuing needs every source row in paint order.
use super::{
    centered_rect, escaped_source, modal_block, render_text_block, wrap_ranges, Frame, Line, Menu,
    Paint, Paragraph, Style, Theme, WrapMode,
};
use crate::runtime::aside::{SideHistory, SideThreadKey};
use crate::tui::aside::saved::{Entry, Panel, View};
use ratatui::text::Span;

fn key_lines(lines: &mut Vec<Line<'static>>, key: SideThreadKey, style: Style) {
    lines.push(Line::styled(format!("ID        {}", key.id), style));
    lines.push(Line::styled(format!("Revision  {}", key.revision), style));
}

fn label(row: &Entry, width: usize) -> &str {
    let Some(question) = row.label.as_ref() else {
        return "Private or unavailable · Delete only";
    };
    if question.chars().any(char::is_control) || Span::raw(question.as_str()).width() > width {
        "Long question · Enter to read"
    } else {
        question.as_str()
    }
}

fn list(
    lines: &mut Vec<Line<'static>>,
    rows: &[Entry],
    selected: usize,
    paint: &Paint,
    columns: usize,
    theme: &Theme,
) -> (&'static str, &'static str) {
    let normal = Style::new().fg(theme.text);
    let selected_style = normal.bg(theme.selection_bg);
    let Some(entry) = rows.get(selected) else {
        lines.push(Line::from("No saved conversations in this chat."));
        lines.push(Line::from("Use Ctrl+S on an answer to review saving."));
        return ("Local only", "Esc Back");
    };
    let start = selected.saturating_sub(paint.page.saturating_sub(1));
    for (i, row) in rows.iter().enumerate().skip(start).take(paint.page) {
        let (mark, style) = if i == selected {
            ("›", selected_style)
        } else {
            (" ", normal)
        };
        lines.push(Line::styled(
            format!("{mark} {}", label(row, columns - 2)),
            style,
        ));
    }
    lines.push(Line::default());
    lines.push(Line::styled(format!("ID  {}", entry.key.id), normal));
    lines.push(Line::styled(
        format!(
            "{}/{} · {} {} · {}",
            selected + 1,
            rows.len(),
            entry.count,
            if entry.count == 1 { "pair" } else { "pairs" },
            crate::cli::format_utc_millis(entry.updated_at)
        ),
        theme.muted_style(),
    ));
    let keys = if entry.label.is_some() {
        "Enter Read · Ctrl+D Delete · Esc Back"
    } else {
        "Ctrl+D Delete · Esc Back"
    };
    ("↑↓ Select · Saved locally with this chat", keys)
}

fn source(lines: &mut Vec<Line<'static>>, history: &SideHistory, columns: usize, theme: &Theme) {
    let accent = Style::new().fg(theme.accent_soft);
    let normal = Style::new().fg(theme.text);
    for (index, (question, answer)) in history.pairs().enumerate() {
        for (label, value) in [("Question", question), ("Answer", answer)] {
            let escaped = escaped_source(value);
            let note = if escaped.is_some() {
                " · tabs and backslashes escaped"
            } else {
                ""
            };
            lines.push(Line::styled(format!("{label} {}{note}", index + 1), accent));
            let text = escaped.as_deref().map_or(value, String::as_str);
            for row in text.split('\n') {
                for range in wrap_ranges(row, columns - 2, WrapMode::Word) {
                    lines.push(Line::styled(format!("│ {}", &row[range]), normal));
                }
            }
        }
    }
}

pub(super) fn draw(
    frame: &mut Frame,
    menu: &Menu,
    panel: &Panel,
    width: u16,
    height: u16,
    theme: &Theme,
) -> Paint {
    let screen = frame.area().as_size();
    let mark = panel.mark();
    let mut paint = if menu.paint.screen == Some(screen) && menu.paint.saved == Some(mark) {
        menu.paint
    } else {
        Paint::default()
    };
    paint.saved = Some(mark);
    paint.screen = Some(screen);
    paint.width = width;
    paint.height = height;
    let columns = usize::from(width - 4);
    let rows = usize::from(height - 4);
    paint.page = rows.saturating_sub(1).max(1);
    let normal = Style::new().fg(theme.text);
    let warning = Style::new().fg(theme.warning);
    let mut lines = Vec::new();
    let mut hint = None;
    let (title, confirm, back) = match &panel.view {
        View::List {
            rows: entries,
            selected,
        } => {
            paint.page = rows.saturating_sub(3).max(1);
            let (detail, keys) = list(&mut lines, entries, *selected, &paint, columns, theme);
            hint = Some(menu.error.unwrap_or(detail));
            ("Saved · /btw", keys, "Esc Back")
        }
        View::Delete(row) => {
            lines.extend(render_text_block(
                "Delete this saved conversation? This removes all its local exchanges. The parent chat is unchanged.",columns,warning,&[]));
            key_lines(&mut lines, row.key, normal);
            lines.push(Line::from(format!("Saved exchanges   {}", row.count)));
            if let Some(question) = &row.label {
                if !question.chars().any(char::is_control)
                    && Span::raw(question.as_str()).width() <= columns
                {
                    lines.push(Line::from(question.to_string()));
                }
            }
            (
                "Delete saved conversation",
                "Ctrl+Y Delete · Esc Back",
                "Esc Back",
            )
        }
        View::Read { row, history } => {
            key_lines(&mut lines, row.key, theme.muted_style());
            lines.extend(render_text_block(
                "Follow up opens an empty editor. A new request needs a separate review.",
                columns,
                normal,
                &[],
            ));
            source(&mut lines, history, columns, theme);
            (
                "Saved conversation · /btw",
                if menu.destination.is_some() {
                    "F Follow up · H Draft · Esc Back"
                } else {
                    "F Follow up · Esc Back"
                },
                "Esc Back",
            )
        }
        View::Draft(draft) => {
            lines.extend(render_text_block("Insert this editable text into the main prompt? Nothing will be sent. The draft may be saved locally.",columns,warning,&[]));
            if let Some(command) = draft.command {
                lines.extend(render_text_block(
                    &format!("Replaces only the unchanged {command} command."),
                    columns,
                    normal,
                    &[],
                ));
            }
            lines.extend(render_text_block(
                "This closes /btw. Unsaved side exchanges will be discarded.",
                columns,
                normal,
                &[],
            ));
            lines.push(Line::default());
            for row in draft.body.split('\n') {
                for range in wrap_ranges(row, columns - 2, WrapMode::Word) {
                    lines.push(Line::styled(format!("│ {}", &row[range]), normal));
                }
            }
            (
                "Review main draft · /btw",
                "Ctrl+Y Insert · Esc Cancel",
                "Esc Cancel",
            )
        }
        View::Write {
            previous,
            history,
            dropped,
        } => {
            let message = if previous.is_some() {
                "Replace this saved copy with the exchanges below. Earlier content omitted here will be removed."
            } else {
                "Save a new local copy with this chat. Deleting the chat removes the copy."
            };
            lines.extend(render_text_block(message, columns, warning, &[]));
            if let Some(key) = previous {
                key_lines(&mut lines, *key, normal);
            }
            lines.extend(render_text_block("Only the last six complete exchanges are kept. No parent excerpts, tools or draft text.",columns,normal,&[]));
            if *dropped {
                lines.extend(render_text_block(
                    "This save leaves out the oldest exchange.",
                    columns,
                    warning,
                    &[],
                ));
            }
            source(&mut lines, history, columns, theme);
            let action = if previous.is_some() {
                "Ctrl+Y Replace · Esc Cancel"
            } else {
                "Ctrl+Y Save · Esc Cancel"
            };
            ("Review local save · /btw", action, "Esc Cancel")
        }
    };
    let count = lines.len();
    paint.max = count.saturating_sub(rows);
    paint.offset = paint.offset.min(paint.max);
    let end = (paint.offset + rows).min(count);
    let mut page = lines
        .into_iter()
        .skip(paint.offset)
        .take(rows)
        .collect::<Vec<_>>();
    paint.visible = page.iter().all(|line| line.width() <= columns);
    if paint.visible && paint.offset <= paint.reviewed {
        paint.reviewed = paint.reviewed.max(end);
    }
    paint.complete = paint.visible && paint.reviewed >= count;
    let status = if !paint.visible {
        "Resize to review".to_string()
    } else if let Some(hint) = hint {
        super::super::truncate_display(hint, columns)
    } else if paint.offset > paint.reviewed {
        "Home to review skipped lines".to_string()
    } else if !paint.complete {
        format!("PgDn to review · {end}/{count}")
    } else {
        format!("Reviewed · {end}/{count}")
    };
    page.resize_with(rows, Line::default);
    page.push(Line::styled(status, Style::new().fg(theme.accent)));
    page.push(Line::styled(
        if paint.complete { confirm } else { back },
        theme.muted_style(),
    ));
    let rect = centered_rect(frame.area(), width, height);
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(page).style(theme.base()), inner);
    paint
}
