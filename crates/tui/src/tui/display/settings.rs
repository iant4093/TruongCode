//! Ephemeral search and single-setting reset review for F3. Search text
//! stays out of the prompt, history and the preferences file.
use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::{AppState, ColorMode, Overlay, Setting, TranscriptDisplay};
use crate::tui::{
    keymap::{editor::Editor, Action},
    palette::{erase_filter_grapheme, unsafe_character},
    render::transcript_shortcut,
    state::NoticeKind,
};
use ratatui::layout::Size;

const LIMIT: usize = 96;

// Only two settings carry a prompt shortcut as part of their own title.
// Use the same effective labels for ranking, painting and reset geometry.
#[derive(Clone, PartialEq)]
pub(in crate::tui) struct Labels {
    thinking: String,
    tools: String,
    details: Vec<(Setting, String)>,
}

impl Labels {
    pub(in crate::tui) fn new(state: &AppState) -> Self {
        let title = |name: &str, action: Action, default| {
            let key = transcript_shortcut(state, action.id(), default, "");
            if key.is_empty() {
                name.to_owned()
            } else {
                format!("{name} · {key}")
            }
        };
        Self {
            thinking: title("Thinking", Action::Thinking, "F6"),
            tools: title("Tool details", Action::Tools, "F7"),
            details: Setting::ALL
                .into_iter()
                .filter_map(|entry| state.setting_details(entry).map(|hint| (entry, hint)))
                .collect(),
        }
    }

    fn details(&self, setting: Setting) -> Option<&str> {
        self.details
            .iter()
            .find_map(|(entry, hint)| (*entry == setting).then_some(hint.as_str()))
    }

    pub(in crate::tui) fn hint(&self, setting: Setting, view: TranscriptDisplay) -> &str {
        self.details(setting).unwrap_or_else(|| setting.hint(view))
    }

    pub(in crate::tui) fn get(&self, setting: Setting) -> &str {
        match setting {
            Setting::Thinking => &self.thinking,
            Setting::Tools => &self.tools,
            _ => setting.label(),
        }
    }
}

impl Setting {
    pub(in crate::tui) fn fitting_label(self, label: &str, width: usize) -> &str {
        if matches!(self, Self::Thinking | Self::Tools)
            && ratatui::text::Span::raw(label).width() > width
        {
            if let Some((name, _)) = label.split_once(" · ") {
                return name;
            }
        }
        label
    }

