//! The command palette opens local pickers without borrowing the composer.
//! Actions that can launch a process, charge for a turn or change files are
//! prepared as visible slash commands or a dedicated confirmation screen.
use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use opencode_integrations::config::validate_command_name_format;
use opencode_storage::review::ReviewSource;
use ratatui::{style::Style, text::Span};
use uuid::Uuid;

use super::{
    completions::{fuzzy_match, BuiltinCommand as Builtin, SlashCommandKind},
    display::Setting,
    input::{PromptGuard, TranscriptMotion},
    keymap::Action as Edit,
    queue::QueueAction,
    state::{
        AppState, CompactionIntent, CompactionTarget, Effect, NoticeKind, Overlay, RelativeSession,
        TabAction,
    },
    terminal_commands::{Control, Request as TerminalRequest},
    theme::colors::ModeAction,
    tool_output::TranscriptCommand,
    workspace::WorkspaceList,
};

const QUERY_LIMIT: usize = 128;
pub(super) const RESULT_LIMIT: usize = 256;
pub(super) const INVALID: &str = "Use one line of up to 128 characters.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Native(Builtin),
    RenameActive,
    CompactActive,
    CycleVariant,
    Terminal(Control),
    GitDiff(ReviewSource),
    LastDiff,
    Custom(usize),
    Setting(usize),
    Themes,
    ThemeMode(ModeAction),
    Editor(super::editor_context::Action, Uuid),
    Debug(&'static str),
    Locate(Uuid),
    OpenChats,
    UsageHistory,
    Overview,
    McpPrompts,
    UndoTurn,
    RedoTurn(Option<Uuid>),
    Stash,
    ClearPrompt,
    PromptMedia { epoch: u64, batch: Uuid },
    StashPrompt,
    RestorePrompt,
    PromptHistory(PromptHistory),
    Output,
    Transcript(TranscriptCommand),
    Motion(TranscriptMotion),
    Previous,
    Next,
    PreviousMessage,
    NextMessage,
    LastPrompt,
    Unread,
    Reopen,
    History(bool),
    Closed,
}

