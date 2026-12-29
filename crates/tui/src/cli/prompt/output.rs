use std::io::{self, IsTerminal, Write};

use ratatui::{style::Color, text::Line};

use crate::reference::lines::unsafe_character;
use crate::tui::{
    markdown::{wrap_line, WrapMode},
    theme::Theme,
};

const FRAMES: [&str; 3] = [".  ", ".. ", "..."];
const TEXT_LIMIT: usize = 64 * 1024;

/// A message in a sequence of command prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Start,
    Info,
    Step,
    Success,
    Warning,
    Error,
    End,
    Cancelled,
}

impl Kind {
    fn mark(self, theme: &Theme) -> (&'static str, Color) {
        match self {
            Self::Start => ("┌", theme.accent),
            Self::Info => ("i", theme.secondary),
            Self::Step => ("◇", theme.accent),
            Self::Success => ("✓", theme.success),
            Self::Warning => ("!", theme.warning),
            Self::Error => ("×", theme.error),
            Self::End => ("└", theme.success),
            Self::Cancelled => ("■", theme.muted),
        }
    }
}

struct Status {
    label: String,
    width: usize,
    next: usize,
}

/// A prompt transcript. A temporary status line belongs to this output
/// and is cleared before any permanent message or on drop.
pub struct Output<W: Write> {
    out: W,
    columns: usize,
    tty: bool,
    terminal: bool,
    color: bool,
    erase_line: bool,
    status: Option<Status>,
}

pub(super) fn checked(text: &str) -> io::Result<()> {
    if text.len() > TEXT_LIMIT
        || text
            .chars()
            .any(|ch| ch != '\n' && (unsafe_character(ch) || ch == '\u{00ad}'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid terminal prompt text.",
        ));
    }
    Ok(())
}

fn lines(text: &str, width: usize) -> impl Iterator<Item = Line<'static>> + '_ {
    text.split('\n').flat_map(move |line| {
        if line.is_empty() {
            vec![Line::default()]
        } else {
            wrap_line(Line::raw(line.to_owned()), width, WrapMode::Word, &[])
        }
    })
}

impl<W: Write> Output<W> {
    /// Plain output, suitable for a redirected stream. No terminal detection.
    pub fn plain(out: W, columns: u16) -> Self {
        Self {
            out,
            columns: usize::from(columns).min(1024),
            tty: false,
            terminal: false,
            color: false,
            erase_line: false,
            status: None,
        }
    }

    /// Enable cursor movement only on an interactive terminal. Honor
    /// NO_COLOR independently of cursor support.
    pub fn new(out: W, columns: u16) -> Self
    where
        W: IsTerminal,
    {
        let tty = out.is_terminal();
        let terminal = tty
            && !std::env::var("TERM")
                .is_ok_and(|s| matches!(s.to_ascii_lowercase().as_str(), "dumb" | "unknown"));
        let mut output = Self::plain(out, columns);
        output.tty = tty;
        output.terminal = terminal;
        output.erase_line = terminal;
        output.color = terminal && std::env::var_os("NO_COLOR").is_none_or(|s| s.is_empty());
        output
    }

    /// Ordinary CLI progress uses only carriage returns and padding. The
    /// prompt editor can additionally erase to the end of the line.
    pub(in crate::cli) fn plain_progress(mut self) -> Self {
        self.color = false;
        self.erase_line = false;
        self
    }

    /// Update available width before the next draw. After a resize avoid
    /// erasing any terminal row that may no longer belong to our status.
    pub fn resize(&mut self, columns: u16) -> io::Result<()> {
        self.columns = usize::from(columns).min(1024);
        if self
            .status
            .as_ref()
            .is_some_and(|s| s.width >= self.columns)
        {
            self.clear()?;
        }
        Ok(())
    }