    fn keywords(self) -> &'static str {
        match self {
            Self::Verbosity => "messages detail density compact",
            Self::Scrollbar => "scroll bar viewport position",
            Self::SessionImages => {
                "session images transcript thumbnails inline attachments sent tool results"
            }
            Self::ImagePreviews => "thumbnail images media attachments pictures preview prompt",
            Self::Sidebar => "side bar overview panel usage tasks todo progress mcp servers",
            Self::Exploration => "exploration collapse files searches read grep",
            Self::Summaries => "fold summaries condensed context",
            Self::Thinking => "reasoning thoughts visibility",
            Self::Tools => "tool calls output arguments results",
            Self::Markdown => "render raw text plain source",
            Self::Diffs => "patch edit word line wrap",
            Self::DiffLayout => "diffs view side by side columns split unified auto comparison",
            Self::DiffSource => {
                "git changes /diff session working tree worktree uncommitted branch committed base"
            }
            Self::DiffTree => "diffs files list panel navigator",
            Self::DiffChat => "review docked recent messages side panel full screen fullscreen",
            Self::ReviewWrap => "diff review wrap long lines word horizontal pan",
            Self::DiffContinuous => "diffs continuous scroll single patch all changes",
            Self::OnSend => "follow latest jump keep position",
            Self::Animations => "motion spinner progress",
            Self::Hints => "keyboard keybindings footer",
            Self::Tabs => "tab bar visibility",
            Self::RememberTabs => {
                "restore open tabs between launches project startup reopen sessions"
            }
            Self::FoldPrompts => {
                "collapse hide long sent prompts text messages compact expand ctrl+x j"
            }
            Self::NewChatLocation => {
                "new chat location session current launch workspace directory cwd inherit ctrl+n"
            }
            Self::TurnTokens => "turn tokens turn_tokens debug.turn_tokens token breakdown steps usage input output cached hit",
            Self::OutputRate => {
                "output rate speed performance tokens per second tok/s tps throughput"
            }
            Self::CopySelection => "copy selection clipboard drag manual automatic release ctrl+y",
            Self::Mouse => "selection copy capture pointer",
            Self::Speed => "mouse wheel lines sensitivity",
            Self::Acceleration => "mouse wheel momentum",
            Self::Leader => "keyboard leader chord delay prefix shortcut",
            Self::ExtraLeader => "keyboard keybind shortcut leader alternative prefix ctrl+x",
            Self::LeaderDigits => "keyboard keybind shortcut prefix ctrl+x 123 numbers pins tabs",
            Self::AltArrows => "keyboard keybind shortcut alt up down arrows tabs prompts",
            Self::EmojiWidth => "wide emoji wide_emoji grapheme cluster cells wcwidth 2027 measure detect cursor",
            Self::CursorShape => "typing caret block bar underline terminal cursor style",
            Self::CursorBlink => "typing caret blink blinking steady",
            Self::TabWidth => "vertical tabs width compact numbers resize columns drag border",
            Self::CompactTabPreview => "compact vertical tab title hover tooltip details activity",
            Self::TabLayout => "vertical horizontal tabs column sidebar strip left layout",
            Self::Title => "terminal window activity",
            Self::DesktopAlerts => "notify toast desktop osc 9 background attention unfocused",
            Self::TerminalStatus => {
                "program status osc 7501 terminal activity approval input results done error focus"
            }
            Self::Bell => {
                "alert sound notifications unfocused focus always input permission done completion"
            }
            Self::FileContext => "editor selection source references",
            Self::PasteSummary => "large pastes clipboard multiline folded text",
            Self::MiniReplay => "mini replay startup history recent count limit hide messages",
            Self::MiniReplies => "mini replies startup quiet normal tools show steps final answers",
            Self::MiniFooter => {
                "mini footer compact standard detailed status context tokens cache partial replies"
            }
            Self::TurnSummary => "mini turn summary time elapsed duration steps tokens context",
            Self::Colors => "monochrome mono copper tide color colour no_color no-color contrast",
        }
    }

    // The legacy ID is an exact navigation alias, never a prefix.
    pub(in crate::tui) fn navigation_score(
        self,
        query: &str,
        label: &str,
        details: Option<&str>,
    ) -> Option<i64> {
        let query = if query == "session.toggle.thinking" {
            Action::Thinking.id()
        } else {
            query
        };
        if details.is_none() && label == self.label() {
            self.score(query)
        } else {
            self.score_label(query, label, details)
        }
    }

    pub(in crate::tui) fn score(self, query: &str) -> Option<i64> {
        self.score_label(query, self.label(), None)
    }

    fn score_label(self, query: &str, label: &str, details: Option<&str>) -> Option<i64> {
        if query.is_empty() {
            return Some(0);
        }
        // These keymap actions have a corresponding settings row. Only
        // navigate to that row, never apply the binding while filtering.
        if query.starts_with("session.") {
            let action = match self {
                Self::Verbosity => Some(Action::Verbosity),
                Self::Scrollbar => Some(Action::Scrollbar),
                Self::Exploration => Some(Action::Exploration),
                Self::Thinking if query == Action::Thinking.id() => Some(Action::Thinking),
                Self::Tools if query == Action::Tools.id() => Some(Action::Tools),
                _ => None,
            };
            if action.is_some_and(|a| a.matches_search_id(query)) {
                return Some(9_000);
            }
        }
        let label = label.to_lowercase();
        if label == query {
            return Some(9_000);
        }
        if label.starts_with(query) {
            return Some(8_000);
        }
        let names = format!("{label} {}", self.keywords());
        if query.split_whitespace().all(|word| names.contains(word)) {
            return Some(5_000);
        }
        let details = details
            .unwrap_or_else(|| self.hint(TranscriptDisplay::default()))
            .to_lowercase();
        query
            .split_whitespace()
            .all(|word| names.contains(word) || details.contains(word))
            .then_some(4_500)
    }
}

impl TranscriptDisplay {
    fn reset(&mut self, option: Setting) {
        self.copy_setting(option, Self::default());
    }