impl Action {
    fn navigation_binding(self) -> Option<Edit> {
        Some(match self {
            Self::Previous => Edit::PreviousPrompt,
            Self::Next => Edit::NextPrompt,
            Self::PreviousMessage => Edit::PreviousMessage,
            Self::NextMessage => Edit::NextMessage,
            Self::LastPrompt => Edit::LastPrompt,
            Self::Motion(motion) => match motion {
                TranscriptMotion::First => Edit::First,
                TranscriptMotion::Latest => Edit::Latest,
                TranscriptMotion::PageUp => Edit::PageUp,
                TranscriptMotion::PageDown => Edit::PageDown,
                TranscriptMotion::HalfPageUp => Edit::HalfPageUp,
                TranscriptMotion::HalfPageDown => Edit::HalfPageDown,
                TranscriptMotion::LineUp => Edit::LineUp,
                TranscriptMotion::LineDown => Edit::LineDown,
            },
            _ => return None,
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Row {
    action: Action,
    pub(super) title: String,
    pub(super) group: &'static str,
    pub(super) key: &'static str,
    pub(super) command: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PromptHistory {
    Previous,
    Next,
    Draft,
}

impl PromptHistory {
    fn title(self) -> &'static str {
        match self {
            Self::Previous => "Previous prompt history",
            Self::Next => "Next prompt history",
            Self::Draft => "Return to draft",
        }
    }

    fn available(self, state: &AppState) -> bool {
        state.worker_parent.is_none()
            && match self {
                Self::Previous => state.composer.has_prompt_history(),
                Self::Next | Self::Draft => state.composer.recalling_prompt(),
            }
    }
}

impl Row {
    pub(super) fn prompt_history(&self) -> Option<PromptHistory> {
        let Action::PromptHistory(step) = self.action else {
            return None;
        };
        (self.title == step.title()).then_some(step)
    }

    pub(super) fn fitting_title(&self, width: usize) -> &str {
        if let Action::Setting(index) = self.action {
            if let Some(setting) = Setting::ALL.get(index) {
                return setting.fitting_label(&self.title, width);
            }
        }
        &self.title
    }

    pub(super) fn transcript_command(&self) -> Option<TranscriptCommand> {
        match self.action {
            Action::Transcript(command) => Some(command),
            _ => None,
        }
    }

    fn new(action: Action, title: &str, group: &'static str, key: &'static str) -> Self {
        Self {
            action,
            title: title.to_owned(),
            group,
            key,
            command: String::new(),
        }
    }

    fn usage() -> Self {
        Self::new(
            Action::UsageHistory,
            "Inspect usage by reply",
            "Session",
            "/usage history",
        )
    }

    fn compact_active() -> Self {
        Self::new(
            Action::CompactActive,
            "Compact this chat",
            "Session",
            "session.compact",
        )
    }

    fn rename_active() -> Self {
        Self::new(
            Action::RenameActive,
            "Rename this chat",
            "Session",
            "/rename",
        )
    }

    fn native(command: Builtin) -> Self {
        use Builtin::*;
        let (title, group, key) = match command {
            Sessions => ("Switch session", "Session", "Ctrl+L"),
            Clear => ("New chat", "Session", "Ctrl+N"),
            Tabs => ("Browse open tabs", "Session", "Ctrl+X T"),
            Timeline => ("Jump to a prompt", "Session", ""),
            Find => ("Find messages", "Session", "Ctrl+F"),
            Rename => ("Prepare /rename title", "Session", ""),
            Parent => ("Go to parent chat", "Session", "Ctrl+X ↑"),
            Child => ("Inspect a worker", "Session", "Ctrl+X ↓"),
            Fork => ("Fork conversation", "Session", "Ctrl+X B"),
            Open => ("Open a project", "Workspace", "Ctrl+X P"),
            Worktrees => ("Browse Git worktrees", "Workspace", "Ctrl+X W"),
            Mcps => ("Manage MCP servers", "Assistant", ""),
            Connect => ("Connect a provider", "Assistant", ""),
            Secret => ("Save a shell secret", "Workspace", ""),
            Move => ("Move current chat", "Workspace", ""),
            Cd => ("Change working directory", "Workspace", ""),
            Reload => ("Reload workspace", "Workspace", "Ctrl+X R"),
            Undo => ("Undo file changes", "Workspace", "Ctrl+U"),
            Redo => ("Redo file changes", "Workspace", ""),
            Diagnostics => ("Inspect diagnostics", "Workspace", "Ctrl+X L"),
            Model => ("Choose a model", "Assistant", "Ctrl+X M"),
            Agent => ("Choose an agent", "Assistant", ""),
            Variants => ("Choose reasoning effort", "Assistant", ""),
            Plan => ("Switch to Plan", "Assistant", ""),
            Build => ("Switch to Build", "Assistant", ""),
            Compact => ("Compact conversation", "Assistant", ""),
            Queue => ("Review queued prompts", "Prompt", "Ctrl+X Q"),
            Skills => ("Insert a skill", "Prompt", "F5"),
            Attach => ("Attach an image, PDF, audio or video", "Prompt", ""),
            Context => ("Preview workspace file or folder", "Prompt", ""),
            Reference => ("Browse named local references", "Prompt", ""),
            Init => ("Draft AGENTS.md instructions", "Prompt", ""),
            Review => ("Draft a Git review", "Prompt", ""),
            PasteImage => ("Paste image from clipboard", "Prompt", "Ctrl+X Y"),
            Detach => ("Remove an attachment", "Prompt", ""),
            Media => ("Browse attachments", "Prompt", "Ctrl+X I"),
            Jobs => ("Inspect background shell jobs", "Session", ""),
            Terminal => ("Toggle interactive terminal", "Workspace", "Ctrl+X ;"),
            Workers => ("Browse worker activity", "Session", ""),
            Diff => ("Review live file changes and saved edits", "Session", ""),
            Todos => ("Review session tasks", "Session", ""),
            Handoffs => ("Manage terminal chat handoffs", "System", ""),
            Update => ("Check for a signed CLI update", "System", ""),
            Approvals => ("Review saved project approvals", "System", ""),
            Aside => ("Ask a side question or open a saved one", "Session", ""),
            Goal => ("Manage goal", "Session", ""),
            Editor => ("Edit in external editor", "Prompt", "Ctrl+X E"),
            Fast => ("Review one Fast turn · est. 2×", "Prompt", "Ctrl+X F"),
            Copy => ("Copy reply or chat", "Session", ""),
            Export => ("Export visible transcript", "Session", "Ctrl+X X"),
            Status => ("Show usage and status", "Session", ""),
            Lineage => ("Fork source and direct copies", "Session", ""),
            Stats => ("Workspace usage statistics", "Workspace", ""),
            Highlights => ("What's new in this version", "System", ""),
            Debug => ("View debug info", "System", ""),
            View => ("Display and input settings", "System", "F3"),
            Help => ("Keyboard shortcuts, help and docs", "System", "F1"),
            Exit => ("Exit TruongCode", "System", "Esc ×2"),
        };
        let mut row = Self::new(Action::Native(command), title, group, key);
        row.command = command.name().to_owned();
        row
    }

    pub(super) fn pointer_chooser(&self) -> bool {
        use Builtin::*;
        matches!(self.action, Action::Native(command @ (Sessions | Model | Agent | View | Help))
            if self == &Self::native(command) && !self.prepare())
    }

    pub(super) fn prepare(&self) -> bool {
        use Builtin::*;
        matches!(
            self.action,
            Action::Custom(_)
                | Action::Native(
                    Undo | Redo
                        | Init
                        | Review
                        | Rename
                        | Plan
                        | Build
                        | Attach
                        | Context
                        | Reference
                        | PasteImage
                        | Detach
                        | Cd
                        | Reload
                        | Copy
                        | Fork
                        | Compact
                        | Editor
                        | Exit
                )
        )
    }

    // Use one source for search and displayed shortcuts. Settings rows
    // share the settings opener as a hint, not a searchable row ID.
    fn binding_id(&self) -> Option<&'static str> {
        let binding = match self.action {
            Action::RenameActive => Edit::RenameActive,
            Action::CompactActive => Edit::CompactActive,
            Action::Transcript(TranscriptCommand::Summary) => Edit::ToggleSummary,
            Action::Native(Builtin::Workers) => Edit::WorkerList,
            Action::Native(Builtin::Status) => Edit::Status,
            Action::Native(Builtin::Cd) => Edit::ChangeDirectory,
            Action::UsageHistory => Edit::UsageHistory,
            Action::Native(Builtin::Stats) => Edit::Stats,
            Action::Native(Builtin::Media) => Edit::Media,
            Action::Native(Builtin::Editor) => Edit::PromptEditor,
            Action::Native(Builtin::Copy) => match self.command.as_str() {
                "copy id" => Edit::CopyId,
                "copy chat" => Edit::CopyChat,
                _ => Edit::CopyReply,
            },
            Action::Editor(super::editor_context::Action::Clear, _) => Edit::ClearEditorContext,
            Action::PromptMedia { .. } => Edit::PromptMedia,
            Action::Native(Builtin::Export) => Edit::Export,
            Action::Native(Builtin::Move) => Edit::Move,
            Action::Native(Builtin::Open) => Edit::Open,
            Action::Native(Builtin::Worktrees) => Edit::Worktrees,
            Action::Native(Builtin::Timeline) => Edit::Timeline,
            Action::Native(Builtin::Find) => Edit::Find,
            Action::Native(Builtin::Diff) => Edit::Diff,
            Action::Native(Builtin::Aside) => Edit::Aside,
            Action::Native(Builtin::Queue) => Edit::Queue,
            Action::UndoTurn => Edit::UndoTurn,
            Action::RedoTurn(_) => Edit::RedoTurn,
            Action::Native(Builtin::Model) => Edit::Models,
            Action::Native(Builtin::Agent) => Edit::Agents,
            Action::Native(Builtin::Variants) => Edit::Variants,
            Action::CycleVariant => Edit::Variant,
            Action::Native(Builtin::Skills) => Edit::Skills,
            Action::Native(Builtin::Mcps) => Edit::Mcp,
            Action::Native(Builtin::Connect) => Edit::Connect,
            Action::Native(Builtin::Diagnostics) => Edit::Diagnostics,
            Action::Native(Builtin::Jobs) => Edit::Jobs,
            Action::Native(Builtin::Terminal) => Edit::Terminal,
            Action::Terminal(control) => return Some(control.id()),
            Action::Native(Builtin::Todos) => Edit::Todos,
            Action::Overview => Edit::Overview,
            Action::Native(Builtin::Highlights) => Edit::Highlights,
            Action::Native(Builtin::Lineage) => Edit::Lineage,
            Action::Native(Builtin::Sessions) => Edit::Sessions,
            Action::Native(Builtin::Clear) => Edit::New,
            Action::Native(Builtin::Tabs) => Edit::Tabs,
            Action::Native(Builtin::View) => Edit::Settings,
            Action::Native(Builtin::Reload) => Edit::Reload,
            Action::Native(Builtin::Parent) => Edit::Parent,
            Action::Native(Builtin::Child) => Edit::Child,
            Action::Native(Builtin::Fork) => Edit::Fork,
            Action::History(false) => Edit::HistoryBack,
            Action::History(true) => Edit::HistoryForward,
            Action::Stash => Edit::StashList,
            Action::ClearPrompt => Edit::ClearPrompt,
            Action::StashPrompt => Edit::StashPrompt,
            Action::PromptHistory(PromptHistory::Previous) => Edit::HistoryPrevious,
            Action::PromptHistory(PromptHistory::Next) => Edit::HistoryNext,
            Action::RestorePrompt => Edit::RestorePrompt,
            Action::Unread => Edit::UnreadNext,
            Action::Reopen => Edit::ReopenTab,
            Action::Native(Builtin::Debug) | Action::Debug("") => Edit::Debug,
            Action::Debug("panel") => Edit::DebugPanel,
            Action::Debug("console") => Edit::Console,
            Action::Themes => Edit::Themes,
            Action::ThemeMode(ModeAction::Switch) => Edit::ThemeMode,
            Action::ThemeMode(ModeAction::Lock) => Edit::ThemeLock,
            other => other.navigation_binding()?,
        };
        Some(binding.id())
    }

    pub(super) fn shortcut_hint(&self, state: &AppState) -> std::borrow::Cow<'static, str> {
        if let Some(command) = self.transcript_command() {
            if command == TranscriptCommand::Summary {
                let custom = state.key_hint(Edit::ToggleSummary.id(), "");
                if !custom.is_empty() {
                    return custom;
                }
            }
            return state.fold_key(self.key);
        }
        match self.action {
            Action::Native(Builtin::PasteImage) => {
                return std::borrow::Cow::Owned(state.fixed_leader_hint("y").unwrap_or_default());
            }
            Action::Native(Builtin::Media) => {
                return std::borrow::Cow::Owned(state.session_media_key().unwrap_or_default());
            }
            Action::PromptMedia { .. } => {
                return std::borrow::Cow::Owned(state.draft_media_key().unwrap_or_default());
            }
            Action::PromptHistory(PromptHistory::Previous) => {
                return std::borrow::Cow::Owned(state.previous_prompt_key().unwrap_or_default());
            }
            Action::PromptHistory(PromptHistory::Next) => {
                return std::borrow::Cow::Owned(state.next_prompt_key().unwrap_or_default());
            }
            _ => {}
        }
        let id = if matches!(self.action, Action::Setting(_)) {
            Edit::Settings.id()
        } else {
            self.binding_id().unwrap_or_default()
        };
        if matches!(self.action, Action::Previous | Action::Next) {
            let forward = self.action == Action::Next;
            let arrow = if forward { KeyCode::Down } else { KeyCode::Up };
            let mut view = state.view;
            // As with tab navigation, show the fixed bracket fallback if a
            // custom mapping has claimed the prompt's Alt+arrow shortcut.
            view.alt_arrow_tabs |= !state
                .keymap
                .unassigned(KeyEvent::new(arrow, KeyModifiers::ALT));
            let fallback = view.prompt_hint(forward);
            let hint = state.key_hint(id, fallback);
            return if hint.is_empty() {
                std::borrow::Cow::Borrowed(fallback)
            } else {
                hint
            };
        }
        let hint = state.key_hint(id, self.key);
        // Keep fixed shortcuts and slash commands discoverable when
        // their optional extra shortcut is disabled or unreachable.
        if hint.is_empty()
            && matches!(
                self.action,
                Action::UndoTurn
                    | Action::RedoTurn(_)
                    | Action::RenameActive
                    | Action::CompactActive
                    | Action::Motion(
                        TranscriptMotion::HalfPageUp
                            | TranscriptMotion::HalfPageDown
                            | TranscriptMotion::LineUp
                            | TranscriptMotion::LineDown
                    )
            )
        {
            return std::borrow::Cow::Borrowed(self.key);
        }
        hint
    }

    fn score(&self, query: &str, canonical: &str, state: &AppState) -> Option<i64> {
        use Builtin::*;
        if query.is_empty() {
            return match self.action {
                Action::Native(Sessions) => Some(100),
                Action::Native(Clear) => Some(90),
                Action::Native(Model) => Some(80),
                Action::Native(Find) => Some(70),
                Action::Native(View) => Some(60),
                Action::Setting(_) => None,
                _ => Some(0),
            };
        }
        // Only complete native IDs receive this priority. A project alias
        // must not redirect an explicit system action. Filtering is inert.
        if self.action == Action::Themes && state.theme_alias(query) {
            return Some(10_100);
        }
        let binding = self.binding_id();
        let legacy_history = match self.action {
            Action::PromptHistory(PromptHistory::Previous) => Some("prompt_history_previous"),
            Action::PromptHistory(PromptHistory::Next) => Some("prompt_history_next"),
            _ => None,
        };
        if binding == Some(query) || legacy_history == Some(query) {
            return Some(10_100);
        }
        if (query.starts_with("prompt.") || query.starts_with("prompt_"))
            && binding
                .zip(legacy_history)
                .is_some_and(|(id, legacy)| id.starts_with(query) || legacy.starts_with(query))
        {
            return Some(8_000);
        }
        if !self.command.is_empty() && self.command.eq_ignore_ascii_case(canonical) {
            return Some(10_000);
        }
        let query = if matches!(self.action, Action::Setting(_)) {
            query.strip_prefix("toggle ").unwrap_or(query)
        } else {
            query
        };
        if let Action::Setting(index) = self.action {
            let query = query.strip_prefix("settings ").unwrap_or(query);
            if let Some(score) = Setting::ALL.get(index).and_then(|entry| {
                let details = state.setting_details(*entry);
                entry.navigation_score(query, &self.title, details.as_deref())
            }) {
                return Some(score);
            }
        }
        // Let "switch" discover the two assistant pickers behind the existing
        // Plan, Build and session commands. A second word narrows the choice.
        if let Action::Native(target @ (Model | Agent)) = self.action {
            let mut words = query.split_whitespace();
            if words.next() == Some("switch") {
                let name = target.name();
                match (words.next(), words.next()) {
                    (None, None) => return Some(4_999),
                    (Some(word), None) if word == name => return Some(9_000),
                    (Some(word), None) if name.starts_with(word) => return Some(8_000),
                    _ => {}
                }
            }
        }
        if query.starts_with("session.")
            && self
                .action
                .navigation_binding()
                .is_some_and(|action| action.matches_search_id(query))
        {
            return Some(9_000);
        }
        // Palette search terms are not slash commands.
        let aliases: &[&str] = match self.action {
            Action::Motion(TranscriptMotion::Latest) => &["last message"],
            Action::Previous => &["previous user message"],
            Action::Next => &["next user message"],
            Action::LastPrompt => &["last prompt", "jump to last prompt"],
            Action::Native(Stats) => &["stats.open"],
            Action::Transcript(TranscriptCommand::CollapseGroup) => &["session.group.collapse"],
            Action::Native(Workers) => &["view subagents"],
            Action::Native(Copy) if self.command == "copy chat" => &["session_copy", "copy chat"],
            Action::Native(Copy) if self.command == "copy" => &[
                "messages_copy",
                "copy last assistant message",
                "copy message",
            ],
            Action::Native(Find) => &["find in session", "search messages"],
            Action::Native(Timeline) => &["session timeline"],
            Action::CompactActive => &["compact session", "compact with draft"],
            Action::Native(View) => &["opencode.settings"],
            Action::ThemeMode(ModeAction::Switch) => &[
                "theme switch mode",
                "toggle light dark",
                "theme_switch_mode",
            ],
            Action::ThemeMode(ModeAction::Lock) => &["theme mode lock", "theme_mode_lock"],
            Action::Themes => &[
                "theme list",
                "list available themes",
                "themes",
                "theme",
                "terminal theme",
                "theme_list",
            ],
            Action::Native(Reload) => &["config.reload"],
            Action::Native(Help) => &["help.show"],
            Action::PromptHistory(PromptHistory::Draft) => {
                &["return to draft", "leave prompt history"]
            }
            Action::PromptHistory(PromptHistory::Previous) => &["recall previous prompt"],
            Action::PromptHistory(PromptHistory::Next) => &["recall next prompt"],
            Action::ClearPrompt => &["prompt.clear", "input_clear", "clear input"],
            Action::Editor(super::editor_context::Action::Clear, _) => {
                &["prompt_editor_context_clear", "remove editor context"]
            }
            Action::CycleVariant => &["variant cycle", "cycle variant", "variant.cycle"],
            _ => &[],
        };
        if aliases.contains(&query) {
            return Some(9_000);
        }
        if query.contains(' ') && aliases.iter().any(|name| name.starts_with(query)) {
            return Some(8_000);
        }
        if matches!(
            (self.action, query),
            (
                Action::StashPrompt,
                "prompt.stash" | "prompt_stash" | "stash save"
            ) | (
                Action::RestorePrompt,
                "prompt.stash.pop" | "prompt_stash_pop" | "stash pop"
            ) | (
                Action::Stash,
                "prompt.stash.list" | "prompt_stash_list" | "stash list"
            )
        ) {
            return Some(9_000);
        }
        let title = self.title.to_lowercase();
        if title == query {
            return Some(9_000);
        }
        if title.starts_with(query) || self.command.starts_with(query) {
            return Some(8_000);
        }
        let search = format!(
            "{} {title} {} {}",
            self.command,
            self.group,
            self.shortcut_hint(state)
        )
        .to_lowercase();
        if query.split_whitespace().all(|term| search.contains(term)) {
            return Some(5_000);
        }
        fuzzy_match(query, &title)
            .or_else(|| fuzzy_match(query, &self.command))
            .map(|m| m.score.min(4_999))
    }

    pub(super) fn blocked(&self, state: &AppState) -> Option<&'static str> {
        self.blocked_for(state, AppState::compaction_target_current)
    }

    // A palette row must still refer to the snapshot taken on open. Direct
    // keys take their first snapshot now. Both paths require a new review.
    fn blocked_for(
        &self,
        state: &AppState,
        compact_current: fn(&AppState) -> bool,
    ) -> Option<&'static str> {
        use Builtin::*;
        if let Action::ThemeMode(action) = self.action {
            if action.label(state) != self.title {
                return Some("Theme changed. Reopen the palette.");
            }
            if let Some(reason) = action.blocked(state) {
                return Some(reason);
            }
        }
        if let Action::Editor(_, id) = self.action {
            if state
                .current_editor()
                .is_none_or(|selection| selection.id != id)
            {
                return Some("Editor selection changed. Reopen the palette.");
            }
        }
        if !state.prompt_available() {
            return Some("Finish the pending decision first.");
        }
        if let Action::PromptMedia { epoch, batch } = self.action {
            if !state.has_files()
                || state.transcript_epoch != epoch
                || state.pending_files.batch_id() != batch
            {
                return Some("Draft attachments changed. Reopen the palette.");
            }
        }
        if self.action == Action::Output && !state.can_inspect_output() {
            return Some("Select a visible, completed tool first.");
        }
        if let Some(command) = self.transcript_command() {
            if !state.offers_transcript_command(command) {
                return Some(match command {
                    TranscriptCommand::Summary => "Reopen the palette from the visible summary.",
                    TranscriptCommand::OpenGroup | TranscriptCommand::CollapseGroup => {
                        "Reopen the palette from the visible group."
                    }
                });
            }
        }
        if self.action == Action::Native(Update) && !state.allow_approvals() {
            return Some(super::app::update::IDLE);
        }
        if matches!(self.action, Action::Native(Terminal) | Action::Terminal(_))
            && !state.terminal_available()
        {
            return Some(super::terminal_commands::IDLE);
        }
        if self.action == Action::Native(Approvals) && !state.allow_approvals() {
            return Some(super::app::approvals::IDLE);
        }
        if self.action == Action::Native(Goal) && !state.goal_available() {
            return Some(super::goal::IDLE);
        }
        let tab_switch = matches!(
            self.action,
            Action::History(_)
                | Action::Closed
                | Action::Reopen
                | Action::Unread
                | Action::Native(Tabs)
        );
        if state.busy
            && !(tab_switch && state.tab_switch_ready())
            && self.action.navigation_binding().is_none()
            && !matches!(
                self.action,
                Action::Setting(_)
                    | Action::Themes
                    | Action::ThemeMode(_)
                    | Action::Debug(_)
                    | Action::Overview
                    | Action::UsageHistory
                    | Action::PromptHistory(_)
                    | Action::Native(
                        Help | Find
                            | Timeline
                            | View
                            | Diagnostics
                            | Todos
                            | Aside
                            | Goal
                            | Queue
                            | Workers
                            | Diff
                            | Jobs
                            | Status
                            | Stats
                            | Highlights
                            | Debug
                    )
            )
        {
            return Some("Wait for the active turn to finish.");
        }
        if state.worker_parent.is_some()
            && self.action.navigation_binding().is_none()
            && !matches!(
                self.action,
                Action::Setting(_)
                    | Action::Themes
                    | Action::ThemeMode(_)
                    | Action::Debug(_)
                    | Action::Unread
                    | Action::Reopen
                    | Action::Closed
                    | Action::History(_)
                    | Action::Locate(_)
                    | Action::Native(
                        Sessions
                            | Clear
                            | Tabs
                            | Help
                            | Find
                            | Timeline
                            | View
                            | Diagnostics
                            | Todos
                            | Media
                            | Parent
                            | Child
                            | Status
                            | Stats
                            | Highlights
                            | Debug
                    )
            )
        {
            return Some("Available in a primary chat.");
        }
        // Derived actions share their native command's ownership. A
        // custom command can shadow that name while the palette is open.
        let owner = match self.action {
            Action::RenameActive => Action::Native(Rename),
            Action::UsageHistory => Action::Native(Status),
            Action::CompactActive => {
                if state.composer.has_recall_draft() {
                    return Some("Return to your draft before compacting.");
                }
                if !compact_current(state) {
                    return Some("Chat or draft changed. Reopen the palette.");
                }
                Action::Native(Compact)
            }
            Action::CycleVariant => Action::Native(Variants),
            other => other,
        };
        match owner {
            Action::UndoTurn if state.turn_redo.is_some() => {
                return Some("Restore your last undo first or start a new turn.");
            }
            Action::UndoTurn
                if state.session_id.is_some_and(|id| state.tab_has_draft(id))
                    || state.composer.has_recall_draft() =>
            {
                return Some("Stash the current draft before undoing a turn.");
            }
            Action::RedoTurn(id)
                if id.is_none() || id != state.reviewable_turn().map(|(id, _)| id) =>
            {
                return Some("No undone turn available in this chat.");
            }
            Action::PromptHistory(step) if !step.available(state) => {
                return Some("Prompt history changed. Reopen the palette.");
            }
            Action::ClearPrompt => return state.clear_blocked(),
            Action::StashPrompt => return state.stash_size().err().map(|(_, reason)| reason),
            Action::RestorePrompt if state.stash_len() == 0 => {
                return Some("No stashed drafts. Browse drafts for saved copies.");
            }
            Action::RestorePrompt => return state.restore_blocked(),
            Action::Native(Jobs) if !state.jobs_available() => {
                return Some("Use Build mode when idle or during a regular parent turn.")
            }
            Action::Custom(index)
                if state.commands.get(index).is_none_or(|entry| {
                    entry.name != self.command || entry.kind != SlashCommandKind::Custom
                }) =>
            {
                return Some("Commands changed. Reopen the palette.");
            }
            Action::Native(Todos | Highlights) if self.command.is_empty() => {}
            Action::Terminal(_) if !state.terminal_command_present() => {
                return Some("Commands changed. Reopen the palette.");
            }
            Action::Native(expected)
                if !state
                    .commands
                    .iter()
                    .any(|entry| entry.kind == SlashCommandKind::Builtin(expected)) =>
            {
                return Some("Commands changed. Reopen the palette.");
            }
            _ => {}
        }
        if self.prepare()
            && (!state.composer.is_empty()
                || state.composer.has_recall_draft()
                || state.has_files()
                    && !matches!(
                        self.action,
                        Action::Native(Attach | Context | Reference | PasteImage | Detach)
                    ))
        {
            return Some("Draft kept. Finish editing or stash it first.");
        }
        None
    }

