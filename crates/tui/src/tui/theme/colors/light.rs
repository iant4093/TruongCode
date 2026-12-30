//! Copper Tide on a light canvas. Convert semantic roles together at the
//! end of a frame. This includes cached markdown and keeps the original text,
//! cursor, hit targets, selection and the embedded PTY's own palette intact.
use super::Theme;
use ratatui::{
    style::{Color, Color::Rgb, Modifier},
    Frame,
};

/// Accept the usual foreground;background and foreground;default;background
/// forms. Only act on clearly light backgrounds. Do not guess from an
/// arbitrary theme name or query a terminal that may already be receiving keys.
pub(super) fn background_hint(value: Option<&str>) -> bool {
    let Some(raw) = value.filter(|hint| hint.len() <= 24) else {
        return false;
    };
    let mut fields = raw.split(';');
    let Some(fg) = fields.next().and_then(index) else {
        return false;
    };
    let background = match (fields.next(), fields.next(), fields.next()) {
        (Some(bg), None, None) | (Some("default"), Some(bg), None) => bg,
        _ => return false,
    };
    index(background).is_some_and(|bg| fg != bg && matches!(bg, 7 | 15 | 231 | 250..=255))
}

fn index(field: &str) -> Option<u8> {
    let field = field.trim();
    (field.len() <= 3 && field.bytes().all(|b| b.is_ascii_digit()))
        .then(|| field.parse().ok())
        .flatten()
}

const PAPER: Color = Rgb(250, 249, 246);
const TEXT: Color = Rgb(31, 40, 53);

// A badge uses the same two roles as a label, in reverse order. Map each
// role independently of which side of the cell it appears on.
fn role(color: Color, theme: &Theme) -> Option<Color> {
    Some(match color {
        c if c == theme.ink => PAPER,
        c if c == theme.text => TEXT,
        c if c == theme.surface => Rgb(241, 243, 246),
        c if c == theme.surface_alt => Rgb(230, 235, 242),
        c if c == theme.selection_bg => Rgb(207, 224, 245),
        c if c == theme.code_bg => Rgb(239, 241, 246),
        c if c == theme.inline_code_bg => Rgb(229, 233, 240),
        c if c == theme.code_fg => Rgb(36, 48, 64),
        c if c == theme.diff_add_bg => Rgb(218, 242, 226),
        c if c == theme.diff_remove_bg => Rgb(255, 228, 231),
        c if c == theme.diff_hunk_bg => Rgb(219, 239, 243),
        c if c == theme.border => Rgb(113, 121, 135),
        c if c == theme.muted => Rgb(74, 84, 102),
        c if c == theme.accent => Rgb(144, 60, 12),
        c if c == theme.accent_soft => Rgb(124, 64, 27),
        c if c == theme.secondary => Rgb(0, 90, 86),
        c if c == theme.success => Rgb(21, 91, 51),
        c if c == theme.warning => Rgb(118, 73, 0),
        c if c == theme.error => Rgb(163, 36, 52),
        c if c == theme.diff_remove => Rgb(153, 35, 52),
        c if c == theme.user => Rgb(21, 79, 134),
        c if c == theme.reasoning => Rgb(75, 82, 104),
        c if c == theme.explore => Rgb(91, 54, 150),
        _ => return None,
    })
}

// Syntax highlighters emit their own RGB values. Bound brightness while
// retaining relative hue. Dark colors can be left as they are.
fn syntax(color: Color) -> Color {
    match color {
        Rgb(r, g, b) => {
            let peak = u16::from(r.max(g).max(b)).max(94);
            let scale = |n| (u16::from(n) * 94 / peak) as u8;
            Rgb(scale(r), scale(g), scale(b))
        }
        Color::Reset => TEXT,
        _ => color,
    }
}

pub(super) fn finish(frame: &mut Frame) {
    let theme = Theme::default();
    for cell in &mut frame.buffer_mut().content {
        cell.fg = role(cell.fg, &theme).unwrap_or_else(|| syntax(cell.fg));
        cell.bg = match cell.bg {
            Color::Reset => PAPER,
            other => role(other, &theme).unwrap_or(other),
        };
        cell.modifier.remove(Modifier::DIM);
    }
}
