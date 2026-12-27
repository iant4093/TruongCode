//! Native session pager for an interactive terminal. No child process,
//! shell expansion or untrusted pager configuration. Pipes stay byte-for-byte
//! compatible and the wizard guard restores the terminal on every exit.
use super::{
    display, display_session_id, format_utc_millis, runtime, wizard, CliError, ConfigPaths,
    SessionRecord, SessionsArgs,
};
use crate::tui::theme::Theme;
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
    widgets::Paragraph,
    Frame,
};
use std::{
    io::{self, IsTerminal},
    ops::ControlFlow,
};

pub(super) const PRIVATE_ROW: &str = "(private row)";

pub(super) fn enabled(args: &SessionsArgs) -> bool {
    !args.json
        && !args.no_pager
        && io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && std::env::var_os("TERM").is_none_or(|t| t != "dumb")
}

pub(super) fn row(session: &SessionRecord, full: bool) -> String {
    let title = session.title.trim();
    format!(
        "{}  {}   ·  {}  ·  {}  ·  {}",
        display_session_id(session.id, full),
        if title.is_empty() {
            "(untitled)"
        } else {
            title
        },
        format_utc_millis(session.updated_at),
        session.mode.as_str(),
        session.model_id
    )
}

pub(super) fn row_check(paths: &ConfigPaths) -> impl Fn(&str) -> bool {
    let check = runtime::reference_text_check(paths);
    move |line| {
        line.is_empty()
            || check.as_ref().is_some_and(|allowed| {
                let text = display::label(line);
                allowed(line) && (line == text || allowed(&text))
            })
    }
}

pub(super) fn show(
    paths: &ConfigPaths,
    rows: impl Iterator<Item = String>,
) -> Result<i32, CliError> {
    let allowed = row_check(paths);
    let lines = rows
        .map(|line| {
            if allowed(&line) {
                display::label(&line).into_owned()
            } else {
                PRIVATE_ROW.to_owned()
            }
        })
        .collect();
    let mut pager = Pager::new(lines);
    Ok(wizard::screen::interact(&mut pager, draw, Pager::handle)?)
}

struct Pager {
    lines: Vec<String>,
    widest: usize,
    page: usize,
    width: usize,
    top: usize,
    left: usize,
    query: String,
    typing: bool,
    hits: Vec<usize>,
    current: Option<usize>,
}

impl Pager {
    fn new(lines: Vec<String>) -> Self {
        Self {
            widest: lines
                .iter()
                .map(|s| Span::raw(s).width())
                .max()
                .unwrap_or_default(),
            lines,
            page: 1,
            width: 1,
            top: 0,
            left: 0,
            query: String::new(),
            typing: false,
            hits: Vec::new(),
            current: None,
        }
    }

    fn clamp(&mut self) {
        self.top = self.top.min(self.lines.len().saturating_sub(self.page));
        self.left = self.left.min(self.widest.saturating_sub(self.width));
    }

    fn find(&mut self) {
        let term = self.query.to_lowercase();
        self.hits.clear();
        self.current = None;
        if term.is_empty() {
            return;
        }
        self.hits.extend(
            self.lines
                .iter()
                .enumerate()
                .filter_map(|(i, line)| line.to_lowercase().contains(&term).then_some(i)),
        );
        if !self.hits.is_empty() {
            let i = self.hits.partition_point(|n| *n < self.top);
            self.select(i % self.hits.len());
        }
    }

    fn select(&mut self, i: usize) {
        let line = self.hits[i];
        self.current = Some(i);
        self.top = line;
        let folded = self.lines[line].to_lowercase();
        let offset = folded.find(&self.query.to_lowercase()).unwrap_or_default();
        self.left = Span::raw(&folded[..offset])
            .width()
            .saturating_sub(self.width / 4);
        self.clamp();
    }