    pub(super) fn live_hint(&self, state: &AppState) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        let hint = self.hint();
        if self.action == Action::Native(Builtin::PasteImage) {
            if let Some(key) = state.fixed_leader_hint("y") {
                return Cow::Owned(format!("{hint} {key} keeps your draft."));
            }
        }
        Cow::Borrowed(hint)
    }

    pub(super) fn hint(&self) -> &'static str {
        match self.action {
            Action::Editor(super::editor_context::Action::Review, _) => {
                "Preview saved file lines before including them in this draft."
            }
            Action::CompactActive => "Review a summary of the saved chat. Keep your draft and staged files.",
            Action::UndoTurn => "Tab previews a saved prompt. U reviews undo of the prompt and all later changes.",
            Action::RedoTurn(_) => "Review the last undone turn before restoring its chat and file changes.",
            Action::Output => "Page through the visible tool result. Press / to find text.",
            Action::Transcript(TranscriptCommand::Summary) => "Expand or fold the compaction summary on this screen.",
            Action::Transcript(TranscriptCommand::OpenGroup) => "Show the tool headings in the visible group. Results stay folded.",
            Action::Transcript(TranscriptCommand::CollapseGroup) => "Fold the open tool group at the top of the transcript.",
            Action::StashPrompt => "Keep this prompt and staged files in memory for this workspace.",
            Action::PromptMedia { .. } => "Browse only files staged in this draft. Delete asks before detaching.",
            Action::ClearPrompt => "Move the entire draft and staged files to memory. Restore from stashed drafts.",
            Action::PromptHistory(PromptHistory::Previous) => "Recall an earlier prompt in this chat for editing. Your draft stays available.",
            Action::PromptHistory(PromptHistory::Next) => "Recall a later prompt or return to your original draft.",
            Action::PromptHistory(PromptHistory::Draft) => "Leave prompt history and restore your original draft without sending it.",
            Action::RestorePrompt => "Move the latest stash to the empty composer for editing.",
            Action::Setting(_) => "Open the setting without changing it.",
            Action::Themes => "Search and preview terminal colors. Enter saves a theme. Esc cancels.",
            Action::ThemeMode(ModeAction::Switch) => "Switch Copper Tide between light and dark. This saves the new mode.",
            Action::ThemeMode(ModeAction::Lock) => "Keep the current colors across launches, or unlock to follow the terminal.",
            Action::Locate(_) => "Find this exact session ID in the current workspace.",
            Action::Overview => "Inspect session usage, tasks and MCP connections without changing your layout.",
            Action::OpenChats => "Search recent primary chats by title, ID or folder.",
            Action::UsageHistory => "Review token counts and cost for each visible reply. Keep your draft.",
            Action::Native(Builtin::Cd) => "Prepare /cd with folder suggestions. Review the path before running.",
            Action::McpPrompts => "Browse connected servers. Fetch and send require separate confirmation.",
            Action::Native(Builtin::Review) => "Compare worktree changes. Mark one file with m, then A to prepare a review draft.",
            Action::Native(Builtin::Init) => "Fill the empty composer. Edit the draft before sending.",
            Action::Native(Builtin::Copy) if self.command == "copy id" => "Prepare /copy id. Enter again copies the current session ID.",
            Action::Native(Builtin::Copy) if self.command == "copy chat" => "Prepare /copy chat. Enter again copies loaded user and assistant text.",
            Action::Native(Builtin::Copy) => "Prepare /copy. Enter again copies the last visible reply.",
            Action::Native(Builtin::Context) => super::excerpt::USAGE,
            Action::Native(Builtin::Reference) => super::excerpt::REFERENCE_USAGE,
            Action::Native(Builtin::PasteImage) => {
                "Press Enter again to read the local clipboard."
            }
            Action::Native(Builtin::Fast) => {
                "Review price and eligibility. A separate confirmation is required."
            }
            Action::Native(Builtin::Queue) => "Opening the queue pauses waiting prompts.",
            Action::Native(Builtin::Diff) => "Review live and saved edits from this chat without changing the draft.",
            Action::LastDiff => "Review completed edits since the latest prompt. Your draft stays in place.",
            Action::GitDiff(ReviewSource::Branch) => "Compare the branch and local edits with the merge base. Your draft stays in place.",
            Action::GitDiff(ReviewSource::Committed) => "Compare committed changes from the merge base to HEAD. Your draft stays in place.",
            Action::GitDiff(_) => "Review staged, unstaged and untracked files. Your draft stays in place.",
            Action::Native(Builtin::Workers) => {
                "Check worker status and recorded cost. Opening an idle worker needs an empty draft."
            }
            Action::CycleVariant => "Use the next reasoning effort supported by this model.",
            Action::Native(Builtin::Jobs) => {
                "Review this chat's background shells without sending the draft."
            }
            Action::Native(Builtin::Terminal) => {
                "Keep your draft. F2 lists shells, F3 docks or focuses and F12 hides."
            }
            Action::Terminal(Control::List) => "Choose a terminal in this chat and keep your draft.",
            Action::Terminal(Control::Hide) => "Hide the pane and leave the shell running.",
            Action::Terminal(Control::New) => "Review the shell and folder before opening a new terminal.",
            Action::Native(Builtin::Export) => {
                "Review the full path before saving. Use /export project or /export temp to start there."
            }
            _ if self.prepare() => {
                "Prepare a slash command. Review it in the composer before running."
            }
            _ => "Use this action and keep your draft.",
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct CompactionReview {
    revision: Uuid,
    pub(super) screen: Option<ratatui::layout::Size>,
}

#[derive(Clone, PartialEq)]
pub(super) struct HistoryReview {
    pub(super) id: Uuid,
    pub(super) painted: Option<(ratatui::layout::Size, usize, PromptHistory)>,
}

#[derive(Clone, PartialEq)]
pub struct Palette {
    session: Uuid,
    compact: Option<Box<CompactionTarget>>,
    pub(super) review: Option<CompactionReview>,
    pub(super) history: Option<HistoryReview>,
    stash: super::state::stash::Stamp,
    pub(super) query: String,
    // UTF-8 offset at a grapheme boundary, independent of the draft.
    caret: usize,
    pub(super) rows: Vec<Row>,
    pub(super) selected: usize,
    pub(super) page: usize,
    pub(super) invalid: bool,
    pub(super) pasted: bool,
    pub(super) limited: bool,
    completion: Option<usize>,
}

impl fmt::Debug for Palette {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Palette")
            .field("rows", &self.rows.len())
            .finish_non_exhaustive()
    }
}

