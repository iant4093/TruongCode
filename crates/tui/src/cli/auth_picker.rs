//! Credential pickers share the wizard's stderr-only terminal guard. A result
//! is an index into the caller's snapshot, never permission to update a store.
use std::ops::ControlFlow;

use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
    Frame,
};
use zeroize::Zeroizing;

use super::{wizard, CliError};
use crate::tui::theme::Theme;

#[cfg(test)]
mod tests;

const LIMIT: usize = 128;
pub(super) const MAX_CHOICES: usize = 4096;

pub(super) struct Labels {
    pub title: &'static str,
    pub prompt: &'static str,
    pub empty: &'static str,
    pub invalid_number: &'static str,
}

pub(super) struct Choice<'a> {
    pub name: &'a str,
    pub hint: &'static str,
    pub private: bool,
}

fn unsafe_char(c: char) -> bool {
    crate::reference::lines::unsafe_character(c)
        || matches!(c, '\u{00ad}' | '\u{2060}'..='\u{206f}' | '\u{fffd}')
}

/// Reject unsafe terminal text and common credential markers in a label.
/// Callers must also check actual secrets and the account identity.
pub fn public_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name.chars().any(unsafe_char)
        && !crate::tui::sensitive_line(name)
}

fn visible(choice: &Choice<'_>) -> bool {
    !choice.private && choice.name.len() <= LIMIT && public_name(choice.name)
}

/// Preserve exact case first. A mixed-case request can only resolve to one
/// name. Never collapse padded keys in a hand-edited credential store.
pub(super) fn unique<'a>(
    names: impl IntoIterator<Item = &'a str>,
    requested: &str,
) -> Result<Option<&'a str>, CliError> {
    let mut exact = None;
    let mut folded = None;
    let mut ambiguous = false;
    for name in names {
        if !name.trim().eq_ignore_ascii_case(requested) {
            continue;
        }
        if name == requested {
            if exact.replace(name).is_some() {
                return Err(ambiguous_name());
            }
        } else if name.trim() == requested {
            return Err(ambiguous_name());
        } else if name.trim() != name || folded.replace(name).is_some() {
            ambiguous = true;
        }
    }
    if exact.is_none() && ambiguous {
        return Err(ambiguous_name());
    }
    Ok(exact.or(folded))
}

fn ambiguous_name() -> CliError {
    CliError::Message("Ambiguous saved name. Use its exact spelling or check auth.toml.".into())
}

// Only named account and server rows have a compact presentation. Authorization
// and account-action prompts continue to require their full labels and hints.
#[derive(Clone, Copy)]
pub(super) enum AccountField<'a> {
    Provider,
    SavedProvider,
    Profile {
        caption: Option<&'a str>,
        overridden: bool,
    },
    McpServer,
    Integration,
}

