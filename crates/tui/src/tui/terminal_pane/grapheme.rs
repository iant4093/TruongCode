//! Keep VT parsing and cursor movement in vt100. It advances for *each*
//! positive-width scalar, even within an emoji. Give it one printable cell
//! instead, only for a confirmed grapheme in ordinary printed text.
//!
//! The cell is self-contained. No lookup table can expose previous terminal
//! contents after a clear, alternate screen switch or scrollback eviction.
use ratatui::{style::Style, text::Span};
use std::{borrow::Cow, num::NonZeroU16};

// vt100 0.18.1 has 22 bytes per cell but stops appending at byte 18.
// Start with a width-matched scalar, then use two-byte, zero-width marks.
// These are parser-internal only and never emitted as terminal commands.
const MARK: u32 = 0x300;
const RADIX: u32 = 111;
const END: char = '\u{036f}';
const OVERRIDE: u32 = 110;
const HEART: u32 = 84;
const KISS: u32 = 85;
const MAX_CELL: usize = 18;
const MAX_CLUSTER: usize = 64;

fn code(c: char) -> Option<u32> {
    match c as u32 {
        n @ 0x1f000..=0x1faff => Some(n - 0x1f000),
        n @ 0x2100..=0x2bff => Some(n - 0x2100 + 0xb00),
        _ => None,
    }
}

fn base(n: u32) -> Option<char> {
    match n {
        0..=0xaff => char::from_u32(n + 0x1f000),
        0xb00..=0x15ff => char::from_u32(n - 0xb00 + 0x2100),
        _ => None,
    }
}

fn digit(n: u32) -> Option<char> {
    (n < RADIX).then(|| char::from_u32(MARK + n)).flatten()
}

fn value(c: char) -> Option<u32> {
    let n = (c as u32).checked_sub(MARK)?;
    (n < RADIX).then_some(n)
}

fn single(text: &str) -> bool {
    Span::raw(text).styled_graphemes(Style::new()).count() == 1
}

fn encode(cluster: &str) -> Option<String> {
    let mut chars = cluster.chars();
    let first = chars.next()?;
    if chars.as_str().is_empty() || chars.as_str() == "\u{fe0f}" {
        return None;
    }
    let width = Span::raw(cluster).width();
    if !(1..=2).contains(&width) {
        return None;
    }
    // Keep the actual base when its width fits. Some clusters change
    // width (e.g. a pair of one-cell regional indicators is a two-cell
    // flag). In that case record the original base in the suffix too.
    let mut cell = first.to_string();
    if Span::raw(&cell).width() == width {
        cell.push(END);
    } else {
        let n = code(first)?;
        cell.clear();
        cell.push(if width == 2 { '⬜' } else { '◻' });
        cell.push(END);
        cell.push(digit(OVERRIDE)?);
        cell.push(digit(n / RADIX)?);
        cell.push(digit(n % RADIX)?);
    }
    while let Some(c) = chars.next() {
        match c {
            '\u{1f3fb}'..='\u{1f3ff}' => cell.push(digit(c as u32 - 0x1f3fb)?),
            '\u{fe0e}' => cell.push(digit(5)?),
            '\u{fe0f}' => cell.push(digit(6)?),
            '\u{1f1e6}'..='\u{1f1ff}' => cell.push(digit(c as u32 - 0x1f1e6 + 7)?),
            '\u{200d}' => {
                // Long family and couple sequences have room for six
                // marks. Give their common joined symbols a short form.
                match chars.next()? {
                    '❤' => cell.push(digit(HEART)?),
                    '💋' => cell.push(digit(KISS)?),
                    joined => {
                        let n = code(joined)?;
                        cell.push(digit(33 + n / RADIX)?);
                        cell.push(digit(n % RADIX)?);
                    }
                }
            }
            _ => return None,
        }
        if cell.len() > MAX_CELL {
            return None;
        }
    }
    if cell.len() < MAX_CELL {
        cell.push(END);
    }
    // vt100 uses the first scalar's width and widens on U+FE0F only.
    // Every suffix digit is instead in the combining marks block.
    Some(cell)
}

