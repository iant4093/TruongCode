use super::{
    centered_rect, modal_block, render_text_block, tail_display, truncate_display, visible_window,
    AppState, Clear, Frame, Line, Modifier, Paragraph, Rect, Span, Style, Text, Theme,
};
use crate::tui::{
    find::timeline::Page,
    fork_picker::{pointer::Paint, Picker, Preview},
};

fn layout(area: Rect) -> (Rect, usize) {
    let rect = centered_rect(
        area,
        area.width.saturating_sub(2).min(102),
        area.height.saturating_sub(2).min(28),
    );
    let page = if rect.width >= 48 {
        usize::from(rect.height.saturating_sub(8))
    } else {
        0
    };
    (rect, page)
}

fn preview_lines(preview: &Preview, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    for name in &preview.files {
        rows.extend(render_text_block(
            name,
            width,
            Style::new().fg(theme.secondary),
            &[],
        ));
    }
    if !preview.files.is_empty() {
        rows.push(Line::default());
    }
    let text = if preview.text.trim().is_empty() {
        "Attachments only"
    } else {
        &preview.text
    };
    rows.extend(render_text_block(
        text,
        width,
        Style::new().fg(theme.text),
        &[],
    ));
    rows
}

fn reviewed_rows(
    menu: &Picker,
    width: usize,
    size: usize,
    theme: &Theme,
) -> Option<(Vec<Line<'static>>, Page)> {
    let preview = menu.preview.as_ref()?;
    if let Some(reuse) = &menu.reuse {
        let mut page = reuse.page.clone();
        page.top = menu.offset;
        let mut text = preview.files.join("\n");
        text.push_str("\n\n");
        text.push_str(if preview.text.is_empty() {
            "Attachments only"
        } else {
            &preview.text
        });
        return super::timeline::prompt_page(&text, width, size, &page, theme);
    }
    let mut page = menu.undo.clone()?;
    page.top = menu.offset;
    super::timeline::prompt_page(&preview.text, width, size, &page, theme)
}

pub(super) fn prepare(area: Rect, menu: &mut Picker, unobscured: bool) {
    let (rect, page) = layout(area);
    menu.visible = unobscured && page >= 3;
    menu.armed = None;
    menu.page = page.max(1);
    if menu.undo.is_some() || menu.reuse.is_some() {
        let width = usize::from(rect.width.saturating_sub(2));
        if let Some((_, receipt)) = menu
            .visible
            .then(|| reviewed_rows(menu, width, page, &Theme::default()))
            .flatten()
        {
            menu.height = receipt.total;
            menu.offset = receipt.top;
            if let Some(reuse) = &mut menu.reuse {
                reuse.page = receipt;
            } else {
                menu.undo = Some(receipt);
            }
        } else {
            menu.visible = false;
            if let Some(reuse) = &mut menu.reuse {
                reuse.page = Page::default();
                reuse.confirming = false;
            } else {
                menu.undo = Some(Page::default());
            }
            menu.offset = 0;
        }
        return;
    }
    if let Some(preview) = &menu.preview {
        if menu.visible {
            menu.height = preview_lines(
                preview,
                usize::from(rect.width.saturating_sub(2)),
                &Theme::default(),
            )
            .len();
            menu.offset = menu.offset.min(menu.height.saturating_sub(page));
        }
    }
}

fn prompt_time(millis: i64, width: usize) -> Option<String> {
    let time = crate::cli::format_utc_millis(millis);
    if time.len() != 20 || time.starts_with('-') {
        return None;
    }
    let start = if width < 74 { 11 } else { 0 };
    Some(format!("{} UTC", time.get(start..16)?))
}

