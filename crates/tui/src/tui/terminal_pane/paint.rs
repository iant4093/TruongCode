//! Only the private alternate screen ever receives this view. Child output
//! stays inside the body. All framing and controls belong to the workbench.
use super::{MenuFrame, Mode, Panel, Phase, Session, Size};
use crate::tui::theme::Theme;
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};

pub(super) fn split(area: Rect) -> bool {
    area.width >= 112 && area.height >= 12
}

pub(super) fn pane(area: Rect) -> Rect {
    if !split(area) {
        return area;
    }
    let width = (area.width / 2).min(242);
    Rect::new(
        area.right().saturating_sub(width),
        area.y,
        width,
        area.height,
    )
}

pub(super) fn body(area: Rect) -> Rect {
    let panel = pane(area);
    Rect::new(
        panel.x.saturating_add(1),
        panel.y.saturating_add(1),
        panel.width.saturating_sub(2),
        panel.height.saturating_sub(2),
    )
}

fn phase(session: &Session, status: Phase) -> String {
    match status {
        Phase::Live => {
            if session.offset() == 0 {
                "Running".to_owned()
            } else {
                format!("↑ {} rows", session.offset())
            }
        }
        Phase::Starting => "Starting".to_owned(),
        Phase::Exited(Some(code)) => format!("Exited {code}"),
        Phase::Exited(None) => "Exited".to_owned(),
        Phase::Failed(_) | Phase::Closed => "Stopped".to_owned(),
    }
}

fn row(text: impl Into<String>, fg: Color) -> Line<'static> {
    Line::styled(text.into(), Style::new().fg(fg))
}

/// Hard-wrap paths at cell boundaries. A review can only become actionable
/// after the entire original path and all warnings were shown together.
fn wrap(out: &mut Vec<Line<'static>>, text: &str, color: Color, width: usize) -> bool {
    let mut cells = 0;
    let mut line = String::new();
    let span = Span::raw(text);
    for part in span.styled_graphemes(Style::new()) {
        let next = Span::raw(part.symbol).width();
        if next == 0 || next > width {
            return false;
        }
        if cells + next > width {
            out.push(row(std::mem::take(&mut line), color));
            cells = 0;
        }
        cells += next;
        line.push_str(part.symbol);
    }
    out.push(row(line, color));
    true
}

impl Panel {
    pub(in crate::tui) fn focused(&self) -> bool {
        self.mode == Mode::Focused
    }

    pub(in crate::tui) fn exclusive(&self, area: Rect) -> bool {
        matches!(self.mode, Mode::Open | Mode::Close | Mode::Menu)
            || self.mode == Mode::Focused && !split(area)
    }

    pub(in crate::tui) fn chat_area(&self, area: Rect) -> Rect {
        if matches!(self.mode, Mode::Docked | Mode::Focused) && split(area) {
            Rect::new(area.x, area.y, area.width - pane(area).width, area.height)
        } else {
            area
        }
    }

    fn lines(
        &self,
        t: Theme,
        width: usize,
        phases: Option<&[Option<Phase>; super::LIMIT]>,
    ) -> Option<(&'static str, Vec<Line<'static>>)> {
        let mut lines = Vec::new();
        let title = match self.mode {
            Mode::Open => {
                let prepared = self.prepared.as_ref()?;
                lines.push(row("Shell", t.muted));
                if !wrap(&mut lines, prepared.program(), t.text, width) {
                    return None;
                }
                lines.push(row("Working directory", t.muted));
                if !wrap(&mut lines, prepared.cwd(), t.text, width) {
                    return None;
                }
                lines.push(Line::default());
                for warning in [
                    "Commands run directly with your account privileges.",
                    "No per-command approval or automatic undo.",
                    "Input and output stay out of chat.",
                    "Switching chat or leaving Build stops the shell.",
                ] {
                    if !wrap(&mut lines, warning, t.warning, width) {
                        return None;
                    }
                }
                "Open local terminal"
            }
            Mode::Close => {
                let session = self.current()?;
                if !wrap(
                    &mut lines,
                    &format!("Terminal {} · {}", self.selected + 1, session.shell()),
                    t.text,
                    width,
                ) || !wrap(
                    &mut lines,
                    "Stop its processes and discard its scrollback?",
                    t.warning,
                    width,
                ) {
                    return None;
                }
                "Close terminal"
            }
            Mode::Menu => {
                for index in 0..self.menu_rows() {
                    let selected = index == self.selected;
                    let marker = if selected { "›" } else { " " };
                    let label = if let Some(session) = self.sessions.get(index) {
                        format!(
                            "{marker} {} {}  {} · {}",
                            index + 1,
                            if index == self.active { "*" } else { " " },
                            session.shell(),
                            phase(session, phases?[index]?)
                        )
                    } else {
                        format!("{marker} + New terminal")
                    };
                    let style = if selected {
                        t.base().bg(t.surface_alt).fg(t.accent)
                    } else {
                        t.base()
                    };
                    lines.push(Line::styled(label, style));
                }
                if self.sessions.is_empty() {
                    lines.push(row("Enter / click   n New   Esc Hide", t.secondary));
                    lines.push(row("Review the shell before starting.", t.muted));
                    return Some(("Local terminals", lines));
                }
                lines.push(row("↑↓ Move   Enter / click   1–4 Focus", t.secondary));
                let help = if self.can_add() {
                    "n New   x Close   Esc Hide   * Active"
                } else {
                    "x Close   Esc Hide   * Active"
                };
                lines.push(row(help, t.secondary));
                lines.push(row("Shift+PgUp/PgDn scrolls output.", t.muted));
                return Some(("Local terminals", lines));
            }
            _ => return None,
        };
        lines.push(Line::default());
        let word = self.word();
        lines.push(row(
            format!("Type {word} then Enter  ·  Esc cancel"),
            t.secondary,
        ));
        lines.push(row(
            format!(
                "› {}{}",
                &word[..self.typed],
                if self.typed == word.len() {
                    "  ↵"
                } else {
                    "▏"
                }
            ),
            t.accent,
        ));
        Some((title, lines))
    }

