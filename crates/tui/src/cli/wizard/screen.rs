use super::{Cli, Step, Wizard};
use crate::tui::{terminal::Prompt, theme::Theme};
use crossterm::{
    cursor::{Hide, Show},
    event::{self, DisableBracketedPaste, EnableBracketedPaste},
    execute,
    style::ResetColor,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::Rect,
    style::{Color, Modifier},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame, Terminal,
};
use std::{io, ops::ControlFlow};

pub(super) fn run(wizard: &mut Wizard<'_>) -> io::Result<Option<Cli>> {
    interact_with_prompt(wizard, draw, |wizard, event, input| {
        let step = wizard.handle(event);
        Ok(match step {
            Step::Stay => {
                // The initial review has no measured extent yet. Once
                // measured, only its last page can accept confirmation.
                if wizard.approved.is_some()
                    && (wizard.last_scroll == usize::MAX || wizard.scroll == wizard.last_scroll)
                    && matches!(before_review(input, wizard)?, Step::Cancel)
                {
                    return Ok(ControlFlow::Break(None));
                }
                ControlFlow::Continue(())
            }
            Step::Cancel => ControlFlow::Break(None),
            Step::Execute => ControlFlow::Break(wizard.approved.take().map(|cli| *cli)),
        })
    })
}

fn before_review(input: &Prompt, wizard: &mut Wizard<'_>) -> io::Result<Step> {
    // Drain before painting, never after displaying the choice. A genuine
    // answer to the new screen needs no delay or additional keypress.
    for _ in 0..256 {
        if !event::poll(std::time::Duration::from_millis(1))? {
            return Ok(Step::Stay);
        }
        let step = wizard.queued_review_event(input.read()?);
        if matches!(step, Step::Cancel) || wizard.approved.is_none() {
            return Ok(step);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "Too much queued input before command review.",
    ))
}

// A caller can pipe stdout to another process without a controlling tty.
// Measure the actual UI descriptor rather than assuming stdout is a tty.
#[cfg(unix)]
pub(in crate::cli) fn stderr_area() -> io::Result<Rect> {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes one initialized winsize to this live
    // pointer and does not take ownership of the stderr descriptor.
    if unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut size) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Rect::new(0, 0, size.ws_col, size.ws_row))
}

#[cfg(not(unix))]
pub(in crate::cli) fn stderr_area() -> io::Result<Rect> {
    let (width, height) = crossterm::terminal::size()?;
    Ok(Rect::new(0, 0, width, height))
}

