//! Copper Tide's high-contrast variant is applied at paint time. In
//! particular, a streamed code block may already be in the Markdown cache
//! in its original colors when the setting changes.
use super::Theme;
use ratatui::{
    style::{Color, Color::Rgb, Modifier},
    Frame,
};

fn foreground(color: Color, theme: &Theme) -> Color {
    match color {
        c if c == theme.text || c == theme.code_fg => Rgb(255, 255, 255),
        c if c == theme.ink => Rgb(0, 0, 0),
        c if c == theme.muted => Rgb(199, 212, 236),
        c if c == theme.border => Rgb(143, 166, 205),
        c if c == theme.accent => Rgb(255, 199, 132),
        c if c == theme.accent_soft => Rgb(255, 228, 196),
        c if c == theme.secondary => Rgb(105, 248, 228),
        c if c == theme.success => Rgb(143, 250, 169),
        c if c == theme.warning => Rgb(255, 224, 129),
        c if c == theme.error => Rgb(255, 169, 177),
        c if c == theme.diff_remove => Rgb(255, 180, 185),
        c if c == theme.user => Rgb(149, 218, 255),
        c if c == theme.reasoning => Rgb(217, 217, 246),
        c if c == theme.explore => Rgb(207, 188, 255),
        _ => color,
    }
}

fn background(color: Color, theme: &Theme) -> Color {
    match color {
        c if c == theme.surface => Rgb(8, 12, 18),
        c if c == theme.surface_alt => Rgb(16, 21, 30),
        c if c == theme.code_bg => Rgb(3, 6, 10),
        c if c == theme.inline_code_bg => Rgb(20, 27, 40),
        c if c == theme.selection_bg => Rgb(35, 60, 103),
        c if c == theme.diff_add_bg => Rgb(0, 34, 16),
        c if c == theme.diff_remove_bg => Rgb(46, 4, 12),
        c if c == theme.diff_hunk_bg => Rgb(0, 27, 44),
        // The canvas and small status badges use the same role as their
        // foreground counterparts, with light and dark reversed.
        _ => foreground(color, theme),
    }
}

pub(super) fn finish(frame: &mut Frame) {
    let theme = Theme::default();
    for cell in &mut frame.buffer_mut().content {
        let fg = foreground(cell.fg, &theme);
        cell.fg = match fg {
            // Preserve the hue of syntax tokens, including dim comments.
            // Only touch cells on the original code surface, so a second
            // pass over a covered screen cannot brighten them twice.
            Rgb(r, g, b) if cell.bg == theme.code_bg && fg == cell.fg => {
                let lift = |channel: u8| 255 - (255 - channel) / 2;
                Rgb(lift(r), lift(g), lift(b))
            }
            _ => fg,
        };
        cell.bg = background(cell.bg, &theme);
        cell.modifier.remove(Modifier::DIM);
    }
}
