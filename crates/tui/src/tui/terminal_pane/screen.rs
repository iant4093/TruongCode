//! Parse child terminal traffic into a bounded grid. Neither unprocessed
//! bytes nor terminal requests (title, clipboard, device replies, bells)
//! are forwarded to the outer terminal. The built-in () callbacks are inert.
#[path = "grapheme.rs"]
mod grapheme;

use crate::tui::{palette::unsafe_character, theme::Theme};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::Span,
    Frame,
};
use std::{borrow::Cow, num::NonZeroU16};

const SCROLLBACK: usize = 800;
const MAX_COLS: u16 = 240;
const MAX_ROWS: u16 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Size {
    pub(super) cols: NonZeroU16,
    pub(super) rows: NonZeroU16,
}

impl Size {
    pub(super) fn fit(area: Rect) -> Option<Self> {
        if area.width < 16 || area.height < 3 {
            return None;
        }
        Some(Self {
            cols: NonZeroU16::new(area.width.min(MAX_COLS))?,
            rows: NonZeroU16::new(area.height.min(MAX_ROWS))?,
        })
    }
}

pub(super) struct Screen {
    parser: vt100::Parser,
    stream: grapheme::Stream,
}

impl Screen {
    pub(super) fn new(size: Size) -> Self {
        Self {
            parser: vt100::Parser::new(size.rows, size.cols, SCROLLBACK),
            stream: grapheme::Stream::new(),
        }
    }

    pub(super) fn process(&mut self, data: &[u8]) {
        self.stream.process(&mut self.parser, data);
    }

    pub(super) fn resize(&mut self, size: Size) {
        if self.parser.screen().size() != (size.rows, size.cols) {
            self.parser.set_size(size.rows, size.cols);
        }
    }

    pub(super) fn offset(&self) -> usize {
        self.parser.screen().scrollback()
    }

    pub(super) fn scroll(&mut self, delta: isize) {
        let screen = self.parser.screen_mut();
        if !screen.alternate_screen() {
            screen.set_scrollback(screen.scrollback().saturating_add_signed(delta));
        }
    }

    pub(super) fn follow(&mut self) {
        self.parser.screen_mut().set_scrollback(0);
    }

    pub(super) fn application_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    pub(super) fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    pub(super) fn paint(
        &self,
        frame: &mut Frame,
        area: Rect,
        theme: &Theme,
        focused: bool,
        monochrome: bool,
    ) {
        let preview = self.stream.preview(&self.parser);
        let screen = preview.as_ref().unwrap_or(&self.parser).screen();
        let (rows, cols) = screen.size();
        let width = area.width.min(cols.get());
        let height = area.height.min(rows.get());
        for row in 0..height {
            for col in 0..width {
                let Some(source) = screen.cell(row, col) else {
                    continue;
                };
                if source.is_wide_continuation() {
                    continue;
                }
                let x = area.x.saturating_add(col);
                let y = area.y.saturating_add(row);
                let Some(destination) = frame.buffer_mut().cell_mut((x, y)) else {
                    continue;
                };
                // The renderer clears the pane before drawing. Never write
                // half a glyph across a pane edge during a pending resize.
                let symbol = contents(source, width - col);
                destination
                    .set_symbol(&symbol)
                    .set_style(style(source, theme, monochrome));
            }
        }
        if focused && screen.scrollback() == 0 && !screen.hide_cursor() {
            let (row, col) = screen.cursor_position();
            let col = col.min(cols.get() - 1);
            if col < width && row < height {
                frame.set_cursor_position((area.x.saturating_add(col), area.y.saturating_add(row)));
            }
        }
    }
}

fn contents(source: &vt100::Cell, room: u16) -> Cow<'_, str> {
    let text = source.contents();
    if text.is_empty() || (room < 2 && source.is_wide()) {
        return Cow::Borrowed(" ");
    }
    if text.is_ascii() {
        return if text.len() == 1 && !text.as_bytes()[0].is_ascii_control() {
            Cow::Borrowed(text)
        } else {
            Cow::Borrowed("�")
        };
    }
    // The parser can group zero-width direction controls with a printable
    // character. Remove just the controls, preserving the base and accents.
    let glyph = grapheme::display(text);
    let clean = if glyph.chars().any(unsafe_character) {
        Cow::Owned(
            glyph
                .chars()
                .filter(|&c| !unsafe_character(c))
                .collect::<String>(),
        )
    } else {
        glyph
    };
    if clean.is_empty() {
        return Cow::Borrowed(" ");
    }
    if Span::raw(clean.as_ref()).width() != 1 + usize::from(source.is_wide()) {
        return Cow::Borrowed("�");
    }
    clean
}

fn color(value: vt100::Color, default: Color) -> Color {
    match value {
        vt100::Color::Default => default,
        vt100::Color::Idx(n) => Color::Indexed(n),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

fn style(source: &vt100::Cell, theme: &Theme, monochrome: bool) -> Style {
    let mut style = if monochrome {
        Style::default().fg(theme.text).bg(theme.ink)
    } else {
        Style::default()
            .fg(color(source.fgcolor(), theme.text))
            .bg(color(source.bgcolor(), theme.ink))
    };
    for (enabled, modifier) in [
        (source.bold(), Modifier::BOLD),
        (source.dim(), Modifier::DIM),
        (source.italic(), Modifier::ITALIC),
        (source.underline(), Modifier::UNDERLINED),
        (source.inverse(), Modifier::REVERSED),
    ] {
        if enabled {
            style = style.add_modifier(modifier);
        }
    }
    style
}
