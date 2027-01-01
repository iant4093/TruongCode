//! Trusted, per-user bindings for the terminal. Keyboard configuration
//! chooses existing actions by name, never bytes to replay into another
//! mode. Invalid replacements do not displace a working keymap.
mod actions;
mod activity;
pub(super) use activity::{Activity, ActivityHints};
mod bindings;
pub(super) mod browser;
mod diff;
#[cfg(test)]
mod edit_tests;
pub(super) mod editor;
mod help;
mod hints;
mod picker;
mod profile;
#[cfg(test)]
mod profile_tests;
mod store;
mod terminal_menu;
pub(super) use terminal_menu::TerminalMenuKeys;
#[cfg(test)]
mod tests;
mod worktree;

use self::bindings::Stroke;
use super::media::pip::Control as PipControl;
use super::{display::TranscriptDisplay, preference_store};
use crossterm::event::KeyEvent;
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::{fmt, path::Path};

pub(super) const FILE: &str = "tui-keys.json";
const MAX_BYTES: u64 = 16 * 1024;

macro_rules! actions {
    ($($action:ident => ($id:literal,$name:literal,$defaults:literal)),+ $(,)?) => {
        #[derive(Copy,Clone,Debug,PartialEq,Eq)]
        pub(super) enum Action { $($action),+ }
        impl Action {
            const ALL:&'static [Self]=&[$(Self::$action),+];
            pub(super) fn id(self)->&'static str {match self {$(Self::$action => $id),+}}
            fn label(self)->&'static str {match self {$(Self::$action => $name),+}}
            fn defaults(self)->&'static str {match self {$(Self::$action => $defaults),+}}
        }
    };
}
actions! {
    Leader => ("leader","Shortcut prefix","ctrl+x"),
    NextTab => ("session.tab.next","Next tab","ctrl+tab,<leader>]"),
    PreviousTab => ("session.tab.previous","Previous tab","ctrl+shift+tab,<leader>["),
    CloseTab => ("session.tab.close","Close tab","ctrl+shift+w,<leader>d"),
    ReopenTab => ("session.tab.reopen","Reopen tab","ctrl+shift+t,<leader>u"),
    Tabs => ("session.tab.list","Find tabs","<leader>t"),
    Sessions => ("session.list","Find sessions","ctrl+l,ctrl+r"),
    New => ("session.new","New session","ctrl+n"),
    Agent => ("agent.cycle","Next primary agent","shift+tab"),
    PreviousAgent => ("agent.cycle.reverse","Previous primary agent","f4"),
    Variant => ("variant.cycle","Cycle reasoning effort","ctrl+t"),
    Mode => ("mode.cycle","Toggle Build / Plan","tab"),
    Settings => ("settings.open","Display settings","f3"),
    Thinking => ("session.thinking.toggle","Toggle thinking","f6"),
    Tools => ("session.tool.details","Toggle tool details","f7"),
    Tab1 => ("session.tab.select.1","Switch to tab 1","ctrl+1"),
    Tab2 => ("session.tab.select.2","Switch to tab 2","ctrl+2"),
    Tab3 => ("session.tab.select.3","Switch to tab 3","ctrl+3"),
    Tab4 => ("session.tab.select.4","Switch to tab 4","ctrl+4"),
    Tab5 => ("session.tab.select.5","Switch to tab 5","ctrl+5"),
    Tab6 => ("session.tab.select.6","Switch to tab 6","ctrl+6"),
    Tab7 => ("session.tab.select.7","Switch to tab 7","ctrl+7"),
    Tab8 => ("session.tab.select.8","Switch to tab 8","ctrl+8"),
    Tab9 => ("session.tab.select.9","Switch to tab 9","ctrl+9"),
    Tab10 => ("session.tab.select.10","Switch to tab 10","ctrl+0"),
    Pin1 => ("session.quick_switch.1","Open pinned chat 1","alt+1"),
    Pin2 => ("session.quick_switch.2","Open pinned chat 2","alt+2"),
    Pin3 => ("session.quick_switch.3","Open pinned chat 3","alt+3"),
    Pin4 => ("session.quick_switch.4","Open pinned chat 4","alt+4"),
    Pin5 => ("session.quick_switch.5","Open pinned chat 5","alt+5"),
    Pin6 => ("session.quick_switch.6","Open pinned chat 6","alt+6"),
    Pin7 => ("session.quick_switch.7","Open pinned chat 7","alt+7"),
    Pin8 => ("session.quick_switch.8","Open pinned chat 8","alt+8"),
    Pin9 => ("session.quick_switch.9","Open pinned chat 9","alt+9"),
    HistoryBack => ("session.tab.history.back","Back in tab history","<leader>{"),
    HistoryForward => ("session.tab.history.forward","Forward in tab history","<leader>}"),
    UnreadNext => ("session.tab.next_unread","Next unread tab","alt+shift+down"),
    UnreadPrevious => ("session.tab.previous_unread","Previous unread tab","alt+shift+up"),
    Parent => ("session.parent","Parent chat","<leader>up"),
    Child => ("session.child.open","First worker chat","<leader>down"),
    NextSibling => ("session.child.next","Next sibling worker","<leader>right"),
    PreviousSibling => ("session.child.previous","Previous sibling worker","<leader>left"),
    First => ("session.first","First message","ctrl+home,ctrl+g"),
    Latest => ("session.last","Follow latest message","ctrl+end"),
    PageUp => ("session.page.up","Page up in chat","pageup"),
    PageDown => ("session.page.down","Page down in chat","pagedown"),
    HalfPageUp => ("session.half.page.up","Half page up (additional key)","none"),
    HalfPageDown => ("session.half.page.down","Half page down (additional key)","none"),
    LineUp => ("session.line.up","One line up (additional key)","none"),
    LineDown => ("session.line.down","One line down (additional key)","none"),
    NextMessage => ("session.message.next","Next message","alt+pagedown"),
    PreviousMessage => ("session.message.previous","Previous message","alt+pageup"),
    NextPrompt => ("session.message.user.next","Next prompt (additional key)","none"),
    PreviousPrompt => ("session.message.user.previous","Previous prompt (additional key)","none"),
    LastPrompt => ("session.messages_last_user","Last prompt","alt+end"),
    Overview => ("session.overview","Open session overview","<leader>="),
    Sidebar => ("session.sidebar.toggle","Toggle session sidebar","none"),
    Scrollbar => ("session.toggle.scrollbar","Toggle scrollbar","none"),
    Exploration => ("session.toggle.exploration_grouping","Group related tool calls","none"),
    Verbosity => ("session.verbosity.cycle","Cycle transcript verbosity","none"),
    Animations => ("app.toggle.animations","Toggle animations","none"),
    FileContext => ("app.toggle.file_context","Toggle file context","none"),
    TerminalTitle => ("terminal.title.toggle","Toggle terminal title","none"),
    Themes => ("theme.switch","Switch theme","none"),
    ThemeMode => ("theme.switch_mode","Switch light and dark mode","none"),
    ThemeLock => ("theme.mode.lock","Lock or unlock theme mode","none"),
    Reload => ("location.reload","Reload workspace","<leader>r"),
    PasteSummary => ("app.toggle.paste_summary","Toggle paste summary","none"),
    Diffs => ("app.toggle.diffwrap","Cycle diff wrapping","none"),
    Palette => ("command.palette.show","Command palette (additional key)","none"),
    Help => ("help.show","Show help (additional key)","none"),
    BrowseKeys => ("which-key.toggle","Browse shortcuts by group","none"),
    KeysLayout => ("which-key.layout.toggle","Shortcuts · Toggle details","none"),
    KeysPending => ("which-key.pending.toggle","Shortcuts · Preview prefix keys","none"),
    KeysPrevious => ("which-key.group.previous","Shortcuts · Previous group","none"),
    KeysNext => ("which-key.group.next","Shortcuts · Next group","none"),
    KeysUp => ("which-key.scroll.up","Shortcuts · Scroll up","none"),
    KeysDown => ("which-key.scroll.down","Shortcuts · Scroll down","none"),
    KeysPageUp => ("which-key.page.up","Shortcuts · Page up","none"),
    KeysPageDown => ("which-key.page.down","Shortcuts · Page down","none"),
    KeysHome => ("which-key.home","Shortcuts · First row","none"),
    KeysEnd => ("which-key.end","Shortcuts · Last row","none"),
    DebugPanel => ("app.debug","Debug panel","none"),
    Console => ("app.console","Debug console","none"),
    ClearPrompt => ("prompt.clear","Clear prompt","none"),
    AutocompletePrevious => ("prompt.autocomplete.prev","Previous completion","up"),
    AutocompleteNext => ("prompt.autocomplete.next","Next completion","down"),
    AutocompleteHide => ("prompt.autocomplete.hide","Hide completions","none"),
    AutocompleteSelect => ("prompt.autocomplete.select","Choose completion","none"),
    AutocompleteComplete => ("prompt.autocomplete.complete","Complete or open folder","tab"),
    HistoryPrevious => ("prompt.history.previous","Previous prompt at the top row","up"),
    HistoryNext => ("prompt.history.next","Next prompt at the bottom row","down"),
    PromptMedia => ("prompt.images.view","View draft attachments","none"),
    PromptEditor => ("prompt.editor","Edit draft in external editor","<leader>e"),
    ClearEditorContext => ("prompt.editor_context.clear","Clear editor context","<leader>h"),
    QueuePrompt => ("prompt.queue","Queue prompt during a turn","<leader>return"),
    BusySteer => ("prompt.steer.busy","Steer an active turn with Enter","none"),
    QueuedSteer => ("prompt.steer.queued","Steer a queued line with Enter","none"),
    StashPrompt => ("prompt.stash","Stash prompt","f9"),
    RestorePrompt => ("prompt.stash.pop","Restore latest stashed prompt","shift+f9"),
    StashList => ("prompt.stash.list","Browse drafts","f10,shift+f10"),
    StashDelete => ("stash.delete","Stash · Review memory draft removal","ctrl+d"),
    Fork => ("session.fork","Review a fork point","<leader>b"),
    Recent => ("model.cycle_recent","Next recent model","f2"),
    RecentReverse => ("model.cycle_recent_reverse","Previous recent model","shift+f2"),
    Favorite => ("model.cycle_favorite","Next favorite model","ctrl+f2,<leader>."),
    FavoriteReverse => ("model.cycle_favorite_reverse","Previous favorite model","ctrl+shift+f2,<leader>comma"),
    WorkerList => ("session.child.first","Browse workers","none"),
    Status => ("opencode.status","Show session status","none"),
    UsageHistory => ("usage.show","Inspect usage by reply","none"),
    ChangeDirectory => ("session.cd","Prepare a working directory change","none"),
    Debug => ("opencode.debug","Show debug info","none"),
    Stats => ("stats.show","Activity and usage stats","none"),
    RenameActive => ("session.rename","Rename this chat","none"),
    CompactActive => ("session.compact","Review compaction for this chat","none"),
    ToggleSummary => ("session.compaction.toggle","Toggle compaction summary (additional key)","none"),
    Media => ("session.media.view","Open session gallery","<leader>i"),
    PipToggle => ("media.pip.toggle","PiP · Play or pause","shift+f5"),
    PipExpand => ("media.pip.expand","PiP · Return to viewer","shift+f6"),
    PipClose => ("media.pip.close","PiP · Close","shift+f7"),
    CopyReply => ("messages.copy","Copy last assistant message","none"),
    CopyId => ("session.copy.id","Copy session ID","none"),
    CopyChat => ("session.copy","Review copying the session transcript","none"),
    Export => ("session.export","Review export options","<leader>x"),
    ExportProject => ("session.export.project","Review export to project","none"),
    ExportTemp => ("session.export.temp","Review temporary export","none"),
    Move => ("session.move","Review moving this chat","none"),
    Open => ("open.menu","Browse projects","<leader>p"),
    Worktrees => ("worktree.list","Browse worktrees","<leader>w"),
    WorktreeNew => ("dialog.move_session.new","Worktrees · Stage a chat in a new checkout","ctrl+a"),
    WorktreeMove => ("dialog.move_session.move","Worktrees · Review moving the chat","none"),
    WorktreeDelete => ("dialog.move_session.delete","Worktrees · Review removal","ctrl+d"),
    WorktreeRefresh => ("dialog.move_session.refresh","Worktrees · Refresh checkouts","f5,ctrl+r"),
    WorktreeGenerate => ("dialog.worktree.generate","Worktree name · Suggest a name","tab"),
    Timeline => ("session.timeline","Session timeline","none"),
    Find => ("session.find","Find messages","ctrl+f"),
    FindNext => ("session.find.next","Find · Next match","f3"),
    FindPrevious => ("session.find.previous","Find · Previous match","shift+f3"),
    PickerPrevious => ("dialog.select.prev","Pickers · Previous item","up"),
    PickerNext => ("dialog.select.next","Pickers · Next item","down,ctrl+n"),
    PickerPageUp => ("dialog.select.page_up","Pickers · Previous page","pageup"),
    PickerPageDown => ("dialog.select.page_down","Pickers · Next page","pagedown"),
    PickerHome => ("dialog.select.home","Pickers · First item","home"),
    PickerEnd => ("dialog.select.end","Pickers · Last item","end"),
    PickerSubmit => ("dialog.select.submit","Pickers · Choose the visible item","none"),
    ModelFavorite => ("model.dialog.favorite","Models · Add or remove a favorite","ctrl+f"),
    ModelConnect => ("model.dialog.provider","Models · Connect the selected provider","ctrl+a"),
    SessionPin => ("session.pin.toggle","Sessions · Pin or unpin the selected chat","ctrl+f"),
    PermissionFullscreen => ("permission.prompt.fullscreen","Permission prompt · Toggle full screen","ctrl+f"),
    Diff => ("diff.open","Review session edits","none"),
    Aside => ("session.aside","Review a side question","none"),
    AsideFullscreen => ("btw.toggle_fullscreen","Side question · Toggle full screen","ctrl+f"),
    AsideClose => ("btw.close","Side question · Close the thread","none"),
    UndoTurn => ("session.undo","Review latest queued prompt or undo a turn","none"),
    RedoTurn => ("session.redo","Review redoing the last undone turn","none"),
    Queue => ("session.queued_prompts","Inspect queued prompts","<leader>q"),
    QueueUndo => ("queued_prompt.undo","Queue · Restore or append to draft","ctrl+u"),
    QueueDelete => ("queued_prompt.delete","Queue · Review removal","ctrl+d"),
    Models => ("model.list","Choose model","<leader>m"),
    Agents => ("agent.list","Choose agent","none"),
    Variants => ("variant.list","Choose reasoning effort","none"),
    Skills => ("prompt.skills","Browse skills","f5"),
    Mcp => ("mcp.list","MCP manager","none"),
    McpToggle => ("dialog.mcp.toggle","MCP · Review connecting or disconnecting","none"),
    Connect => ("provider.connect","Connect a provider","none"),
    Diagnostics => ("diagnostics.list","Browse diagnostics","<leader>l"),
    Jobs => ("jobs.list","Inspect background shells","none"),
    WorkerUp => ("composer.subagent.up","Workers · Previous worker","up"),
    WorkerDown => ("composer.subagent.down","Workers · Next worker","down"),
    WorkerSelect => ("composer.subagent.select","Workers · Inspect or open","none"),
    WorkerStop => ("composer.subagent.interrupt","Workers · Review stop","ctrl+d"),
    WorkerActivity => ("composer.subagent.toggle-activity","Workers · Switch active and recorded lists (additional key)","none"),
    JobUp => ("composer.shell.up","Jobs · Previous shell","up"),
    JobDown => ("composer.shell.down","Jobs · Next shell","down"),
    JobSelect => ("composer.shell.select","Jobs · View shell output","none"),
    JobStop => ("composer.shell.kill","Jobs · Review stop","ctrl+d"),
    Terminal => ("terminal.toggle","Toggle the terminal","<leader>;"),
    SelectTerminal => ("terminal.select","Select terminal","none"),
    TerminalUp => ("composer.terminal.up","Terminals · Previous terminal","up,k"),
    TerminalDown => ("composer.terminal.down","Terminals · Next terminal","down,j"),
    TerminalSelect => ("composer.terminal.select","Terminals · Select terminal","none"),
    HideTerminal => ("terminal.close","Hide terminal","none"),
    NewTerminal => ("session.terminal","New terminal","none"),
    FocusTerminal => ("pane.focus.right","Focus docked terminal","none"),
    Todos => ("todos.list","Show tasks","none"),
    Highlights => ("highlights.list","Show highlights","none"),
    Lineage => ("session.lineage","Browse session family","none"),
    DiffClose => ("diff.close","Diff · Close","q"),
    DiffDown => ("diff.down","Diff · Move down","j,down"),
    DiffUp => ("diff.up","Diff · Move up","k,up"),
    DiffPageDown => ("diff.page.down","Diff · Page down","pagedown,ctrl+f"),
    DiffPageUp => ("diff.page.up","Diff · Page up","pageup,ctrl+b"),
    DiffHalfDown => ("diff.half_page.down","Diff · Half page down","ctrl+d"),
    DiffHalfUp => ("diff.half_page.up","Diff · Half page up","ctrl+u"),
    DiffFirst => ("diff.first","Diff · First row","home"),
    DiffLast => ("diff.last","Diff · Last row","shift+g,end"),
    DiffNextHunk => ("diff.next_hunk","Diff · Next hunk","]"),
    DiffPrevHunk => ("diff.previous_hunk","Diff · Previous hunk","["),
    DiffNextFile => ("diff.next_file","Diff · Next file","n,alt+down"),
    DiffPrevFile => ("diff.previous_file","Diff · Previous file","p,alt+up"),
    DiffTree => ("diff.toggle_file_tree","Diff · Toggle file tree","b"),
    DiffSingle => ("diff.single_patch","Diff · One file or all files","s"),
    DiffChoose => ("diff.switch_source","Diff · Choose source","d"),
    DiffView => ("diff.toggle_view","Diff · Split or unified","v"),
    DiffFull => ("diff.toggle_fullscreen","Diff · Toggle chat pane","f"),
    DiffMark => ("diff.mark_reviewed","Diff · Mark reviewed","m"),
    DiffWrap => ("diff.toggle_wrap","Diff · Wrap long lines","w"),
    DiffHelp => ("diff.help","Diff · Show keyboard help","?"),
    MoveLeft => ("input.move.left","Move left","left"),
    MoveRight => ("input.move.right","Move right","right"),
    MoveUp => ("input.move.up","Move up in draft","none"),
    MoveDown => ("input.move.down","Move down in draft","none"),
    SelectLeft => ("input.select.left","Select left","shift+left"),
    SelectRight => ("input.select.right","Select right","shift+right"),
    SelectUp => ("input.select.up","Select up","shift+up"),
    SelectDown => ("input.select.down","Select down","shift+down"),
    SelectAll => ("input.select.all","Select all (additional key)","none"),
    SelectLineStart => ("input.select.line.home","Select to line start","ctrl+shift+a"),
    SelectLineEnd => ("input.select.line.end","Select to line end","ctrl+shift+e"),
    VisualStart => ("input.visual.line.home","Wrapped row start","alt+a"),
    VisualEnd => ("input.visual.line.end","Wrapped row end","alt+e"),
    SelectVisualStart => ("input.select.visual.line.home","Select to wrapped row start","alt+shift+a"),
    SelectVisualEnd => ("input.select.visual.line.end","Select to wrapped row end","alt+shift+e"),
    SelectBufferStart => ("input.select.buffer.home","Select to draft start","shift+home"),
    SelectBufferEnd => ("input.select.buffer.end","Select to draft end","shift+end"),
    SelectPreviousWord => ("input.select.word.backward","Select previous word","ctrl+shift+left,alt+shift+left,alt+shift+b"),
    SelectNextWord => ("input.select.word.forward","Select next word","ctrl+shift+right,alt+shift+right,alt+shift+f"),
    Backspace => ("input.backspace","Delete left","backspace,shift+backspace"),
    Delete => ("input.delete","Delete right","ctrl+d,delete,shift+delete"),
    DropLine => ("input.delete.line","Delete line or selection","ctrl+shift+d"),
    DropToEnd => ("input.delete.to.line.end","Delete to line end","alt+k"),
    DropToStart => ("input.delete.to.line.start","Delete to line start","alt+u"),
    Undo => ("input.undo","Undo draft edit","ctrl+-,alt+-"),
    Redo => ("input.redo","Redo draft edit","ctrl+.,alt+."),
    Newline => ("input.newline","Insert line break","shift+enter,alt+enter,ctrl+enter,ctrl+j"),
    LineStart => ("input.line.home","Logical line start","ctrl+a,home"),
    LineEnd => ("input.line.end","Logical line end","ctrl+e,end"),
    BufferStart => ("input.buffer.home","Draft start","none"),
    BufferEnd => ("input.buffer.end","Draft end","none"),
    NextWord => ("input.word.forward","Next word","ctrl+right,alt+right,alt+f"),
    PreviousWord => ("input.word.backward","Previous word","ctrl+left,alt+left,alt+b"),
    DropWord => ("input.delete.word.backward","Delete previous word","ctrl+w,alt+backspace,ctrl+backspace"),
    DeleteWord => ("input.delete.word.forward","Delete next word","ctrl+delete,alt+delete,alt+d"),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Prompt,
    Diff,
    Queue,
    Busy,
    EmptyBusy,
    Find,
    Permission,
    Aside,
    Models,
    Stash,
    Mcp,
    Sessions,
    Picker,
    Workers,
    Jobs,
    TerminalMenu,
    Worktree,
    WorktreeName,
    Autocomplete,
    KeyBrowser,
    Pip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PopupKey {
    Assigned(Action),
    Disabled,
}

impl Action {
    // Search only. Dispatch and configuration still require a complete ID.
    pub(super) fn matches_search_id(self, query: &str) -> bool {
        self.id() == query
            || (self.id().starts_with(query)
                && !Self::ALL
                    .iter()
                    .any(|other| *other != self && other.id().starts_with(query)))
    }

    fn copy_target(self) -> Option<super::state::CopyTarget> {
        use super::state::CopyTarget;
        match self {
            Self::CopyReply => Some(CopyTarget::Reply),
            Self::CopyId => Some(CopyTarget::Id),
            Self::CopyChat => Some(CopyTarget::Chat),
            _ => None,
        }
    }

    fn enter_steer(self) -> bool {
        matches!(self, Self::BusySteer | Self::QueuedSteer)
    }

    fn pip_function(self) -> Option<u8> {
        match self {
            Self::PipToggle => Some(5),
            Self::PipExpand => Some(6),
            Self::PipClose => Some(7),
            _ => None,
        }
    }

    fn scope(self) -> Scope {
        match self {
            Self::PipToggle | Self::PipExpand | Self::PipClose => Scope::Pip,
            Self::QueueUndo | Self::QueueDelete => Scope::Queue,
            Self::WorktreeNew
            | Self::WorktreeMove
            | Self::WorktreeDelete
            | Self::WorktreeRefresh => Scope::Worktree,
            Self::WorktreeGenerate => Scope::WorktreeName,
            Self::WorkerUp
            | Self::WorkerDown
            | Self::WorkerSelect
            | Self::WorkerStop
            | Self::WorkerActivity => Scope::Workers,
            Self::JobUp | Self::JobDown | Self::JobSelect | Self::JobStop => Scope::Jobs,
            Self::TerminalUp | Self::TerminalDown | Self::TerminalSelect => Scope::TerminalMenu,
            Self::BusySteer => Scope::Busy,
            Self::QueuedSteer => Scope::EmptyBusy,
            Self::FindNext | Self::FindPrevious => Scope::Find,
            Self::ModelFavorite | Self::ModelConnect => Scope::Models,
            Self::StashDelete => Scope::Stash,
            Self::McpToggle => Scope::Mcp,
            Self::SessionPin => Scope::Sessions,
            Self::PickerPrevious
            | Self::PickerNext
            | Self::PickerPageUp
            | Self::PickerPageDown
            | Self::PickerHome
            | Self::PickerEnd
            | Self::PickerSubmit => Scope::Picker,
            Self::PermissionFullscreen => Scope::Permission,
            Self::AsideFullscreen | Self::AsideClose => Scope::Aside,
            Self::AutocompletePrevious
            | Self::AutocompleteNext
            | Self::AutocompleteHide
            | Self::AutocompleteSelect
            | Self::AutocompleteComplete => Scope::Autocomplete,
            _ if self.browser_keys().is_some() => Scope::KeyBrowser,
            _ if self.review() => Scope::Diff,
            _ => Scope::Prompt,
        }
    }

    // In OpenCode these can share one shortcut. The draft browser owns
    // it while attachments are staged and the session browser otherwise.
    fn shares_media_key(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::PromptMedia, Self::Media) | (Self::Media, Self::PromptMedia)
        )
    }

    fn overlaps(self, other: Self) -> bool {
        self.scope() == other.scope() && !self.shares_media_key(other)
            || matches!(
                (self.scope(), other.scope()),
                (Scope::Pip, Scope::Prompt) | (Scope::Prompt, Scope::Pip)
            )
            || self == Self::PickerSubmit
                && matches!(
                    other.scope(),
                    Scope::Models | Scope::Sessions | Scope::Worktree
                )
            || other == Self::PickerSubmit
                && matches!(
                    self.scope(),
                    Scope::Models | Scope::Sessions | Scope::Worktree
                )
            || self == Self::BrowseKeys && other.scope() == Scope::KeyBrowser
            || other == Self::BrowseKeys && self.scope() == Scope::KeyBrowser
            || self == Self::Leader
                && matches!(
                    other.scope(),
                    Scope::Queue
                        | Scope::Autocomplete
                        | Scope::Workers
                        | Scope::Jobs
                        | Scope::TerminalMenu
                        | Scope::Worktree
                        | Scope::WorktreeName
                        | Scope::Stash
                        | Scope::Mcp
                )
            || other == Self::Leader
                && matches!(
                    self.scope(),
                    Scope::Queue
                        | Scope::Autocomplete
                        | Scope::Workers
                        | Scope::Jobs
                        | Scope::TerminalMenu
                        | Scope::Worktree
                        | Scope::WorktreeName
                        | Scope::Stash
                        | Scope::Mcp
                )
    }

    fn from_id(name: &str) -> Option<Self> {
        let canonical = match name {
            "opencode.settings" => "settings.open",
            "session.toggle.thinking" => "session.thinking.toggle",
            "messages_copy" => "messages.copy",
            "session_copy" => "session.copy",
            "session_rename" => "session.rename",
            "session_compact" => "session.compact",
            "stats.open" => "stats.show",
            "model_favorite_toggle" => "model.dialog.favorite",
            "session_pin_toggle" => "session.pin.toggle",
            "editor_open" => "prompt.editor",
            "prompt_editor_context_clear" => "prompt.editor_context.clear",
            "prompt_stash" => "prompt.stash",
            "input_clear" => "prompt.clear",
            "prompt_queue" => "prompt.queue",
            "queued_prompt_delete" => "queued_prompt.delete",
            "prompt_stash_pop" => "prompt.stash.pop",
            "prompt_stash_list" => "prompt.stash.list",
            other => other,
        };
        Self::ALL.iter().copied().find(|a| a.id() == canonical)
    }

    fn repeatable(self) -> bool {
        use Action::*;
        matches!(
            self,
            PageUp
                | PageDown
                | HalfPageUp
                | HalfPageDown
                | LineUp
                | LineDown
                | MoveLeft
                | MoveRight
                | MoveUp
                | MoveDown
                | SelectLeft
                | SelectRight
                | SelectUp
                | SelectDown
                | NextWord
                | PreviousWord
                | SelectPreviousWord
                | SelectNextWord
        )
    }

    fn editor(self) -> bool {
        self.id().starts_with("input.")
    }
    // Never register Enter or Escape as ordinary composer shortcuts.
    // Their implicit bindings belong exclusively to the visible popup.
    fn initial_keys(self) -> Option<Vec<Stroke>> {
        match self {
            // Ctrl+P belongs to the built-in palette elsewhere and is
            // intentionally rejected by the generic shortcut parser.
            Self::PickerPrevious => self.parse("up,ctrl+p"),
            // As with Ctrl+P, keep this default out of the global parser.
            Self::WorktreeMove => Some(vec![Stroke::MOVE_REVIEW]),
            Self::McpToggle => Some(vec![Stroke::MCP_SPACE]),
            Self::AutocompleteHide => Some(vec![Stroke::ESCAPE]),
            Self::AutocompleteSelect
            | Self::WorkerSelect
            | Self::JobSelect
            | Self::TerminalSelect
            | Self::PickerSubmit => Some(vec![Stroke::PLAIN_ENTER]),
            _ => self.parse(self.browser_keys().unwrap_or_else(|| self.defaults())),
        }
    }

    fn parse(self, raw: &str) -> Option<Vec<Stroke>> {
        if raw.trim().eq_ignore_ascii_case("none") {
            return Some(Vec::new());
        }
        // Opt-in to steering admits exactly one stroke, never a general
        // Enter binding. Find's own optional Enter only cycles search hits.
        if self.enter_steer() {
            return Stroke::plain_enter(raw).map(|key| vec![key]);
        }
        let mut keys: Vec<Stroke> = Vec::new();
        for key in raw.split(',') {
            let key = if self == Self::McpToggle && key.eq_ignore_ascii_case("space") {
                Stroke::MCP_SPACE
            } else if self == Self::WorktreeMove && key.eq_ignore_ascii_case("ctrl+m") {
                Stroke::MOVE_REVIEW
            } else if matches!(
                self.scope(),
                Scope::Autocomplete
                    | Scope::Picker
                    | Scope::Workers
                    | Scope::Jobs
                    | Scope::TerminalMenu
            ) {
                Stroke::popup_key(key)?
            } else if self.scope() == Scope::KeyBrowser {
                Stroke::browser_key(key)?
            } else if self == Self::FindNext {
                Stroke::plain_enter(key).or_else(|| Stroke::parse(key))?
            } else {
                Stroke::parse(key)?
            };
            if keys.len() >= 4
                || self == Self::Leader && key.leader
                || !key.accepted_by(self)
                || keys
                    .iter()
                    .any(|other| other.matches(key) || key.matches(*other))
            {
                return None;
            }
            keys.push(key);
        }
        Some(keys)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Binding {
    action: Action,
    keys: Vec<Stroke>,
    previous: Vec<Stroke>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct Keymap(Vec<Binding>, Option<profile::Profile>);

// Keep the four visible controls bound to the same keys until the movie
// retires. The snapshot contains only parsed strokes and the leader label.
#[derive(PartialEq, Eq)]
pub(super) struct PipKeys {
    controls: [(PipControl, [Option<Stroke>; 4]); 4],
    prefix: String,
}

impl PipKeys {
    pub(super) fn complete(&self) -> bool {
        self.controls
            .iter()
            .all(|(_, keys)| keys.iter().any(Option::is_some))
    }

    pub(super) fn uses_leader(&self) -> bool {
        self.controls
            .iter()
            .any(|(_, keys)| keys.iter().flatten().any(|key| key.leader))
    }

    pub(super) fn resolve(&self, key: KeyEvent, leader: bool) -> Option<PipControl> {
        self.bound(Stroke::pressed(key, leader))
    }

    fn bound(&self, stroke: Stroke) -> Option<PipControl> {
        self.controls.iter().find_map(|(control, keys)| {
            keys.iter()
                .flatten()
                .any(|key| key.matches(stroke))
                .then_some(*control)
        })
    }

    pub(super) fn label(&self, control: PipControl) -> Option<String> {
        let (_, keys) = self
            .controls
            .iter()
            .find(|(candidate, _)| *candidate == control)?;
        let key = keys.iter().flatten().next()?;
        // One complete chord fits even in the narrowest player. Keep the
        // existing compact modifier spelling and avoid truncating the suffix.
        let prefix = self.prefix.split(" / ").next().unwrap_or_default();
        let prefix = if prefix == "Ctrl+X/F11" {
            "Ctrl+X"
        } else {
            prefix
        };
        let label = key.label(prefix).replace("Ctrl+Shift+", "Ctrl+⇧+");
        Some(if key.leader && label.chars().count() > 10 {
            key.label("Leader")
        } else {
            label
        })
    }
}

impl Keymap {
    fn pip_function(&self, number: u8) -> Option<Stroke> {
        use crossterm::event::{KeyCode, KeyModifiers as Mods};
        [Mods::SHIFT, Mods::SHIFT | Mods::CONTROL]
            .into_iter()
            .find_map(|mods| {
                let key = KeyEvent::new(KeyCode::F(number), mods);
                let stroke = Stroke::pressed(key, false);
                (self.unassigned(key) && self.bound_in(stroke, Scope::Pip).is_none())
                    .then_some(stroke)
            })
    }

    pub(super) fn pip_keys(&self, view: TranscriptDisplay) -> PipKeys {
        let mut prefix = String::new();
        let controls = PipControl::ALL.map(|control| {
            let action = match control {
                PipControl::Play => Some(Action::PipToggle),
                PipControl::Expand => Some(Action::PipExpand),
                PipControl::Close => Some(Action::PipClose),
                PipControl::Move => None,
            };
            let mut keys = [None; 4];
            if let Some(binding) = action.and_then(|id| self.get(id)) {
                for (slot, stroke) in keys.iter_mut().zip(&binding.keys) {
                    if stroke.leader {
                        if prefix.is_empty() {
                            prefix = self.prefix(view);
                        }
                        if prefix == "Unbound" {
                            continue;
                        }
                    }
                    *slot = Some(*stroke);
                }
            } else {
                keys[0] = self.pip_function(action.and_then(Action::pip_function).unwrap_or(4));
            }
            (control, keys)
        });
        PipKeys { controls, prefix }
    }
}

impl Keymap {
    pub(super) fn read(directory: &Path, root: &Path) -> Option<Self> {
        let trusted = preference_store::trusted_directory(directory, root)?;
        match preference_store::read_owned(&trusted.join(FILE), MAX_BYTES).ok()? {
            None => Some(Self::default()),
            Some(bytes) => serde_json::from_slice(&bytes).ok(),
        }
    }

    fn get(&self, action: Action) -> Option<&Binding> {
        self.0.iter().find(|b| b.action == action)
    }

    fn bound(&self, stroke: Stroke) -> Option<Action> {
        self.bound_in(stroke, Scope::Prompt)
    }

    pub(super) fn unassigned(&self, key: KeyEvent) -> bool {
        let stroke = Stroke::pressed(key, false);
        self.bound(stroke).is_none() && !self.replaced(stroke)
    }

    fn bound_in(&self, stroke: Stroke, scope: Scope) -> Option<Action> {
        self.0
            .iter()
            .find(|b| b.action.scope() == scope && b.keys.iter().any(|key| key.matches(stroke)))
            .map(|b| b.action)
    }

    /// The Queue overlay owns these keys. Neither disabling nor replacing
    /// a picker binding can consume an unrelated editor or review shortcut.
    pub(super) fn queued_action(&self, key: KeyEvent) -> Option<Action> {
        use crossterm::event::{KeyCode, KeyModifiers};
        if let Some(action) = self.bound_in(Stroke::pressed(key, false), Scope::Queue) {
            return Some(action);
        }
        if key.modifiers != KeyModifiers::CONTROL {
            return None;
        }
        let action = match key.code {
            KeyCode::Char('u' | 'U') => Action::QueueUndo,
            KeyCode::Char('d' | 'D') => Action::QueueDelete,
            _ => return None,
        };
        self.get(action).is_none().then_some(action)
    }

    pub(super) fn queue_undo_enabled(&self) -> bool {
        self.0.is_empty() || !self.active(Action::QueueUndo).is_empty()
    }

    /// Only the focused, nonempty session Find bar calls this. Replacing
    /// F3 in this scope does not change Settings or a diff's own search.
    pub(super) fn find_step(&self, key: KeyEvent) -> Option<isize> {
        use crossterm::event::{KeyCode, KeyModifiers as Mods};
        if key.code == KeyCode::Enter && key.modifiers == Mods::SHIFT {
            return Some(-1);
        }
        match self.bound_in(Stroke::pressed(key, false), Scope::Find) {
            Some(Action::FindNext) => Some(1),
            Some(Action::FindPrevious) => Some(-1),
            None if key.code == KeyCode::F(3) => match key.modifiers {
                Mods::NONE if self.get(Action::FindNext).is_none() => Some(1),
                Mods::SHIFT if self.get(Action::FindPrevious).is_none() => Some(-1),
                _ => None,
            },
            _ => None,
        }
    }

    fn replaced(&self, stroke: Stroke) -> bool {
        self.0.iter().any(|b| {
            b.action.scope() == Scope::Prompt && b.previous.iter().any(|key| key.matches(stroke))
        })
    }

    pub(super) fn has_popup_keys(&self) -> bool {
        self.0
            .iter()
            .any(|b| b.action.scope() == Scope::Autocomplete)
    }

    // A displaced popup key is consumed only while a completion list owns
    // focus. Outside the list the same stroke retains its ordinary owner.
    pub(super) fn popup_key(&self, key: KeyEvent) -> Option<PopupKey> {
        let stroke = Stroke::pressed(key, false);
        if let Some(action) = self.bound_in(stroke, Scope::Autocomplete) {
            return Some(PopupKey::Assigned(action));
        }
        self.0
            .iter()
            .any(|b| {
                b.action.scope() == Scope::Autocomplete
                    && b.previous.iter().any(|k| k.matches(stroke))
            })
            .then_some(PopupKey::Disabled)
    }

    /// Remapping a history action replaces only the edge fallback. Plain
    /// arrows always keep visual movement, popup and tool-card navigation.
    pub(super) fn history_arrow(&self, key: KeyEvent, next: bool) -> bool {
        let action = if next {
            Action::HistoryNext
        } else {
            Action::HistoryPrevious
        };
        self.get(action).is_none_or(|binding| {
            let stroke = Stroke::pressed(key, false);
            binding.keys.iter().any(|k| k.matches(stroke))
        })
    }

    pub(super) fn editor_key(&self, key: KeyEvent, leader: bool) -> bool {
        self.bound(Stroke::pressed(key, leader))
            .is_some_and(Action::editor)
    }

    pub(super) fn copy_suffix(&self, key: KeyEvent) -> Option<super::state::CopyTarget> {
        self.bound(Stroke::pressed(key, true))
            .and_then(Action::copy_target)
    }

    pub(super) fn copy_targets(&self) -> impl Iterator<Item = super::state::CopyTarget> + '_ {
        self.0
            .iter()
            .filter(|binding| !binding.keys.is_empty())
            .filter_map(|binding| binding.action.copy_target())
    }

    pub(super) fn clear_editor_suffix(&self, key: KeyEvent) -> bool {
        let stroke = Stroke::pressed(key, true);
        self.active(Action::ClearEditorContext)
            .iter()
            .any(|key| key.matches(stroke))
    }

    pub(super) fn prompt_editor_suffix(&self, key: KeyEvent) -> bool {
        let stroke = Stroke::pressed(key, true);
        self.active(Action::PromptEditor)
            .iter()
            .any(|key| key.matches(stroke))
    }

    pub(super) fn redo_binding(&self, key: KeyEvent, leader: bool) -> bool {
        self.bound(Stroke::pressed(key, leader)) == Some(Action::RedoTurn)
    }

    pub(super) fn queue_binding(&self, key: KeyEvent, leader: bool) -> bool {
        !self.0.is_empty() && self.bound(Stroke::pressed(key, leader)) == Some(Action::QueuePrompt)
    }

    /// A local filter may reuse an explicit editing binding, but may
    /// never dispatch an action against the draft underneath the modal.
    pub(super) fn editor_binding(&self, key: KeyEvent) -> Option<Action> {
        use crossterm::event::KeyEventKind::{Press, Repeat};
        self.bound(Stroke::pressed(key, false)).filter(|action| {
            action.editor() && (key.kind == Press || key.kind == Repeat && action.repeatable())
        })
    }

    pub(super) fn is_leader(&self, view: TranscriptDisplay, key: KeyEvent) -> bool {
        let stroke = Stroke::pressed(key, false);
        match self.bound(stroke) {
            Some(action) => action == Action::Leader,
            None => self.get(Action::Leader).is_none() && view.leader_key(key),
        }
    }
}

impl<'de> Deserialize<'de> for Keymap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Bindings {
            wrapped: bool,
        }
        impl<'de> de::DeserializeSeed<'de> for Bindings {
            type Value = Keymap;
            fn deserialize<T: Deserializer<'de>>(self, de: T) -> Result<Keymap, T::Error> {
                de.deserialize_map(self)
            }
        }
        impl<'de> Visitor<'de> for Bindings {
            type Value = Keymap;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a terminal keymap")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut raw: A) -> Result<Keymap, A::Error> {
                let mut map = Keymap(Vec::new(), self.wrapped.then(profile::Profile::default));
                let invalid = || de::Error::custom("invalid or conflicting shortcut");
                while let Some(name) = raw.next_key::<String>()? {
                    // An explicit wrapper is the only entry into compatibility
                    // mode. Never load an entire cli.json or a second profile.
                    if !self.wrapped && name == "keybinds" {
                        if !map.0.is_empty() {
                            return Err(invalid());
                        }
                        let parsed = raw.next_value_seed(Bindings { wrapped: true })?;
                        if raw.next_key::<String>()?.is_some() {
                            return Err(invalid());
                        }
                        return Ok(parsed);
                    }
                    let action = Action::from_id(&name).ok_or_else(invalid)?;
                    let keys = if let Some(profile) = &mut map.1 {
                        let value = raw.next_value::<Box<serde_json::value::RawValue>>()?;
                        profile
                            .decode(name, action, value.get())
                            .ok_or_else(invalid)?
                    } else {
                        action
                            .parse(&raw.next_value::<String>()?)
                            .ok_or_else(invalid)?
                    };
                    if map.get(action).is_some()
                        || keys.iter().any(|key| {
                            // Mini owns Ctrl+L for clearing scrollback, and both
                            // modes always retain their leader help chord.
                            key.reserved()
                                || map.0.iter().any(|b| {
                                    b.action.overlaps(action)
                                        && (b.action == Action::Leader
                                            || action == Action::Leader
                                            || b.action.scope() == Scope::Pip
                                            || action.scope() == Scope::Pip
                                            || b.action.editor() == action.editor())
                                        && b.keys
                                            .iter()
                                            .any(|other| other.matches(*key) || key.matches(*other))
                                })
                        })
                    {
                        return Err(invalid());
                    }
                    let previous = action.initial_keys().ok_or_else(invalid)?;
                    map.0.push(Binding {
                        action,
                        keys,
                        previous,
                    });
                }
                // Just like the input popup, a focused prompt owns explicitly
                // bound editor keys before global session shortcuts.
                map.0.sort_by_key(|b| (!b.action.editor(), b.action.id()));
                Ok(map)
            }
        }
        deserializer.deserialize_map(Bindings { wrapped: false })
    }
}