fn expand(cell: &str) -> Option<String> {
    let mut chars = cell.chars();
    let anchor = chars.next()?;
    code(anchor)?;
    if chars.next()? != END {
        return None;
    }
    if chars.as_str().starts_with(END) {
        let mut text = anchor.to_string();
        text.push_str(chars.as_str());
        return Some(text);
    }
    let mut out = if chars.as_str().starts_with(digit(OVERRIDE)?) {
        chars.next();
        base(value(chars.next()?)? * RADIX + value(chars.next()?)?)?.to_string()
    } else {
        anchor.to_string()
    };
    while let Some(c) = chars.next() {
        if c == END {
            break;
        }
        match value(c)? {
            n @ 0..=4 => out.push(char::from_u32(0x1f3fb + n)?),
            5 => out.push('\u{fe0e}'),
            6 => out.push('\u{fe0f}'),
            n @ 7..=32 => out.push(char::from_u32(0x1f1e6 + n - 7)?),
            HEART => out.push_str("\u{200d}❤"),
            KISS => out.push_str("\u{200d}💋"),
            n => {
                out.push('\u{200d}');
                out.push(base((n - 33) * RADIX + value(chars.next()?)?)?);
            }
        }
    }
    // Any marks received after this cluster are ordinary terminal text.
    // Validate the internal prefix exactly before interpreting it.
    let raw = cell.strip_suffix(chars.as_str())?;
    if !single(&out) || encode(&out).as_deref() != Some(raw) {
        return None;
    }
    out.push_str(chars.as_str());
    Some(out)
}

pub(super) fn display(cell: &str) -> Cow<'_, str> {
    expand(cell).map_or(Cow::Borrowed(cell), Cow::Owned)
}

// Only an uninterrupted run of printable Unicode can be an emoji. The
// small witness uses the same VT parser (including its bounded OSC buffer)
// to distinguish printed text from opaque strings, even across reads.
pub(super) struct Stream {
    witness: vt100::Parser,
    ground: bool,
    utf8: [u8; 4],
    used: usize,
    need: usize,
    tail: String,
}

fn tiny() -> vt100::Parser {
    vt100::Parser::new(
        NonZeroU16::MIN,
        NonZeroU16::new(8).unwrap_or(NonZeroU16::MIN),
        0,
    )
}

fn previous(screen: &vt100::Screen) -> Option<&str> {
    let (row, col) = screen.cursor_position();
    let cell = screen.cell(row, col.checked_sub(1)?)?;
    Some(if cell.is_wide_continuation() {
        screen.cell(row, col.checked_sub(2)?)?.contents()
    } else {
        cell.contents()
    })
}

fn escape_delimiter(parser: &mut vt100::Parser) {
    // The only reserved spelling is a delimiter immediately after an
    // eligible bare scalar. Double that *literal* delimiter, even after
    // CSI REP or cursor movement and even while reading scrollback.
    let screen = parser.screen_mut();
    let offset = screen.scrollback();
    screen.set_scrollback(0);
    let naked = previous(screen).is_some_and(|s| {
        let mut chars = s.chars();
        chars.next().and_then(code).is_some() && chars.as_str().is_empty()
    });
    screen.set_scrollback(offset);
    if naked {
        parser.process(END.encode_utf8(&mut [0; 4]).as_bytes());
    }
}

impl Stream {
    pub(super) fn new() -> Self {
        Self {
            witness: tiny(),
            ground: true,
            utf8: [0; 4],
            used: 0,
            need: 0,
            tail: String::new(),
        }
    }

    fn flush(&mut self, parser: &mut vt100::Parser) {
        if !self.tail.is_empty() {
            write(parser, &self.tail);
            self.tail.clear();
        }
    }

