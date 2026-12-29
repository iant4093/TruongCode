//! Shortcut search and confirmation use the same measured lines for
//! arm and draw. Never truncate the proposed change or a conflict.
use super::{
    render_text_block, tail_display, truncate_display, visible_window, Line, Rect, Span, Style,
    Theme,
};
use crate::tui::keymap::editor::{Editor, Page};

pub(super) fn content(
    editor: &Editor,
    area: Rect,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let accent = Style::new().fg(theme.accent);
    let muted = theme.muted_style();
    let wrap = |s: &str, style: Style| render_text_block(s, width, style, &[]);
    match editor.page() {
        Page::Record {
            name,
            operation,
            prefix,
            chord,
            busy,
            permission_keys,
            find_hint,
        } => {
            lines.extend(wrap(operation, accent));
            lines.extend(wrap(name, theme.base()));
            lines.push(Line::default());
            if busy {
                lines.extend(wrap(
                    "Press Enter to review steering during a turn.",
                    accent,
                ));
            } else if let Some(keys) = permission_keys {
                lines.extend(wrap(&format!("Press one of {keys}"), accent));
                lines.extend(wrap("Only changes the permission prompt layout.", muted));
            } else if let Some(hint) = find_hint {
                lines.extend(wrap(
                    "Press F2–F7, F10 or Ctrl+G, with or without Shift.",
                    accent,
                ));
                lines.extend(wrap(hint, muted));
            } else if chord {
                lines.extend(wrap(&format!("{prefix} · press the next key"), accent));
            } else {
                lines.extend(wrap("Press a shortcut", accent));
                lines.extend(wrap("Use Ctrl, Alt or a function key.", muted));
                if !prefix.is_empty() && prefix != "Unbound" {
                    lines.extend(wrap(&format!("For a chord, press {prefix} first."), muted));
                }
            }
            lines.extend(wrap("Esc cancel", muted));
        }
        Page::Review {
            operation,
            lines: changes,
            opt_in,
        } => {
            lines.extend(wrap(operation, accent));
            for line in changes {
                lines.extend(wrap(&line, theme.base()));
            }
            lines.push(Line::default());
            let confirm = if opt_in {
                "Ctrl+Y enable · Esc cancel"
            } else {
                "Enter save · Esc cancel"
            };
            lines.extend(wrap(confirm, accent));
        }
        Page::Find {
            query,
            selected,
            rows,
            note,
        } => {
            let heading = if query.is_empty() {
                format!("Search · type to filter ({})", rows.len())
            } else {
                format!("Search · {}", tail_display(query, width.saturating_sub(9)))
            };
            lines.push(Line::styled(heading, accent));
            if let Some(note) = note {
                lines.extend(wrap(note, accent));
            }
            let mut hints = wrap("Enter replace · + add · - remove last", muted);
            hints.extend(wrap("Del disable · Ctrl+R reset · Ctrl+U clear", muted));
            if let Some((label, keys, custom)) = rows.get(selected) {
                let kind = if *custom { "Custom" } else { "Default" };
                let details = wrap(&format!("{kind} · {label} · {keys}"), accent);
                let count = usize::from(area.height)
                    .saturating_sub(lines.len() + details.len() + hints.len() + 5)
                    .clamp(1, 14);
                let start = visible_window(selected, rows.len(), count);
                for (index, (name, value, _)) in rows.iter().enumerate().skip(start).take(count) {
                    let active = index == selected;
                    let base = if active {
                        theme.base().bg(theme.selection_bg)
                    } else {
                        theme.base()
                    };
                    let label = truncate_display(name, width.saturating_sub(11));
                    let keys = truncate_display(value, width.saturating_sub(4 + label.len()));
                    let gap = width
                        .saturating_sub(3 + Span::raw(&label).width() + Span::raw(&keys).width());
                    lines.push(Line::from(vec![
                        Span::styled(if active { "› " } else { "  " }, base.fg(theme.accent)),
                        Span::styled(label, base),
                        Span::styled(" ".repeat(gap), base),
                        Span::styled(
                            format!("{keys} "),
                            base.fg(if active {
                                theme.accent
                            } else {
                                theme.secondary
                            }),
                        ),
                    ]));
                }
                lines.push(Line::default());
                lines.extend(details);
            } else {
                lines.extend(wrap("No matching commands", muted));
            }
            lines.extend(hints);
        }
    }
    lines
}