    fn handle(&mut self, event: Event) -> ControlFlow<i32> {
        let Event::Key(key) = event else {
            return ControlFlow::Continue(());
        };
        if key.kind == KeyEventKind::Release {
            return ControlFlow::Continue(());
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c' | 'C')) {
            return ControlFlow::Break(runtime::EXIT_CANCELLED);
        }
        if self.typing {
            match key.code {
                KeyCode::Esc => {
                    self.typing = false;
                    self.query.clear();
                }
                KeyCode::Enter => {
                    self.typing = false;
                    self.find();
                }
                KeyCode::Backspace => {
                    self.query.pop();
                }
                KeyCode::Char('u') if ctrl => self.query.clear(),
                KeyCode::Char(c)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && self.query.len() + c.len_utf8() <= 256
                        && !crate::reference::lines::unsafe_character(c) =>
                {
                    self.query.push(c)
                }
                _ => {}
            }
            return ControlFlow::Continue(());
        }
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return ControlFlow::Continue(());
        }
        let pan = (self.width / 2).max(1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'Q') => {
                return ControlFlow::Break(runtime::EXIT_SUCCESS)
            }
            KeyCode::Home | KeyCode::Char('g') => self.top = 0,
            KeyCode::End | KeyCode::Char('G') => self.top = self.lines.len(),
            KeyCode::PageUp | KeyCode::Char('b') => self.top = self.top.saturating_sub(self.page),
            KeyCode::PageDown | KeyCode::Char(' ' | 'f') => {
                self.top = self.top.saturating_add(self.page)
            }
            KeyCode::Enter | KeyCode::Down | KeyCode::Char('j') => {
                self.top = self.top.saturating_add(1)
            }
            KeyCode::Up | KeyCode::Char('k') => self.top = self.top.saturating_sub(1),
            KeyCode::Left | KeyCode::Char('h') => self.left = self.left.saturating_sub(pan),
            KeyCode::Right | KeyCode::Char('l') => self.left = self.left.saturating_add(pan),
            KeyCode::Char('0') => self.left = 0,
            KeyCode::Char('/') => {
                self.query.clear();
                self.typing = true;
                self.current = None;
                self.hits.clear();
            }
            KeyCode::Char(c @ ('n' | 'N')) => {
                if let Some(index) = self.current {
                    let len = self.hits.len();
                    self.select(if c == 'n' {
                        (index + 1) % len
                    } else {
                        index.checked_sub(1).unwrap_or(len - 1)
                    });
                }
            }
            _ => {}
        }
        self.clamp();
        ControlFlow::Continue(())
    }
}

// Advance by display cells. If the left edge cuts a wide grapheme, reserve
// its remaining cell so the next column doesn't drift left.
fn visible(text: &str, left: usize) -> (u16, &str) {
    if left == 0 {
        return (0, text);
    }
    let mut cells = 0;
    let mut bytes = 0;
    for part in Span::raw(text).styled_graphemes(Style::default()) {
        if cells >= left {
            break;
        }
        cells += Span::raw(part.symbol).width();
        bytes += part.symbol.len();
    }
    (u16::from(cells > left), &text[bytes..])
}

fn draw(frame: &mut Frame<'_>, pager: &mut Pager, mono: bool) {
    let area = frame.area();
    if area.is_empty() {
        return;
    }
    let theme = Theme::default();
    let base = if mono { Style::default() } else { theme.base() };
    let accent = if mono {
        base.add_modifier(Modifier::REVERSED)
    } else {
        base.fg(theme.accent).add_modifier(Modifier::BOLD)
    };
    pager.width = usize::from(area.width);
    pager.page = usize::from(area.height.saturating_sub(1)).max(1);
    pager.clamp();
    let row = |n: u16| Rect::new(area.x, area.y + n, area.width, 1);
    let selected = pager.current.map(|i| pager.hits[i]);
    for (i, line) in pager
        .lines
        .iter()
        .enumerate()
        .skip(pager.top)
        .take(pager.page)
    {
        let (pad, text) = visible(line, pager.left);
        let mut dst = row((i - pager.top) as u16);
        dst.x += pad;
        dst.width = dst.width.saturating_sub(pad);
        frame.render_widget(
            Paragraph::new(text).style(if Some(i) == selected { accent } else { base }),
            dst,
        );
    }
    let status = if pager.typing {
        let left = Span::raw(&pager.query)
            .width()
            .saturating_sub(pager.width.saturating_sub(2));
        format!("/{}▏", visible(&pager.query, left).1)
    } else {
        let find = if let Some(i) = pager.current {
            format!("{} / {} · n N", i + 1, pager.hits.len())
        } else if pager.query.is_empty() {
            "/ find".into()
        } else {
            "No match".into()
        };
        let end = (pager.top + pager.page).min(pager.lines.len());
        format!(
            "q quit  ·  {find}  ·  {}–{end}/{}  ·  ↑↓ rows  ←→ pan  PgUp/PgDn",
            pager.top + 1,
            pager.lines.len()
        )
    };
    frame.render_widget(Paragraph::new(status).style(accent), row(area.height - 1));
}

#[cfg(test)]
mod tests;
