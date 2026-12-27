//! Resolve color once per launch plus the editable local display setting.
//! The final frame pass handles overlays, highlighted code and individual
//! widget overrides without changing text, cursor positions or hit targets.
use super::Theme;
use crate::tui::state::AppState;
use ratatui::{
    style::{Modifier, Style},
    Frame,
};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;

/// Color choice for an interactive terminal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum ColorMode {
    /// Use monochrome when NO_COLOR is nonempty, otherwise Copper Tide.
    #[default]
    Auto,
    /// Always use the Copper Tide palette, including with NO_COLOR set.
    Always,
    /// Use the terminal's own colors, with contrast and text styling.
    Never,
}

impl ColorMode {
    pub(in crate::tui) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Always => "Copper Tide",
            Self::Never => "Monochrome",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LaunchColors {
    pub(crate) choice: Option<ColorMode>,
    no_color: bool,
    pub(in crate::tui) interactive: bool,
}

impl LaunchColors {
    pub(in crate::tui) fn detect() -> Self {
        Self::from_env(std::env::var_os("NO_COLOR").as_deref())
    }

    fn from_env(value: Option<&OsStr>) -> Self {
        Self {
            choice: None,
            no_color: value.is_some_and(|v| !v.is_empty()),
            interactive: false,
        }
    }

    /// NO_COLOR controls palette alone in off-screen views. Reflow
    /// prompts for automatic monochrome only in the terminal event loop.
    /// An explicit monochrome layout applies to previews as well.
    pub(in crate::tui) fn compact_chrome(self, saved: ColorMode) -> bool {
        self.monochrome(saved)
            && (self.interactive || self.choice.unwrap_or(saved) == ColorMode::Never)
    }

    pub(in crate::tui) fn monochrome(self, saved: ColorMode) -> bool {
        match self.choice.unwrap_or(saved) {
            ColorMode::Auto => self.no_color,
            ColorMode::Always => false,
            ColorMode::Never => true,
        }
    }
}

impl AppState {
    /// Only an explicit Mono choice requests Mini's text-only controls.
    /// NO_COLOR alone still preserves the normal shape and key labels.
    pub(in crate::tui) fn ascii_mini(&self) -> bool {
        self.mini_replay.is_some()
            && self.colors.choice.unwrap_or(self.view.colors) == ColorMode::Never
    }

    pub(in crate::tui) fn monochrome(&self) -> bool {
        self.colors.monochrome(self.view.colors)
    }
}

/// Crossterm also caches NO_COLOR independently. Only the active terminal
/// event loop may lift that restriction for an explicit Copper Tide choice.
/// Leave its process setting untouched for ordinary launches, headless
/// commands and tests using an in-memory backend. Restore it even on errors.
#[derive(Default)]
pub(in crate::tui) struct ColorOverride {
    forced: bool,
}

impl ColorOverride {
    pub(in crate::tui) fn apply(&mut self, launch: LaunchColors, saved: ColorMode) {
        if launch.choice.unwrap_or(saved) != ColorMode::Always {
            self.restore();
        } else if !self.forced && crossterm::style::Colored::ansi_color_disabled_memoized() {
            crossterm::style::force_color_output(true);
            self.forced = true;
        }
    }

    fn restore(&mut self) {
        if std::mem::take(&mut self.forced) {
            crossterm::style::force_color_output(false);
        }
    }
}

impl Drop for ColorOverride {
    fn drop(&mut self) {
        self.restore();
    }
}

pub(in crate::tui) fn finish(frame: &mut Frame, mono: bool) {
    if !mono {
        return;
    }
    let theme = Theme::default();
    for cell in &mut frame.buffer_mut().content {
        let mut emphasis = cell.modifier;
        let selected = cell.bg == theme.selection_bg;
        let badge = cell.bg == theme.accent
            || cell.bg == theme.secondary
            || cell.bg == theme.explore
            || cell.bg == theme.warning
            || cell.bg == theme.error
            || cell.bg == theme.success;
        let danger =
            cell.fg == theme.error || cell.fg == theme.warning || cell.fg == theme.diff_remove;
        let focus = cell.fg == theme.border_focus
            || cell.fg == theme.accent_soft
            || cell.fg == theme.diff_hunk;
        if selected || badge {
            emphasis.insert(Modifier::REVERSED);
        }
        if danger {
            emphasis.insert(Modifier::UNDERLINED);
        }
        if selected || badge || danger || focus {
            emphasis.remove(Modifier::DIM);
            emphasis.insert(Modifier::BOLD);
        }
        cell.set_style(Style::reset().add_modifier(emphasis));
    }
}

#[cfg(test)]
mod tests;
