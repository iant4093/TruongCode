//! Allow a list of screened options on the private terminal. This step
//! selects local settings only. Browser consent always happens separately.
use super::{Error, McpLoginField};
use crate::{
    cli::{auth_picker::split_row, wizard::screen},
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

type Answer = Result<Option<String>, Error>;

pub(super) fn choose(field: &McpLoginField) -> Answer {
    let mut list = List::new(field);
    screen::interact(&mut list, draw, List::handle).map_err(|_| Error::Terminal)?
}

struct List<'a> {
    field: &'a McpLoginField,
    marks: Vec<bool>,
    cursor: usize,
    edited: bool,
    required_hint: bool,
    rejected: bool,
    painted: bool,
}

impl<'a> List<'a> {
    fn new(field: &'a McpLoginField) -> Self {
        Self {
            field,
            marks: vec![false; field.options().len()],
            cursor: 0,
            edited: false,
            required_hint: false,
            rejected: false,
            painted: false,
        }
    }

    fn submit(&self) -> Answer {
        // Enter on an untouched optional field skips it. Explicitly
        // clearing a selection sends [] to the local route matcher.
        let value = if self.edited {
            let selected: Vec<_> = self
                .field
                .options()
                .iter()
                .zip(&self.marks)
                .filter_map(|(s, &marked)| marked.then_some(s))
                .collect();
            Some(serde_json::to_string(&selected).map_err(|_| Error::Invalid)?)
        } else {
            None
        };
        self.field.check_input(value.as_deref())?;
        Ok(value)
    }

    fn handle(&mut self, event: Event) -> ControlFlow<Answer> {
        let ready = std::mem::take(&mut self.painted);
        if let Event::Paste(text) = event {
            drop(zeroize::Zeroizing::new(text));
            self.rejected = true;
            return ControlFlow::Continue(());
        }
        let Event::Key(key) = event else {
            return ControlFlow::Continue(());
        };
        if key.kind == KeyEventKind::Release {
            return ControlFlow::Continue(());
        }
        if key.code == KeyCode::Esc
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D'))
        {
            return ControlFlow::Break(Err(Error::Cancelled));
        }
        if !ready || self.marks.is_empty() {
            return ControlFlow::Continue(());
        }
        let plain = key.modifiers.is_empty();
        let one = key.kind == KeyEventKind::Press && plain;
        if key.code == KeyCode::Backspace && one {
            self.marks.fill(false);
            self.edited = false;
            self.required_hint = false;
            self.rejected = false;
        } else if !self.rejected {
            let len = self.marks.len();
            match key.code {
                KeyCode::Up if plain => self.cursor = (self.cursor + len - 1) % len,
                KeyCode::Down if plain => self.cursor = (self.cursor + 1) % len,
                KeyCode::Home if plain => self.cursor = 0,
                KeyCode::End if plain => self.cursor = len - 1,
                KeyCode::Char(' ') if one => {
                    self.marks[self.cursor] = !self.marks[self.cursor];
                    self.edited = true;
                    self.required_hint = false;
                }
                KeyCode::Char('a' | 'A')
                    if key.kind == KeyEventKind::Press
                        && (plain || key.modifiers == KeyModifiers::SHIFT) =>
                {
                    let select = !self.marks.iter().all(|v| *v);
                    self.marks.fill(select);
                    self.edited = true;
                    self.required_hint = false;
                }
                KeyCode::Enter if one => match self.submit() {
                    Err(Error::Required) => self.required_hint = true,
                    value => return ControlFlow::Break(value),
                },
                KeyCode::Char(_) if key.kind == KeyEventKind::Press => self.rejected = true,
                _ => {}
            }
        }
        ControlFlow::Continue(())
    }

    fn status(&self) -> String {
        if self.rejected {
            "Input rejected · Backspace resets".into()
        } else if self.required_hint {
            "Please select at least one option".into()
        } else if !self.edited && self.field.has_default() {
            "Enter uses the configured default".into()
        } else if !self.edited && !self.field.required() {
            "Optional · Enter skips this field".into()
        } else {
            let count = self.marks.iter().filter(|&&v| v).count();
            let hint = if self.field.required() {
                "Required"
            } else {
                "Optional"
            };
            format!("{count} of {} selected · {hint}", self.marks.len())
        }
    }
}

fn draw(frame: &mut Frame, list: &mut List<'_>, mono: bool) {
    list.painted = false;
    let screen = frame.area();
    let width = screen.width.min(90);
    let theme = Theme::default();
    let base = if mono { Style::default() } else { theme.base() };
    let muted = if mono { base } else { theme.muted_style() };
    let bold = base.add_modifier(Modifier::BOLD);
    let focus = if mono {
        bold.add_modifier(Modifier::REVERSED)
    } else {
        bold.bg(theme.selection_bg)
    };
    let inner = usize::from(width.max(44) - 2);
    let mut lines = Vec::new();
    for text in split_row(list.field.title(), inner) {
        lines.push(Line::styled(text, bold));
    }
    if let Some(note) = list.field.description() {
        for text in split_row(note, inner) {
            lines.push(Line::styled(text, muted));
        }
    }
    lines.push(Line::styled(list.status(), bold));
    for (i, option) in list.field.options().iter().enumerate() {
        let selected = i == list.cursor;
        let prefix = if selected { "›" } else { " " };
        let mark = if list.marks[i] { "x" } else { " " };
        let style = if selected { focus } else { base };
        for (j, text) in split_row(option, inner.saturating_sub(6).max(1))
            .into_iter()
            .enumerate()
        {
            let row = if j == 0 {
                format!("{prefix} [{mark}] {text}")
            } else {
                format!("      {text}")
            };
            lines.push(Line::styled(row, style));
        }
    }
    lines.push(Line::styled("↑↓ Move · Space Toggle · A All/None", muted));
    lines.push(Line::styled(
        "Enter Next · Backspace Reset · Esc Cancel",
        muted,
    ));
    let height = lines.len() as u16 + 2;
    // No selection or submission from a clipped frame, including A.
    if width < 44 || height > screen.height {
        frame.render_widget(
            Paragraph::new(format!("Enlarge to 44 × {height} or more. Esc cancels."))
                .wrap(Wrap { trim: true }),
            screen,
        );
        return;
    }
    let panel = Rect::new(
        (screen.width - width) / 2,
        (screen.height - height) / 2,
        width,
        height,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .style(base)
        .title(" MCP sign-in ");
    frame.render_widget(Paragraph::new(lines).block(block), panel);
    list.painted = true;
}