pub(super) fn choose_account(
    field: AccountField<'_>,
    labels: Labels,
    choices: &[Choice<'_>],
) -> Result<Option<usize>, CliError> {
    select(labels, choices, Some(field))
}

pub(super) fn choose(labels: Labels, choices: &[Choice<'_>]) -> Result<Option<usize>, CliError> {
    select(labels, choices, None)
}

fn select(
    labels: Labels,
    choices: &[Choice<'_>],
    field: Option<AccountField<'_>>,
) -> Result<Option<usize>, CliError> {
    if choices.len() > MAX_CHOICES {
        return Err(CliError::Message(
            "Too many choices. Supply the exact name on the command line.".into(),
        ));
    }
    let mut menu = Menu::new(labels, choices);
    menu.field = field;
    if menu.matches.is_empty() {
        return Err(CliError::Message(
            "No public names available to select. Supply the exact name on the command line."
                .into(),
        ));
    }
    wizard::screen::interact(&mut menu, draw, Menu::handle).map_err(|_| {
        CliError::Message(
            "Cannot open this picker. Supply the exact name on the command line.".into(),
        )
    })?
}

struct Menu<'a> {
    field: Option<AccountField<'a>>,
    labels: Labels,
    choices: &'a [Choice<'a>],
    matches: Vec<usize>,
    query: Zeroizing<String>,
    cursor: usize,
    page: usize,
    painted: Option<usize>,
    moved: bool,
    invalid: bool,
    ambiguous: bool,
    retry: bool,
}

impl<'a> Menu<'a> {
    fn new(labels: Labels, choices: &'a [Choice<'a>]) -> Self {
        let mut menu = Self {
            field: None,
            labels,
            choices,
            matches: Vec::new(),
            query: Zeroizing::new(String::new()),
            cursor: 0,
            page: 1,
            painted: None,
            moved: false,
            invalid: false,
            ambiguous: false,
            retry: false,
        };
        menu.filter();
        menu
    }

    fn number(&self) -> bool {
        !self.query.is_empty() && self.query.bytes().all(|b| b.is_ascii_digit())
    }

    fn filter(&mut self) {
        self.matches.clear();
        self.cursor = 0;
        self.retry = false;
        self.moved = false;
        self.ambiguous = false;
        let numeric = self.number();
        let number = self.query.parse::<usize>().ok();
        let needle = Zeroizing::new(self.query.to_lowercase());
        let mut exact = None;
        let mut folded = None;
        let mut count = 0;
        for (index, choice) in self.choices.iter().enumerate() {
            if !visible(choice) {
                continue;
            }
            let name = choice.name;
            // Match the displayed label, keeping the original spelling and
            // snapshot index for exact matches and the eventual selection.
            let searchable = name.to_lowercase();
            if numeric {
                if number != Some(index + 1) && name != self.query.as_str() {
                    continue;
                }
            } else if !searchable.contains(needle.as_str()) {
                continue;
            }
            if searchable == needle.as_str() {
                folded = Some(self.matches.len());
                count += 1;
                if name == self.query.as_str() {
                    exact = Some(self.matches.len());
                }
            }
            self.matches.push(index);
        }
        self.cursor = exact.or(folded).unwrap_or(0);
        // Partial matches must be chosen deliberately. A number colliding
        // with a name must never silently target a different account.
        self.ambiguous = !self.query.is_empty()
            && self.matches.len() > 1
            && (numeric || exact.is_none() && count != 1);
    }

    fn clear(&mut self) {
        self.query = Zeroizing::new(String::new());
        self.invalid = false;
        self.filter();
    }

    fn handle(&mut self, event: Event) -> ControlFlow<Result<Option<usize>, CliError>> {
        let painted = self.painted.take();
        if let Event::Paste(text) = event {
            // A pasted secret must never be echoed or select a provider.
            drop(Zeroizing::new(text));
            self.invalid = true;
            return ControlFlow::Continue(());
        }
        let Event::Key(key) = event else {
            return ControlFlow::Continue(());
        };
        if key.kind == KeyEventKind::Release {
            return ControlFlow::Continue(());
        }
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        if key.code == KeyCode::Esc
            || ctrl && matches!(key.code, KeyCode::Char('c' | 'C' | 'd' | 'D'))
        {
            return ControlFlow::Break(Ok(None));
        }
        if ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
            self.clear();
        } else if !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return ControlFlow::Continue(());
        } else if self.invalid {
            if key.code == KeyCode::Backspace {
                self.clear();
            }
        } else if key.code == KeyCode::Enter
            && key.kind == KeyEventKind::Press
            && key.modifiers.is_empty()
        {
            if self.query.is_empty() && !self.moved {
                return ControlFlow::Break(Ok(None));
            }
            if self.number() && self.matches.is_empty() {
                return ControlFlow::Break(Err(CliError::Message(
                    self.labels.invalid_number.into(),
                )));
            }
            if let Some(index) = painted.filter(|i| Some(i) == self.matches.get(self.cursor)) {
                if !self.ambiguous || self.moved {
                    return ControlFlow::Break(Ok(Some(index)));
                }
            }
            self.retry = true;
        } else {
            let end = self.matches.len().saturating_sub(1);
            match key.code {
                KeyCode::Home => self.cursor = 0,
                KeyCode::End => self.cursor = end,
                KeyCode::Down => {
                    self.cursor = if self.cursor < end {
                        self.cursor + 1
                    } else {
                        0
                    }
                }
                KeyCode::Up => self.cursor = self.cursor.checked_sub(1).unwrap_or(end),
                KeyCode::PageUp => self.cursor = self.cursor.saturating_sub(self.page),
                KeyCode::PageDown => self.cursor = (self.cursor + self.page).min(end),
                KeyCode::Backspace => {
                    self.query.pop();
                    self.filter();
                    return ControlFlow::Continue(());
                }
                KeyCode::Char(c) => {
                    if unsafe_char(c) || self.query.len() + c.len_utf8() > LIMIT {
                        self.invalid = true;
                    } else {
                        self.query.push(c);
                        self.filter();
                    }
                    return ControlFlow::Continue(());
                }
                _ => return ControlFlow::Continue(()),
            }
            self.retry = false;
            self.moved = true;
        }
        ControlFlow::Continue(())
    }
}