pub(in crate::cli) fn interact<S, T>(
    state: &mut S,
    draw: impl Fn(&mut Frame<'_>, &mut S, bool),
    handle: impl Fn(&mut S, event::Event) -> ControlFlow<T>,
) -> io::Result<T> {
    interact_with_prompt(state, draw, |state, event, _| Ok(handle(state, event)))
}

fn interact_with_prompt<S, T>(
    state: &mut S,
    draw: impl Fn(&mut Frame<'_>, &mut S, bool),
    handle: impl Fn(&mut S, event::Event, &Prompt) -> io::Result<ControlFlow<T>>,
) -> io::Result<T> {
    Prompt::run(
        || {
            execute!(
                io::stderr(),
                ResetColor,
                Show,
                DisableBracketedPaste,
                LeaveAlternateScreen
            )
        },
        |input| {
            use ratatui::{TerminalOptions, Viewport};
            execute!(
                io::stderr(),
                EnterAlternateScreen,
                EnableBracketedPaste,
                Hide
            )?;
            let measure = || {
                let size = stderr_area()?;
                // Keep absurd geometry from allocating unbounded terminal buffers.
                Ok::<_, io::Error>(Rect::new(0, 0, size.width.min(1024), size.height.min(512)))
            };
            let mut area = measure()?;
            let mut terminal = Terminal::with_options(
                CrosstermBackend::new(io::stderr()),
                TerminalOptions {
                    viewport: Viewport::Fixed(area),
                },
            )?;
            let mono = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
            loop {
                terminal.draw(|frame| draw(frame, state, mono))?;
                let mut event = input.read()?;
                let actual = measure()?;
                if actual != area {
                    area = actual;
                    terminal.resize(area)?;
                    // A queued answer can span multiple events. Discard
                    // the whole old frame's input before painting any new
                    // options, keeping a cancellation if one was requested.
                    let Some(cancel) = after_resize(input, event)? else {
                        continue;
                    };
                    event = cancel;
                }
                if let ControlFlow::Break(result) = handle(state, event, input)? {
                    return Ok(result);
                }
            }
        },
    )
}

fn after_resize(input: &Prompt, mut next: event::Event) -> io::Result<Option<event::Event>> {
    // Repeated resizes and long unbracketed pastes must not spin here.
    // Use a positive duration so the Unix reader also checks its parser.
    for _ in 0..256 {
        match next {
            event::Event::Key(key)
                if key.code == event::KeyCode::Esc
                    || key.modifiers == event::KeyModifiers::CONTROL
                        && matches!(key.code, event::KeyCode::Char('c' | 'C' | 'd' | 'D')) =>
            {
                return Ok(Some(event::Event::Key(key)))
            }
            event::Event::Paste(text) => drop(zeroize::Zeroizing::new(text)),
            _ => {}
        }
        if !event::poll(std::time::Duration::from_millis(1))? {
            return Ok(None);
        }
        next = input.read()?;
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "Too much queued input during a terminal resize.",
    ))
}

fn row(area: Rect, y: u16, height: u16) -> Rect {
    Rect::new(area.x, area.y.saturating_add(y), area.width, height)
}

fn draw(frame: &mut Frame, wizard: &mut Wizard<'_>, mono: bool) {
    let viewport = frame.area();
    let listing = wizard.approved.is_none() && wizard.editor.is_none() && wizard.batch.is_none();
    let compact = listing && (viewport.width < 42 || viewport.height < 12);
    wizard.choice_clipped = false;
    wizard.too_small = if listing {
        viewport.width < 40 || viewport.height < 9
    } else {
        viewport.width < 42 || viewport.height < 12
    };
    let size = (viewport.width, viewport.height);
    if wizard.too_small
        || wizard
            .answer
            .as_ref()
            .and_then(|answer| answer.shown)
            .is_some_and(|old| old != size)
    {
        wizard.answer = None;
    }
    if wizard.too_small {
        let notice = if listing {
            "Enlarge to 40 × 9 to choose. Ctrl+C cancels."
        } else {
            "Enlarge to 42 × 12 to review.\nEsc goes back. Ctrl+C cancels."
        };
        frame.render_widget(Paragraph::new(notice).wrap(Wrap { trim: true }), viewport);
        return;
    }
    let theme = Theme::default();
    let base = theme.base();
    let accent = base.fg(theme.accent).add_modifier(Modifier::BOLD);
    let muted = theme.muted_style();
    let w = viewport.width.min(100);
    // Short lists need only a heading, a description and two rows of
    // controls. Give validation errors their full three rows after resize.
    let detail_rows = if compact && wizard.error.is_none() && wizard.browsing.is_none() {
        1
    } else {
        3
    };
    let max_height = if compact {
        10 + 3 + detail_rows
    } else if wizard.approved.is_some() {
        30
    } else {
        19
    };
    let h = viewport.height.min(max_height);
    let frame_area = Rect::new((viewport.width - w) / 2, (viewport.height - h) / 2, w, h);
    let (area, heading) = if compact {
        (frame_area, 0)
    } else {
        let border = Block::default()
            .borders(Borders::ALL)
            .title(Span::styled(" TruongCode · Command wizard ", accent))
            .style(base)
            .border_style(theme.focus_border());
        let area = border.inner(frame_area);
        frame.render_widget(border, frame_area);
        frame.render_widget(Paragraph::new(wizard.name()).style(accent), row(area, 0, 1));
        (area, 1)
    };
    let details_y = area.height - detail_rows - 2;
    let body = row(area, heading + 1, details_y - heading - 1);
    wizard.page_size = body.height as usize;
    let mut details = String::new();
    let hint;
    let section;
    if wizard.approved.is_some() {
        let mut lines = Vec::new();
        for field in wizard.fields.iter().flatten() {
            for value in &field.values {
                let item = if field.switch() {
                    field.label.clone()
                } else {
                    format!("{}  {}", field.label, field.show(value))
                };
                wrap(&item, body.width, &mut lines);
            }
        }
        if lines.is_empty() {
            lines.push("Use command defaults".to_owned());
        }
        wizard.last_scroll = lines.len().saturating_sub(wizard.page_size);
        wizard.scroll = wizard.scroll.min(wizard.last_scroll);
        section = format!(
            "Review · {}–{} of {}",
            wizard.scroll + 1,
            (wizard.scroll + wizard.page_size).min(lines.len()),
            lines.len()
        );
        for (i, line) in lines
            .iter()
            .skip(wizard.scroll)
            .take(wizard.page_size)
            .enumerate()
        {
            frame.render_widget(
                Paragraph::new(line.as_str()).style(base),
                row(body, i as u16, 1),
            );
        }
        if wizard.scroll < wizard.last_scroll {
            wizard.answer = None;
            details = "PgDn or End to review all options.".into();
            hint = "Y Run   N Cancel   Esc Edit   ↑↓ Scroll";
        } else {
            details = if let Some(answer) = &mut wizard.answer {
                answer.shown = Some(size);
                if answer.run {
                    "Run this command?   [Yes]   No"
                } else {
                    "Run this command?   Yes   [No]"
                }
            } else {
                "Run this command with the selections above?"
            }
            .into();
            hint = "Y Run   N Cancel   Esc Edit   ↑↓ Scroll\n←→ Choose   Enter Confirm";
        }
    } else if let (Some(fields), Some(edit)) = (&wizard.fields, &wizard.editor) {
        let field = &fields[edit.field];
        section = format!(
            "Edit {}{}",
            field.label,
            if let Some(batch) = &wizard.batch {
                format!(" · {} of {}", batch.entries.len() + 1, batch.count)
            } else if field.repeatable() {
                format!(" · {}", edit.index + 1)
            } else {
                String::new()
            }
        );
        let (before, after) = edit.value.split_at(edit.cursor);
        let visible = |value: &str| {
            if field.sensitive {
                "•".repeat(value.chars().count().min(96))
            } else {
                value.replace('\n', "↵")
            }
        };
        let mut prefix = visible(before);
        let limit = body.width.saturating_sub(4) as usize;
        if Span::raw(&prefix).width() > limit {
            let mut start = prefix.len();
            for (index, _) in prefix.char_indices().rev().take(limit) {
                if Span::raw(&prefix[index..]).width() > limit {
                    break;
                }
                start = index;
            }
            prefix = format!("…{}", &prefix[start..]);
        }
        let line = Line::from(vec![
            Span::styled(prefix, base),
            Span::styled("▏", accent),
            Span::styled(visible(after), base),
        ]);
        frame.render_widget(Paragraph::new(line), row(body, 0, 1));
        if field.max_count() {
            details = if edit.value.is_empty() || super::form::valid_count(&edit.value) {
                "Enter a positive whole number. Ctrl+U clears the value.".into()
            } else {
                super::form::COUNT_ERROR.into()
            };
        } else if let Some(default) = field.number_default() {
            details = format!("Empty uses {default}. Ctrl+U clears the value.");
        } else if !field.choices.is_empty() {
            details = format!("↑↓ Choose · {}", field.choices.join(" · "));
        } else if field.sensitive {
            details = "Masked value. Do not enter a provider key here.".into();
        } else if field.optional_value() {
            details = "Leave empty to use this option without a value.".into();
        } else if wizard.batch.is_some() {
            details = "Save all entries together or press Esc to discard this batch.".into();
        } else if field.repeatable() {
            details = "One entry at a time. Use + on this field to add another.".into();
        }
        if let Some(help) = field.arg.get_help() {
            frame.render_widget(
                Paragraph::new(help.to_string())
                    .style(muted)
                    .wrap(Wrap { trim: true }),
                row(body, 1, body.height - 1),
            );
        }
        hint = if let Some(batch) = &wizard.batch {
            if batch.entries.len() + 1 == batch.count {
                "Enter Save all   Esc Discard all\nCtrl+U Clear   Ctrl+C Cancel"
            } else {
                "Enter Next   Esc Discard all\nCtrl+U Clear   Ctrl+C Cancel"
            }
        } else if area.width >= 78 {
            "Enter Save   Esc Back   Ctrl+U Clear   Ctrl+C Cancel\nCtrl+A/E Start/end   Ctrl+B/F Move   Ctrl+K Delete to end   Ctrl+W Delete word"
        } else {
            "Enter Save   Esc Back   Ctrl+U Clear   Ctrl+C Cancel"
        };
    } else if let (Some(fields), Some(batch)) = (&wizard.fields, &wizard.batch) {
        section = format!("Add {} entries", fields[wizard.selected].label);
        frame.render_widget(
            Paragraph::new(format!("Count   {}", batch.count)).style(accent),
            row(body, 0, 1),
        );
        details = format!(
            "Choose 1 to {} new entries. Existing entries stay in place.",
            super::BATCH_LIMIT
        );
        hint = "↑↓ j/k Count   Enter Continue\nEsc Back   Ctrl+C Cancel";
    } else {
        let mut list = Vec::new();
        let selected = wizard.browsing.unwrap_or(wizard.selected);
        let current = wizard
            .fields
            .as_ref()
            .and_then(|fields| fields.get(wizard.selected));
        if let (Some(_), Some(field)) = (wizard.browsing, current) {
            section = format!(
                "Choose {} · {} of {}",
                field.label,
                selected + 1,
                field.choices.len()
            );
            let value = field.choices.get(selected);
            wizard.choice_clipped =
                value.is_none_or(|s| Span::raw(s.as_str()).width() + 2 > usize::from(body.width));
            list.clone_from(&field.choices);
            if wizard.choice_clipped {
                details = "Enlarge to see the complete choice.".into();
                hint = "↑↓ j/k Move   Esc Back   Ctrl+C Cancel";
            } else {
                details = field
                    .arg
                    .get_possible_values()
                    .into_iter()
                    .filter(|item| !item.is_hide_set())
                    .nth(selected)
                    .and_then(|item| item.get_help().map(ToString::to_string))
                    .or_else(|| field.arg.get_help().map(ToString::to_string))
                    .unwrap_or_default();
                hint = "↑↓ j/k Move   Enter Save\nEsc Back   Ctrl+C Cancel";
            }
        } else if let Some(fields) = &wizard.fields {
            section = format!("Options · {} of {}", selected + 1, fields.len() + 1);
            for (index, field) in fields.iter().enumerate() {
                let value = field.values.get(field.selected).map_or_else(
                    || {
                        if field.switch() {
                            "Off".into()
                        } else if let Some(default) = field.arg.get_default_values().first() {
                            format!("Default · {}", default.to_string_lossy())
                        } else if field.arg.is_required_set() {
                            "Required".into()
                        } else {
                            "—".into()
                        }
                    },
                    |value| field.show(value),
                );
                let count = if field.values.len() > 1 {
                    format!(" {}/{}", field.selected + 1, field.values.len())
                } else {
                    String::new()
                };
                let label = if compact {
                    format!("{} {value}{count}", field.label)
                } else {
                    format!("{:<19} {value}{count}", field.label)
                };
                let clipped = compact && Span::raw(&label).width() + 2 > usize::from(body.width);
                list.push(if clipped {
                    format!("{} …{count}", field.label)
                } else {
                    label
                });
                if selected == index {
                    wizard.choice_clipped = clipped;
                    details = field
                        .arg
                        .get_help()
                        .map(|h| h.to_string())
                        .unwrap_or_default();
                }
            }
            list.push("Review command  →".into());
            let focused = fields.get(selected);
            if wizard.choice_clipped {
                details = "Value too long. Enlarge to edit.".into();
            } else if focused.is_none() {
                details = if compact {
                    "Review requires 42 × 12.".into()
                } else {
                    "Review every selection before running the command.".into()
                };
            }
            hint = if wizard.choice_clipped {
                "↑↓ j/k Move   F10 Review\nEsc Back   Ctrl+C Cancel"
            } else if focused.is_none() {
                "↑↓ j/k Move   Enter Review\nEsc Back   Ctrl+C Cancel"
            } else if focused.is_some_and(|field| field.browsable() && !field.repeatable()) {
                "↑↓ j/k Move  Enter Edit  Space Choose\nDel  F10 Review  Esc Back  Ctrl+C Cancel"
            } else if focused.is_some_and(|field| field.repeatable()) {
                if area.width >= 58 {
                    "↑↓ j/k Move  Enter Edit  ←→ Item  + Add  Ctrl+N Batch\nDel Clear  F10 Review  Esc Back  Ctrl+C Cancel"
                } else {
                    details = format!("Ctrl+N Batch · {details}");
                    "↑↓ j/k Move  Enter Edit  ←→ Item  + Add\nDel  F10 Review  Esc Back  Ctrl+C Cancel"
                }
            } else if focused.is_some_and(|field| field.empty_count()) {
                "↑↓ j/k Move  Y/Enter Edit  0–9 Type\nF10 Review   Esc Back   Ctrl+C Cancel"
            } else if focused.is_some_and(|field| field.switch()) {
                "↑↓ j/k Move  Enter Toggle  Del Clear\nF10 Review   Esc Back   Ctrl+C Cancel"
            } else {
                "↑↓ j/k Move  Enter Edit  Del Clear\nF10 Review   Esc Back   Ctrl+C Cancel"
            };
        } else {
            section = if wizard.query.is_empty() {
                "Choose a command".into()
            } else if compact && wizard.query.len() + 9 > usize::from(area.width) {
                // The filter only accepts printable ASCII.
                let keep = usize::from(area.width) - 10;
                format!("Filter · …{}", &wizard.query[wizard.query.len() - keep..])
            } else {
                format!("Filter · {}", wizard.query)
            };
            for (i, command) in wizard.choices().into_iter().enumerate() {
                let name = if std::ptr::eq(command, wizard.current()) {
                    if wizard.path.len() == 1 {
                        "Interactive terminal"
                    } else {
                        "Default action"
                    }
                } else {
                    command.get_name()
                };
                let about = command
                    .get_about()
                    .map(|help| help.to_string())
                    .unwrap_or_default();
                list.push(if compact {
                    name.to_owned()
                } else {
                    format!("{name:<20} {about}")
                });
                if i == selected {
                    details = about;
                }
            }
            if list.is_empty() {
                frame.render_widget(
                    Paragraph::new("No matches. Backspace edits your search.").style(muted),
                    row(body, 0, 1),
                );
            }
            hint = "Type to filter   ↑↓ Move   Enter Choose\nEsc Back   Ctrl+C Cancel";
        }
        let start = selected
            .saturating_sub(wizard.page_size / 2)
            .min(list.len().saturating_sub(wizard.page_size));
        for (i, line) in list.iter().skip(start).take(wizard.page_size).enumerate() {
            let focused = i + start == selected;
            let style = if focused && mono {
                base.add_modifier(Modifier::REVERSED)
            } else if focused {
                base.bg(theme.selection_bg).add_modifier(Modifier::BOLD)
            } else {
                base
            };
            let prefix = if focused {
                "› "
            } else if i == 0 && start > 0 {
                "↑ "
            } else if i + 1 == wizard.page_size && start + wizard.page_size < list.len() {
                "↓ "
            } else {
                "  "
            };
            frame.render_widget(
                Paragraph::new(format!("{prefix}{line}")).style(style),
                row(body, i as u16, 1),
            );
        }
    }
    let mut title = section;
    if compact && wizard.query.is_empty() {
        let path = wizard
            .path
            .iter()
            .skip(1)
            .map(|cmd| cmd.get_name())
            .collect::<Vec<_>>()
            .join(" ");
        if !path.is_empty() && Span::raw(&title).width() + path.len() + 3 <= usize::from(area.width)
        {
            title.push_str(" · ");
            title.push_str(&path);
        }
    }
    frame.render_widget(Paragraph::new(title).style(muted), row(area, heading, 1));
    let style = if wizard.error.is_some() {
        base.fg(theme.error)
    } else {
        muted
    };
    let message = wizard.error.as_deref().unwrap_or(&details);
    frame.render_widget(
        Paragraph::new(message)
            .style(style)
            .wrap(Wrap { trim: true }),
        row(area, details_y, detail_rows),
    );
    frame.render_widget(
        Paragraph::new(hint).style(accent).wrap(Wrap { trim: true }),
        row(area, area.height - 2, 2),
    );
    if mono {
        for cell in &mut frame.buffer_mut().content {
            cell.set_bg(Color::Reset).set_fg(Color::Reset);
        }
    }
}

fn wrap(text: &str, width: u16, lines: &mut Vec<String>) {
    let mut line = String::new();
    let mut used = 0usize;
    for c in text.chars() {
        let mut buffer = [0; 4];
        let next = Span::raw(&*c.encode_utf8(&mut buffer)).width();
        if used + next > usize::from(width) {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        line.push(c);
        used += next;
    }
    lines.push(line);
}

#[cfg(test)]
pub(super) fn paint(wizard: &mut Wizard<'_>, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| draw(frame, wizard, false)).unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .chunks(usize::from(width))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}
