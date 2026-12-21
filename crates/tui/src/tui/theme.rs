//! Original "copper tide" palette for the opencode-rs terminal workbench.
//!
//! The TUI is deliberately its own visual language (not a port of any template
//! theme): an ink-blue canvas, a warm copper accent for focus and the agent,
//! a cool tide-mint secondary for data, and tinted full-row diff bars.
//!
//! Every color is a truecolor [`Color::Rgb`] value; terminals without
//! truecolor support still render the layout, only with approximated colors.
//! Tests compare against the named fields so palette tweaks stay in one place.

pub(super) mod colors;
pub use colors::ColorMode;

use ratatui::style::{Color, Modifier, Style};

use opencode_core::mode::AgentMode;

/// Complete color and style palette used by the renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Deep background of the terminal canvas.
    pub ink: Color,
    /// Raised surface (status rail, popups, modal borders).
    pub surface: Color,
    /// Secondary raised surface (key caps, selected rows).
    pub surface_alt: Color,
    /// Hairline borders and separators.
    pub border: Color,
    /// Focused border accent.
    pub border_focus: Color,
    /// Primary body text.
    pub text: Color,
    /// Secondary / metadata text.
    pub muted: Color,
    /// Signature copper accent.
    pub accent: Color,
    /// Soft copper for headings and model names.
    pub accent_soft: Color,
    /// Cool tide-mint secondary accent.
    pub secondary: Color,
    /// Success / additions.
    pub success: Color,
    /// Warning / pending.
    pub warning: Color,
    /// Error / removals.
    pub error: Color,
    /// User message rail and labels.
    pub user: Color,
    /// Reasoning text.
    pub reasoning: Color,
    /// Code block background.
    pub code_bg: Color,
    /// Code block default foreground.
    pub code_fg: Color,
    /// Inline code background.
    pub inline_code_bg: Color,
    /// Added diff line foreground.
    pub diff_add: Color,
    /// Added diff line background tint.
    pub diff_add_bg: Color,
    /// Removed diff line foreground.
    pub diff_remove: Color,
    /// Removed diff line background tint.
    pub diff_remove_bg: Color,
    /// Diff hunk header foreground.
    pub diff_hunk: Color,
    /// Hunk header background tint.
    pub diff_hunk_bg: Color,
    /// Selected row / card highlight background.
    pub selection_bg: Color,
    /// Explore-mode badge color.
    pub explore: Color,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            ink: Color::Rgb(15, 18, 24),
            surface: Color::Rgb(23, 27, 36),
            surface_alt: Color::Rgb(31, 37, 49),
            border: Color::Rgb(58, 66, 84),
            border_focus: Color::Rgb(255, 176, 102),
            text: Color::Rgb(226, 230, 238),
            muted: Color::Rgb(125, 136, 158),
            accent: Color::Rgb(255, 176, 102),
            accent_soft: Color::Rgb(255, 214, 170),
            secondary: Color::Rgb(96, 214, 199),
            success: Color::Rgb(122, 214, 148),
            warning: Color::Rgb(245, 205, 120),
            error: Color::Rgb(255, 115, 125),
            user: Color::Rgb(126, 206, 255),
            reasoning: Color::Rgb(150, 160, 180),
            code_bg: Color::Rgb(19, 23, 31),
            code_fg: Color::Rgb(214, 222, 235),
            inline_code_bg: Color::Rgb(34, 40, 53),
            diff_add: Color::Rgb(122, 214, 148),
            diff_add_bg: Color::Rgb(20, 44, 32),
            diff_remove: Color::Rgb(255, 125, 135),
            diff_remove_bg: Color::Rgb(52, 23, 29),
            diff_hunk: Color::Rgb(96, 214, 199),
            diff_hunk_bg: Color::Rgb(26, 39, 49),
            selection_bg: Color::Rgb(52, 62, 82),
            explore: Color::Rgb(176, 156, 255),
        }
    }
}

impl Theme {
    /// Base canvas style: primary text on the ink background.
    pub fn base(&self) -> Style {
        Style::new().fg(self.text).bg(self.ink)
    }

    /// Muted metadata style on the ink background.
    pub fn muted_style(&self) -> Style {
        Style::new().fg(self.muted).bg(self.ink)
    }

    /// Style for an agent mode badge (uppercase label goes on top of it).
    pub fn mode_badge(&self, mode: AgentMode) -> Style {
        let background = match mode {
            AgentMode::Build => self.accent,
            AgentMode::Plan => self.secondary,
            AgentMode::Explore => self.explore,
        };
        Style::new()
            .fg(self.ink)
            .bg(background)
            .add_modifier(Modifier::BOLD)
    }

    /// Border style for focused input surfaces.
    pub fn focus_border(&self) -> Style {
        Style::new().fg(self.border_focus)
    }

    /// Border style for unfocused surfaces.
    pub fn border_style(&self) -> Style {
        Style::new().fg(self.border)
    }

    /// Style for key-cap hints in the footer and help overlay.
    pub fn keycap(&self) -> Style {
        Style::new()
            .fg(self.accent_soft)
            .bg(self.surface_alt)
            .add_modifier(Modifier::BOLD)
    }
}
