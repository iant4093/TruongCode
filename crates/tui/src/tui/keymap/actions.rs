use super::{Action, Stroke};
use crate::tui::{
    completions::BuiltinCommand as B,
    display::Setting,
    input::{PromptGuard, TranscriptMotion},
    state::{recall::Validator, RelativeSession},
    state::{AppState, Effect, NoticeKind, TabAction},
    terminal_commands::{Control, Request as TerminalRequest},
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

impl super::Keymap {
    pub(in crate::tui) fn has_turn_undo(&self) -> bool {
        self.get(Action::UndoTurn)
            .is_some_and(|binding| !binding.keys.is_empty())
    }

    pub(in crate::tui) fn undo_binding(&self, key: KeyEvent, leader: bool) -> bool {
        self.bound(Stroke::pressed(key, leader)) == Some(Action::UndoTurn)
    }
}

impl AppState {
    pub(in crate::tui) fn completion_skill_hint(&self) -> Option<String> {
        if !self.skills_from_completion() {
            return None;
        }
        let prefix = self.leader_label();
        let leader = prefix.rsplit(" / ").next().unwrap_or(&prefix);
        let leader = leader.strip_prefix("Ctrl+X/").unwrap_or(leader);
        self.keymap
            .active(Action::Skills)
            .into_iter()
            .find(|key| {
                !key.completion_navigation()
                    && self
                        .keymap
                        .bound_in(*key, super::Scope::Autocomplete)
                        .is_none()
                    && (!key.leader || leader != "Unbound")
                    && (self.keymap.bound(*key).is_some() || !self.keymap.replaced(*key))
            })
            .map(|key| key.label(leader))
    }

    /// Called only in the ordinary composer or for a confirmed leader chord.
    /// An unbound key retains the original route. A disabled command consumes
    /// its former key so it cannot fall through into a destructive action.
    pub(in crate::tui) fn mapped_key(
        &mut self,
        key: KeyEvent,
        leader: bool,
        protect: PromptGuard<'_>,
        recall: Option<Validator<'_>>,
    ) -> Option<Vec<Effect>> {
        if self.keymap.0.is_empty() || self.overlay.is_modal() {
            return None;
        }
        // Only matching motion and history actions accept a plain vertical arrow.
        // The physical path also owns visual rows, tool selection and popups.
        if !leader && key.modifiers.is_empty() && matches!(key.code, KeyCode::Up | KeyCode::Down) {
            return None;
        }
        let stroke = Stroke::pressed(key, leader);
        let mut picked = self.keymap.bound(stroke);
        if picked == Some(Action::PromptMedia)
            && !self.has_files()
            && self
                .keymap
                .get(Action::Media)
                .is_some_and(|binding| binding.keys.iter().any(|k| k.matches(stroke)))
        {
            picked = Some(Action::Media);
        }
        if !self.prompt_available() {
            // A blocked shortcut cannot become an unrelated default command
            // (for example F5 opening Skills) while a turn is cancelling.
            return (matches!(
                picked,
                Some(
                    Action::QueuePrompt
                        | Action::UndoTurn
                        | Action::RedoTurn
                        | Action::HistoryPrevious
                        | Action::HistoryNext
                        | Action::PromptMedia
                        | Action::UsageHistory
                        | Action::RenameActive
                        | Action::CompactActive
                        | Action::ToggleSummary
                        | Action::ChangeDirectory
                        | Action::PromptEditor
                        | Action::ClearEditorContext
                        | Action::CopyReply
                        | Action::CopyId
                        | Action::CopyChat
                        | Action::Media
                )
            ) || self.overlay.is_completion()
                && (picked == Some(Action::Skills)
                    || self.keymap.get(Action::Skills).is_some_and(|binding| {
                        binding.previous.iter().any(|old| old.matches(stroke))
                    })))
            .then(Vec::new);
        }
        if self.overlay.is_completion() && !leader {
            // The visible popup, not the tab strip, owns Tab and navigation.
            if stroke.completion_navigation() {
                return None;
            }
            if picked.is_some_and(|a| {
                !(a.editor() || a == Action::Skills && self.skills_from_completion())
            }) {
                return Some(Vec::new());
            }
        }
        let Some(action) = picked else {
            return self.keymap.replaced(stroke).then(Vec::new);
        };
        let repeatable = !leader && action.repeatable();
        if !(key.kind == KeyEventKind::Press || repeatable && key.kind == KeyEventKind::Repeat)
            || self.picker_barrier
            || self.clipboard_barrier
            || self.context_paint_pending()
        {
            return Some(Vec::new());
        }
        self.reset_interrupt();
        self.suppress_repeat = !repeatable;
        Some(self.run_binding(action, protect, recall))
    }

    pub(in crate::tui) fn cycle_recent_request(&mut self, reverse: bool) -> Vec<Effect> {
        if self.worker_parent.is_some() {
            self.worker_notice();
        } else if self.busy || self.cancelling {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish before switching models.",
            );
        } else {
            return vec![Effect::CycleModel { reverse }];
        }
        Vec::new()
    }

    pub(in crate::tui) fn last_prompt(&mut self) {
        self.navigation_cursor = None;
        self.viewport_entry = None;
        self.adjacent_prompt(false);
    }

    fn run_binding(
        &mut self,
        action: Action,
        protect: PromptGuard<'_>,
        recall: Option<Validator<'_>>,
    ) -> Vec<Effect> {
        use Action::*;
        match action {
            PromptEditor => return self.editor_shortcut(),
            ClearEditorContext => return self.clear_editor_shortcut(),
            CopyReply | CopyId | CopyChat => {
                if self.copy_shortcut_ready() {
                    return action.copy_target().map(Effect::Copy).into_iter().collect();
                }
            }
            Leader => {} // handled by the timed leader state before routing
            // These require the active diff viewer, Find, queue picker or a
            // freshly painted busy editor owned by the current host.
            DiffClose | DiffDown | DiffUp | DiffPageDown | DiffPageUp | DiffHalfDown
            | DiffHalfUp | DiffFirst | DiffLast | DiffNextHunk | DiffPrevHunk | DiffNextFile
            | DiffPrevFile | DiffTree | DiffSingle | DiffChoose | DiffView | DiffFull
            | DiffMark | DiffWrap | DiffHelp | QueueUndo | QueueDelete | BusySteer
            | QueuedSteer | FindNext | FindPrevious | PermissionFullscreen | AsideFullscreen
            | AsideClose | SessionPin | PickerPrevious | PickerNext | PickerPageUp
            | PickerPageDown | PickerHome | PickerSubmit | WorkerUp | WorkerDown | WorkerSelect
            | WorkerStop | WorkerActivity | JobUp | JobDown | JobSelect | TerminalUp
            | TerminalDown | TerminalSelect | JobStop | WorktreeNew | WorktreeMove
            | WorktreeDelete | WorktreeRefresh | WorktreeGenerate | PickerEnd | ModelFavorite
            | ModelConnect | StashDelete | McpToggle | AutocompletePrevious | AutocompleteNext
            | AutocompleteHide | AutocompleteSelect | AutocompleteComplete | PipToggle
            | PipExpand | PipClose | KeysLayout | KeysPending | KeysPrevious | KeysNext
            | KeysUp | KeysDown | KeysPageUp | KeysPageDown | KeysHome | KeysEnd => {}
            NextTab | PreviousTab | UnreadPrevious | UnreadNext => {
                return self.tab_request(
                    TabAction::Cycle {
                        reverse: matches!(action, PreviousTab | UnreadPrevious),
                        unread: matches!(action, UnreadNext | UnreadPrevious),
                    },
                    false,
                )
            }
            CloseTab => {
                if let Some(id) = self.session_id {
                    return self.tab_request(TabAction::Close(id), false);
                }
            }
            ReopenTab => return self.tab_request(TabAction::Reopen, false),
            Tabs => {
                return self.tab_request(
                    TabAction::Browse {
                        query: String::new(),
                        focus: self.session_id,
                    },
                    false,
                )
            }
            HistoryBack | HistoryForward => {
                return self.tab_request(
                    TabAction::History {
                        forward: action == HistoryForward,
                    },
                    false,
                )
            }
            Tab1 => return self.tab_request(TabAction::Slot(0), false),
            Tab2 => return self.tab_request(TabAction::Slot(1), false),
            Tab3 => return self.tab_request(TabAction::Slot(2), false),
            Tab4 => return self.tab_request(TabAction::Slot(3), false),
            Tab5 => return self.tab_request(TabAction::Slot(4), false),
            Tab6 => return self.tab_request(TabAction::Slot(5), false),
            Tab7 => return self.tab_request(TabAction::Slot(6), false),
            Tab8 => return self.tab_request(TabAction::Slot(7), false),
            Tab9 => return self.tab_request(TabAction::Slot(8), false),
            Tab10 => return self.tab_request(TabAction::Slot(9), false),
            Pin1 => return self.request_pinned(0, false),
            Pin2 => return self.request_pinned(1, false),
            Pin3 => return self.request_pinned(2, false),
            Pin4 => return self.request_pinned(3, false),
            Pin5 => return self.request_pinned(4, false),
            Pin6 => return self.request_pinned(5, false),
            Pin7 => return self.request_pinned(6, false),
            Pin8 => return self.request_pinned(7, false),
            Pin9 => return self.request_pinned(8, false),
            Child => return self.open_relative(RelativeSession::FirstChild),
            Parent => return self.open_relative(RelativeSession::Parent),
            PreviousSibling => return self.open_relative(RelativeSession::PreviousSibling),
            NextSibling => return self.open_relative(RelativeSession::NextSibling),
            PageUp => TranscriptMotion::PageUp.apply(self),
            PageDown => TranscriptMotion::PageDown.apply(self),
            HalfPageUp => TranscriptMotion::HalfPageUp.apply(self),
            HalfPageDown => TranscriptMotion::HalfPageDown.apply(self),
            LineUp => TranscriptMotion::LineUp.apply(self),
            LineDown => TranscriptMotion::LineDown.apply(self),
            First => TranscriptMotion::First.apply(self),
            Latest => TranscriptMotion::Latest.apply(self),
            Overview => self.open_overview(),
            Sidebar => self.toggle_session_sidebar(),
            Scrollbar => self.change_view(Setting::Scrollbar, false),
            Exploration => self.change_view(Setting::Exploration, false),
            Verbosity => self.change_view(Setting::Verbosity, false),
            Animations => self.change_view(Setting::Animations, false),
            FileContext => self.change_view(Setting::FileContext, false),
            TerminalTitle => self.change_view(Setting::Title, false),
            Themes => self.open_themes(""),
            ThemeMode => crate::tui::theme::colors::ModeAction::Switch.apply(self),
            ThemeLock => crate::tui::theme::colors::ModeAction::Lock.apply(self),
            Reload => return self.workspace_command(None, String::new(), false),
            PasteSummary => self.change_view(Setting::PasteSummary, false),
            Diffs => self.change_view(Setting::Diffs, false),
            WorkerList => return self.shortcut_picker(B::Workers),
            Status => return self.shortcut_picker(B::Status),
            UsageHistory => self.usage_shortcut(),
            ChangeDirectory => self.directory_shortcut(),
            Debug => return self.shortcut_picker(B::Debug),
            Stats => return self.shortcut_picker(B::Stats),
            RenameActive | CompactActive => return self.session_shortcut(action),
            ToggleSummary => {
                if self.prompt_shortcut_ready() {
                    self.toggle_summary();
                }
            }
            Media => return self.shortcut_picker(B::Media),
            PromptMedia => return self.request_draft_media(),
            HistoryPrevious | HistoryNext => {
                let next = action == HistoryNext;
                if self.worker_parent.is_none()
                    && self.overlay.is_none()
                    && !self.move_prompt_row(next, true)
                {
                    self.recall_prompt(next, !next, recall, protect);
                }
            }
            Export => return self.shortcut_picker(B::Export),
            ExportProject => return self.shortcut_export(crate::tui::export::Preset::Project),
            ExportTemp => return self.shortcut_export(crate::tui::export::Preset::Temporary),
            Move => return self.shortcut_picker(B::Move),
            Open => return self.shortcut_picker(B::Open),
            Worktrees => return self.shortcut_picker(B::Worktrees),
            Timeline => return self.shortcut_picker(B::Timeline),
            Find => return self.shortcut_picker(B::Find),
            Diff => return self.shortcut_picker(B::Diff),
            Aside => return self.shortcut_picker(B::Aside),
            UndoTurn | RedoTurn => return self.shortcut_turn(action == RedoTurn),
            Queue => return self.shortcut_picker(B::Queue),
            Models => return self.shortcut_picker(B::Model),
            Agents => return self.shortcut_picker(B::Agent),
            Variants => return self.shortcut_picker(B::Variants),
            Skills => return self.shortcut_picker(B::Skills),
            Mcp => return self.shortcut_picker(B::Mcps),
            Connect => return self.shortcut_picker(B::Connect),
            Diagnostics => return self.shortcut_picker(B::Diagnostics),
            Jobs => return self.shortcut_picker(B::Jobs),
            Terminal => return self.shortcut_picker(B::Terminal),
            SelectTerminal => {
                return self.request_terminal(TerminalRequest::Control(Control::List))
            }
            HideTerminal => return self.request_terminal(TerminalRequest::Control(Control::Hide)),
            NewTerminal => return self.request_terminal(TerminalRequest::Control(Control::New)),
            FocusTerminal => return self.request_terminal(TerminalRequest::Focus),
            Todos => return self.shortcut_picker(B::Todos),
            Highlights => return self.shortcut_picker(B::Highlights),
            Lineage => return self.shortcut_picker(B::Lineage),

            PreviousMessage | NextMessage => self.adjacent_message(action == NextMessage, false),
            PreviousPrompt | NextPrompt => self.adjacent_prompt(action == NextPrompt),
            LastPrompt => self.last_prompt(),
            Palette => self.open_palette(),
            Help => self.open_help(),
            BrowseKeys => {
                self.open_help();
                self.help_scroll.toggle_browser();
            }
            DebugPanel => return self.open_debug("panel", false),
            Console => return self.open_debug("console", false),
            Fork => return self.fork_picker(false),
            ClearPrompt => self.clear_prompt(protect),
            QueuePrompt => return self.queue_shortcut(),
            StashPrompt | RestorePrompt => self.draft_shortcut(action == RestorePrompt),
            StashList if self.worker_parent.is_some() => self.worker_notice(),
            StashList => self.open_stash(),
            Recent | RecentReverse => return self.cycle_recent_request(action == RecentReverse),
            Favorite | FavoriteReverse => {
                return self.cycle_favorite_request(action == FavoriteReverse)
            }
            Sessions => return vec![Effect::OpenSessions],
            New if self.worker_parent.is_some() || !self.tab_idle() => {
                self.push_notice(
                    NoticeKind::Warning,
                    "Open a new session from an idle primary chat.",
                );
            }
            New => return vec![Effect::NewSession],
            Agent | PreviousAgent | Variant => {
                return self.cycle_primary_or_variant(action == PreviousAgent, action == Variant)
            }
            Mode if self.worker_parent.is_some() => self.worker_notice(),
            Mode => return self.toggle_mode(),
            Settings => self.open_view(),
            Thinking => self.change_view(Setting::Thinking, false),
            Tools => self.change_view(Setting::Tools, false),
            MoveLeft | MoveRight | SelectLeft | SelectRight => self.move_prompt(
                matches!(action, MoveRight | SelectRight),
                false,
                matches!(action, SelectLeft | SelectRight),
            ),
            MoveUp | MoveDown | SelectUp | SelectDown => {
                self.vertical(
                    matches!(action, MoveDown | SelectDown),
                    matches!(action, SelectUp | SelectDown),
                );
            }
            SelectAll => self.composer.select_all(),
            SelectLineStart | SelectLineEnd => {
                self.composer.line_edge(action == SelectLineEnd, true)
            }
            VisualStart | VisualEnd | SelectVisualStart | SelectVisualEnd => self.visual_edge(
                matches!(action, VisualEnd | SelectVisualEnd),
                matches!(action, SelectVisualStart | SelectVisualEnd),
            ),
            SelectBufferStart | SelectBufferEnd => {
                self.composer.select_buffer_edge(action == SelectBufferEnd)
            }
            SelectPreviousWord | SelectNextWord => {
                self.move_prompt(action == SelectNextWord, true, true)
            }
            Backspace => {
                if let Some(effects) = self.review_adjacent_attachment(false) {
                    return effects;
                }
                self.composer.backspace();
                self.refresh_after_file_edit();
                return Vec::new();
            }
            Delete => {
                if let Some(effects) = self.review_adjacent_attachment(true) {
                    return effects;
                }
                self.composer.delete();
            }
            DropLine => self.composer.delete_line(None),
            DropToEnd | DropToStart => self.composer.delete_line(Some(action == DropToEnd)),
            Undo | Redo => self.undo_draft_edit(action == Redo, true),
            // A shortcut changes text only. It cannot make an imported,
            // pasted or edited command newly eligible for execution.
            Newline => self.composer.insert_char('\n'),
            LineStart | LineEnd => self.composer.line_edge(action == LineEnd, false),
            BufferStart | BufferEnd => self.composer.buffer_edge(action == BufferEnd, false),
            PreviousWord | NextWord => self.move_prompt(action == NextWord, true, false),
            DropWord => self.composer.delete_previous_word(),
            DeleteWord => self.composer.delete_word(true),
        }
        if action.editor() {
            self.refresh_completion_overlay();
        }
        Vec::new()
    }

    pub(in crate::tui) fn cycle_primary_or_variant(
        &mut self,
        reverse: bool,
        variant: bool,
    ) -> Vec<Effect> {
        if self.worker_parent.is_some() {
            self.worker_notice();
        } else if self.busy || self.cancelling {
            self.push_notice(
                NoticeKind::Warning,
                "Wait for this turn to finish before changing the agent or reasoning effort.",
            );
        } else if variant {
            return self.stage_variant(Effect::CycleVariant, false);
        } else {
            return self.cycle_agent(reverse);
        }
        Vec::new()
    }
}