    pub(super) fn copy_setting(&mut self, option: Setting, initial: Self) {
        match option {
            Setting::Verbosity => self.verbosity = initial.verbosity,
            Setting::Scrollbar => self.scrollbar = initial.scrollbar,
            Setting::SessionImages => self.session_images = initial.session_images,
            Setting::ImagePreviews => self.image_previews = initial.image_previews,
            Setting::Sidebar => {
                self.sidebar = initial.sidebar;
                self.sidebar_tasks_folded = initial.sidebar_tasks_folded;
                self.sidebar_servers_folded = initial.sidebar_servers_folded;
            }
            Setting::Exploration => self.separate_exploration = initial.separate_exploration,
            Setting::Summaries => self.summaries = initial.summaries,
            Setting::Thinking => self.hide_thinking = initial.hide_thinking,
            Setting::Tools => self.hide_tool_details = initial.hide_tool_details,
            Setting::Markdown => self.markdown_source = initial.markdown_source,
            Setting::Diffs => self.diff_wrap = initial.diff_wrap,
            Setting::DiffLayout => self.diff_layout = initial.diff_layout,
            Setting::DiffSource => self.diff_source = initial.diff_source,
            Setting::DiffChat => self.diff_chat = initial.diff_chat,
            Setting::DiffTree => self.diff_tree = initial.diff_tree,
            Setting::ReviewWrap => self.review_wrap = initial.review_wrap,
            Setting::DiffContinuous => self.diff_continuous = initial.diff_continuous,
            Setting::OnSend => self.keep_position = initial.keep_position,
            Setting::Animations => self.animations = initial.animations,
            Setting::Hints => self.prompt_hints = initial.prompt_hints,
            Setting::Tabs => self.tab_strip = initial.tab_strip,
            Setting::RememberTabs => self.remember_tabs = initial.remember_tabs,
            Setting::NewChatLocation => self.new_chat_launch = initial.new_chat_launch,
            Setting::FoldPrompts => self.fold_prompts = initial.fold_prompts,
            Setting::TurnTokens => self.turn_tokens = initial.turn_tokens,
            Setting::OutputRate => self.output_rate = initial.output_rate,
            Setting::CopySelection => self.copy_on_select = initial.copy_on_select,
            Setting::Mouse => self.mouse_capture = initial.mouse_capture,
            Setting::Speed => self.wheel_quarters = initial.wheel_quarters,
            Setting::Acceleration => self.acceleration = initial.acceleration,
            Setting::Leader => self.leader_ms = initial.leader_ms,
            Setting::ExtraLeader => self.f11_leader = initial.f11_leader,
            Setting::LeaderDigits => self.leader_pins = initial.leader_pins,
            Setting::AltArrows => self.alt_arrow_tabs = initial.alt_arrow_tabs,
            Setting::EmojiWidth => self.wide_emoji = initial.wide_emoji,
            Setting::CursorShape => self.cursor_shape = initial.cursor_shape,
            Setting::CursorBlink => self.cursor_blink = initial.cursor_blink,
            Setting::TabWidth => self.tab_width = initial.tab_width,
            Setting::CompactTabPreview => self.compact_tab_preview = initial.compact_tab_preview,
            Setting::TabLayout => self.vertical_tabs = initial.vertical_tabs,
            Setting::Title => self.terminal_title = initial.terminal_title,
            Setting::DesktopAlerts => self.desktop_alerts = initial.desktop_alerts,
            Setting::TerminalStatus => self.terminal_status = initial.terminal_status,
            Setting::Bell => self.bell = initial.bell,
            Setting::FileContext => self.file_context = initial.file_context,
            Setting::PasteSummary => self.paste_summary = initial.paste_summary,
            Setting::MiniReplay => self.mini_replay_limit = initial.mini_replay_limit,
            Setting::MiniReplies => self.mini_quiet = initial.mini_quiet,
            Setting::MiniFooter => self.mini_footer = initial.mini_footer,
            Setting::TurnSummary => self.turn_summary = initial.turn_summary,
            Setting::Colors => self.colors = initial.colors,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Menu {
    pub(in crate::tui) themes: Option<Themes>,
    anchor: usize,
    search: bool,
    pub(in crate::tui) labels: Labels,
    pub(in crate::tui) query: String,
    pub(in crate::tui) matches: Vec<usize>,
    pub(in crate::tui) selected: usize,
    pub(in crate::tui) invalid: bool,
    pub(in crate::tui) visible: bool,
    pub(in crate::tui) shortcuts: Option<Box<Editor>>,
    pub(in crate::tui) key_screen: Option<Size>,
    pub(in crate::tui) review: Option<(Setting, TranscriptDisplay)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::tui) struct Themes {
    pub(in crate::tui) launch: Option<ColorMode>,
    pub(in crate::tui) automatic: ColorMode,
}

impl fmt::Debug for Menu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Settings")
            .field("matches", &self.matches.len())
            .finish_non_exhaustive()
    }
}

fn valid(text: &str) -> bool {
    text.len() <= 4 * LIMIT && text.chars().count() <= LIMIT && !text.chars().any(unsafe_character)
}

impl Menu {
    fn new(anchor: usize, search: bool, state: &AppState) -> Self {
        Self {
            anchor,
            search,
            themes: None,
            labels: Labels::new(state),
            query: String::new(),
            matches: (0..Setting::ALL.len()).collect(),
            selected: anchor,
            invalid: false,
            visible: false,
            shortcuts: None,
            key_screen: None,
            review: None,
        }
    }