    // Raw mode disables the driver's LF to CRLF translation, even on
    // terminals without cursor movement. Never add CR to redirected data.
    fn newline(&self) -> &'static str {
        if self.tty && crossterm::terminal::is_raw_mode_enabled().unwrap_or(false) {
            "\r\n"
        } else {
            "\n"
        }
    }

    pub(super) fn field_width(&self) -> Option<usize> {
        (self.terminal && self.columns >= 6).then(|| self.columns - 1)
    }

    pub(super) fn draw_field(&mut self, value: &str) -> io::Result<()> {
        checked(value)?;
        self.clear()?;
        let width = Line::raw(value).width();
        if self
            .field_width()
            .is_some_and(|available| width <= available)
        {
            self.status = Some(Status {
                label: String::new(),
                width,
                next: 0,
            });
            write!(self.out, "{value}")?;
            self.out.flush()?;
        }
        Ok(())
    }

    /// Print a labeled message. A wrapped continuation never gains a
    /// second status marker.
    pub fn message(&mut self, kind: Kind, text: &str) -> io::Result<()> {
        checked(text)?;
        self.clear()?;
        let newline = self.newline();
        let (mark, color) = kind.mark(&Theme::default());
        if self.columns < 4 {
            for row in text.split('\n') {
                write!(self.out, "{row}{newline}")?;
            }
            return self.out.flush();
        }
        for (index, line) in lines(text, self.columns - 2).enumerate() {
            match (index, self.color, color) {
                (0, true, Color::Rgb(r, g, b)) => {
                    write!(self.out, "\x1b[38;2;{r};{g};{b}m{mark}\x1b[0m ")?
                }
                (0, _, _) => write!(self.out, "{mark} ")?,
                _ => self.out.write_all(b"  ")?,
            }
            write!(self.out, "{line}{newline}")?;
        }
        self.out.flush()
    }

    /// Draw a bounded note, wrapping the title and text in terminal cells.
    pub fn note(&mut self, title: &str, text: &str) -> io::Result<()> {
        checked(title)?;
        checked(text)?;
        self.clear()?;
        let newline = self.newline();
        if self.columns < 6 {
            for row in title.split('\n').chain(text.split('\n')) {
                write!(self.out, "{row}{newline}")?;
            }
            return self.out.flush();
        }
        let width = self.columns - 4;
        let rows = lines(title, width).chain(lines(text, width));
        let mut span = 0;
        let mut measured = Vec::new();
        for row in rows {
            let size = row.width();
            span = span.max(size);
            measured.push((row, size));
        }
        let border = "─".repeat(span + 2);
        write!(self.out, "┌{border}┐{newline}")?;
        for (row, size) in measured {
            write!(
                self.out,
                "│ {row}{:padding$} │{newline}",
                "",
                padding = span - size
            )?;
        }
        write!(self.out, "└{border}┘{newline}")?;
        self.out.flush()
    }

    /// Advance one frame. Timers, cancellation and motion settings stay
    /// with the caller. A pipe receives the label only once.
    pub fn tick(&mut self, label: &str) -> io::Result<()> {
        if label.is_empty() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        if self
            .status
            .as_ref()
            .is_none_or(|status| status.label != label)
        {
            checked(label)?;
            let width = Line::raw(label).width() + 1 + FRAMES[0].len();
            if label.contains('\n') || (self.terminal && width >= self.columns) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Status does not fit the terminal.",
                ));
            }
            self.clear()?;
            if !self.terminal {
                writeln!(self.out, "{label}")?;
            }
            self.status = Some(Status {
                label: label.to_owned(),
                width,
                next: 0,
            });
        } else if self.terminal {
            self.out.write_all(b"\r")?;
        }
        if let Some(status) = self.status.as_mut().filter(|_| self.terminal) {
            write!(self.out, "{} {}", status.label, FRAMES[status.next])?;
            status.next = (status.next + 1) % FRAMES.len();
        }
        self.out.flush()
    }

    /// True only when a temporary line occupies the terminal.
    pub fn visible(&self) -> bool {
        self.terminal && self.status.is_some()
    }

    /// Remove an active status. The caller can also finish it with a
    /// success, error or cancellation message.
    pub fn clear(&mut self) -> io::Result<()> {
        if let Some(status) = self.status.take().filter(|_| self.terminal) {
            if status.width < self.columns {
                write!(self.out, "\r{:width$}\r", "", width = status.width)?;
                // A shorter final message should not inherit copyable
                // padding from the spinner in a real terminal's history.
                if self.erase_line && !status.label.is_empty() {
                    self.out.write_all(b"\x1b[K")?;
                }
            } else {
                let newline = self.newline();
                self.out.write_all(newline.as_bytes())?;
            }
            self.out.flush()?;
        }
        Ok(())
    }
}

