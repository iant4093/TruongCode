//! Compact monochrome prompts use ASCII controls. Source text and
//! answers must remain byte-for-byte intact, including Unicode symbols.
use super::{modal_block, AppState, Block, Color, Rect, Style, Theme};
use ratatui::symbols::border;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Chrome(bool);

pub(super) const ASCII_BORDER: border::Set = border::Set {
    top_left: "+",
    top_right: "+",
    bottom_left: "+",
    bottom_right: "+",
    vertical_left: "|",
    vertical_right: "|",
    horizontal_top: "-",
    horizontal_bottom: "-",
};

impl Chrome {
    pub(super) fn mini(state: &AppState) -> Self {
        Self(state.ascii_mini())
    }
    pub(super) fn new(state: &AppState, area: Rect) -> Self {
        Self(
            state.colors.compact_chrome(state.view.colors)
                && (area.width <= 60 || area.height <= 16),
        )
    }
    pub(super) fn compact(self) -> bool {
        self.0
    }
    pub(super) fn choose(self, normal: &'static str, plain: &'static str) -> &'static str {
        if self.0 {
            plain
        } else {
            normal
        }
    }
    // For generated, non-source prompts only. Never transform user
    // answers, labels, permission targets, descriptions or pasted notes.
    pub(super) fn label(self, text: &str) -> String {
        if self.0 {
            text.chars()
                .map(|c| match c {
                    '·' => '|',
                    '▲' | '↑' => '^',
                    '▼' | '↓' => 'v',
                    '←' => '<',
                    '→' => '>',
                    '–' | '—' => '-',
                    '…' => '.',
                    other => other,
                })
                .collect()
        } else {
            text.to_owned()
        }
    }
    pub(super) fn marker(self, multiple: bool, checked: bool) -> &'static str {
        match (multiple, checked) {
            (true, true) => self.choose("☑", "x"),
            (true, false) => self.choose("☐", "-"),
            (false, true) => self.choose("◉", "*"),
            (false, false) => self.choose("○", "o"),
        }
    }
    pub(super) fn block(self, title: String, color: Color, theme: &Theme) -> Block<'static> {
        if !self.0 {
            return modal_block(title, color, theme);
        }
        Block::bordered()
            .border_set(ASCII_BORDER)
            .border_style(Style::new().fg(color))
            .style(Style::new().bg(theme.surface).fg(theme.text))
            .title(format!(" {} ", self.label(&title)))
    }
}
