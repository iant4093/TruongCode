//! Presentation and input preferences are local. Only switches, enums and
//! bounded numbers are persisted, never session or prompt data.

use super::preference_store::{self, StoreLock};
use super::state::{AppState, Overlay, ToolStatus, TranscriptEntry};
use super::theme::ColorMode;
use opencode_storage::review::ReviewSource;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) mod live;
mod prompts;
pub(super) mod settings;

const SETTINGS: &str = "tui-view.json";
const LOCK: &str = ".tui-view.lock";
const MAX_SETTINGS_BYTES: u64 = 4096;
pub(crate) const DEFAULT_MINI_REPLAY: usize = 200;
const MINI_REPLAY_MAX: usize = 1000;
const MINI_REPLAY_CHOICES: [usize; 9] = [
    0,
    1,
    10,
    25,
    50,
    100,
    DEFAULT_MINI_REPLAY,
    500,
    MINI_REPLAY_MAX,
];
pub(super) const TAB_WIDTH_MIN: u16 = 5;
pub(super) const TAB_WIDTH_MAX: u16 = 72;
pub(super) const TAB_WIDTH_NAMES: u16 = 12;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Verbosity {
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DiffWrap {
    #[default]
    Word,
    Column,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum DiffLayout {
    #[default]
    Unified,
    Auto,
    Split,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Bell {
    #[default]
    Off,
    Unfocused,
    Always,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Summaries {
    #[default]
    Auto,
    Folded,
    Expanded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum TurnSummaries {
    #[default]
    Auto,
    Show,
    Hide,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum TabStrip {
    #[default]
    Auto,
    Always,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum CursorShape {
    #[default]
    Default,
    Block,
    Bar,
    Underline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MiniFooter {
    #[default]
    Standard,
    Compact,
    Detailed,
}

/// A private transcript preference. A boolean enables summaries, with
/// "verbose" opting into the measured steps behind each total.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TurnTokens {
    Verbose,
    #[serde(untagged)]
    Enabled(bool),
}

/// One atomic preference. An older boolean opt-in never enables
/// focus tracking or terminal outcomes, including on concurrent saves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum TerminalStatus {
    Results,
    #[serde(untagged)]
    Activity(bool),
}

impl TerminalStatus {
    pub(super) fn enabled(self) -> bool {
        self != Self::Activity(false)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct TranscriptDisplay {
    verbosity: Verbosity,
    pub scrollbar: bool,
    pub sidebar: bool,
    pub sidebar_tasks_folded: bool,
    pub sidebar_servers_folded: bool,
    pub image_previews: bool,
    pub session_images: bool,
    pub copy_on_select: bool,
    pub output_rate: bool,
    pub turn_tokens: TurnTokens,
    pub new_chat_launch: bool,
    // Per-project permission. It is never inherited from shared display
    // preferences, environment variables or the project configuration.
    #[serde(skip)]
    pub remember_tabs: bool,
    pub fold_prompts: bool,
    separate_exploration: bool,
    summaries: Summaries,
    pub hide_thinking: bool,
    pub hide_tool_details: bool,
    pub markdown_source: bool,
    pub diff_wrap: DiffWrap,
    pub diff_source: ReviewSource,
    pub diff_layout: DiffLayout,
    pub diff_tree: bool,
    pub diff_chat: bool,
    pub diff_continuous: bool,
    pub review_wrap: bool,
    pub keep_position: bool,
    pub animations: bool,
    pub terminal_title: bool,
    pub terminal_status: TerminalStatus,
    pub desktop_alerts: bool,
    pub cursor_shape: CursorShape,
    pub cursor_blink: bool,
    pub wide_emoji: bool,
    pub bell: Bell,
    pub file_context: bool,
    pub paste_summary: bool,
    pub colors: ColorMode,
    pub mini_footer: MiniFooter,
    // Launch preferences only. The running chat keeps its startup limits.
    pub mini_replay_limit: usize,
    pub mini_quiet: bool,
    turn_summary: TurnSummaries,
    pub prompt_hints: bool,
    tab_strip: TabStrip,
    pub vertical_tabs: bool,
    // Zero keeps the automatic layout. Explicit widths include the border.
    pub tab_width: u16,
    pub compact_tab_preview: bool,
    pub mouse_capture: bool,
    wheel_quarters: u8,
    acceleration: bool,
    leader_ms: u16,
    pub f11_leader: bool,
    pub leader_pins: bool,
    pub alt_arrow_tabs: bool,
}

impl Default for TranscriptDisplay {
    fn default() -> Self {
        Self {
            verbosity: Verbosity::default(),
            scrollbar: false,
            sidebar: false,
            sidebar_tasks_folded: false,
            sidebar_servers_folded: false,
            image_previews: false,
            session_images: false,
            copy_on_select: false,
            output_rate: false,
            turn_tokens: TurnTokens::Enabled(false),
            new_chat_launch: false,
            remember_tabs: false,
            fold_prompts: false,
            separate_exploration: false,
            summaries: Summaries::default(),
            hide_thinking: false,
            hide_tool_details: false,
            markdown_source: false,
            diff_wrap: DiffWrap::default(),
            diff_source: ReviewSource::Session,
            diff_layout: DiffLayout::default(),
            diff_tree: true,
            diff_chat: false,
            diff_continuous: false,
            review_wrap: false,
            keep_position: false,
            animations: true,
            terminal_title: false,
            terminal_status: TerminalStatus::Activity(false),
            desktop_alerts: false,
            cursor_shape: CursorShape::Default,
            cursor_blink: false,
            wide_emoji: false,
            bell: Bell::default(),
            file_context: true,
            paste_summary: true,
            colors: ColorMode::Auto,
            mini_footer: MiniFooter::Standard,
            mini_replay_limit: DEFAULT_MINI_REPLAY,
            mini_quiet: false,
            turn_summary: TurnSummaries::Auto,
            prompt_hints: true,
            tab_strip: TabStrip::default(),
            vertical_tabs: false,
            tab_width: 0,
            compact_tab_preview: false,
            mouse_capture: true,
            wheel_quarters: (super::state::MOUSE_SCROLL_LINES * 4) as u8,
            acceleration: false,
            leader_ms: 2_000,
            f11_leader: false,
            leader_pins: false,
            alt_arrow_tabs: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Setting {
    Verbosity,
    Scrollbar,
    Exploration,
    Summaries,
    Thinking,
    Tools,
    Markdown,
    Diffs,
    OnSend,
    Animations,
    Hints,
    Tabs,
    Mouse,
    CopySelection,
    OutputRate,
    TurnTokens,
    NewChatLocation,
    RememberTabs,
    FoldPrompts,
    Speed,
    Acceleration,
    Leader,
    ExtraLeader,
    LeaderDigits,
    AltArrows,
    TabLayout,
    TabWidth,
    CompactTabPreview,
    CursorShape,
    CursorBlink,
    EmojiWidth,
    Title,
    FileContext,
    PasteSummary,
    MiniFooter,
    MiniReplay,
    MiniReplies,
    TurnSummary,
    Colors,
    DiffLayout,
    DiffSource,
    DiffChat,
    DiffTree,
    DiffContinuous,
    ReviewWrap,
    Bell,
    TerminalStatus,
    DesktopAlerts,
    ImagePreviews,
    SessionImages,
    Sidebar,
}

impl Setting {
    pub const ALL: [Self; 51] = [
        Self::Verbosity,
        Self::Scrollbar,
        Self::Exploration,
        Self::Summaries,
        Self::Thinking,
        Self::Tools,
        Self::Markdown,
        Self::Diffs,
        Self::OnSend,
        Self::Animations,
        Self::Hints,
        Self::Tabs,
        Self::Mouse,
        Self::Speed,
        Self::Acceleration,
        Self::Leader,
        Self::Title,
        Self::FileContext,
        Self::PasteSummary,
        Self::DiffLayout,
        Self::DiffTree,
        Self::DiffContinuous,
        Self::Bell,
        Self::ImagePreviews,
        Self::Sidebar,
        Self::ExtraLeader,
        Self::LeaderDigits,
        Self::AltArrows,
        Self::TabLayout,
        Self::CursorShape,
        Self::CursorBlink,
        Self::ReviewWrap,
        Self::TabWidth,
        Self::SessionImages,
        Self::CopySelection,
        Self::OutputRate,
        Self::NewChatLocation,
        Self::FoldPrompts,
        Self::RememberTabs,
        Self::MiniReplay,
        Self::MiniReplies,
        Self::MiniFooter,
        Self::TerminalStatus,
        Self::DesktopAlerts,
        Self::CompactTabPreview,
        Self::DiffSource,
        Self::DiffChat,
        Self::TurnTokens,
        Self::EmojiWidth,
        // Keep the original Mini controls anchored to End and End, Up.
        Self::TurnSummary,
        Self::Colors,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Verbosity => "Verbosity",
            Self::Scrollbar => "Scrollbar",
            Self::Exploration => "Group reads & searches",
            Self::Summaries => "Compaction summaries",
            Self::Thinking => "Thinking · F6",
            Self::Tools => "Tool details · F7",
            Self::Markdown => "Markdown",
            Self::Diffs => "Diff wrapping",
            Self::DiffLayout => "Diff layout",
            Self::DiffSource => "Default diff source",
            Self::DiffTree => "Diff file tree",
            Self::DiffChat => "Diff chat pane",
            Self::DiffContinuous => "Continuous diff",
            Self::ReviewWrap => "Review wrap",
            Self::OnSend => "Scroll on send",
            Self::Animations => "Animations",
            Self::Hints => "Shortcut hints",
            Self::Tabs => "Tab strip",
            Self::RememberTabs => "Remember open tabs",
            Self::Mouse => "Mouse capture",
            Self::CopySelection => "Copy selection",
            Self::OutputRate => "Output rate",
            Self::TurnTokens => "Turn tokens",
            Self::NewChatLocation => "New chat location",
            Self::FoldPrompts => "Fold prompts",
            Self::Speed => "Scroll speed",
            Self::Acceleration => "Scroll acceleration",
            Self::Leader => "Ctrl+X timeout",
            Self::ExtraLeader => "F11 leader",
            Self::LeaderDigits => "Leader digits",
            Self::AltArrows => "Alt+↑ / ↓",
            Self::TabLayout => "Tab layout",
            Self::TabWidth => "Tab width",
            Self::CompactTabPreview => "Compact tab preview",
            Self::CursorShape => "Cursor shape",
            Self::CursorBlink => "Cursor blink",
            Self::EmojiWidth => "Prompt emoji width",
            Self::Title => "Terminal title",
            Self::Bell => "Terminal bell",
            Self::TerminalStatus => "Terminal status",
            Self::DesktopAlerts => "Desktop alerts",
            Self::FileContext => "File context",
            Self::PasteSummary => "Paste summary",
            Self::MiniReplay => "Mini replay",
            Self::MiniReplies => "Mini replies",
            Self::MiniFooter => "Mini footer",
            Self::TurnSummary => "Mini turn summary",
            Self::Colors => "Terminal colors",
            Self::ImagePreviews => "Image previews",
            Self::SessionImages => "Session images",
            Self::Sidebar => "Session sidebar",
        }
    }

    pub fn hint(self, view: TranscriptDisplay) -> &'static str {
        match self {
            Self::Verbosity => match view.verbosity {
                Verbosity::Low => "Summarize tools and thoughts, including reads.",
                Verbosity::Medium => "Show tools and group related reads.",
                Verbosity::High => "Show individual calls and full summaries.",
            },
            Self::Scrollbar => "With mouse capture on, click to page or drag the thumb.",
            Self::Exploration => match view.verbosity {
                Verbosity::Low => "Low always summarizes reads. This setting applies at Medium.",
                Verbosity::High => "High shows each call. This setting applies at Medium.",
                Verbosity::Medium => "Group adjacent reads and searches at Medium detail.",
            },
            Self::Summaries => "Auto follows verbosity. This does not compact the chat.",
            Self::Thinking => "Low verbosity summarizes thoughts even when shown.",
            Self::Tools => "Hide tool arguments, diffs and results together.",
            Self::Markdown => "Switch replies between rendered Markdown and source.",
            Self::Diffs => "Wrap inline tool diffs at words or columns, or clip lines with an ellipsis.",
            Self::ReviewWrap => "Wrap long lines in /diff. Press w in a review to toggle wrapping for that review.",
            Self::DiffChat => "Show recent chat beside /diff on wide screens. Toggle full screen in the review to hide it.",
            Self::DiffSource => match view.diff_source {
                ReviewSource::Session => "Type /diff to see this chat’s edits. Choose a Git source to compare local files or commits.",
                ReviewSource::Uncommitted => "Type /diff to review staged, unstaged and untracked files. /diff session shows chat edits.",
                ReviewSource::Branch => "Type /diff to review branch and local edits since the merge base. /diff session shows chat edits.",
                ReviewSource::Committed => "Type /diff for commits since the merge base, excluding local edits. /diff session shows chat edits.",
            },
            Self::DiffLayout => match view.diff_layout {
                DiffLayout::Unified => "Open /diff in one column. Press v to switch for this review.",
                DiffLayout::Auto => "Split wide reviews when both columns and the file list fit.",
                DiffLayout::Split => "Open /diff side by side. Narrow windows use one column.",
            },
            Self::DiffTree => "Show files beside /diff where space allows. Press b to toggle for this review.",
            Self::DiffContinuous => "Scroll through all files in /diff. Press s to switch between one file and all files for this review.",
            Self::OnSend => "Keep your place while reading older replies, or jump to the latest. Ctrl+End resumes following.",
            Self::Animations => "Turn off moving spinners. Progress and elapsed time still update.",
            Self::Hints => "Hide idle prompt shortcuts. F1 opens help. Prompts for approval and busy controls stay visible.",
            Self::RememberTabs => "Reopen tabs for this project. Saves up to 64 chat IDs and dates.",
            Self::Tabs => "Auto shows two or more open tabs. Ctrl+X T still works with the strip hidden.",
            Self::Mouse => "With manual copy, drag in one message. Ctrl+Y copies, Ctrl+B asks. Disable for terminal selection. PgUp/PgDn scroll.",
            Self::NewChatLocation => "Ctrl+N, /new and /clear start in the current project or the launch directory. Finish active work before changing projects.",
            Self::FoldPrompts => "Hide sent prompts over 1 KiB or 8 lines. Hidden text stays out of Find, visible exports and side questions.",
            Self::TurnTokens => "Show recorded tokens under replies in the private transcript. Include per-step totals and cache hits in the detailed view.",
            Self::OutputRate => "Estimate tokens per second for the final streamed step in /usage and the Detailed Mini footer. No reading on replay.",
            Self::CopySelection => "Manual requires Ctrl+Y after selection. On release writes to the clipboard when you finish dragging inside one prompt or reply.",
            Self::Speed => "Lines per wheel tick, from 0.25 to 10. Fractions accumulate until a full line is reached.",
            Self::Acceleration => "Quick wheel gestures scroll farther. Pickers still move one item at a time.",
            Self::CursorShape => "Set the typing cursor in full screen. Default leaves your terminal settings alone.",
            Self::EmojiWidth if view.wide_emoji => "Ctrl+G measures this terminal. Emoji components use separate cells. Choose Clustered if the cursor moves too far.",
            Self::EmojiWidth => "Ctrl+G measures this terminal. Try Wide if the cursor overlaps an emoji. --wide-emoji starts wide.",
            Self::CursorBlink => match view.cursor_shape {
                CursorShape::Default => "Choose block, bar or underline to apply blinking. Default uses your terminal settings.",
                _ => "Blink the typing cursor in terminals that support it.",
            },
            Self::Title => "Show TruongCode and current activity in the terminal title. Chat names and paths stay private.",
            Self::DesktopAlerts => "Send generic OSC 9 alerts for input, completion and errors while unfocused. Requires terminal support.",
            Self::TerminalStatus => "OSC 7501 reports activity and input. Results adds focus tracking and unseen outcomes. No names or text.",
            Self::Bell => match view.bell {
                Bell::Unfocused => "Ring for input and completed chats when your terminal reports losing focus.",
                _ => "Ring for questions, approvals and successful chats in open tabs. Silent in Mini scrollback.",
            },
            Self::FileContext => "Show file references and local editor selections.",
            Self::PasteSummary => "Fold large pastes while editing. The prompt keeps the full text.",
            Self::MiniReplay => "Next Mini launch shows up to 1000 recent messages or hides history. Model context stays intact. Scrollback needs --scrollback.",
            Self::MiniReplies => "Next Mini launch can hide tool steps until F12. Approvals and errors stay visible. --quiet or --show-steps overrides.",
            Self::MiniFooter => "Compact uses two lines and hides partial replies. Detailed adds current context and visible tokens when available.",
            Self::TurnSummary => "Mini shows time, steps, tokens and final context when reported. Auto hides at low verbosity. Existing scrollback is unchanged.",
            Self::SessionImages => "Preview sent images and expanded tool images in an idle color chat. Off in Mini.",
            Self::ImagePreviews => "Show staged images in a full-screen prompt when space and color allow.",
            Self::Sidebar => "Usage, task progress and MCP connections on wide primary chats (over 120 columns). Click a section heading to save its fold. Hidden in Mini.",
            Self::Colors => "Auto follows NO_COLOR and COLORFGBG. Launch flags --mono and --color override this setting.",
            Self::Leader => "Wait 250 to 10000 milliseconds for a shortcut after Ctrl+X or the optional F11.",
            Self::ExtraLeader => "Also start Ctrl+X shortcuts with F11 if your terminal passes it through. F11 then ? shows the guide.",
            Self::LeaderDigits => "Ctrl+X then 1…9 opens a tab or pinned chat. 0 stays tab 10. Ctrl+digits and Alt+digits stay independent.",
            Self::AltArrows => "Move between sent prompts or open tabs. Alt+Shift+↑ / ↓ still visits unread tabs.",
            Self::TabLayout => "Vertical lists tabs on the left. Drag the right border or set Tab width. Ctrl+X T opens all tabs.",
            Self::TabWidth => "For vertical tabs, choose Auto or 5–72 columns. Below 12 shows numbers and activity. Chat keeps 64 columns.",
            Self::CompactTabPreview => "Hover over a numbered vertical tab to show its chat title and activity. Off in Mini.",
        }
    }
}

/// Read the user's motion preference without opening a workbench.
/// A missing file uses the usual defaults. Unreadable preferences stay still.
pub(crate) fn animations_enabled(directory: &Path) -> bool {
    TranscriptDisplay::read(directory).is_ok_and(|view| view.animations)
}

/// Resolve only trusted local defaults. A damaged or linked settings
/// file cannot opt old messages into a persistent terminal buffer.
pub(crate) fn mini_defaults(directory: &Path, scrollback: bool) -> (usize, bool) {
    match TranscriptDisplay::read(directory) {
        Ok(view) => (view.mini_replay_limit, view.mini_quiet),
        Err(_) if scrollback => (0, false),
        Err(_) => (DEFAULT_MINI_REPLAY, false),
    }
}

impl TranscriptDisplay {
    fn read(directory: &Path) -> io::Result<Self> {
        let Some(bytes) = preference_store::read(&directory.join(SETTINGS), MAX_SETTINGS_BYTES)?
        else {
            return Ok(Self::default());
        };
        Self::decode(&bytes)
    }

    fn decode(bytes: &[u8]) -> io::Result<Self> {
        let view = serde_json::from_slice::<Self>(bytes)?;
        if (1..=40).contains(&view.wheel_quarters)
            && (250..=10_000).contains(&view.leader_ms)
            && view.leader_ms.is_multiple_of(250)
            && view.mini_replay_limit <= MINI_REPLAY_MAX
            && (view.tab_width == 0 || (TAB_WIDTH_MIN..=TAB_WIDTH_MAX).contains(&view.tab_width))
        {
            Ok(view)
        } else {
            Err(io::Error::other("Invalid terminal display preferences"))
        }
    }

    pub fn load(directory: &Path) -> Self {
        Self::read(directory).unwrap_or_default()
    }

    /// Merge this terminal's explicit changes with the latest saved values.
    /// Never replace invalid, future-version or busy files with defaults.
    pub fn save(self, directory: &Path, previous: Option<Self>) -> io::Result<()> {
        let _lock = StoreLock::acquire(&directory.join(LOCK))?;
        let latest = Self::read(directory)?;
        let mut next = serde_json::to_value(self)?;
        if let Some(previous) = previous {
            let before = serde_json::to_value(previous)?;
            let current = serde_json::to_value(latest)?;
            if let Some(values) = next.as_object_mut() {
                for (key, value) in values {
                    if before.get(key) == Some(value) {
                        value.clone_from(&current[key]);
                    }
                }
            }
        }
        // Omit legacy defaults only after merging, so changing an unrelated
        // setting cannot lose another terminal's explicit choice or reset.
        if let Some(values) = next.as_object_mut() {
            if values.get("diff_chat").and_then(|v| v.as_bool()) == Some(false) {
                values.remove("diff_chat");
            }
            if values.get("diff_tree").and_then(|v| v.as_bool()) == Some(true) {
                values.remove("diff_tree");
            }
            if values.get("diff_layout").is_some_and(|v| v == "unified") {
                values.remove("diff_layout");
            }
            if values.get("diff_source").is_some_and(|v| v == "session") {
                values.remove("diff_source");
            }
            if values.get("terminal_status").and_then(|v| v.as_bool()) == Some(false) {
                values.remove("terminal_status");
            }
            if values.get("desktop_alerts").and_then(|v| v.as_bool()) == Some(false) {
                values.remove("desktop_alerts");
            }
            if values.get("bell").is_some_and(|v| v == "off") {
                values.remove("bell");
            }
            if values.get("tab_width").and_then(|v| v.as_u64()) == Some(0) {
                values.remove("tab_width");
            }
            if values.get("mini_replay_limit").and_then(|v| v.as_u64())
                == Some(DEFAULT_MINI_REPLAY as u64)
            {
                values.remove("mini_replay_limit");
            }
            if values.get("mini_footer").is_some_and(|v| v == "standard") {
                values.remove("mini_footer");
            }
            if values.get("cursor_shape").is_some_and(|v| v == "default") {
                values.remove("cursor_shape");
            }
            for key in [
                "cursor_blink",
                "wide_emoji",
                "sidebar_tasks_folded",
                "sidebar_servers_folded",
                "image_previews",
                "session_images",
                "copy_on_select",
                "output_rate",
                "turn_tokens",
                "new_chat_launch",
                "fold_prompts",
                "mini_quiet",
                "diff_continuous",
                "review_wrap",
                "f11_leader",
                "leader_pins",
                "alt_arrow_tabs",
                "vertical_tabs",
                "compact_tab_preview",
            ] {
                if values.get(key).and_then(|v| v.as_bool()) == Some(false) {
                    values.remove(key);
                }
            }
            for key in ["colors", "turn_summary"] {
                if values.get(key).is_some_and(|value| value == "auto") {
                    values.remove(key);
                }
            }
        }
        preference_store::replace(
            directory,
            SETTINGS,
            &serde_json::to_vec(&next)?,
            MAX_SETTINGS_BYTES,
        )
    }

    pub(super) fn explicit_turn_summary(self) -> bool {
        self.turn_summary == TurnSummaries::Show
    }

    pub(super) fn show_turn_summary(self) -> bool {
        self.turn_summary == TurnSummaries::Show
            || (self.turn_summary == TurnSummaries::Auto && self.verbosity != Verbosity::Low)
    }

    pub fn value(self, option: Setting) -> String {
        let toggle = |on: bool| if on { "On" } else { "Off" };
        match option {
            Setting::Verbosity => match self.verbosity {
                Verbosity::Low => "Low",
                Verbosity::Medium => "Medium",
                Verbosity::High => "High",
            },
            Setting::Scrollbar => {
                if self.scrollbar {
                    "On"
                } else {
                    "Off"
                }
            }
            Setting::Exploration => {
                if self.separate_exploration {
                    "Off"
                } else {
                    "On"
                }
            }
            Setting::Summaries => match self.summaries {
                Summaries::Auto => "Auto",
                Summaries::Folded => "Folded",
                Summaries::Expanded => "Expanded",
            },
            Setting::Thinking => {
                if self.hide_thinking {
                    "Hidden"
                } else {
                    "Shown"
                }
            }
            Setting::Tools => {
                if self.hide_tool_details {
                    "Hidden"
                } else {
                    "Shown"
                }
            }
            Setting::Markdown => {
                if self.markdown_source {
                    "Source"
                } else {
                    "Rendered"
                }
            }
            Setting::DiffLayout => match self.diff_layout {
                DiffLayout::Unified => "Unified",
                DiffLayout::Auto => "Auto",
                DiffLayout::Split => "Split",
            },
            Setting::DiffTree => toggle(self.diff_tree),
            Setting::DiffChat => toggle(self.diff_chat),
            Setting::DiffSource => match self.diff_source {
                ReviewSource::Session => "Session",
                ReviewSource::Uncommitted => "Worktree",
                ReviewSource::Branch => "Branch",
                ReviewSource::Committed => "Committed",
            },
            Setting::DiffContinuous => toggle(self.diff_continuous),
            Setting::ReviewWrap => toggle(self.review_wrap),
            Setting::Diffs => match self.diff_wrap {
                DiffWrap::Word => "Word",
                DiffWrap::Column => "Column",
                DiffWrap::Off => "Off",
            },
            Setting::OnSend => {
                if self.keep_position {
                    "Keep position"
                } else {
                    "Jump to latest"
                }
            }
            Setting::Animations => toggle(self.animations),
            Setting::Title => toggle(self.terminal_title),
            Setting::DesktopAlerts => toggle(self.desktop_alerts),
            Setting::TerminalStatus => match self.terminal_status {
                TerminalStatus::Activity(false) => "Off",
                TerminalStatus::Activity(true) => "Activity",
                TerminalStatus::Results => "Results",
            },
            Setting::Bell => match self.bell {
                Bell::Off => "Off",
                Bell::Unfocused => "Unfocused",
                Bell::Always => "Always",
            },
            Setting::FileContext => toggle(self.file_context),
            Setting::PasteSummary => toggle(self.paste_summary),
            Setting::MiniReplay => match self.mini_replay_limit {
                0 => "Hidden",
                n => return format!("Recent {n}"),
            },
            Setting::MiniReplies => {
                if self.mini_quiet {
                    "Quiet"
                } else {
                    "Normal"
                }
            }
            Setting::MiniFooter => match self.mini_footer {
                MiniFooter::Standard => "Standard",
                MiniFooter::Compact => "Compact",
                MiniFooter::Detailed => "Detailed",
            },
            Setting::TurnSummary => match self.turn_summary {
                TurnSummaries::Auto => "Auto",
                TurnSummaries::Show => "Show",
                TurnSummaries::Hide => "Hide",
            },
            Setting::Colors => self.colors.label(),
            Setting::ImagePreviews => toggle(self.image_previews),
            Setting::SessionImages => toggle(self.session_images),
            Setting::Sidebar => {
                let visibility = toggle(self.sidebar);
                match (self.sidebar_tasks_folded, self.sidebar_servers_folded) {
                    (true, true) => return format!("{visibility}, both folded"),
                    (true, false) => return format!("{visibility}, tasks folded"),
                    (false, true) => return format!("{visibility}, MCP folded"),
                    (false, false) => visibility,
                }
            }
            Setting::CursorShape => match self.cursor_shape {
                CursorShape::Default => "Default",
                CursorShape::Block => "Block",
                CursorShape::Bar => "Bar",
                CursorShape::Underline => "Underline",
            },
            Setting::CursorBlink => toggle(self.cursor_blink),
            Setting::EmojiWidth => {
                if self.wide_emoji {
                    "Wide"
                } else {
                    "Clustered"
                }
            }
            Setting::TabWidth => match self.tab_width {
                0 => "Auto",
                n if n < TAB_WIDTH_NAMES => return format!("Compact {n}"),
                n => return format!("{n} cols"),
            },
            Setting::TabLayout => {
                if self.vertical_tabs {
                    "Vertical"
                } else {
                    "Horizontal"
                }
            }
            Setting::Hints => toggle(self.prompt_hints),
            Setting::RememberTabs => toggle(self.remember_tabs),
            Setting::CompactTabPreview => toggle(self.compact_tab_preview),
            Setting::Tabs => match self.tab_strip {
                TabStrip::Auto => "Auto",
                TabStrip::Always => "Always",
                TabStrip::Hidden => "Hidden",
            },
            Setting::Mouse => toggle(self.mouse_capture),
            Setting::NewChatLocation => {
                if self.new_chat_launch {
                    "Launch"
                } else {
                    "Current"
                }
            }
            Setting::OutputRate => toggle(self.output_rate),
            Setting::TurnTokens => match self.turn_tokens {
                TurnTokens::Enabled(false) => "Off",
                TurnTokens::Enabled(true) => "Summary",
                TurnTokens::Verbose => "Detailed",
            },
            Setting::FoldPrompts => toggle(self.fold_prompts),
            Setting::CopySelection => {
                if self.copy_on_select {
                    "On release"
                } else {
                    "Manual"
                }
            }
            Setting::Speed => return format!("{:.2} lines", f32::from(self.wheel_quarters) / 4.0),
            Setting::Acceleration => toggle(self.acceleration),
            Setting::Leader => return format!("{} ms", self.leader_ms),
            Setting::ExtraLeader => toggle(self.f11_leader),
            Setting::LeaderDigits => {
                if self.leader_pins {
                    "Pinned chats"
                } else {
                    "Tabs"
                }
            }
            Setting::AltArrows => {
                if self.alt_arrow_tabs {
                    "Tabs"
                } else {
                    "Prompts"
                }
            }
        }
        .to_owned()
    }

    pub fn tabs_visible(self, count: usize) -> bool {
        match self.tab_strip {
            TabStrip::Auto => count > 1,
            TabStrip::Always => count > 0,
            TabStrip::Hidden => false,
        }
    }

    pub fn leader_window(self) -> Duration {
        Duration::from_millis(u64::from(self.leader_ms))
    }

    fn change(&mut self, setting: Setting, reverse: bool) {
        fn cycle<T: Copy + Eq, const N: usize>(current: &mut T, values: [T; N], reverse: bool) {
            let index = values
                .iter()
                .position(|value| value == current)
                .unwrap_or_default();
            *current = values[(index + if reverse { N - 1 } else { 1 }) % N];
        }
        match setting {
            Setting::Verbosity => cycle(
                &mut self.verbosity,
                [Verbosity::Low, Verbosity::Medium, Verbosity::High],
                reverse,
            ),
            Setting::Scrollbar => self.scrollbar = !self.scrollbar,
            Setting::ImagePreviews => self.image_previews = !self.image_previews,
            Setting::SessionImages => self.session_images = !self.session_images,
            Setting::Sidebar => self.sidebar = !self.sidebar,
            Setting::Exploration => self.separate_exploration = !self.separate_exploration,
            Setting::Summaries => cycle(
                &mut self.summaries,
                [Summaries::Auto, Summaries::Folded, Summaries::Expanded],
                reverse,
            ),
            Setting::Thinking => self.hide_thinking = !self.hide_thinking,
            Setting::Tools => self.hide_tool_details = !self.hide_tool_details,
            Setting::Markdown => self.markdown_source = !self.markdown_source,
            Setting::DiffLayout => cycle(
                &mut self.diff_layout,
                [DiffLayout::Unified, DiffLayout::Auto, DiffLayout::Split],
                reverse,
            ),
            Setting::DiffTree => self.diff_tree = !self.diff_tree,
            Setting::DiffChat => self.diff_chat = !self.diff_chat,
            Setting::DiffSource => cycle(
                &mut self.diff_source,
                super::state::diff::Menu::SOURCES,
                reverse,
            ),
            Setting::DiffContinuous => self.diff_continuous = !self.diff_continuous,
            Setting::ReviewWrap => self.review_wrap = !self.review_wrap,
            Setting::Diffs => cycle(
                &mut self.diff_wrap,
                [DiffWrap::Word, DiffWrap::Column, DiffWrap::Off],
                reverse,
            ),
            Setting::OnSend => self.keep_position = !self.keep_position,
            Setting::Animations => self.animations = !self.animations,
            Setting::Title => self.terminal_title = !self.terminal_title,
            Setting::DesktopAlerts => self.desktop_alerts = !self.desktop_alerts,
            Setting::TerminalStatus => cycle(
                &mut self.terminal_status,
                [
                    TerminalStatus::Activity(false),
                    TerminalStatus::Activity(true),
                    TerminalStatus::Results,
                ],
                reverse,
            ),
            Setting::Bell => cycle(
                &mut self.bell,
                [Bell::Off, Bell::Unfocused, Bell::Always],
                reverse,
            ),
            Setting::FileContext => self.file_context = !self.file_context,
            Setting::PasteSummary => self.paste_summary = !self.paste_summary,
            Setting::MiniReplay => {
                // Preserve custom in-range counts between the keyboard presets.
                let limit = self.mini_replay_limit;
                let mut choices = MINI_REPLAY_CHOICES.into_iter();
                self.mini_replay_limit = if reverse {
                    choices.rfind(|&n| n < limit).unwrap_or(MINI_REPLAY_MAX)
                } else {
                    choices.find(|&n| n > limit).unwrap_or(0)
                };
            }
            Setting::MiniReplies => self.mini_quiet = !self.mini_quiet,
            Setting::MiniFooter => cycle(
                &mut self.mini_footer,
                [
                    MiniFooter::Standard,
                    MiniFooter::Compact,
                    MiniFooter::Detailed,
                ],
                reverse,
            ),
            Setting::TurnSummary => cycle(
                &mut self.turn_summary,
                [
                    TurnSummaries::Auto,
                    TurnSummaries::Hide,
                    TurnSummaries::Show,
                ],
                reverse,
            ),
            Setting::Colors => cycle(
                &mut self.colors,
                [
                    ColorMode::Auto,
                    ColorMode::Never,
                    ColorMode::System,
                    ColorMode::Light,
                    ColorMode::Contrast,
                    ColorMode::Always,
                ],
                reverse,
            ),
            Setting::Hints => self.prompt_hints = !self.prompt_hints,
            Setting::Tabs => cycle(
                &mut self.tab_strip,
                [TabStrip::Auto, TabStrip::Always, TabStrip::Hidden],
                reverse,
            ),
            Setting::Mouse => self.mouse_capture = !self.mouse_capture,
            Setting::NewChatLocation => self.new_chat_launch = !self.new_chat_launch,
            Setting::RememberTabs => self.remember_tabs = !self.remember_tabs,
            Setting::OutputRate => self.output_rate = !self.output_rate,
            Setting::TurnTokens => cycle(
                &mut self.turn_tokens,
                [
                    TurnTokens::Enabled(false),
                    TurnTokens::Enabled(true),
                    TurnTokens::Verbose,
                ],
                reverse,
            ),
            Setting::FoldPrompts => self.fold_prompts = !self.fold_prompts,
            Setting::CopySelection => self.copy_on_select = !self.copy_on_select,
            Setting::Speed => {
                self.wheel_quarters = if reverse {
                    self.wheel_quarters.saturating_sub(1).max(1)
                } else {
                    self.wheel_quarters.saturating_add(1).min(40)
                };
            }
            Setting::Acceleration => self.acceleration = !self.acceleration,
            Setting::ExtraLeader => self.f11_leader = !self.f11_leader,
            Setting::LeaderDigits => self.leader_pins = !self.leader_pins,
            Setting::AltArrows => self.alt_arrow_tabs = !self.alt_arrow_tabs,
            Setting::TabLayout => self.vertical_tabs = !self.vertical_tabs,
            Setting::CompactTabPreview => self.compact_tab_preview = !self.compact_tab_preview,
            Setting::TabWidth => {
                self.tab_width = match (self.tab_width, reverse) {
                    (0, true) => TAB_WIDTH_MAX,
                    (0, false) => TAB_WIDTH_MIN,
                    (TAB_WIDTH_MIN, true) | (TAB_WIDTH_MAX, false) => 0,
                    (n, true) => n.saturating_sub(1),
                    (n, false) => n.saturating_add(1),
                };
            }
            Setting::CursorShape => cycle(
                &mut self.cursor_shape,
                [
                    CursorShape::Default,
                    CursorShape::Block,
                    CursorShape::Bar,
                    CursorShape::Underline,
                ],
                reverse,
            ),
            Setting::CursorBlink => self.cursor_blink = !self.cursor_blink,
            Setting::EmojiWidth => self.wide_emoji = !self.wide_emoji,
            Setting::Leader => {
                self.leader_ms = if reverse {
                    self.leader_ms.saturating_sub(250).max(250)
                } else {
                    self.leader_ms.saturating_add(250).min(10_000)
                };
            }
        }
    }

    pub fn summary_folded(self) -> bool {
        self.summaries == Summaries::Folded
            || (self.summaries == Summaries::Auto && self.verbosity == Verbosity::Low)
    }

    pub fn preview_summary(self) -> bool {
        self.summaries == Summaries::Auto && self.verbosity == Verbosity::Medium
    }

    pub fn thought_visible(self) -> bool {
        !self.hide_thinking && self.verbosity != Verbosity::Low
    }
}

/// Wheel input is transient. Neither acceleration nor partial lines carry
/// between chats or through the next keyboard interaction.
#[derive(Debug, Default)]
pub(super) struct Wheel {
    at: Option<Instant>,
    up: bool,
    burst: usize,
    remainder: usize,
}

impl Wheel {
    pub(super) fn lines(&mut self, view: TranscriptDisplay, up: bool, now: Instant) -> usize {
        if self.up != up {
            *self = Self::default();
            self.up = up;
        }
        let recent = self
            .at
            .and_then(|at| now.checked_duration_since(at))
            .is_some_and(|age| age < Duration::from_millis(90));
        self.burst = if view.acceleration && recent {
            (self.burst + 1).min(6)
        } else {
            0
        };
        self.at = Some(now);
        let quarter_lines =
            usize::from(view.wheel_quarters) * (1 + self.burst / 2) + self.remainder;
        self.remainder = quarter_lines % 4;
        quarter_lines / 4
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct ActivityLinks {
    pub workers: Option<ratatui::layout::Rect>,
    pub shells: Option<ratatui::layout::Rect>,
    pub switch: Option<(ratatui::layout::Rect, super::completions::BuiltinCommand)>,
    pub terminal: Option<(ratatui::layout::Rect, super::completions::BuiltinCommand)>,
}

// Pure navigation. The receipt identifies a painted viewport, never the
// transcript text. It is discarded with the frame, including on resize.
#[derive(Debug, Clone)]
pub(super) struct Latest {
    pub(super) screen: ratatui::layout::Size,
    pub(super) hit: ratatui::layout::Rect,
    links: ActivityLinks,
    mode: opencode_core::AgentMode,
    turn: Option<u64>,
    workers: Vec<usize>,
    shells: Option<(uuid::Uuid, usize)>,
    pub(super) pressed: Option<(u16, u16)>,
    owner: super::tabs::Identity,
    epoch: u64,
    view: TranscriptDisplay,
    width: usize,
    rows: usize,
    entry: Option<usize>,
    line: usize,
    offset: usize,
    padding: usize,
    selected: Option<usize>,
    cursor: Option<usize>,
    count: usize,
}

impl Latest {
    fn current(&self, state: &AppState) -> bool {
        let offered = match self.links.switch {
            Some((_, tab)) => state.activity_tab() == Some(tab),
            None => self.links.terminal.is_some() || state.offers_latest(),
        };
        offered
            && self
                .links
                .terminal
                .is_none_or(|(_, owner)| state.terminal_link_owner() == Some(owner))
            && self.mode == state.mode
            && self.turn == state.shell_turn
            && state.active_workers().eq(self.workers.iter().copied())
            && state.visible_shells() == self.shells
            && (self.links.workers.is_none() || state.worker_link())
            && state.view == self.view
            && state.view.mouse_capture
            && state.session_id == Some(self.owner.id)
            && state
                .tabs
                .find(self.owner.id)
                .is_some_and(|tab| tab.identity() == self.owner)
            && state.transcript_epoch == self.epoch
            && state.pending_jump.is_none()
            && state.transcript_width == self.width
            && state.viewport_rows == self.rows
            && state.viewport_entry == self.entry
            && state.viewport_line == self.line
            && state.scroll_back == self.offset
            && state.viewport_padding == self.padding
            && state.selected_tool == self.selected
            && state.navigation_cursor == self.cursor
            && state.transcript.len() == self.count
    }
}

impl AppState {
    pub(super) fn setting_details(&self, setting: Setting) -> Option<String> {
        let (key, action) = match setting {
            Setting::FileContext => return Some(self.file_context_hint()),
            Setting::PasteSummary => (self.fixed_leader_hint("v"), "reveals folded pastes"),
            Setting::SessionImages => (self.session_media_key(), "opens attachments"),
            Setting::ImagePreviews => (self.staged_media_key(), "opens the full preview"),
            _ => return None,
        };
        let key = key?;
        Some(format!("{key} {action}. {}", setting.hint(self.view)))
    }

    pub(super) fn file_context_hint(&self) -> String {
        use super::editor_context::Action;
        let mut hint = Setting::FileContext.hint(self.view).to_owned();
        if let Some(review) = self.editor_context_key(Action::Review) {
            hint.push_str(&format!(" {review} reviews saved lines."));
        }
        if let Some(clear) = self.editor_context_key(Action::Clear) {
            hint.push_str(&format!(" {clear} clears the selection."));
        }
        hint
    }

    pub(super) fn fold_key(&self, default: &'static str) -> std::borrow::Cow<'static, str> {
        let hint = self.key_hint("", default);
        // With several custom leaders only the last label includes the
        // suffix. Keep a single complete chord on the transcript row.
        if let Some((_, chord)) = hint.rsplit_once(" / ") {
            return std::borrow::Cow::Owned(chord.to_owned());
        }
        hint
    }

    pub(super) fn folded_prompt_label(&self, bytes: usize) -> String {
        let separator = if self.ascii_mini() { " - " } else { " · " };
        let key = self.fold_key("Ctrl+X J");
        if key.is_empty() {
            format!("Folded prompt{separator}{bytes} bytes")
        } else {
            format!("Folded prompt{separator}{key} to show{separator}{bytes} bytes")
        }
    }

    pub(super) fn offers_latest(&self) -> bool {
        self.overlay.is_none()
            && self.prompt_available()
            && !self.debug.panel
            && !self.quit_armed
            && !self.leader_pending()
            && !self.selection.active()
            && !self.composer.rejected_setup
            && self.status_location().is_none()
            && self.restored_review().is_none()
            && self
                .session_id
                .is_some_and(|id| self.tabs.find(id).is_some())
    }

    pub(super) fn bind_latest(
        &mut self,
        screen: ratatui::layout::Size,
        hit: ratatui::layout::Rect,
        links: ActivityLinks,
        prior: Option<Box<Latest>>,
    ) {
        if let Some(target) = prior
            .filter(|p| p.screen == screen && p.hit == hit && p.links == links && p.current(self))
        {
            self.latest_pointer = Some(target);
            return;
        }
        let Some(owner) = self.session_id.and_then(|id| self.tabs.find(id)) else {
            return;
        };
        self.latest_pointer = Some(Box::new(Latest {
            screen,
            hit,
            links,
            mode: self.mode,
            turn: self.shell_turn,
            workers: self.active_workers().collect(),
            shells: self.visible_shells(),
            pressed: None,
            owner: owner.identity(),
            epoch: self.transcript_epoch,
            view: self.view,
            width: self.transcript_width,
            rows: self.viewport_rows,
            entry: self.viewport_entry,
            line: self.viewport_line,
            offset: self.scroll_back,
            padding: self.viewport_padding,
            selected: self.selected_tool,
            cursor: self.navigation_cursor,
            count: self.transcript.len(),
        }));
    }

    pub(super) fn status_click(
        &mut self,
        mouse: crossterm::event::MouseEvent,
        pressed: Option<(u16, u16)>,
    ) -> Option<Vec<super::state::Effect>> {
        use crossterm::event::{
            MouseButton::Left,
            MouseEventKind::{Down, Up},
        };
        let point = (mouse.column, mouse.row);
        if !mouse.modifiers.is_empty() || !matches!(mouse.kind, Down(Left) | Up(Left)) {
            return None;
        }
        let pointer = self.latest_pointer.as_ref()?;
        let workers = pointer
            .links
            .workers
            .is_some_and(|r| r.contains(point.into()));
        let shells = pointer
            .links
            .shells
            .is_some_and(|r| r.contains(point.into()));
        let switch = pointer
            .links
            .switch
            .is_some_and(|(rect, _)| rect.contains(point.into()));
        let terminal = pointer
            .links
            .terminal
            .is_some_and(|(rect, _)| rect.contains(point.into()));
        if !(switch || terminal || workers || shells || pointer.hit.contains(point.into()))
            || !pointer.current(self)
        {
            return None;
        }
        let effects = if mouse.kind == Down(Left) {
            self.latest_pointer.as_mut()?.pressed = Some(point);
            Vec::new()
        } else if pressed != Some(point) {
            return None;
        } else if switch {
            self.switch_activity()
        } else if terminal {
            self.select_activity_terminal()
        } else if workers {
            self.request_workers(false)
        } else if shells {
            self.request_jobs(false)
        } else {
            self.selected_tool = None;
            self.follow_latest();
            Vec::new()
        };
        self.tab_pointer.clear();
        self.scrollbar_input = None;
        Some(effects)
    }
}

impl AppState {
    /// Respect an existing scroll anchor. Once already at the bottom,
    /// continue following new replies in either mode.
    pub(super) fn on_submission(&mut self) {
        if self.view.keep_position
            && (!self.follow_latest || (self.selected_tool.is_some() && self.scroll_back != 0))
        {
            self.follow_latest = false;
        } else {
            self.follow_latest();
        }
        self.selected_tool = None;
    }

    pub(super) fn open_view(&mut self) {
        self.reset_interrupt();
        self.overlay = Overlay::Transcript { selected: 0 };
    }

    pub(super) fn change_view(&mut self, option: Setting, reverse: bool) {
        self.view.change(option, reverse);
        self.view_changed(option);
    }

    fn view_changed(&mut self, option: Setting) {
        self.close_activity();
        if option == Setting::FoldPrompts {
            self.clear_prompt_folds();
        }
        if option == Setting::OutputRate {
            self.usage.clear_rate();
        }
        if matches!(option, Setting::Verbosity | Setting::Summaries) {
            self.folded_summaries.clear();
        }
        if matches!(
            option,
            Setting::Verbosity
                | Setting::Scrollbar
                | Setting::ImagePreviews
                | Setting::SessionImages
                | Setting::Sidebar
                | Setting::Tabs
                | Setting::TabLayout
                | Setting::TabWidth
                | Setting::Exploration
                | Setting::Summaries
                | Setting::TurnSummary
                | Setting::TurnTokens
                | Setting::FoldPrompts
                | Setting::Thinking
                | Setting::Tools
                | Setting::Markdown
                | Setting::Diffs
        ) {
            self.reanchor_view();
        }
    }

    pub(super) fn summary_folded(&self, index: usize) -> bool {
        self.folded_summaries
            .get(&index)
            .copied()
            .unwrap_or_else(|| self.view.summary_folded())
    }

    pub(super) fn summary_preview(&self, index: usize) -> bool {
        self.view.preview_summary() && !self.folded_summaries.contains_key(&index)
    }

    pub(super) fn toggle_summary(&mut self) {
        let summary = |entry: &TranscriptEntry| matches!(entry, TranscriptEntry::Compaction { .. });
        let target = self
            .navigation_cursor
            .or(self.viewport_entry)
            .filter(|index| self.transcript.get(*index).is_some_and(summary))
            .or_else(|| self.transcript.iter().rposition(summary));
        if let Some(index) = target {
            let fold = !self.summary_preview(index) && !self.summary_folded(index);
            self.set_summary_folded(index, fold);
        } else {
            self.push_notice(
                super::state::NoticeKind::Info,
                "This chat has no compaction summary.",
            );
        }
    }

    pub(super) fn reanchor_view(&mut self) {
        if !self.follow_latest {
            self.pending_jump = self.navigation_cursor.or(self.viewport_entry);
        }
    }

    pub(super) fn set_summary_folded(&mut self, index: usize, fold: bool) {
        self.folded_summaries.insert(index, fold);
        self.jump_to_entry(index);
    }

    // A compact edit is an initial display choice, never a reason to
    // collapse something the user has already selected or opened.
    pub(super) fn group_live_edits(&self) -> bool {
        self.view.verbosity == Verbosity::Low
            && !self.mode.is_read_only()
            && self.busy
            && !self.cancelling
            && self.selected_tool.is_none()
            && self.pending_permission.is_none()
            && self.pending_secret.is_none()
            && self.pending_question.is_none()
    }

    /// Only the last live tool can share the preceding thought's line.
    /// Keep the ordinary tool header so the reader can select it or
    /// expand it even as the running clock advances.
    pub(super) fn join_live_shell(&self, thought: usize, ordinal: usize) -> bool {
        self.view.verbosity == Verbosity::Low
            && self.busy
            && !self.cancelling
            && !self.quiet_mini()
            && self.pending_permission.is_none()
            && self.pending_secret.is_none()
            && self.pending_question.is_none()
            && self.selected_tool != Some(ordinal)
            && self.transcript.len().checked_sub(2) == Some(thought)
            && matches!(&self.transcript[thought..],
                [TranscriptEntry::Reasoning{message_id,..}, TranscriptEntry::Tool(card)]
                    if card.status == ToolStatus::Running
                    && card.name == "bash" && !card.expanded && !card.is_error
                    && card.started_at.is_some() && card.message_id == Some(*message_id))
    }

    /// Group only completed entries. Failures, user questions, running
    /// tools and individually expanded or selected cards stay inspectable.
    pub(super) fn activity_group(&self, start: usize, first_tool: usize) -> Option<Activity> {
        let low = self.view.verbosity == Verbosity::Low;
        if self.view.verbosity == Verbosity::High || (!low && self.view.separate_exploration) {
            return None;
        }
        let mut counts = [0usize; 6];
        let mut cards = 0;
        let mut end = start;
        for entry in &self.transcript[start..] {
            let category = match entry {
                TranscriptEntry::Reasoning { message_id, .. } if low => {
                    if self.join_live_shell(end, first_tool + cards)
                        || self.busy
                            && self.stream_reasoning == Some(*message_id)
                            && end + 1 == self.transcript.len()
                    {
                        break;
                    }
                    2
                }
                TranscriptEntry::Tool(card)
                    if card.status == ToolStatus::Completed
                        && !self.active_worker_at(end)
                        && !card.is_error
                        && !card.expanded
                        && self.selected_tool != Some(first_tool + cards) =>
                {
                    let category = match card.name.as_str() {
                        "bash" => 0,
                        "edit" | "write" | "apply_patch" => 1,
                        "read" | "list" => 3,
                        "glob" | "grep" | "websearch" | "webfetch" => 4,
                        "question" | "request_secret" => break,
                        _ => 5,
                    };
                    let exploration = matches!(category, 3 | 4);
                    if !low && !exploration {
                        break;
                    }
                    cards += 1;
                    category
                }
                _ => break,
            };
            counts[category] += 1;
            end += 1;
        }
        if end == start || (!low && cards < 2) {
            return None;
        }
        let labels = ["command", "edit", "thought", "read", "search", "tool"];
        let summary = labels
            .into_iter()
            .zip(counts)
            .filter(|(_, count)| *count > 0)
            .map(|(label, count)| {
                let suffix = if count == 1 {
                    ""
                } else if label == "search" {
                    "es"
                } else {
                    "s"
                };
                format!("{count} {label}{suffix}")
            })
            .collect::<Vec<_>>()
            .join(" · ");
        Some(Activity {
            end,
            cards,
            summary,
            low,
        })
    }
}

pub(super) struct Activity {
    pub end: usize,
    pub cards: usize,
    pub summary: String,
    pub low: bool,
}

#[cfg(test)]
mod preferences;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::render::draw_interactive;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};
    use std::time::Instant;

    #[test]
    fn stream_growth_does_not_move_a_reader_in_wrapped_history() {
        let mut state = AppState::new(".");
        state.transcript.push(TranscriptEntry::User {
            text: "first".into(),
        });
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: uuid::Uuid::new_v4(),
            text: "wrapped answer ".repeat(140),
        });
        state.transcript.push(TranscriptEntry::User {
            text: "next".into(),
        });
        let mut terminal = Terminal::new(TestBackend::new(48, 16)).unwrap();
        let mut draw = |state: &mut AppState| {
            terminal
                .draw(|frame| draw_interactive(frame, state))
                .unwrap();
        };
        draw(&mut state);
        state.scroll_up(10);
        draw(&mut state);
        assert_eq!(state.viewport_entry, Some(1));
        let first_line = state.viewport_line;
        assert!(first_line > 0);
        state.transcript.push(TranscriptEntry::Assistant {
            message_id: uuid::Uuid::new_v4(),
            text: "streaming new content ".repeat(110),
        });
        draw(&mut state);
        assert_eq!(state.viewport_entry, Some(1));
        assert_eq!(state.viewport_line, first_line);
        state.adjacent_message(true, false);
        draw(&mut state);
        assert_eq!(state.viewport_entry, Some(2));
        assert_eq!(state.viewport_line, 0);
    }

    #[test]
    fn summary_shortcut_and_search_disclosure_are_transient_and_survive_scrolling() {
        let mut state = AppState::new(".");
        for summary in ["first", "second"] {
            state.transcript.push(TranscriptEntry::Compaction {
                summary: summary.into(),
            });
        }
        let initial = state.view;
        let toggle = |state: &mut AppState| {
            let now = Instant::now();
            for (ch, modifier) in [('x', KeyModifiers::CONTROL), ('c', KeyModifiers::NONE)] {
                assert!(state
                    .handle_key(KeyEvent::new(KeyCode::Char(ch), modifier), now)
                    .is_empty());
            }
        };
        state.open_navigation(false, "first");
        state.accept_overlay_selection();
        assert!(!state.summary_preview(0) && !state.summary_folded(0));
        state.scroll_up(1);
        assert!(!state.summary_preview(0) && !state.summary_folded(0));
        toggle(&mut state);
        assert_eq!(state.navigation_cursor, Some(1));
        assert!(!state.summary_folded(1));
        toggle(&mut state);
        assert!(state.summary_folded(1) && !state.summary_folded(0));
        assert_eq!(state.view, initial);
        state.change_view(Setting::Verbosity, false);
        assert!(state.folded_summaries.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn preferences_never_load_or_replace_a_symlink() {
        let directory = tempfile::tempdir().unwrap();
        let link = directory.path().join(SETTINGS);
        let target = directory.path().join("target");
        let original = r#"{"scrollbar":true}"#;
        std::fs::write(&target, original).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let view = TranscriptDisplay::load(directory.path());
        assert_eq!(view, TranscriptDisplay::default());
        assert!(view.save(directory.path(), None).is_err());
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(target).unwrap(), original);
    }
}