    pub(in crate::tui) fn interrupt_keys(&mut self) {
        if self.themes.is_some() {
            self.key_screen = None;
            self.visible = false;
        }
        if let Some(editor) = &mut self.shortcuts {
            editor.interrupt();
            self.key_screen = None;
            self.visible = false;
        }
    }

    pub(in crate::tui) fn check_keys(&mut self, size: Size) {
        if self.key_screen.is_some_and(|last| last != size) {
            self.interrupt_keys();
        }
    }

    pub(in crate::tui) fn theme_choice(&self) -> Option<ColorMode> {
        self.themes?;
        if self.invalid {
            return None;
        }
        self.matches
            .get(self.selected)
            .and_then(|&index| ColorMode::THEMES.get(index))
            .copied()
    }

    pub(in crate::tui) fn choice(&self) -> Option<Setting> {
        if self.themes.is_some() || self.invalid || self.shortcuts.is_some() {
            return None;
        }
        self.matches
            .get(self.selected)
            .and_then(|&i| Setting::ALL.get(i))
            .copied()
    }

    pub(in crate::tui) fn navigate(&mut self, delta: isize) {
        if self.shortcuts.is_none() && self.review.is_none() && !self.matches.is_empty() {
            let count = self.matches.len();
            self.selected = (self.selected + delta.rem_euclid(count as isize) as usize) % count;
            self.visible = false;
        }
    }

    pub(in crate::tui) fn edit(&mut self, text: Option<&str>) {
        if self.shortcuts.is_some() || self.review.is_some() {
            self.interrupt_keys();
            self.visible = false;
            return;
        }
        if let Some(text) = text {
            if !valid(text) || self.query.chars().count() + text.chars().count() > LIMIT {
                self.invalid = true;
                self.visible = false;
                return;
            }
            self.query.push_str(text);
        } else {
            erase_filter_grapheme(&mut self.query);
        }
        self.invalid = false;
        self.visible = false;
        self.rank();
    }

    pub(in crate::tui) fn refresh(&mut self, labels: Labels) {
        if self.themes.is_none() && self.labels != labels {
            self.labels = labels;
            if self.review.is_none() && self.shortcuts.is_none() && !self.invalid {
                let choice = self.choice();
                self.rank();
                if let Some(index) = self
                    .matches
                    .iter()
                    .position(|&i| Some(Setting::ALL[i]) == choice)
                {
                    self.selected = index;
                }
            }
        }
    }

