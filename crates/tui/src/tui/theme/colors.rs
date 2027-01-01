//! Resolve color once per launch plus the editable local display setting.
//! The final frame pass handles overlays, highlighted code and individual
//! widget overrides without changing text, cursor positions or hit targets.
mod contrast;
mod light;
mod system;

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
    /// Respect NO_COLOR and the terminal's COLORFGBG background hint.
    #[default]
    Auto,
    /// Always use the Copper Tide palette, including with NO_COLOR set.
    Always,
    /// Use the terminal's own colors, with contrast and text styling.
    Never,
    /// Use Copper Tide with brighter labels, syntax and accents on darker backgrounds.
    Contrast,
    /// Use Copper Tide on a light canvas.
    Light,
    /// Use the terminal's own background, text and ANSI palette for Copper Tide.
    System,
}

/// A saved explicit color is already a locked mode. Auto follows the
/// terminal on the next launch and respects NO_COLOR. No extra state file
/// or palette query is required.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) enum ModeAction {
    Switch,
    Lock,
}

impl ModeAction {
    fn choice(self, state: &AppState) -> ColorMode {
        match self {
            Self::Switch if state.colors.active(state.view.colors) == ColorMode::Light => {
                ColorMode::Always
            }
            Self::Switch => ColorMode::Light,
            Self::Lock if state.view.colors == ColorMode::Auto => state.colors.automatic(),
            Self::Lock => ColorMode::Auto,
        }
    }

    pub(in crate::tui) fn label(self, state: &AppState) -> &'static str {
        match (self, self.choice(state)) {
            (Self::Switch, ColorMode::Light) => "Switch to light mode",
            (Self::Switch, _) => "Switch to dark mode",
            (Self::Lock, ColorMode::Auto) => "Unlock theme mode",
            (Self::Lock, _) => "Lock theme mode",
        }
    }

    pub(in crate::tui) fn blocked(self, state: &AppState) -> Option<&'static str> {
        if state.colors.choice.is_some() {
            Some("A launch flag controls colors. Use Switch theme to set the next launch.")
        } else if self == Self::Switch && state.colors.active(state.view.colors) == ColorMode::Never
        {
            Some("Monochrome is active. Use Switch theme to choose a color palette.")
        } else {
            None
        }
    }

    pub(in crate::tui) fn apply(self, state: &mut AppState) {
        if let Some(message) = self.blocked(state) {
            state.push_notice(crate::tui::state::NoticeKind::Info, message);
            return;
        }
        state.view.colors = self.choice(state);
    }
}

impl ColorMode {
    pub(in crate::tui) const THEMES: [Self; 6] = [
        Self::Auto,
        Self::Always,
        Self::Contrast,
        Self::Never,
        Self::Light,
        Self::System,
    ];

    pub(in crate::tui) fn matches(self, query: &str) -> bool {
        let names = match self {
            Self::Auto => "auto default no_color no-color",
            Self::System => "system terminal ansi palette",
            Self::Always => "copper tide always dark",
            Self::Light => "copper tide light",
            Self::Never => "monochrome mono never no color",
            Self::Contrast => "high contrast bright",
        };
        query.split_whitespace().all(|word| names.contains(word))
    }

    pub(in crate::tui) fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Always => "Copper Tide",
            Self::Light => "Copper Tide Light",
            Self::Never => "Monochrome",
            Self::Contrast => "High contrast",
            Self::System => "System palette",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LaunchColors {
    pub(crate) choice: Option<ColorMode>,
    no_color: bool,
    light_background: bool,
    pub(in crate::tui) interactive: bool,
}

impl LaunchColors {
    pub(in crate::tui) fn detect() -> Self {
        Self {
            light_background: light::background_hint(std::env::var("COLORFGBG").ok().as_deref()),
            ..Self::from_env(std::env::var_os("NO_COLOR").as_deref())
        }
    }

    fn from_env(value: Option<&OsStr>) -> Self {
        Self {
            choice: None,
            no_color: value.is_some_and(|v| !v.is_empty()),
            light_background: false,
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

    pub(in crate::tui) fn automatic(self) -> ColorMode {
        if self.no_color {
            ColorMode::Never
        } else if self.light_background {
            ColorMode::Light
        } else {
            ColorMode::Always
        }
    }

    fn active(self, saved: ColorMode) -> ColorMode {
        match self.choice.unwrap_or(saved) {
            ColorMode::Auto => self.automatic(),
            explicit => explicit,
        }
    }

    pub(in crate::tui) fn monochrome(self, saved: ColorMode) -> bool {
        self.active(saved) == ColorMode::Never
    }

    pub(in crate::tui) fn finish(self, frame: &mut Frame, saved: ColorMode) {
        match self.active(saved) {
            ColorMode::Never => monochrome(frame),
            ColorMode::Contrast => contrast::finish(frame),
            ColorMode::Light => light::finish(frame),
            ColorMode::System => system::finish(frame),
            ColorMode::Auto | ColorMode::Always => {}
        }
    }
}

impl AppState {
    /// A picker preview is temporary. Never write it into preferences or
    /// change layout, keyboard mode or the saved draft while filtering.
    pub(in crate::tui) fn frame_colors(&self) -> ColorMode {
        if let crate::tui::state::Overlay::Settings(menu) = &self.overlay {
            if self.prompt_available() && !self.selection.active() {
                if let Some(preview) = menu.theme_choice() {
                    return preview;
                }
            }
        }
        self.view.colors
    }

    pub(in crate::tui) fn finish_colors(&self, frame: &mut Frame) {
        self.colors.finish(frame, self.frame_colors());
    }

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
        if !matches!(
            launch.choice.unwrap_or(saved),
            ColorMode::Always | ColorMode::Contrast | ColorMode::Light | ColorMode::System
        ) {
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

fn badge_color(bg: ratatui::style::Color, theme: &Theme) -> bool {
    [
        theme.accent,
        theme.secondary,
        theme.explore,
        theme.warning,
        theme.error,
        theme.success,
    ]
    .contains(&bg)
}

fn monochrome(frame: &mut Frame) {
    let theme = Theme::default();
    for cell in &mut frame.buffer_mut().content {
        let mut emphasis = cell.modifier;
        let selected = cell.bg == theme.selection_bg;
        let badge = badge_color(cell.bg, &theme);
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