    fn review(&mut self, frame: &mut Frame, t: Theme) -> bool {
        let area = frame.area();
        let width = area.width.saturating_sub(2).min(78);
        if width < 42 {
            return false;
        }
        let inner = width - 4;
        let phases = (self.mode == Mode::Menu).then(|| self.menu_phases());
        let Some((title, lines)) = self.lines(t, usize::from(inner), phases.as_ref()) else {
            return false;
        };
        if lines.len() + 4 > usize::from(area.height)
            || lines.iter().any(|line| line.width() > usize::from(inner))
        {
            return false;
        }
        let height = lines.len() as u16 + 4;
        let card = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        let block = Block::bordered()
            .style(t.base())
            .border_style(t.base().fg(t.border_focus))
            .title(Line::styled(
                format!(" {title} "),
                t.base().fg(t.accent).add_modifier(Modifier::BOLD),
            ));
        frame.render_widget(block, card);
        frame.render_widget(
            Paragraph::new(lines).style(t.base()),
            Rect::new(card.x + 2, card.y + 2, inner, height - 4),
        );
        if let Some(phases) = phases {
            let rows = Rect::new(card.x + 2, card.y + 2, inner, self.menu_rows() as u16);
            let pressed = self
                .menu
                .take()
                .filter(|previous| previous.rows == rows && previous.phases == phases)
                .and_then(|previous| previous.pressed);
            self.menu = Some(MenuFrame {
                rows,
                phases,
                selected: self.selected,
                pressed,
            });
        }
        true
    }

    fn terminal(&mut self, frame: &mut Frame, t: Theme, mono: bool) -> bool {
        let area = frame.area();
        let rect = pane(area);
        let grid = body(area);
        let focused = self.focused();
        let Some(session) = self.sessions.get_mut(self.active) else {
            return false;
        };
        let Some(size) = Size::fit(grid) else {
            return false;
        };
        session.resize(size);
        // The reader may have finished attaching since poll() drained
        // typeahead. A fresh Live phase here would show a prompt before
        // input is armed. Paint the same phase used for key admission.
        let status = self.phase.unwrap_or(Phase::Starting);
        let heading = format!(
            " Terminal {} · {} · {} ",
            self.active + 1,
            session.shell(),
            phase(session, status)
        );
        let hint = if focused {
            if split(area) {
                " F2 List   F3 Chat   F12 Hide   ⇧PgUp Scroll "
            } else if rect.width >= 41 {
                " F2 Terminals   F12 Hide   ⇧PgUp Scroll "
            } else {
                " F2 List  F12 Hide "
            }
        } else {
            " F3 Terminal   Click to focus   F12 Hide "
        };
        let border = if focused { t.border_focus } else { t.border };
        let shell = Block::new()
            .borders(Borders::ALL)
            .style(t.base())
            .border_style(t.base().fg(border))
            .title(row(heading, if focused { t.accent } else { t.secondary }))
            .title_bottom(row(
                self.notice.unwrap_or(hint),
                if self.notice.is_some() {
                    t.warning
                } else {
                    t.muted
                },
            ));
        frame.render_widget(Clear, rect);
        frame.render_widget(shell, rect);
        match status {
            Phase::Starting => frame.render_widget(
                Paragraph::new("Starting terminal…").style(t.muted_style()),
                grid,
            ),
            Phase::Failed(error) => frame.render_widget(
                Paragraph::new(error)
                    .style(t.base().fg(t.warning))
                    .wrap(ratatui::widgets::Wrap { trim: false }),
                grid,
            ),
            _ => session.paint(frame, grid, &t, focused, mono),
        }
        true
    }

    pub(in crate::tui) fn paint(&mut self, frame: &mut Frame, mono: bool) {
        let area = frame.area();
        if self.mode == Mode::Docked && !split(area) {
            self.hide();
        }
        self.barrier = false;
        if self.painted != Some(area.as_size()) {
            self.menu = None;
        }
        self.painted = Some(area.as_size());
        let t = Theme::default();
        self.armed = match self.mode {
            Mode::Hidden => false,
            Mode::Docked | Mode::Focused => self.terminal(frame, t, mono),
            _ => {
                frame.render_widget(Clear, area);
                frame.render_widget(Block::new().style(t.base()), area);
                self.review(frame, t)
            }
        };
        if self.visible() && !self.armed {
            self.typed = 0;
            self.menu = None;
            frame.render_widget(Clear, area);
            frame.render_widget(
                Paragraph::new("F12 Hide · Enlarge the window to use the terminal.")
                    .style(t.base().fg(t.warning))
                    .wrap(ratatui::widgets::Wrap { trim: false }),
                area,
            );
        }
    }
}