impl<W: Write> Drop for Output<W> {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(buf: &mut Vec<u8>, width: u16) -> Output<&mut Vec<u8>> {
        let mut output = Output::plain(buf, width);
        output.terminal = true;
        output
    }

    #[test]
    fn the_terminal_updates_one_status_and_clears_before_the_outcome() {
        for (kind, message) in [
            (Kind::Success, "Done"),
            (Kind::Cancelled, "Canceled"),
            (Kind::Error, "Failed"),
        ] {
            let mut buffer = Vec::new();
            {
                let mut output = terminal(&mut buffer, 50);
                output.tick("Waiting").unwrap();
                output.tick("Waiting").unwrap();
                output.message(kind, message).unwrap();
                assert!(!output.visible());
            }
            let text = String::from_utf8(buffer).unwrap();
            assert!(text.starts_with("Waiting .  \rWaiting .. \r           \r"));
            assert!(text.ends_with(&format!(" {message}\n")));
        }
    }

    #[test]
    fn temporary_cli_progress_uses_plain_padding_while_interactive_prompts_clear_the_row() {
        for plain in [false, true] {
            let mut buffer = Vec::new();
            {
                let mut output = terminal(&mut buffer, 32);
                output.tty = true;
                output.erase_line = true;
                if plain {
                    output = output.plain_progress();
                }
                output.tick("Waiting").unwrap();
            }
            let clear = if plain { "" } else { "\x1b[K" };
            assert_eq!(
                buffer,
                format!("Waiting .  \r           \r{clear}").as_bytes()
            );
        }
    }

    #[test]
    fn a_status_is_cleared_on_drop_unless_a_resize_invalidates_the_row() {
        let mut buffer = Vec::new();
        {
            let mut output = terminal(&mut buffer, 32);
            output.tick("待").unwrap();
        }
        assert_eq!(buffer, "待 .  \r      \r".as_bytes());
        buffer.clear();
        {
            let mut output = terminal(&mut buffer, 32);
            output.tick("Waiting").unwrap();
            output.resize(4).unwrap();
            assert!(!output.visible());
            assert!(output.tick("Waiting").is_err());
        }
        assert_eq!(buffer, b"Waiting .  \n");
    }

    #[test]
    fn only_the_marker_is_colored_and_controls_are_rejected_before_drawing() {
        let mut buffer = Vec::new();
        {
            let mut output = terminal(&mut buffer, 60);
            output.color = true;
            for bad in ["\x1b[2J", "hide\u{202e}text", "\r", "", "a\nb"] {
                assert!(output.tick(bad).is_err());
            }
            assert!(output.note("ok", "bad\u{007f}").is_err());
            assert!(output.message(Kind::Start, "a\x1b]0;title").is_err());
            output.message(Kind::Start, "Visible").unwrap();
        }
        let text = String::from_utf8(buffer).unwrap();
        assert!(text.starts_with("\x1b[38;2;"));
        assert!(text.ends_with("\x1b[0m Visible\n"));
        assert_eq!(text.matches('\x1b').count(), 2);
    }
}
