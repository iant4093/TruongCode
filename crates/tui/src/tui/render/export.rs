use super::{
    centered_rect, modal_block, render_text_block, Clear, Frame, Line, Modifier, Paragraph, Rect,
    Style, Text, Theme,
};
use crate::tui::export::{Dialog, Format, Location, Phase, Row};

fn layout(area: Rect, menu: &Dialog, theme: &Theme) -> (Rect, Vec<Line<'static>>, bool) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(94),
        area.height.saturating_sub(2).min(24),
    );
    let width = usize::from(rect.width.saturating_sub(2));
    let height = usize::from(rect.height.saturating_sub(2));
    if width < 36 || height < 6 {
        return (rect, Vec::new(), false);
    }
    let muted = theme.muted_style();
    let primary = Style::new()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let alert = Style::new().fg(theme.warning);
    let mut rows = Vec::new();
    match &menu.phase {
        Phase::Options => {
            let location = menu.destination.location.label();
            let format = menu.format.label();
            let mut choice = |row, title: &str, value: &str| {
                if menu.row == row {
                    rows.push(Line::styled(format!("{title:<10}‹ {value} ›"), primary));
                } else {
                    rows.push(Line::styled(format!("{title:<10}{value}"), muted));
                }
            };
            choice(Row::Format, "Format", format);
            choice(Row::Location, "Location", location);
            if menu.format.json() {
                choice(
                    Row::Sanitize,
                    "Sanitize",
                    if menu.format == Format::Roles {
                        "On"
                    } else {
                        "Off"
                    },
                );
            }
            rows.extend(render_text_block(
                if menu.replace {
                    "Type a new name to replace the suggestion. The extension is automatic."
                } else {
                    "Backspace edits the name. Ctrl+U suggests a new one."
                },
                width,
                muted,
                &[],
            ));
        }
        Phase::Review(doc) => {
            rows.extend(render_text_block(
                &format!(
                    "{} · {} {} · {} {} · {} bytes",
                    menu.format.label(),
                    doc.prompts,
                    if doc.prompts == 1 {
                        "prompt"
                    } else {
                        "prompts"
                    },
                    doc.replies,
                    if doc.replies == 1 { "reply" } else { "replies" },
                    doc.text.len()
                ),
                width,
                primary,
                &[],
            ));
        }
        Phase::Saved => {
            let title = if let Some(note) = menu.copy_note {
                note
            } else if menu.focused && menu.saved.is_some() {
                "Saved to · C copy path"
            } else {
                "Saved to"
            };
            rows.push(Line::styled(title, Style::new().fg(theme.secondary)));
        }
    }
    rows.push(Line::default());
    if let Ok(name) = menu.filename() {
        // Keep the complete name on a separate line. An unusually long
        // home directory can wrap the extension out of the path itself.
        rows.extend(render_text_block(&name, width, primary, &[]));
    }
    rows.extend(render_text_block(
        &menu.shown_path().to_string_lossy(),
        width,
        Style::new().fg(theme.text),
        &[],
    ));
    rows.push(Line::default());
    if !matches!(menu.phase, Phase::Saved) {
        rows.extend(render_text_block(
            if menu.format == Format::Roles {
                "Only the order of visible user and assistant roles. No text, IDs or attachments.\nThis file cannot restore a session."
            } else {
                "Only visible prompts and replies. Tools, thinking and attachments are excluded.\nThis file cannot restore a session."
            },
            width,
            muted,
            &[],
        ));
        let warning = match menu.destination.location {
            Location::Project => {
                Some("This file will be in your project and could be committed to Git.")
            }
            Location::Temporary(_) => Some("Your system may remove temporary files."),
            Location::App => None,
        };
        if let Some(warning) = warning {
            rows.extend(render_text_block(warning, width, alert, &[]));
        }
        rows.push(Line::default());
    }
    match &menu.phase {
        Phase::Options => {
            if let Some(error) = menu.error {
                rows.extend(render_text_block(error, width, alert, &[]));
            }
            rows.extend(render_text_block(
                match menu.row {
                    Row::Sanitize => {
                        "↑ location   Space toggle Sanitize   Enter review   Esc cancel"
                    }
                    Row::Location if menu.format.json() => {
                        "↑ format   ↓ sanitize   Space or ←/→ location   Enter review   Esc cancel"
                    }
                    Row::Location => "↑ format   Space or ←/→ location   Enter review   Esc cancel",
                    Row::Format if menu.format.json() => {
                        "←/→ format   ↓ location and sanitize   Enter review   Esc cancel"
                    }
                    Row::Format => "←/→ format   ↓ location   Enter review   Esc cancel",
                },
                width,
                primary,
                &[],
            ));
        }
        Phase::Review(_) => {
            rows.extend(render_text_block(
                if menu.format == Format::Roles {
                    "Sanitize is on. Check the filename and destination before saving."
                } else {
                    "Text can contain private details. Check the destination before saving."
                },
                width,
                alert,
                &[],
            ));
            rows.extend(render_text_block(
                "Ctrl+Y save   Backspace edit   Esc cancel",
                width,
                primary,
                &[],
            ));
        }
        Phase::Saved => rows.push(Line::styled("Enter or Esc to close", primary)),
    }
    let fits = rows.len() <= height;
    (rect, rows, fits)
}

pub(super) fn prepare(
    area: Rect,
    screen: ratatui::layout::Size,
    menu: &mut Dialog,
    unobscured: bool,
) {
    menu.screen =
        (menu.focused && unobscured && layout(area, menu, &Theme::default()).2).then_some(screen);
    menu.armed = None;
}

pub(super) fn draw(frame: &mut Frame, area: Rect, menu: &Dialog, theme: &Theme) {
    let (rect, rows, fits) = layout(area, menu, theme);
    let title = match menu.phase {
        Phase::Options => "Export transcript",
        Phase::Review(_) => "Save this transcript?",
        Phase::Saved => "Transcript saved",
    };
    let block = modal_block(title.to_owned(), theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if fits {
        frame.render_widget(Paragraph::new(Text::from(rows)), inner);
    } else {
        frame.render_widget(
            Paragraph::new("Enlarge this window to review the complete path. Esc closes.")
                .wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
    }
}