pub(super) fn split_row(text: &str, width: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut end = 0;
    let mut cells = 0;
    // Measure whole terminal symbols. A variation selector can turn a
    // single-cell character at the edge into a two-cell emoji.
    for part in Span::raw(text).styled_graphemes(Style::default()) {
        let size = Span::raw(part.symbol).width();
        if end > start && cells + size > width {
            lines.push(&text[start..end]);
            start = end;
            cells = 0;
        }
        end += part.symbol.len();
        cells += size;
    }
    lines.push(&text[start..]);
    lines
}

fn draw(frame: &mut Frame, menu: &mut Menu<'_>, mono: bool) {
    menu.painted = None;
    let screen = frame.area();
    let compact = menu
        .field
        .filter(|_| (18..34).contains(&screen.width) && screen.height >= 14);
    if compact.is_none() && (screen.width < 34 || screen.height < 8) {
        frame.render_widget(
            Paragraph::new("Enlarge to 34 × 8. Esc cancels.").wrap(Wrap { trim: true }),
            screen,
        );
        return;
    }
    let theme = Theme::default();
    let (base, muted, selected) = if mono {
        let plain = Style::default();
        (plain, plain, plain.add_modifier(Modifier::REVERSED))
    } else {
        let base = theme.base();
        (
            base,
            theme.muted_style(),
            base.bg(theme.selection_bg).add_modifier(Modifier::BOLD),
        )
    };
    let width = screen.width.min(104);
    let height = screen.height.min(20);
    let panel = Rect::new(
        (screen.width - width) / 2,
        (screen.height - height) / 2,
        width,
        height,
    );
    let mut block = Block::default()
        .borders(Borders::ALL)
        .style(base)
        .title(match compact {
            Some(AccountField::Provider) => "Provider",
            Some(AccountField::SavedProvider) => "Saved provider",
            Some(AccountField::McpServer) => "MCP server",
            Some(AccountField::Integration) => "Integration",
            Some(AccountField::Profile { .. }) | None => menu.labels.title,
        });
    let area = block.inner(panel);
    // Never abbreviate an ID into a different provider's name. Keep the
    // action visible even when the optional caption cannot fit this frame.
    if let Some(AccountField::Profile {
        caption: Some(label),
        ..
    }) = menu.field
    {
        if Span::raw(label).width() <= usize::from(area.width) {
            block = block.title_bottom(label);
        }
    }
    // Keep the effective source outside the filter and scrolling choices.
    const ENV_NOTICE: &str = "Env key in use";
    let overridden = matches!(
        menu.field,
        Some(AccountField::Profile {
            overridden: true,
            ..
        })
    );
    let compact = compact.is_some();
    if overridden && !compact {
        block = block.title_top(Line::from(ENV_NOTICE).right_aligned());
    }
    frame.render_widget(block, panel);
    let line = |index| Rect::new(area.x, area.y + index, area.width, 1);
    let capacity = usize::from(
        area.height
            - if compact {
                4 + u16::from(overridden)
            } else {
                3
            },
    );
    let size = menu.matches.len();
    let status = if compact {
        compact_status(menu)
    } else if menu.invalid {
        "Filter rejected. Backspace resets".to_owned()
    } else if size == 0 {
        menu.labels.empty.to_owned()
    } else if menu.ambiguous && !menu.moved {
        "Ambiguous. Use arrows to choose".to_owned()
    } else if menu.query.is_empty() {
        format!("{} / {size}    Type to filter", menu.cursor + 1)
    } else {
        // Only show text matched against a public name or its row number.
        format!(
            "{} / {size}    Filter  {}",
            menu.cursor + 1,
            menu.query.as_str()
        )
    };
    frame.render_widget(
        Paragraph::new(status).style(base.add_modifier(Modifier::BOLD)),
        line(0),
    );

    let text = |index: usize, active: bool| {
        let marker = if active { ">" } else { " " };
        let choice = &menu.choices[index];
        let hint = if active && compact { "" } else { choice.hint };
        format!("{marker} {:>3}. {}{}", index + 1, choice.name, hint)
    };
    if let Some(&index) = menu.matches.get(menu.cursor) {
        let selected_text = text(index, true);
        let mut selected_lines = split_row(&selected_text, usize::from(area.width));
        let hint = menu.choices[index].hint.trim();
        if compact && !hint.is_empty() {
            selected_lines.extend(split_row(hint, usize::from(area.width)));
        }
        menu.page = capacity
            .saturating_sub(selected_lines.len())
            .saturating_add(1);
        let start = menu
            .cursor
            .saturating_sub(menu.page / 2)
            .min(size.saturating_sub(menu.page));
        let mut y = 1;
        for (i, &row) in menu.matches.iter().enumerate().skip(start).take(menu.page) {
            if i == menu.cursor {
                for content in selected_lines.iter().take(capacity) {
                    frame.render_widget(Paragraph::new(*content).style(selected), line(y));
                    y += 1;
                }
                if !menu.invalid
                    && selected_lines.len() <= capacity
                    && selected_lines
                        .iter()
                        .all(|row| Span::raw(*row).width() <= usize::from(area.width))
                {
                    menu.painted = Some(index);
                }
            } else {
                frame.render_widget(Paragraph::new(text(row, false)).style(base), line(y));
                y += 1;
            }
        }
    }
    if compact {
        if overridden {
            frame.render_widget(
                Paragraph::new(ENV_NOTICE).style(base),
                line(area.height - 4),
            );
        }
        let (prompt, action) = if menu.invalid {
            ("Backspace or", "Ctrl+U resets")
        } else if size == 0 {
            ("Try typing again", "Ctrl+U clears")
        } else if menu.painted.is_none() {
            ("Enlarge for name", "↑↓ Move")
        } else if !menu.moved && (menu.ambiguous || menu.query.is_empty()) {
            ("Type to filter", "↑↓ then Enter")
        } else {
            ("↑↓ Move · Ctrl+U", "Enter selects")
        };
        frame.render_widget(Paragraph::new(prompt).style(base), line(area.height - 3));
        frame.render_widget(Paragraph::new(action).style(muted), line(area.height - 2));
        frame.render_widget(
            Paragraph::new("Esc cancels").style(muted),
            line(area.height - 1),
        );
        return;
    }
    let prompt = if menu.invalid {
        "Ctrl+U clears the filter"
    } else if menu.retry && size == 0 {
        "Try another search"
    } else if size != 0 && menu.painted.is_none() {
        "Enlarge to see the full name"
    } else {
        menu.labels.prompt
    };
    frame.render_widget(Paragraph::new(prompt).style(base), line(area.height - 2));
    let help = if menu.query.is_empty() && !menu.moved {
        if area.width >= 54 {
            "↑↓ Move   Enter after moving   Blank or Esc cancels"
        } else {
            "↑↓ Move   Blank or Esc cancels"
        }
    } else {
        "Enter Choose   ↑↓ Move   Esc Cancel"
    };
    frame.render_widget(Paragraph::new(help).style(muted), line(area.height - 1));
}

fn compact_status(menu: &Menu<'_>) -> String {
    if menu.invalid {
        "Filter rejected".into()
    } else if menu.matches.is_empty() {
        "No matches".into()
    } else if menu.ambiguous && !menu.moved {
        "Multiple matches".into()
    } else {
        let filter = if menu.query.is_empty() { "" } else { "Find " };
        format!("{filter}{} / {}", menu.cursor + 1, menu.matches.len())
    }
}
