//! Keep Copper Tide's semantic roles while letting the terminal resolve
//! the colors. Default text and surfaces follow live palette changes, even
//! on terminals which never answer palette or default-color queries.
use super::{badge_color, Theme};
use ratatui::{
    style::{
        Color,
        Color::{Indexed, Reset, Rgb},
        Modifier,
    },
    Frame,
};

fn foreground(color: Color, t: &Theme) -> Color {
    match color {
        c if c == t.text || c == t.code_fg || c == t.ink => Reset,
        c if c == t.accent || c == t.accent_soft || c == t.explore => Indexed(5),
        c if c == t.secondary => Indexed(6),
        c if c == t.error || c == t.diff_remove => Indexed(1),
        c if c == t.success => Indexed(2),
        c if c == t.warning => Indexed(3),
        c if c == t.user => Indexed(4),
        c if c == t.muted || c == t.reasoning || c == t.border => Indexed(8),
        // Unknown syntax colors can be tuned for a dark or light canvas.
        // Use their hue, never their absolute brightness.
        Rgb(r, g, b) => hue(r, g, b),
        Indexed(index @ 16..=231) => {
            let value = index - 16;
            hue((value / 36) * 51, (value / 6 % 6) * 51, (value % 6) * 51)
        }
        Indexed(232..) => Reset,
        other => other,
    }
}

fn hue(r: u8, g: u8, b: u8) -> Color {
    let low = r.min(g).min(b);
    let high = r.max(g).max(b);
    if high - low < 24 {
        return Reset;
    }
    let mid = low + (high - low) / 2;
    Indexed(u8::from(r > mid) | (u8::from(g > mid) << 1) | (u8::from(b > mid) << 2))
}

pub(super) fn finish(frame: &mut Frame) {
    let theme = Theme::default();
    for cell in &mut frame.buffer_mut().content {
        if cell.bg == theme.selection_bg || badge_color(cell.bg, &theme) {
            // Never guess whether ANSI black or white contrasts with a
            // custom palette. Reverse the terminal's own pair instead.
            cell.fg = if cell.bg == theme.selection_bg {
                Reset
            } else {
                foreground(cell.bg, &theme)
            };
            cell.modifier.remove(Modifier::DIM);
            cell.modifier.insert(Modifier::REVERSED | Modifier::BOLD);
        } else {
            if cell.fg == theme.border_focus || cell.fg == theme.error || cell.fg == theme.warning {
                cell.modifier.remove(Modifier::DIM);
                cell.modifier.insert(Modifier::BOLD);
            }
            cell.fg = foreground(cell.fg, &theme);
        }
        cell.bg = Reset;
        cell.underline_color = foreground(cell.underline_color, &theme);
    }
}
