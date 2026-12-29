//! Closed public choices with independent private input. An arrow never
//! guesses a typed answer or reveals the configured default.
use super::{Error, McpLoginField};
use crate::{
    cli::{auth_picker::split_row, masked::Editor, wizard::screen},
    tui::theme::Theme,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};
use std::ops::ControlFlow;
use zeroize::Zeroizing;

const LIMIT: usize = 2048;
type Answer = Result<Option<String>, Error>;

pub(super) fn choose<'a>(field: &'a McpLoginField, options: Vec<&'a str>) -> Answer {
    let mut picker = Picker {
        field,
        options,
        selected: None,
        input: Editor::new(LIMIT),
        painted: false,
        rejected: false,
        hint: None,
    };
    screen::interact(&mut picker, draw, Picker::handle).map_err(|_| Error::Terminal)?
}

struct Picker<'a> {
    field: &'a McpLoginField,
    options: Vec<&'a str>,
    selected: Option<usize>,
    input: Editor,
    painted: bool,
    rejected: bool,
    hint: Option<String>,
}

impl Picker<'_> {
    fn handle(&mut self, event: Event) -> ControlFlow<Answer> {
        let ready = std::mem::take(&mut self.painted);
        if let Event::Paste(text) = event {
            drop(Zeroizing::new(text));
            self.rejected = true;
            return ControlFlow::Continue(());
        }
        let Event::Key(key) = event else {
            return ControlFlow::Continue(());
        };
        if key.kind != KeyEventKind::Press {
            return ControlFlow::Continue(());
        }
        if key.code == KeyCode::Esc
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D')))
        {
            return ControlFlow::Break(Err(Error::Cancelled));
        }
        if !ready || self.options.is_empty() {
            return ControlFlow::Continue(());
        }
        let plain = key.modifiers.is_empty();
        if self.rejected {
            if plain && key.code == KeyCode::Backspace {
                self.rejected = false;
                self.input = Editor::new(LIMIT);
                self.selected = None;
                self.hint = None;
            }
            return ControlFlow::Continue(());
        }
        match key.code {
            KeyCode::Enter if plain => {
                let value = if let Some(index) = self.selected {
                    Zeroizing::new(self.options[index].to_owned())
                } else {
                    let old = std::mem::replace(&mut self.input, Editor::new(LIMIT));
                    let Ok(value) = old.finish() else {
                        return ControlFlow::Break(Err(Error::Invalid));
                    };
                    value
                };
                let answer = (!value.is_empty()).then_some(value.as_str());
                match self.field.check_input(answer) {
                    Ok(()) => return ControlFlow::Break(Ok(answer.map(str::to_owned))),
                    Err(reason) => {
                        self.hint = Some(reason.to_string());
                        self.selected = None;
                    }
                }
            }
            KeyCode::Down | KeyCode::Up if plain => {
                if self.input.has_input() {
                    self.hint = Some("Clear the private entry with Ctrl+U first.".into());
                } else {
                    let len = self.options.len();
                    self.selected = Some(if key.code == KeyCode::Down {
                        self.selected.map_or(0, |i| (i + 1) % len)
                    } else {
                        self.selected.map_or(len - 1, |i| (i + len - 1) % len)
                    });
                    self.hint = None;
                }
            }
            KeyCode::Backspace if plain && self.selected.is_some() => self.selected = None,
            KeyCode::Enter => {}
            _ => {
                if self.input.handle(key).is_err() {
                    return ControlFlow::Break(Err(Error::Cancelled));
                }
                if self.input.has_input() || key.modifiers == KeyModifiers::CONTROL {
                    self.selected = None;
                }
                self.hint = None;
            }
        }
        ControlFlow::Continue(())
    }

    fn status(&self) -> &str {
        if self.rejected {
            "Input rejected · Backspace resets"
        } else if let Some(hint) = &self.hint {
            hint
        } else if self.input.has_input() {
            "Private entry · Ctrl+U clears"
        } else if self.selected.is_some() {
            "Backspace clears the selection"
        } else if self.field.has_default() {
            "Enter uses the configured default"
        } else if self.field.required() {
            "Required"
        } else {
            "Enter skips this field"
        }
    }
}

fn draw(frame: &mut Frame, picker: &mut Picker<'_>, mono: bool) {
    picker.painted = false;
    let area = frame.area();
    let width = area.width.min(90);
    let inner = usize::from(width.max(44) - 2);
    let theme = Theme::default();
    let base = if mono { Style::default() } else { theme.base() };
    let title = base.add_modifier(Modifier::BOLD);
    let focus = if mono {
        title.add_modifier(Modifier::REVERSED)
    } else {
        title.bg(theme.selection_bg)
    };
    let muted = if mono { base } else { theme.muted_style() };
    let mut lines = Vec::new();
    let mut add = |text: &str, style| {
        lines.extend(
            split_row(text, inner)
                .into_iter()
                .map(|s| Line::styled(s.to_owned(), style)),
        );
    };
    add(picker.field.title(), title);
    if let Some(note) = picker.field.description() {
        add(note, muted);
    }
    add("Local choice · Never enter a key", muted);
    add(picker.status(), title);
    let options: Vec<_> = picker
        .options
        .iter()
        .map(|s| split_row(s, inner - 2))
        .collect();
    let row_height = options.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let capacity = usize::from(area.height).saturating_sub(lines.len() + 5) / row_height;
    if width < 44 || capacity == 0 {
        frame.render_widget(
            Paragraph::new("Enlarge the window to choose. Esc cancels.").wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    let first = picker.selected.unwrap_or_default() / capacity * capacity;
    let last = options.len().min(first + capacity);
    if capacity < options.len() {
        lines.push(Line::styled(
            format!("{}–{last} of {}", first + 1, options.len()),
            muted,
        ));
    }
    for (i, rows) in options.into_iter().enumerate().take(last).skip(first) {
        let active = Some(i) == picker.selected;
        for (j, text) in rows.into_iter().enumerate() {
            let prefix = if active && j == 0 { "› " } else { "  " };
            lines.push(Line::styled(
                format!("{prefix}{text}"),
                if active { focus } else { base },
            ));
        }
    }
    lines.push(Line::styled("↑↓ Choose · Or type privately", muted));
    lines.push(Line::styled("Enter Next · Esc Cancel", muted));
    let height = lines.len() as u16 + 2;
    let panel = Rect::new(
        (area.width - width) / 2,
        (area.height - height) / 2,
        width,
        height,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .style(base)
        .title(" MCP sign-in ");
    frame.render_widget(Paragraph::new(lines).block(block), panel);
    picker.painted = true;
}