pub(super) fn draw(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    menu: &Picker,
    theme: &Theme,
) -> Option<Box<Paint>> {
    let mut pointer = None;
    let (rect, page) = layout(area);
    let title = match &menu.preview {
        Some(p) if menu.undo.is_some() => format!("Move prompt #{} to this draft?", p.number),
        Some(p) if menu.confirming_reuse() => format!("Reuse prompt #{} here?", p.number),
        Some(p) if p.before.is_none() => "Fork full session?".to_owned(),
        Some(p) => format!("Fork before prompt #{}?", p.number),
        None => format!(
            "Fork session · {} {}",
            menu.matches.len(),
            if menu.matches.len() == 1 {
                "option"
            } else {
                "options"
            }
        ),
    };
    let block = modal_block(title, theme.accent, theme);
    let inner = block.inner(rect);
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    if menu.recovering_media() && !menu.owner_current(state) {
        frame.render_widget(Paragraph::new("This chat changed. Esc cancels."), inner);
        return None;
    }
    if page < 3 {
        frame.render_widget(
            Paragraph::new("Enlarge to review the selected prompt. Esc cancels.")
                .wrap(ratatui::widgets::Wrap { trim: true }),
            inner,
        );
        return None;
    }
    let width = usize::from(inner.width);
    let accent = Style::new()
        .fg(theme.accent_soft)
        .add_modifier(Modifier::BOLD);
    let mut rows = Vec::new();
    if menu.undo.is_some() {
        let Some((body, receipt)) = reviewed_rows(menu, width, page, theme) else {
            frame.render_widget(Paragraph::new("Enlarge to review. Esc cancels."), inner);
            return None;
        };
        rows.push(Line::styled(
            "Remove from this chat. Files stay unchanged.",
            accent,
        ));
        rows.push(Line::styled(
            "Use /redo turn before sending new work.",
            theme.muted_style(),
        ));
        rows.extend(body.into_iter().skip(receipt.top).take(page));
        rows.resize(page + 3, Line::default());
        let ready = menu.visible && receipt.complete();
        let status = if ready {
            "One saved prompt. Nothing will be sent.".to_owned()
        } else if receipt.top > receipt.seen {
            "Skipped rows. Home to review from the start.".to_owned()
        } else {
            format!("Read all rows · {} of {}", receipt.seen, receipt.total)
        };
        rows.push(Line::styled(status, theme.muted_style()));
        rows.push(Line::styled(
            if ready {
                "Ctrl+D move to draft   Backspace back   Esc"
            } else {
                "PgUp/Dn read   Backspace back   Esc cancel"
            },
            accent,
        ));
    } else if let Some(preview) = &menu.preview {
        let header = if menu.confirming_reuse() {
            "Current draft only. Nothing will be sent.".to_owned()
        } else if preview.before.is_some() {
            let n = preview.files.len();
            format!(
                "Restore an unsent draft · {n} {}",
                if n == 1 { "file" } else { "files" }
            )
        } else {
            "Keep every saved turn".to_owned()
        };
        rows.push(Line::styled(header, accent));
        rows.push(Line::default());
        let body = if menu.reuse.is_some() {
            let Some((body, _)) = reviewed_rows(menu, width, page, theme) else {
                frame.render_widget(Paragraph::new("Enlarge to review. Esc cancels."), inner);
                return None;
            };
            body
        } else {
            preview_lines(preview, width, theme)
        };
        let count = body.len();
        let start = menu.offset.min(count.saturating_sub(page));
        rows.extend(body.into_iter().skip(start).take(page));
        rows.resize(page + 2, Line::default());
        rows.push(Line::default());
        let hint = if menu
            .reuse
            .as_ref()
            .is_some_and(|r| r.page.top > r.page.seen)
        {
            "Skipped rows. Home to review from the start.".into()
        } else if count > page {
            format!("Rows {}–{} of {count} · PgUp/Dn", start + 1, start + page)
        } else {
            "Original chat remains unchanged.".into()
        };
        rows.push(Line::styled(hint, theme.muted_style()));
        rows.push(Line::styled(
            if menu.confirming_reuse() {
                if menu.reuse_ready() {
                    "Ctrl+D reuse   Backspace back   Esc cancel"
                } else {
                    "PgUp/Dn read   Backspace back   Esc cancel"
                }
            } else if menu.recovering_media() {
                if menu.recovery_ready() {
                    "Ctrl+Y fork   Esc cancel"
                } else {
                    "PgUp/Dn read   Esc cancel"
                }
            } else if menu.reuse_ready() {
                "Ctrl+Y fork   R reuse here   Esc cancel"
            } else if menu.interruption.is_some() {
                "Ctrl+Y fork   Ctrl+U review undo   Esc cancel"
            } else {
                "Ctrl+Y fork   Backspace back   Esc cancel"
            },
            accent,
        ));
    } else {
        pointer = Paint::new(menu, state, frame.area().as_size());
        let title = if menu.query.is_empty() {
            "› Filter prompts or enter #number".to_owned()
        } else {
            format!("› {}▌", tail_display(&menu.query, width.saturating_sub(4)))
        };
        rows.push(Line::styled(title, accent));
        rows.push(Line::default());
        let start = visible_window(menu.selected, menu.matches.len(), page);
        for (index, &position) in menu.matches.iter().enumerate().skip(start).take(page) {
            let Some(row) = menu.rows.get(position) else {
                continue;
            };
            let marker = if index == menu.selected { "› " } else { "  " };
            let number = if row.before.is_none() {
                String::new()
            } else {
                format!("#{}  ", row.number)
            };
            let suffix = match row.files {
                0 => String::new(),
                1 => " · 1 file".to_owned(),
                n => format!(" · {n} files"),
            };
            let prefix = format!("{marker}{number}");
            let space = width.saturating_sub(prefix.chars().count() + suffix.chars().count());
            let text = format!("{prefix}{}{suffix}", truncate_display(&row.label, space));
            let mut style = if row.available {
                Style::new().fg(theme.text)
            } else {
                theme.muted_style()
            };
            if index == menu.selected {
                style = style.bg(theme.selection_bg).add_modifier(Modifier::BOLD);
            }
            let mut line = Line::styled(text, style);
            let complete = row.pointable && Span::raw(row.label.as_str()).width() <= space;
            // Preserve the complete prompt and any file badge before adding
            // the same compact or full UTC clock used by the timeline.
            if width >= 52 {
                if let Some(time) = menu
                    .prompt_time(state, row)
                    .and_then(|at| prompt_time(at, width))
                {
                    let gap = width.saturating_sub(line.width() + time.len());
                    if gap >= 2 && complete {
                        line.push_span(Span::styled(
                            format!("{}{time}", " ".repeat(gap)),
                            style.fg(theme.muted),
                        ));
                    }
                }
            }
            if let Some(paint) = &mut pointer {
                if complete {
                    let hit = Rect::new(
                        inner.x,
                        inner.y + rows.len() as u16,
                        line.width().min(width) as u16,
                        1,
                    );
                    paint.add(hit, index);
                }
            }
            rows.push(line);
        }
        if menu.matches.is_empty() {
            rows.push(Line::styled(
                "No matching prompts. Ctrl+U clears.",
                theme.muted_style(),
            ));
        }
        rows.resize(page + 2, Line::default());
        let footer = if let Some(warning) = menu.warning {
            render_text_block(warning, width, Style::new().fg(theme.warning), &[])
        } else {
            let hint = if menu.limited {
                "Newest prompts in this view · up to 200"
            } else {
                "Pick a prompt to edit it in a new chat."
            };
            vec![Line::default(), Line::styled(hint, theme.muted_style())]
        };
        rows.extend(footer.into_iter().take(3));
        let keys = if pointer
            .as_ref()
            .is_some_and(|paint| menu.pointer.again(paint))
        {
            if menu.query.is_empty() {
                "Click again · Enter preview · Esc cancel"
            } else if width >= 50 {
                "Click again · Enter preview · Ctrl+U clear · Esc"
            } else {
                "Click again · Enter · Ctrl+U clear · Esc"
            }
        } else if menu.query.is_empty() && menu.warning.is_none() {
            "↑/↓ select   Enter preview   Esc cancel"
        } else if width >= 54 {
            "↑/↓ select   Enter preview   Ctrl+U clear   Esc cancel"
        } else {
            "↑/↓ select · Enter view · Ctrl+U clear · Esc"
        };
        rows.push(Line::styled(keys, accent));
    }
    frame.render_widget(Paragraph::new(Text::from(rows)), inner);
    pointer
}