    fn rank(&mut self) {
        let query = self.query.trim().to_lowercase();
        if self.themes.is_some() {
            self.matches = ColorMode::THEMES
                .iter()
                .enumerate()
                .filter_map(|(index, c)| c.matches(&query).then_some(index))
                .collect();
            self.selected = if query.is_empty() { self.anchor } else { 0 };
            return;
        }
        let mut ranked: Vec<_> = Setting::ALL
            .iter()
            .enumerate()
            .filter_map(|(i, setting)| {
                setting
                    .navigation_score(
                        &query,
                        self.labels.get(*setting),
                        self.labels.details(*setting),
                    )
                    .map(|score| (i, score))
            })
            .collect();
        ranked.sort_by_key(|(_, score)| std::cmp::Reverse(*score));
        self.matches = ranked.into_iter().map(|(i, _)| i).collect();
        self.selected = if query.is_empty() { self.anchor } else { 0 };
    }
}

impl AppState {
    pub(in crate::tui) fn open_themes(&mut self, query: &str) {
        self.reset_interrupt();
        let selected = ColorMode::THEMES
            .iter()
            .position(|&c| c == self.view.colors)
            .unwrap_or_default();
        let mut menu = Menu::new(selected, true, self);
        let mut automatic = self.colors;
        automatic.choice = None;
        menu.themes = Some(Themes {
            launch: self.colors.choice,
            automatic: if automatic.monochrome(ColorMode::Auto) {
                ColorMode::Never
            } else {
                ColorMode::Always
            },
        });
        menu.edit(Some(query.trim()));
        self.overlay = Overlay::Settings(Box::new(menu));
        self.suppress_repeat = true;
    }

    pub(in crate::tui) fn typed_themes(&mut self, query: &str) {
        self.suppress_repeat = true;
        if !valid(query)
            || self.composer.has_recall_draft()
            || self.composer.cursor() != self.composer.chars().len()
            || self.composer.selection().is_some()
            || self.has_files()
            || self.composer.chars().iter().any(|c| c.is_control())
        {
            self.push_notice(
                NoticeKind::Warning,
                "Draft kept. Use Switch theme in Commands.",
            );
            self.refresh_completion_overlay();
            return;
        }
        self.composer.clear();
        self.open_themes(query);
    }

    pub(in crate::tui) fn typed_settings(&mut self, query: &str) {
        self.suppress_repeat = true;
        if !valid(query)
            || self.composer.has_recall_draft()
            || self.composer.cursor() != self.composer.chars().len()
            || self.composer.chars().iter().any(|c| c.is_control())
        {
            self.push_notice(
                NoticeKind::Warning,
                "Draft kept. Press F3 then / to search settings.",
            );
            return;
        }
        let mut menu = Menu::new(0, true, self);
        if query.trim().eq_ignore_ascii_case("keys") {
            menu.shortcuts = Some(Box::new(Editor::new(
                &self.keymap,
                self.view,
                self.session_id,
            )));
        } else {
            menu.edit(Some(query.trim()));
        }
        self.composer.clear();
        self.reset_interrupt();
        self.overlay = Overlay::Settings(Box::new(menu));
    }