    fn raw(&mut self, parser: &mut vt100::Parser, bytes: &[u8]) {
        self.flush(parser);
        let ascii = bytes.is_ascii();
        if self.ground && ascii && !bytes.contains(&0x1b) {
            parser.process(bytes);
            return;
        }
        // Avoid replaying long colored runs into the witness. A printable
        // ASCII byte positively observed on the actual screen proves the
        // parser has returned to ground. Opaque strings cannot print it.
        // The probe bounds work to a short suffix, without parsing any CSI.
        if ascii && bytes.len() >= 64 && parser.screen().scrollback() == 0 {
            let start = bytes.len() - 32;
            if let Some(n) = bytes[start..start + 16]
                .iter()
                .rposition(u8::is_ascii_graphic)
            {
                let i = start + n;
                parser.process(&bytes[..i]);
                let before = parser.screen().cursor_position();
                parser.process(&bytes[i..=i]);
                let printed = before != parser.screen().cursor_position()
                    && previous(parser.screen()).is_some_and(|s| s.as_bytes() == &bytes[i..=i]);
                if printed {
                    if !self.ground {
                        self.witness = tiny();
                    }
                    self.ground = true;
                    self.raw(parser, &bytes[i + 1..]);
                } else {
                    self.witness.process(bytes);
                    self.ground = false;
                    parser.process(&bytes[i + 1..]);
                }
                return;
            }
        }
        self.witness.process(bytes);
        self.ground = false;
        parser.process(bytes);
    }

    fn scalar(&mut self, parser: &mut vt100::Parser, c: char, bytes: &[u8]) {
        let mark = c == END;
        if !self.ground {
            // A combining mark leaves the cursor in place. Give the
            // witness a known base without disturbing its parser state.
            if mark {
                let mut seed = tiny();
                seed.process(b"x");
                std::mem::swap(self.witness.screen_mut(), seed.screen_mut());
            }
            let before = self.witness.screen().cursor_position();
            self.witness.process(bytes);
            let screen = self.witness.screen();
            let printed = if mark {
                previous(screen)
                    .and_then(|s| s.strip_prefix('x'))
                    .is_some_and(|s| s.as_bytes() == bytes)
            } else {
                before != screen.cursor_position()
                    && previous(screen).is_some_and(|s| s.as_bytes() == bytes)
            };
            if !printed {
                parser.process(bytes);
                return;
            }
            self.ground = true;
        }
        if !self.tail.is_empty() {
            let len = self.tail.len();
            if !mark && len + c.len_utf8() <= MAX_CLUSTER {
                self.tail.push(c);
                if single(&self.tail) {
                    return;
                }
                self.tail.truncate(len);
            }
            self.flush(parser);
        }
        if code(c).is_some() {
            self.tail.push(c);
        } else {
            if mark {
                escape_delimiter(parser);
            }
            parser.process(bytes);
        }
    }

    pub(super) fn process(&mut self, parser: &mut vt100::Parser, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self.used == 0 {
                let n = bytes
                    .iter()
                    .position(|b| (0xc2..=0xf4).contains(b))
                    .unwrap_or(bytes.len());
                if n > 0 {
                    self.raw(parser, &bytes[..n]);
                    bytes = &bytes[n..];
                    continue;
                }
                self.need = if bytes[0] < 0xe0 {
                    2
                } else if bytes[0] < 0xf0 {
                    3
                } else {
                    4
                };
            } else if bytes[0] & 0xc0 != 0x80 {
                let partial = self.utf8;
                self.raw(parser, &partial[..self.used]);
                self.used = 0;
                continue;
            }
            self.utf8[self.used] = bytes[0];
            self.used += 1;
            bytes = &bytes[1..];
            if self.used == self.need {
                let data = self.utf8;
                let complete = &data[..self.used];
                self.used = 0;
                if let Some(c) = std::str::from_utf8(complete)
                    .ok()
                    .and_then(|s| s.chars().next())
                {
                    self.scalar(parser, c, complete);
                } else {
                    self.raw(parser, complete);
                }
            }
        }
    }

    // A read may end at any scalar in the final grapheme. Show it at once
    // without committing a cursor position until a boundary is known.
    // Only a visible paint needs this temporary copy. Never cache a
    // duplicate scrollback while a panel is hidden or out of focus.
    pub(super) fn preview(&self, parser: &vt100::Parser) -> Option<vt100::Parser> {
        if self.tail.is_empty() {
            return None;
        }
        let mut view = tiny();
        *view.screen_mut() = parser.screen().clone();
        write(&mut view, &self.tail);
        Some(view)
    }
}

fn write(parser: &mut vt100::Parser, cluster: &str) {
    if let Some(compressed) = encode(cluster) {
        parser.process(compressed.as_bytes());
    } else {
        parser.process(cluster.as_bytes());
    }
}