impl Palette {
    pub(super) fn pointer_owner(&self, state: &AppState) -> bool {
        self.review.is_none()
            && !self.invalid
            && state.session_id == Some(self.session)
            && state.view.mouse_capture
            && state.prompt_available()
            && !state.directory_blurred
            && !state.selection.active()
            && !state.terminals.focused()
            && !state.picker_barrier
            && !state.clipboard_barrier
            && self.stash == state.stash_stamp()
    }

    pub(super) fn query_sides(&self) -> (&str, &str) {
        self.query.split_at(self.caret)
    }

    // Inserting or erasing text can join the clusters on either side.
    // Segment the complete bounded field, including after each mutation.
    fn boundary(&self, at: usize, forward: bool) -> usize {
        let mut start = 0;
        for cluster in Span::raw(&self.query).styled_graphemes(Style::new()) {
            let end = start + cluster.symbol.len();
            if at < end {
                return if forward && at > start { end } else { start };
            }
            start = end;
        }
        self.query.len()
    }

    fn adjacent(&self, forward: bool) -> usize {
        let byte = if forward {
            self.caret + 1
        } else {
            self.caret.saturating_sub(1)
        };
        self.boundary(byte, forward)
    }

    fn erase(&mut self, forward: bool) -> bool {
        let next = self.adjacent(forward);
        if next == self.caret {
            return false;
        }
        let start = self.caret.min(next);
        self.query.replace_range(start..self.caret.max(next), "");
        self.caret = self.boundary(start, true);
        true
    }
}

pub(super) fn shortcut(key: KeyEvent) -> bool {
    (matches!(key.code, KeyCode::Char('p' | 'P'))
        && (key.modifiers == KeyModifiers::CONTROL
            || key.modifiers == (KeyModifiers::CONTROL | KeyModifiers::SHIFT)))
        || (matches!(key.code, KeyCode::Char('k' | 'K')) && key.modifiers == KeyModifiers::SUPER)
}