    pub(in crate::tui) fn settings_key(&mut self, key: KeyEvent) -> bool {
        let available = self.prompt_available() && !self.selection.active();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        let reset = ctrl && matches!(key.code, KeyCode::Char('r' | 'R'));
        let shortcuts = press && ctrl && matches!(key.code, KeyCode::Char('k' | 'K'));
        if let Overlay::Transcript { selected } = self.overlay {
            // The unfiltered list still owns Space (change) and R (reset).
            // Once searching, every plain character belongs to the filter.
            let initial = match key.code {
                KeyCode::Char(c)
                    if (plain || key.modifiers == KeyModifiers::SHIFT)
                        && c.is_alphanumeric()
                        && !matches!(c, 'r' | 'R') =>
                {
                    Some(c)
                }
                _ => None,
            };
            let find = initial.is_some()
                || plain && key.code == KeyCode::Char('/')
                || ctrl && matches!(key.code, KeyCode::Char('f' | 'F'));
            if !press || !(find || reset || shortcuts) {
                return false;
            }
            let mut menu = Menu::new(selected, find, self);
            if let Some(c) = initial {
                menu.edit(Some(c.encode_utf8(&mut [0; 4])));
            }
            if shortcuts {
                menu.shortcuts = Some(Box::new(Editor::new(
                    &self.keymap,
                    self.view,
                    self.session_id,
                )));
            }
            if reset {
                menu.review = menu.choice().map(|choice| (choice, self.view));
            }
            self.overlay = Overlay::Settings(Box::new(menu));
            return true;
        }
        let Overlay::Settings(menu) = &mut self.overlay else {
            return false;
        };
        if menu.shortcuts.is_some() {
            return true;
        }
        if shortcuts && menu.review.is_none() && menu.themes.is_none() {
            menu.shortcuts = Some(Box::new(Editor::new(
                &self.keymap,
                self.view,
                self.session_id,
            )));
            menu.visible = false;
            return true;
        }
        if (ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
            || (plain && key.code == KeyCode::F(3))
        {
            self.close_overlay();
            self.suppress_repeat = true;
            return true;
        }
        let escape = press && plain && key.code == KeyCode::Esc;
        let enter = press && plain && key.code == KeyCode::Enter;
        if menu.themes.is_some() && (escape || enter) {
            self.suppress_repeat = true;
            if escape {
                self.close_overlay();
            } else if available && menu.visible && menu.key_screen.is_some() {
                if let Some(color) = menu.theme_choice() {
                    self.view.colors = color;
                    self.close_overlay();
                }
            }
        } else if let Some((setting, before)) = menu.review {
            let confirm =
                enter && menu.visible && before == self.view && menu.choice() == Some(setting);
            if escape || confirm {
                menu.review = None;
                menu.visible = false;
                if !menu.search {
                    self.overlay = Overlay::Transcript {
                        selected: menu.anchor,
                    };
                }
                if confirm {
                    self.view.reset(setting);
                    if self.view != before {
                        self.view_changed(setting);
                    }
                }
                self.suppress_repeat = true;
            }
        } else if escape {
            self.overlay = Overlay::Transcript {
                selected: menu.anchor,
            };
            self.suppress_repeat = true;
        } else if enter {
            if let Some(&selected) = menu
                .matches
                .get(menu.selected)
                .filter(|_| menu.visible && !menu.invalid)
            {
                self.overlay = Overlay::Transcript { selected };
                self.suppress_repeat = true;
            }
        } else if plain
            && press
            && menu.visible
            && matches!(key.code, KeyCode::Left | KeyCode::Right)
        {
            if menu.themes.is_some() {
                menu.navigate(if key.code == KeyCode::Left { -1 } else { 1 });
            } else if let Some(setting) = menu.choice() {
                menu.visible = false;
                self.change_view(setting, key.code == KeyCode::Left);
            }
        } else if reset && press && menu.visible && menu.themes.is_none() {
            menu.review = menu.choice().map(|choice| (choice, self.view));
            menu.visible = false;
        } else if ctrl && press && matches!(key.code, KeyCode::Char('u' | 'U')) {
            menu.query.clear();
            menu.edit(None);
            self.suppress_repeat = true;
        } else if plain || key.modifiers == KeyModifiers::SHIFT {
            let last = menu.matches.len().saturating_sub(1);
            match key.code {
                KeyCode::Up | KeyCode::BackTab => menu.navigate(-1),
                KeyCode::Down | KeyCode::Tab => menu.navigate(1),
                KeyCode::Home | KeyCode::End | KeyCode::PageUp | KeyCode::PageDown => {
                    menu.selected = match key.code {
                        KeyCode::Home => 0,
                        KeyCode::End => last,
                        KeyCode::PageUp => menu.selected.saturating_sub(8),
                        _ => menu.selected.saturating_add(8).min(last),
                    };
                    menu.visible = false;
                }
                KeyCode::Backspace => menu.edit(None),
                KeyCode::Char(c) => menu.edit(Some(c.encode_utf8(&mut [0; 4]))),
                _ => {}
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_reset_restores_each_field_without_changing_any_other_setting() {
        let initial = TranscriptDisplay::default();
        for reset in Setting::ALL {
            let mut all = initial;
            let mut expected = initial;
            for option in Setting::ALL {
                all.change(option, false);
                if option != reset {
                    expected.change(option, false);
                }
            }
            assert_ne!(all.value(reset), initial.value(reset), "{reset:?}");
            all.reset(reset);
            assert_eq!(all, expected, "{reset:?}");
        }
    }

    #[test]
    fn reset_review_is_invalidated_if_the_value_changes_before_confirmation() {
        use std::time::Instant;
        let mut state = AppState::new(".");
        state.open_view();
        state.change_view(Setting::Verbosity, false);
        state.handle_key(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
            Instant::now(),
        );
        let Overlay::Settings(menu) = &mut state.overlay else {
            panic!("expected review")
        };
        menu.visible = true;
        state.change_view(Setting::Verbosity, false);
        let before = state.view;
        state.handle_key(
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            Instant::now(),
        );
        assert_eq!(state.view, before);
        assert!(matches!(state.overlay, Overlay::Settings(_)));
    }
}