/// One Backspace in a single-line filter removes one displayed grapheme.
/// Work on the original UTF-8 buffer without copying private query text.
pub(super) fn erase_filter_grapheme(query: &mut String) {
    let end = Span::raw(query.as_str())
        .styled_graphemes(Style::new())
        .last()
        .and_then(|cluster| query.strip_suffix(cluster.symbol))
        .map_or(0, str::len);
    query.truncate(end);
}

pub(super) fn unsafe_character(c: char) -> bool {
    c.is_control()
        || matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
}

impl AppState {
    fn offers_transcript_command(&self, command: TranscriptCommand) -> bool {
        self.transcript_palette
            .as_ref()
            .is_some_and(|target| target.offers(command, self))
    }

    pub(super) fn awaiting_transcript_choice(&self) -> bool {
        let Overlay::Palette(menu) = &self.overlay else {
            return false;
        };
        menu.rows
            .get(menu.selected)
            .and_then(Row::transcript_command)
            .is_some_and(|command| {
                self.transcript_palette
                    .as_ref()
                    .is_some_and(|target| target.reviewed != Some(command))
            })
    }

    fn clear_blocked(&self) -> Option<&'static str> {
        if self.session_id.is_none()
            || !self.tab_idle()
            || !self.stash_available()
            || self.directory_blurred
            || self.terminals.focused()
            || self.debug.panel
            || self.selection.active()
            || self.picker_barrier
            || self.clipboard_barrier
            || self.history_barrier
            || !self.composer.can_clear_prompt()
        {
            return Some("Clear an editable draft from an idle chat.");
        }
        self.stash_size().err().map(|(_, reason)| reason)
    }

    /// An explicit alternative to F9. Recheck credentials when the user
    /// chooses Clear, never while filtering the palette or painting hints.
    pub(super) fn clear_prompt(&mut self, protect: PromptGuard<'_>) {
        if let Some(reason) = self.clear_blocked() {
            self.push_notice(NoticeKind::Warning, reason);
            return;
        }
        let safe = self.overlay.is_none()
            && protect().is_ok_and(|protected| {
                let redactor = protected.output_redactor();
                let allowed = |value: &str| {
                    !value.chars().any(|ch| {
                        ch != '\n'
                            && (unsafe_character(ch)
                                || matches!(ch, '\u{200b}' | '\u{2060}' | '\u{feff}'))
                    }) && !value.lines().any(|line| {
                        line.trim_start().starts_with(['/', '!'])
                            || super::editor::sensitive_line(line)
                    }) && !opencode_core::agent::contains_background_result(value)
                        && !value.contains("(untrusted reference data only)")
                        && !protected.contains_diff_value(value)
                        && (!redactor.is_active() || redactor.redact(value) == value)
                };
                allowed(&zeroize::Zeroizing::new(self.composer.text()))
                    && self.file_labels().all(|(_, name)| allowed(name))
            });
        if !safe {
            self.push_notice(
                NoticeKind::Warning,
                "Could not verify this draft is safe to stash. Draft kept.",
            );
            return;
        }
        self.stash_draft();
        self.suppress_repeat = true;
        self.picker_barrier = true;
        let key = self.key_hint("prompt.stash.pop", "Shift+F9");
        let key = if key.is_empty() {
            "Ctrl+P · Restore latest stashed prompt"
        } else {
            key.as_ref()
        };
        self.push_notice(
            NoticeKind::Info,
            format!("Draft cleared · {key} to restore"),
        );
    }

    pub(super) fn open_palette(&mut self) {
        let Some(session) = self.session_id else {
            return;
        };
        if self.overlay.is_modal() || !self.prompt_available() {
            return;
        }
        let completion = match self.overlay {
            Overlay::Slash { selected, .. } | Overlay::Files { selected, .. } => Some(selected),
            _ => None,
        };
        self.reset_interrupt();
        self.suppress_repeat = true;
        self.palette_pointer = Default::default();
        self.overlay = Overlay::Palette(Palette {
            session,
            compact: self.compaction_target(),
            review: None,
            history: (completion.is_none()
                && self.worker_parent.is_none()
                && (self.composer.has_prompt_history() || self.composer.recalling_prompt()))
            .then(|| HistoryReview {
                id: Uuid::new_v4(),
                painted: None,
            }),
            stash: self.stash_stamp(),
            query: String::new(),
            caret: 0,
            rows: Vec::new(),
            selected: 0,
            page: 8,
            invalid: false,
            pasted: false,
            limited: false,
            completion,
        });
        self.filter_palette();
    }

    pub(super) fn open_compaction_review(
        &mut self,
        stash: super::state::stash::Stamp,
        revision: Uuid,
    ) -> bool {
        let Some(session) = self.session_id else {
            return false;
        };
        let Some(target) = self.compaction_target() else {
            return false;
        };
        self.palette_pointer = Default::default();
        self.overlay = Overlay::Palette(Palette {
            session,
            compact: Some(target),
            history: None,
            review: Some(CompactionReview {
                revision,
                screen: None,
            }),
            stash,
            query: String::new(),
            caret: 0,
            rows: Vec::new(),
            selected: 0,
            page: 1,
            invalid: false,
            pasted: false,
            limited: false,
            completion: None,
        });
        true
    }

    pub(super) fn selected_prompt_history(&self) -> Option<PromptHistory> {
        let Overlay::Palette(menu) = &self.overlay else {
            return None;
        };
        menu.rows.get(menu.selected)?.prompt_history()
    }

    pub(super) fn history_review(&self) -> Option<(Uuid, PromptHistory)> {
        let Overlay::Palette(menu) = &self.overlay else {
            return None;
        };
        let review = menu.history.as_ref()?;
        let (_, index, step) = review.painted?;
        let row = menu.rows.get(index)?;
        (menu.selected == index
            && row.prompt_history() == Some(step)
            && !menu.invalid
            && menu.review.is_none()
            && self.session_id == Some(menu.session)
            && self.palette_pointer_ready()
            && menu.stash == self.stash_stamp()
            && row.blocked(self).is_none())
        .then_some((review.id, step))
    }

    pub(super) fn compaction_review(&self) -> Option<&CompactionReview> {
        match &self.overlay {
            Overlay::Palette(menu) => menu.review.as_ref(),
            _ => None,
        }
    }

    pub(super) fn compaction_target_current(&self) -> bool {
        matches!(&self.overlay, Overlay::Palette(menu) if !self.directory_blurred
            && self.session_id == Some(menu.session)
            && menu.compact.is_some() && self.compaction_target() == menu.compact)
    }

    pub(super) fn confirm_compaction(&mut self) -> Option<Effect> {
        let review = self.compaction_review()?;
        review.screen?;
        let revision = review.revision;
        if !self.compaction_target_current() {
            self.close_palette();
            return None;
        }
        self.close_palette();
        Some(self.request_compaction(CompactionIntent::Confirmed(revision)))
    }

    fn filter_palette(&mut self) {
        if let Some(target) = &mut self.transcript_palette {
            target.reviewed = None;
        }
        let Overlay::Palette(menu) = &mut self.overlay else {
            return;
        };
        if let Some(review) = &mut menu.history {
            review.painted = None;
        }
        if menu.query.is_empty() {
            menu.pasted = false;
        }
        if let Some(id) = super::sessions::literal_id(&menu.query) {
            menu.rows = vec![Row::new(
                Action::Locate(id),
                "Find session by ID",
                "Session",
                "",
            )];
            menu.selected = 0;
            menu.invalid = false;
            menu.limited = false;
            return;
        }
        let Overlay::Palette(menu) = &self.overlay else {
            return;
        };
        let query = menu.query.trim().trim_start_matches('/').to_lowercase();
        let canonical = self.local_alias(&query).unwrap_or(&query);
        let mut ranked = Vec::new();
        let mut limited = false;
        let mut add = |row: Row| {
            if let Some(score) = row.score(&query, canonical, self) {
                ranked.push((score, row));
                // Keep the highest ranked entries even if hundreds of
                // custom commands are installed after the suggested rows.
                if ranked.len() == RESULT_LIMIT * 2 {
                    ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                    ranked.truncate(RESULT_LIMIT);
                    limited = true;
                }
            }
        };
        for (index, entry) in self.commands.iter().enumerate() {
            match entry.kind {
                SlashCommandKind::Builtin(Builtin::Status) => {
                    add(Row::native(Builtin::Status));
                    add(Row::usage());
                }
                SlashCommandKind::Builtin(Builtin::Compact) => {
                    add(Row::native(Builtin::Compact));
                    add(Row::compact_active());
                }
                SlashCommandKind::Builtin(Builtin::Rename) => {
                    add(Row::rename_active());
                    add(Row::native(Builtin::Rename));
                }
                SlashCommandKind::Builtin(Builtin::Copy) => {
                    add(Row::native(Builtin::Copy));
                    if !query.is_empty() {
                        for (command, title) in [
                            ("copy id", "Copy session ID"),
                            ("copy chat", "Copy session transcript"),
                        ] {
                            let mut row = Row::native(Builtin::Copy);
                            row.command = command.into();
                            row.title = title.into();
                            add(row);
                        }
                    }
                }
                SlashCommandKind::Builtin(Builtin::Variants) => {
                    add(Row::native(Builtin::Variants));
                    add(Row::new(
                        Action::CycleVariant,
                        "Cycle reasoning effort",
                        "Assistant",
                        "Ctrl+T",
                    ));
                }
                SlashCommandKind::Builtin(Builtin::Terminal) => {
                    add(Row::native(Builtin::Terminal));
                    for (control, title) in [
                        (Control::List, "Select terminal"),
                        (Control::Hide, "Hide terminal"),
                        (Control::New, "New terminal"),
                    ] {
                        let mut row = Row::new(Action::Terminal(control), title, "Workspace", "");
                        row.command = format!("terminal {}", control.verb());
                        add(row);
                    }
                }
                SlashCommandKind::Builtin(Builtin::Diff) => {
                    add(Row::native(Builtin::Diff));
                    for (source, title, command) in [
                        (
                            ReviewSource::Uncommitted,
                            "Review Git worktree changes",
                            "diff worktree",
                        ),
                        (
                            ReviewSource::Branch,
                            "Review Git branch changes",
                            "diff branch",
                        ),
                        (
                            ReviewSource::Committed,
                            "Review Git committed changes",
                            "diff committed",
                        ),
                    ] {
                        let mut row = Row::new(Action::GitDiff(source), title, "Workspace", "");
                        row.command = command.into();
                        add(row);
                    }
                    let mut row =
                        Row::new(Action::LastDiff, "Review last turn changes", "Session", "");
                    row.command = "diff turn".into();
                    add(row);
                }
                SlashCommandKind::Builtin(command) => add(Row::native(command)),
                SlashCommandKind::Custom
                    if entry.name.len() <= 32
                        && validate_command_name_format(&entry.name.to_ascii_lowercase())
                            .is_ok() =>
                {
                    let mut row = Row::new(
                        Action::Custom(index),
                        &format!("/{}", entry.name),
                        "Custom",
                        "",
                    );
                    row.command.clone_from(&entry.name);
                    add(row);
                }
                _ => {}
            }
        }
        if self.has_files() && self.worker_parent.is_none() {
            add(Row::new(
                Action::PromptMedia {
                    epoch: self.transcript_epoch,
                    batch: self.pending_files.batch_id(),
                },
                "View draft attachments",
                "Prompt",
                "",
            ));
        }
        add(Row::new(
            Action::McpPrompts,
            "Browse MCP prompts",
            "Assistant",
            "",
        ));
        add(Row::new(
            Action::Overview,
            "Open session overview",
            "Session",
            "",
        ));
        add(Row::new(
            Action::OpenChats,
            "Open chats across projects",
            "Workspace",
            "",
        ));
        // An existing project command can keep the slash name.
        if !self
            .commands
            .iter()
            .any(|entry| entry.is_builtin() && entry.name == "highlights")
        {
            let mut notes = Row::native(Builtin::Highlights);
            notes.command.clear();
            add(notes);
        }
        // Project commands may own /todos. Keep the native task view reachable.
        if !self.native_todos() {
            let mut tasks = Row::native(Builtin::Todos);
            tasks.command.clear();
            add(tasks);
        }
        // A project /debug command keeps its slash name. The native
        // information view remains reachable from the system palette.
        if !self
            .commands
            .iter()
            .any(|entry| entry.is_builtin() && entry.name == "debug")
        {
            add(Row::new(Action::Debug(""), "View debug info", "System", ""));
        }
        add(Row::new(Action::Themes, "Switch theme", "System", ""));
        for action in [ModeAction::Switch, ModeAction::Lock] {
            add(Row::new(
                Action::ThemeMode(action),
                action.label(self),
                "System",
                "",
            ));
        }
        add(Row::new(
            Action::Debug("panel"),
            "Toggle debug panel",
            "System",
            "",
        ));
        add(Row::new(
            Action::Debug("console"),
            "Toggle activity console",
            "System",
            "",
        ));
        if let Some(selection) = self.current_editor() {
            use super::editor_context::Action as Editor;
            add(Row::new(
                Action::Editor(Editor::Review, selection.id),
                "Review editor selection",
                "Prompt",
                "Ctrl+X A",
            ));
            if selection.multiple() {
                add(Row::new(
                    Action::Editor(Editor::Next, selection.id),
                    "Next editor selection",
                    "Prompt",
                    "Ctrl+X N",
                ));
            }
            add(Row::new(
                Action::Editor(Editor::Clear, selection.id),
                "Clear editor context",
                "Prompt",
                "Ctrl+X H",
            ));
        }
        add(self.turn_row(false));
        add(self.turn_row(true));
        if menu.history.is_some() {
            for step in [
                PromptHistory::Previous,
                PromptHistory::Next,
                PromptHistory::Draft,
            ] {
                if step.available(self) {
                    add(Row::new(
                        Action::PromptHistory(step),
                        step.title(),
                        "Prompt",
                        "",
                    ));
                }
            }
        }
        for (action, title, key) in [
            (Action::ClearPrompt, "Clear prompt", ""),
            (Action::StashPrompt, "Stash prompt", "F9"),
            (
                Action::RestorePrompt,
                "Restore latest stashed prompt",
                "Shift+F9",
            ),
            (
                Action::Stash,
                "Browse stashed drafts and saved copies",
                "F10",
            ),
        ] {
            add(Row::new(action, title, "Prompt", key));
        }
        if self.output_target.is_some() {
            add(Row::new(
                Action::Output,
                "Inspect tool output",
                "Session",
                "Ctrl+X O",
            ));
        }
        for (command, title, key) in [
            (
                TranscriptCommand::Summary,
                "Toggle compaction summary",
                "Ctrl+X C",
            ),
            (TranscriptCommand::OpenGroup, "Open tool group", "Ctrl+X K"),
            (
                TranscriptCommand::CollapseGroup,
                "Collapse group",
                "Ctrl+X K",
            ),
        ] {
            if self.offers_transcript_command(command) {
                add(Row::new(Action::Transcript(command), title, "Session", key));
            }
        }
        for (action, title, key) in [
            (
                Action::Motion(TranscriptMotion::Latest),
                "Follow latest message",
                "Ctrl+End",
            ),
            (
                Action::Motion(TranscriptMotion::First),
                "First message",
                "Ctrl+Home",
            ),
            (Action::Motion(TranscriptMotion::PageUp), "Page up", "PgUp"),
            (
                Action::Motion(TranscriptMotion::PageDown),
                "Page down",
                "PgDn",
            ),
            (
                Action::Motion(TranscriptMotion::HalfPageUp),
                "Half page up",
                "Ctrl+Alt+U",
            ),
            (
                Action::Motion(TranscriptMotion::HalfPageDown),
                "Half page down",
                "Ctrl+Alt+D",
            ),
            (
                Action::Motion(TranscriptMotion::LineUp),
                "Line up",
                "Ctrl+Alt+Y",
            ),
            (
                Action::Motion(TranscriptMotion::LineDown),
                "Line down",
                "Ctrl+Alt+E",
            ),
            (
                Action::Previous,
                "Previous prompt",
                self.view.prompt_hint(false),
            ),
            (Action::Next, "Next prompt", self.view.prompt_hint(true)),
            (Action::LastPrompt, "Jump to last user message", "Alt+End"),
            (Action::PreviousMessage, "Previous message", "Alt+PgUp"),
            (Action::NextMessage, "Next message", "Alt+PgDn"),
            (Action::Unread, "Next unread tab", "Alt+Shift+↓"),
            (Action::Reopen, "Reopen closed tab", "Ctrl+X U"),
            (
                Action::Closed,
                "Browse recently closed tabs",
                "/tabs closed",
            ),
            (Action::History(false), "Go back in tab history", "Ctrl+X {"),
            (
                Action::History(true),
                "Go forward in tab history",
                "Ctrl+X }",
            ),
        ] {
            add(Row::new(action, title, "Session", key));
        }
        if !query.is_empty() {
            let labels = super::display::settings::Labels::new(self);
            for (index, setting) in Setting::ALL.iter().enumerate() {
                add(Row::new(
                    Action::Setting(index),
                    labels.get(*setting),
                    "Settings",
                    "F3",
                ));
            }
            if let Ok(id) = Uuid::parse_str(menu.query.trim()) {
                ranked.push((
                    20_000,
                    Row::new(Action::Locate(id), "Find session by ID", "Session", ""),
                ));
            }
        }
        ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        if let Overlay::Palette(menu) = &mut self.overlay {
            menu.limited = limited || ranked.len() > RESULT_LIMIT;
            menu.rows = ranked
                .into_iter()
                .take(RESULT_LIMIT)
                .map(|(_, row)| row)
                .collect();
            menu.selected = 0;
            menu.invalid = false;
        }
    }

    /// Pasted filters are searchable but cannot authorize a pointer shortcut.
    /// The ordinary keyboard review remains available.
    pub(super) fn edit_palette_query(&mut self, text: Option<&str>) {
        self.edit_palette_text(text, true);
    }

    fn edit_palette_text(&mut self, text: Option<&str>, pasted: bool) {
        if self.compaction_review().is_some() {
            return;
        }
        self.palette_pointer = Default::default();
        let Overlay::Palette(menu) = &mut self.overlay else {
            return;
        };
        if let Some(text) = text {
            if text.len() > QUERY_LIMIT * 4
                || text.chars().any(unsafe_character)
                || text.chars().count() + menu.query.chars().count() > QUERY_LIMIT
            {
                menu.invalid = true;
                return;
            }
            menu.pasted |= pasted;
            menu.query.insert_str(menu.caret, text);
            menu.caret = menu.boundary(menu.caret + text.len(), true);
        } else if !menu.erase(false) {
            return;
        }
        self.filter_palette();
    }

    pub(super) fn close_palette(&mut self) {
        let Overlay::Palette(menu) = &self.overlay else {
            return;
        };
        let saved = menu.completion;
        self.close_overlay();
        self.suppress_repeat = true;
        if let Some(index) = saved {
            self.refresh_completion_overlay();
            match &mut self.overlay {
                Overlay::Files {
                    selected, matches, ..
                } => *selected = index.min(matches.len().saturating_sub(1)),
                Overlay::Slash {
                    selected, matches, ..
                } => *selected = index.min(matches.len().saturating_sub(1)),
                _ => {}
            }
        }
    }

    fn palette_binding(&self, key: KeyEvent) -> Option<Edit> {
        if !self.keymap.unassigned(key) {
            return self.keymap.editor_binding(key);
        }
        use KeyCode::*;
        use KeyModifiers as Mods;
        match (key.code, key.modifiers) {
            (Home, Mods::NONE) | (Char('a' | 'A'), Mods::CONTROL | Mods::ALT) => {
                Some(Edit::LineStart)
            }
            (End, Mods::NONE) | (Char('e' | 'E'), Mods::CONTROL | Mods::ALT) => Some(Edit::LineEnd),
            (Left, Mods::NONE) => Some(Edit::MoveLeft),
            (Right, Mods::NONE) => Some(Edit::MoveRight),
            (Backspace, Mods::NONE | Mods::SHIFT) => Some(Edit::Backspace),
            (Delete, Mods::NONE | Mods::SHIFT) | (Char('d' | 'D'), Mods::CONTROL) => {
                Some(Edit::Delete)
            }
            _ => None,
        }
    }

    pub(super) fn handle_palette_key(
        &mut self,
        key: KeyEvent,
        protect: PromptGuard<'_>,
    ) -> Vec<Effect> {
        if key.kind != KeyEventKind::Release && key.code != KeyCode::Enter {
            self.palette_pointer = Default::default();
        }
        let binding = self.palette_binding(key);
        if key.kind != KeyEventKind::Press
            || !key.modifiers.is_empty()
            || key.code != KeyCode::Enter
        {
            if let Some(target) = &mut self.transcript_palette {
                target.reviewed = None;
            }
        }
        let Overlay::Palette(menu) = &mut self.overlay else {
            return Vec::new();
        };
        let plain = key.modifiers.is_empty();
        let ctrl = key.modifiers == KeyModifiers::CONTROL;
        let press = key.kind == KeyEventKind::Press;
        if (plain && key.code == KeyCode::Esc)
            || (ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
            || (press && shortcut(key))
        {
            self.close_palette();
            return Vec::new();
        }
        if menu.review.is_some() {
            return Vec::new();
        }
        if ctrl && matches!(key.code, KeyCode::Char('u' | 'U')) {
            menu.query.clear();
            menu.caret = 0;
            self.filter_palette();
            return Vec::new();
        }
        // Movement never refilters, changes the highlighted command or
        // clears a rejected paste. Empty searches keep Home/End paging.
        if !menu.query.is_empty() {
            match binding {
                Some(Edit::LineStart | Edit::VisualStart | Edit::BufferStart) => menu.caret = 0,
                Some(Edit::LineEnd | Edit::VisualEnd | Edit::BufferEnd) => {
                    menu.caret = menu.query.len()
                }
                Some(Edit::MoveLeft | Edit::MoveRight) => {
                    menu.caret = menu.adjacent(binding == Some(Edit::MoveRight))
                }
                Some(Edit::Backspace) => self.edit_palette_text(None, false),
                Some(Edit::Delete) => {
                    if menu.erase(true) {
                        self.filter_palette();
                    }
                }
                _ => return self.palette_results_key(key, protect),
            }
            return Vec::new();
        }
        self.palette_results_key(key, protect)
    }

    fn palette_results_key(&mut self, key: KeyEvent, protect: PromptGuard<'_>) -> Vec<Effect> {
        let Overlay::Palette(menu) = &mut self.overlay else {
            return Vec::new();
        };
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        if plain {
            let last = menu.rows.len().saturating_sub(1);
            match key.code {
                KeyCode::Up => self.move_overlay_selection(-1),
                KeyCode::Down | KeyCode::Tab => self.move_overlay_selection(1),
                KeyCode::Home if menu.query.is_empty() => menu.selected = 0,
                KeyCode::End if menu.query.is_empty() => menu.selected = last,
                KeyCode::PageUp => menu.selected = menu.selected.saturating_sub(menu.page),
                KeyCode::PageDown => {
                    menu.selected = menu.selected.saturating_add(menu.page).min(last)
                }
                KeyCode::Enter if press => return self.accept_palette_checked(protect),
                KeyCode::Char(c) if !c.is_control() => {
                    self.edit_palette_text(Some(&c.to_string()), false)
                }
                _ => {}
            }
        } else if key.modifiers == KeyModifiers::SHIFT {
            match key.code {
                KeyCode::BackTab | KeyCode::Tab => self.move_overlay_selection(-1),
                KeyCode::Char(c) if !c.is_control() => {
                    self.edit_palette_text(Some(&c.to_string()), false)
                }
                _ => {}
            }
        }
        Vec::new()
    }

    pub(super) fn skills_from_completion(&self) -> bool {
        super::navigation::SkillMenu::can_complete(self)
            && Row::native(Builtin::Skills).blocked(self).is_none()
    }

    /// Only the named, non-preparatory pickers exposed by the keymap can
    /// reach this path. Share the palette's current command, worker and busy
    /// checks. No text is staged into the draft or interpreted as a command.
    pub(super) fn shortcut_picker(&mut self, command: Builtin) -> Vec<Effect> {
        if !self.can_shortcut(command) {
            return Vec::new();
        }
        self.run_native(command)
    }

    pub(super) fn session_shortcut(&mut self, action: Edit) -> Vec<Effect> {
        if !self.turn_shortcut_ready() {
            return Vec::new();
        }
        let row = match action {
            Edit::CompactActive => Row::compact_active(),
            Edit::RenameActive => Row::rename_active(),
            _ => return Vec::new(),
        };
        if let Some(reason) = row.blocked_for(self, |state| state.compaction_target().is_some()) {
            self.push_notice(NoticeKind::Warning, reason);
            return Vec::new();
        }
        if action == Edit::RenameActive {
            return self.request_active_rename(false);
        }
        let stamp = self.stash_stamp();
        vec![self.request_compaction(CompactionIntent::Preview(stamp))]
    }

    fn turn_row(&self, redo: bool) -> Row {
        if redo {
            Row::new(
                Action::RedoTurn(self.reviewable_turn().map(|(id, _)| id)),
                "Redo turn",
                "Session",
                "/redo turn",
            )
        } else {
            Row::new(
                Action::UndoTurn,
                "Undo turn from a saved prompt",
                "Session",
                "/undo turn",
            )
        }
    }

    pub(super) fn turn_shortcut_ready(&self) -> bool {
        self.session_id.is_some() && self.prompt_shortcut_ready()
    }

    pub(super) fn prompt_shortcut_ready(&self) -> bool {
        self.prompt_available()
            && self.overlay.is_none()
            && !self.history_barrier
            && !self.picker_barrier
            && !self.clipboard_barrier
            && !self.context_paint_pending()
            && !self.directory_blurred
            && !self.selection.active()
            && !self.terminals.focused()
            && self.worker_parent.is_none()
    }

    pub(super) fn shortcut_turn(&mut self, redo: bool) -> Vec<Effect> {
        if !self.turn_shortcut_ready() {
            return Vec::new();
        }
        // Prefer unsent work even when busy. Cancelling the review
        // never falls through to undoing delivered history.
        if !redo && self.queued().is_some() {
            return self.review_latest_queued();
        }
        let row = self.turn_row(redo);
        if let Some(reason) = row.blocked(self) {
            self.push_notice(super::state::NoticeKind::Warning, reason);
        } else if !self.tabs.running.is_empty() || self.goal_run.is_some() {
            self.push_notice(
                super::state::NoticeKind::Warning,
                "Wait for active work to finish.",
            );
        } else if let Action::RedoTurn(Some(id)) = row.action {
            return vec![Effect::ReviewTurnRedo(id)];
        } else if row.action == Action::UndoTurn {
            // Only the live host knows whether this cancellation left a
            // reviewable saved prompt. Other callers still open Timeline.
            if self.last_stop == Some(opencode_core::TurnStopReason::Cancelled) {
                if let Some(id) = self.session_id {
                    return vec![Effect::ReviewInterruption(id)];
                }
            }
            self.open_navigation(true, "");
        }
        Vec::new()
    }

    pub(super) fn shortcut_export(&mut self, preset: super::export::Preset) -> Vec<Effect> {
        if !self.can_shortcut(Builtin::Export) {
            return Vec::new();
        }
        self.open_export(super::export::Action::OpenAt(preset, None))
    }

    pub(super) fn usage_shortcut(&mut self) {
        let Some(owner) = self.session_id else { return };
        if self.prompt_shortcut_ready() && Row::usage().blocked(self).is_none() {
            self.show_usage_history(owner);
        }
    }

    pub(super) fn directory_shortcut(&mut self) {
        if !self.turn_shortcut_ready() {
            return;
        }
        let row = Row::native(Builtin::Cd);
        if let Some(reason) = row.blocked(self) {
            self.push_notice(super::state::NoticeKind::Warning, reason);
            return;
        }
        self.prepare_palette_command(&row);
    }

    fn prepare_palette_command(&mut self, row: &Row) {
        use Builtin::{Cd, Context, Detach, Rename};
        let arguments = matches!(
            row.action,
            Action::Custom(_) | Action::Native(Cd | Rename | Context | Detach)
        );
        self.composer.set_text(&format!(
            "/{}{}",
            row.command,
            if arguments { " " } else { "" }
        ));
        self.refresh_completion_overlay();
        if row.action == Action::Native(Builtin::Exit) {
            self.remember_exit_input();
            self.picker_barrier = true;
        }
        if row.action == Action::Native(Builtin::Cd) {
            // Drawing suggestions and accepting one require distinct frames.
            self.picker_barrier = true;
        }
    }

    fn can_shortcut(&mut self, command: Builtin) -> bool {
        if self.session_id.is_none()
            || !(self.overlay.is_none()
                || command == Builtin::Skills && self.skills_from_completion())
        {
            return false;
        }
        let row = Row::native(command);
        if row.prepare() {
            return false;
        }
        if let Some(reason) = row.blocked(self) {
            self.push_notice(super::state::NoticeKind::Warning, reason);
            return false;
        }
        true
    }

    fn run_native(&mut self, native: Builtin) -> Vec<Effect> {
        use Builtin::*;
        match native {
            Model => self.open_models(),
            Agent => self.open_agents(),
            Help => self.open_help(),
            Highlights => self.open_highlights(false),
            View => self.open_view(),
            Find | Timeline => self.open_navigation(native == Timeline, ""),
            Diagnostics => self.open_diagnostics("", false),
            Todos => self.open_todos(false),
            Update => return self.request_update(false),
            Approvals => return self.request_approvals(false),
            Handoffs => return self.request_handoffs(false),
            Aside => return self.request_aside(false),
            Goal => return self.request_goal(false),
            Clear => return vec![Effect::NewSession],
            Sessions => return vec![Effect::OpenSessions],
            Status => return vec![Effect::ShowStatus],
            Stats => return self.open_stats("", false),
            Lineage => return self.request_lineage(false),
            Debug => return self.open_debug("", false),
            Skills => return vec![Effect::OpenSkills(String::new())],
            Variants => return vec![Effect::OpenVariants],
            Media => return self.request_media(false),
            Jobs => return self.request_jobs(false),
            Terminal => return self.request_terminal(TerminalRequest::Toggle),
            Workers => return self.request_workers(false),
            Diff => return self.request_diff(false),
            Export => return self.request_export(false),
            Queue => return self.queue_request(QueueAction::Inspect { slash: false }),
            Tabs => {
                return self.tab_request(
                    TabAction::Browse {
                        query: String::new(),
                        focus: self.session_id,
                    },
                    false,
                )
            }
            Mcps => return self.request_mcp("", false),
            Connect | Secret => return self.request_credentials(native, false),
            Move => return self.workspace_command(Some(WorkspaceList::Move), String::new(), false),
            Open | Worktrees => {
                return self.workspace_command(
                    Some(if native == Open {
                        WorkspaceList::Projects
                    } else {
                        WorkspaceList::Worktrees
                    }),
                    String::new(),
                    false,
                )
            }
            Parent | Child => {
                return self.open_relative(if native == Parent {
                    RelativeSession::Parent
                } else {
                    RelativeSession::FirstChild
                })
            }
            Fast => return self.review_fast(false),
            _ => {}
        }
        Vec::new()
    }

    pub(super) fn accept_palette(&mut self) -> Vec<Effect> {
        self.accept_palette_checked(&mut || Err("Physical key required."))
    }

    fn accept_palette_checked(&mut self, protect: PromptGuard<'_>) -> Vec<Effect> {
        use Builtin::*;
        if !self.palette_pointer_ready() {
            return Vec::new();
        }
        let Overlay::Palette(menu) = &self.overlay else {
            return Vec::new();
        };
        if Some(menu.session) != self.session_id || !self.prompt_available() {
            self.close_overlay();
            self.suppress_repeat = true;
            return Vec::new();
        }
        let Some(row) = menu.rows.get(menu.selected) else {
            return Vec::new();
        };
        // Only a fresh physical Enter at the host may recall a prompt or draft.
        if menu.invalid
            || matches!(row.action, Action::PromptHistory(_))
            || row.blocked(self).is_some()
        {
            return Vec::new();
        }
        if row.transcript_command().is_some_and(|command| {
            self.transcript_palette
                .as_ref()
                .is_none_or(|target| target.reviewed != Some(command))
        }) {
            return Vec::new();
        }
        if matches!(
            row.action,
            Action::Stash
                | Action::ClearPrompt
                | Action::StashPrompt
                | Action::RestorePrompt
                | Action::RenameActive
                | Action::Native(Init | Review | PasteImage)
        ) && menu.stash != self.stash_stamp()
        {
            self.close_overlay();
            self.suppress_repeat = true;
            self.push_notice(
                super::state::NoticeKind::Warning,
                "Draft or stash changed. Reopen the palette.",
            );
            return Vec::new();
        }
        let literal = super::sessions::literal_id(&menu.query);
        if literal.is_some_and(|id| row.action != Action::Locate(id)) {
            return Vec::new();
        }
        if let Action::Locate(id) = row.action {
            if literal.or_else(|| Uuid::parse_str(menu.query.trim()).ok()) != Some(id) {
                return Vec::new();
            }
        }
        let stamp = menu.stash.clone();
        let row = row.clone();
        let session = menu.session;
        self.close_overlay();
        self.suppress_repeat = true;
        if row.action == Action::Native(Review) {
            return self.prepare_git_review(true);
        }
        if row.action == Action::Native(Init) {
            return self.prepare_init(true);
        }
        if row.action == Action::Native(PasteImage) {
            self.prepare_image_command(true);
            self.refresh_completion_overlay();
            return Vec::new();
        }
        if row.action == Action::Native(Attach) {
            self.prepare_attachment();
            return Vec::new();
        }
        if row.action == Action::Native(Reference) {
            self.prepare_reference();
            return Vec::new();
        }
        if row.action == Action::Native(Copy) {
            use super::state::CopyTarget;
            match row.command.as_str() {
                "copy id" => self.prepare_copy_target(CopyTarget::Id),
                "copy chat" => self.prepare_copy_target(CopyTarget::Chat),
                _ => self.prepare_copy(),
            }
            if row.command != "copy" {
                self.picker_barrier = true;
            }
            self.refresh_completion_overlay();
            return Vec::new();
        }
        if row.prepare() {
            self.prepare_palette_command(&row);
            return Vec::new();
        }
        match row.action {
            Action::GitDiff(source) => return self.request_diff_source(false, source),
            Action::LastDiff => return self.request_diff_scope(false, ReviewSource::Session, true),
            Action::Native(native) => return self.run_native(native),
            Action::CompactActive => {
                return vec![self.request_compaction(CompactionIntent::Preview(stamp))]
            }
            Action::RenameActive => return self.request_active_rename(false),
            Action::CycleVariant => return self.cycle_primary_or_variant(false, true),
            Action::Terminal(control) => {
                return self.request_terminal(TerminalRequest::Control(control))
            }
            Action::Debug(target) => return self.open_debug(target, false),
            Action::Setting(selected) => self.overlay = Overlay::Transcript { selected },
            Action::Themes => self.open_themes(""),
            Action::ThemeMode(action) => action.apply(self),
            Action::Locate(id) if literal.is_some() => {
                return vec![Effect::FindMention { session, id }]
            }
            Action::Locate(id) => return vec![Effect::FindSession { session, id }],
            Action::McpPrompts => self.open_mcp_prompts(None),
            Action::Overview => self.open_overview(),
            Action::UsageHistory => self.show_usage_history(session),
            Action::OpenChats => {
                return self.workspace_command(
                    Some(WorkspaceList::Chats { focus: None }),
                    String::new(),
                    false,
                )
            }
            Action::Editor(action, id) => return self.editor_action(action, Some(id)),
            Action::UndoTurn => self.open_navigation(true, ""),
            Action::RedoTurn(Some(id)) => return vec![Effect::ReviewTurnRedo(id)],
            Action::RedoTurn(None) => return Vec::new(),
            Action::ClearPrompt => self.clear_prompt(protect),
            Action::PromptMedia { .. } => return self.request_draft_media(),
            Action::StashPrompt => self.stash_draft(),
            Action::RestorePrompt => self.restore_stash(0),
            Action::PromptHistory(_) => return Vec::new(),
            Action::Stash => self.open_stash(),
            Action::Output => return self.request_tool_output(),
            Action::Transcript(TranscriptCommand::Summary) => {
                return vec![Effect::ToggleVisibleSummary]
            }
            Action::Transcript(TranscriptCommand::OpenGroup | TranscriptCommand::CollapseGroup) => {
                return vec![Effect::ToggleVisibleGroup]
            }
            Action::Motion(motion) => motion.apply(self),
            Action::Previous | Action::Next => self.adjacent_prompt(row.action == Action::Next),
            Action::PreviousMessage | Action::NextMessage => {
                self.adjacent_message(row.action == Action::NextMessage, false)
            }
            Action::LastPrompt => self.last_prompt(),
            Action::Unread => {
                return self.tab_request(
                    TabAction::Cycle {
                        reverse: false,
                        unread: true,
                    },
                    false,
                )
            }
            Action::Reopen => return self.tab_request(TabAction::Reopen, false),
            Action::Closed => {
                return self.tab_request(
                    TabAction::Closed {
                        query: String::new(),
                        focus: None,
                    },
                    false,
                )
            }
            Action::History(forward) => {
                return self.tab_request(TabAction::History { forward }, false)
            }
            Action::Custom(_) => {}
        }
        Vec::new()
    }
}
