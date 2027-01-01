//! Keyboard / mouse handling and the documented keymap.
//!
//! [`AppState::handle_key`] is a pure state machine: it takes one crossterm
//! [`KeyEvent`] (plus a monotonic timestamp for the idle double-tap window) and
//! returns the [`Effect`]s the async host must execute. That makes every
//! binding — mode toggle, send, newline, cancellation, double-tap quit,
//! session/model pickers, permission answers and popup filtering — testable
//! without a terminal.
//!
//! # Keymap
//!
//! | Key | Action |
//! | :--- | :--- |
//! | `Tab` | Toggle `BUILD` ↔ `PLAN` (or accept a completion popup) |
//! | `Enter` | Send prompt; with an empty composer toggle the selected tool card |
//! | `Shift+Enter` / `Alt+Enter` / `Ctrl+J` / `Ctrl+Enter` | Insert newline |
//! | `Esc` / `Ctrl+C` | Cancel the active turn; when idle double-tap to quit |
//! | `Ctrl+N` | New session |
//! | `Ctrl+L` / `Ctrl+R` | Session manager (filter · rename · delete · refresh) |
//! | `Ctrl+U` | Undo the latest snapshot for the current session |
//! | `Ctrl+O` | Toggle the selected (or latest) tool card |
//! | `↑` / `↓` | Select tool cards (empty composer) or browse prompt history |
//! | `t` | Toggle the latest tool card (empty composer) |
//! | `PgUp` / `PgDn`, mouse wheel | Scroll the transcript |
//! | `?` | Help overlay (empty composer) |
//! | `/` | Slash-command palette at the start of the composer |
//! | `@` | Fuzzy workspace-file completion at the current token |
//!
//! While a permission modal is open it exclusively owns the keyboard:
//! `y` = allow once, `a` = allow always, `n` / `Esc` = deny. When shown, the
//! host handles `Ctrl+C` to stop the foreground turn without a decision.
//! Other keys are swallowed so nothing leaks into the composer.
//!
//! While a T101 ask-user question form is open it exclusively owns the
//! keyboard: `↑`/`↓` highlight a row (options plus the trailing **Other…**
//! row when allowed), `Space` selects a single-select option or toggles a
//! multi-select option, `Enter` submits the question (on Other… with no text
//! it opens the free-text editor; on a single-select option with nothing
//! selected it selects the highlighted option first), `Esc` skips the whole
//! form (or returns from the Other… editor to the options), and `Ctrl+C`
//! cancels the turn through the existing path. Printable keys are only
//! inserted while the Other… editor is active; typed characters on an option
//! row are ignored, so nothing leaks into the composer.
//!
//! In `/sessions`, all printable keys filter. F2 edits the selected title,
//! Delete asks for confirmation, and F5 or Ctrl+R reloads saved sessions.

use std::time::Instant;

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use opencode_integrations::env_secrets::{validate_env_secret_value, MAX_ENV_SECRET_VALUE_BYTES};

use crate::questions::{
    validate_answers, QuestionAnswerInput, QuestionPrompt, MAX_CUSTOM_ANSWER_CHARS,
};
use crate::tui::display::Setting;
use crate::tui::queue::QueueAction;
use crate::tui::sessions::SessionAction;
use crate::tui::state::{
    AppState, CustomCommandSubmit, Effect, NoticeKind, Overlay, QuestionModal, RelativeSession,
    Submission, TabAction, UserShell, INTERRUPT_WINDOW,
};

mod edit;
mod shortcuts;

/// Lazily consult the host for the one focused action that needs it.
pub(super) type PromptGuard<'a> =
    &'a mut dyn FnMut() -> Result<super::editor::ProtectedValues, &'static str>;

/// Only the active host can confirm a live Enter or reopen a saved prompt.
pub(super) struct LiveKey<'a> {
    pub(super) submit: &'a mut bool,
    pub(super) exit_allowed: bool,
    pub(super) recall: super::state::recall::Validator<'a>,
}

/// Additional draft shortcuts in the help overlay.
pub(super) const EDIT_BINDINGS: &[(&str, &str)] = &[
    (
        "Shift+arrows",
        "Select text · type or paste to replace · Esc clears selection",
    ),
    ("Shift+Home / End", "Select to start / end of draft"),
    (
        "Ctrl+← / → or Alt+B / F",
        "Move by word · add Shift to select",
    ),
    (
        "Ctrl+A / E",
        "Logical line start / end · add Shift to select",
    ),
    ("Alt+A / E", "Wrapped row start / end · add Shift to select"),
    ("Super+A", "Select all draft text"),
    ("Ctrl+Delete / Alt+D", "Delete next word"),
    (
        "Ctrl+↑ / ↓",
        "Previous / next sent prompt here · ↓ returns to draft",
    ),
    ("Alt+U / K", "Delete to start / end of line"),
    ("Ctrl+Shift+D", "Delete line or selection"),
    (
        "Ctrl+- / Ctrl+.",
        "Undo / redo draft edit · Alt+- / Alt+. also work",
    ),
    #[cfg(windows)]
    ("Ctrl+Z / Ctrl+Shift+Z", "Undo / redo draft edit"),
    ("Super+Z / Super+Shift+Z", "Undo / redo draft edit"),
];

/// Main keymap shown in the help overlay (key, action).
pub const KEY_BINDINGS: &[(&str, &str)] = &[
    ("!", "Open a local shell in an empty prompt (Build only). Enter runs once, Esc clears and exits."),
    ("Tab", "Toggle BUILD / PLAN mode (or accept a completion)"),
    ("Ctrl+P / Ctrl+Shift+P / Super+K", "Search commands and settings"),
    ("Shift+Tab / F4", "Next / previous primary agent"),
    ("Ctrl+T", "Cycle reasoning effort, including Default"),
    ("Ctrl+B", "Move running bash commands to the background"),
    ("/jobs", "Review shells in this chat · Ctrl+D to review stop"),
    ("Down · ← / →", "Activity when unclaimed · switch workers and jobs"),
    ("/workers", "Worker activity · Ctrl+A switches active / inactive"),
    (
        "Enter",
        "Send prompt or toggle selected tool in an empty prompt",
    ),
    ("Shift+Enter / Alt+Enter", "Insert a newline · Ctrl+J / Ctrl+Enter"),
    (
        "Esc / Ctrl+C",
        "Cancel turn or press twice when idle to quit",
    ),
    (
        "Ctrl+Q or F8 / Ctrl+K",
        "Queue / restore first and pause the rest",
    ),
    ("Ctrl+X =", "Session overview · usage, tasks and MCP"),
    ("Ctrl+X ?", "Show shortcuts · Esc cancels a prefix"),
    ("Ctrl+X Enter", "Queue plain text during a turn · same as Ctrl+Q"),
    ("Ctrl+X ↓ / ↑", "First worker / parent chat"),
    ("Ctrl+X ← / →", "Previous / next sibling worker"),
    ("Ctrl+X Q or /queue", "Pause and filter · Ctrl+S review · Ctrl+Y steer the active turn"),
    ("Shift+↑ / ↓ in /queue", "Move prompt · PgUp / PgDn to read"),
    ("Enter or Ctrl+U in /queue", "Restore draft · Del twice removes"),
    ("Ctrl+S", "Steer or review · shells run in background"),
    ("Ctrl+N", "Start a new session"),
    (shortcuts::LEADER_DIGITS, "Browse tabs / select tab 1…10 · also Ctrl+1…0"),
    ("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous tab · keep turns running"),
    ("Alt+L", "Review linked chats in view · ↑/↓ choose · Enter opens"),
    ("Ctrl+X T then Tab", "Insert @session:ID · Click it in a prompt to review"),
    ("Ctrl+X [ / ]", "Previous / next tab"),
    ("Alt+Shift+↑ / ↓", "Previous / next unread tab"),
    ("Ctrl+X D / U", "Close / reopen tab · /tabs closed to search"),
    ("Ctrl+X { / }", "Tab history · /tabs back or /tabs forward"),
    ("Ctrl+W / Alt+Backspace", "Delete previous word"),
    ("Ctrl+L / Ctrl+R", "Sessions · Alt+1…9 open a pinned chat"),
    ("Ctrl+F in Sessions", "Pin or unpin the selected chat"),
    ("Ctrl+U", "Undo the latest snapshot for this session"),
    ("Ctrl+O", "Toggle the selected (or latest) tool card"),
    ("Ctrl+X O", "Inspect visible tool output · / find"),
    ("Ctrl+X K", "Open or close the visible tool group"),
    (
        "Up / Down",
        "Move by row, recall at edges or select tools",
    ),
    ("t", "Toggle the latest tool card (empty composer)"),
    (
        "PgUp / PgDn",
        "Scroll transcript · PgDn at bottom follows latest",
    ),
    ("Ctrl+Alt+Y / E", "Scroll up / down one line"),
    ("Ctrl+Alt+U / D", "Scroll up / down half a page"),
    ("Ctrl+Alt+B / F", "Scroll up / down one page"),
    ("Alt+End", "Jump to last prompt"),
    ("Ctrl+X E", "Edit draft in VISUAL or EDITOR"),
    ("Ctrl+X F", "Review draft for one Fast turn · est. 2× token cost"),
    ("Ctrl+X P / W / R", "Projects / Git worktrees / reload workspace"),
    ("/move", "Review moving this chat · Ctrl+M in a workspace list"),
    ("Ctrl+X C", "Expand or fold the current or latest summary"),
    ("Ctrl+X A / N / H", "Review, cycle or clear a connected editor selection"),
    ("Ctrl+X @", "Choose a named file or folder for this draft"),
    ("Ctrl+X G", "Jump to a selected file or reviewed range in this draft"),
    ("Ctrl+X V", "Show or fold long pastes · repeat a folded paste to show it"),
    ("Ctrl+X J", "Open or fold one long sent prompt · /settings fold prompts"),
    #[cfg(unix)]
    ("Ctrl+Z", "Suspend · return with fg"),
    ("F5 or /skills", "Search and insert a skill at the cursor"),
    ("Mouse wheel", "Scroll · click prompt · manual drag, Ctrl+Y copy or Ctrl+B ask"),
    ("F2 / Shift+F2", "Next / previous recent model"),
    ("Ctrl+X M or /model", "Find a model · Ctrl+A connect"),
    ("Ctrl+F in Models", "Add or remove a favorite"),
    ("Ctrl+X I or /media", "Gallery · click a preview or use ← / →"),
    ("Ctrl+X Y or /paste-image", "Image only · /detach · Ctrl+V text or image"),
    ("Ctrl+X -", "Review one pasted or recalled project image or PDF path"),
    ("Ctrl+X X or /export", "Save visible prompts and replies · Ctrl+Y confirms"),
    ("Ctrl+X B or /fork", "/fork N copies through N · Ctrl+X S recover prompt"),
    ("/timeline", "Enter jump · Tab preview · / actions to restore as draft · Ctrl+Y copy · F fork · R rewind"),
    ("/undo turn", "Tab previews · U reviews turn undo · R permanently rewinds"),
    ("/redo turn", "Review inverse changes · Ctrl+P keeps your draft · /redo alone is file-only"),
    ("/copy", "Copy the last reply · /copy id or /copy chat"),
    ("/copy resume", "Copy a command to reopen this chat from this project directory"),
    ("/copy dir","Review working directory · Ctrl+Y copies the full path"),
    ("/goal", "Review an objective · /goal pause, resume or clear"),
    ("/context", "File text or folder names · . lists the project"),
    ("/reference", "List aliases or preview NAME/file#7-12 or NAME/dir/"),
    ("/lineage", "Open a fork’s source or a direct copy"),
    ("Ctrl+X L or /problems", "Filter live diagnostics · Tab by severity"),
    ("Ctrl+X ;", "Toggle terminal · /terminal new · F2 list · F3 dock or focus · F12 hide"),
    ("Ctrl+X . or Ctrl+F2", "Next favorite model"),
    ("Ctrl+X , or Ctrl+Shift+F2", "Previous favorite model"),
    ("F3 or /view", "Display and input settings · /settings [filter]"),
    ("F3 then Ctrl+K", "Edit keyboard shortcuts · /settings keys"),
    ("Settings · / or Ctrl+F", "Find by name or keyword · Ctrl+R resets one after review"),
    ("F6", "Hide or show thinking"),
    ("F7", "Toggle tool details · /diff uses Default diff source"),
    ("/diff session", "Review chat edits regardless of the default source"),
    ("F12 in mini --scrollback", "Switch views in the starting chat · terminal retains replies"),
    ("F9 / Shift+F9 / F10", "Stash / restore / browse drafts · S saves a copy · Tab lists saved"),
    ("Ctrl+F / Super+F", "Find visible messages in this chat"),
    ("Ctrl+F in /btw", "Expand or restore the side thread · Ctrl+C closes it"),
    ("Ctrl+F in a permission prompt", "Toggle full screen · PgUp / PgDn or wheel to read"),
    (shortcuts::ALT_ARROWS, "Previous or next prompt"),
    ("Super+Alt+[ / ]", "Previous or next prompt in enhanced terminals"),
    ("Alt+PgUp / PgDn", "Previous or next message"),
    ("Ctrl+Home / End", "First message or follow latest"),
    ("Home / End", "First / latest in workers with an empty draft"),
    ("?", "Offline help on empty draft · also F1, /help or /docs"),
    ("/mcps", "Tab prompts · Ctrl+D diagnose · /server:prompt [arguments]"),
    ("/todos", "Review the working plan and task progress"),
    ("/review [worktree|branch|committed]", "Inspect Git changes · m mark one file · A draft a review"),
    ("/init [focus]", "Prepare an editable AGENTS.md prompt · Enter again to send"),
    ("/debug", "Private overview · /debug panel or /debug console"),
    ("/", "Slash command palette at the start of the composer"),
    ("@", "Insert path · @file#2-8 previews lines · Ctrl+Y inserts"),
    (
        "Sessions: F2 / Delete",
        "Rename / confirm deletion",
    ),
    (
        "Sessions: type · F5 / Ctrl+R",
        "Filter / refresh",
    ),
    (
        "y / a / n",
        "Permission modal: allow once / allow always / deny",
    ),
    (
        "Question: ↑ ↓ / Space",
        "Move / select · j/k move · 1–9 pick",
    ),
    (
        "Question: Enter",
        "Next, review, submit · Tab or h/l fields",
    ),
    (
        "Question: Esc / Ctrl+C",
        "Skip the form / cancel the turn",
    ),
    (
        "Secret: type / Backspace",
        "Edit the masked prompt",
    ),
    (
        "Secret: Tab / ← →",
        "Choose Project or Global scope",
    ),
    (
        "Secret: Enter",
        "Save locally without revealing the value",
    ),
    (
        "Secret: Esc / Ctrl+C",
        "Skip the request / cancel the turn",
    ),
];

// Mini and the full-screen composer must agree on which key can
// remove the final character. Ctrl+Alt (AltGr) is never an undo.
pub(super) fn draft_undo_key(key: KeyEvent, windows: bool) -> bool {
    let mods = key.modifiers - KeyModifiers::SHIFT;
    matches!(key.code, KeyCode::Char('z' | 'Z'))
        && (mods == KeyModifiers::SUPER || windows && mods == KeyModifiers::CONTROL)
}

pub(super) fn altgr_candidate(key: KeyEvent, windows: bool) -> Option<char> {
    let KeyCode::Char(ch) = key.code else {
        return None;
    };
    (windows
        && key.kind != KeyEventKind::Release
        && !ch.is_ascii_alphanumeric()
        && key.modifiers - KeyModifiers::SHIFT == (KeyModifiers::CONTROL | KeyModifiers::ALT))
        .then_some(ch)
}

/// Transcript commands use the last painted viewport, independent of
/// terminal size, composer wraps and any open activity in the chat.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TranscriptMotion {
    First,
    Latest,
    PageUp,
    PageDown,
    HalfPageUp,
    HalfPageDown,
    LineUp,
    LineDown,
}

impl TranscriptMotion {
    pub(super) fn apply(self, state: &mut AppState) {
        let half = (state.viewport_rows / 2).max(1);
        match self {
            Self::First => state.jump_to_entry(0),
            Self::Latest => {
                state.selected_tool = None;
                state.follow_latest();
            }
            Self::PageUp => state.scroll_page_up(),
            Self::PageDown => state.scroll_page_down(),
            Self::HalfPageUp => state.scroll_up(half),
            Self::HalfPageDown => state.scroll_down(half),
            Self::LineUp => state.scroll_up(1),
            Self::LineDown => state.scroll_down(1),
        }
    }
}

fn pin_shortcut(key: KeyEvent) -> Option<usize> {
    match key.code {
        KeyCode::Char(n @ '1'..='9') if key.modifiers == KeyModifiers::ALT => {
            Some(usize::from(n as u8 - b'1'))
        }
        _ => None,
    }
}

/// A page that crosses an edge lands on the opposite endpoint.
pub(super) fn picker_jump(key: KeyEvent, current: usize, count: usize) -> Option<usize> {
    if !key.modifiers.is_empty() {
        return None;
    }
    let last = count.checked_sub(1)?;
    let current = current.min(last);
    Some(match key.code {
        KeyCode::Home => 0,
        KeyCode::End => last,
        KeyCode::PageUp => current.checked_sub(10).unwrap_or(last),
        KeyCode::PageDown => current
            .checked_add(10)
            .filter(|&i| i < count)
            .unwrap_or_default(),
        _ => return None,
    })
}

impl AppState {
    /// Rename edits never reach the composer or dispatch a tab command.
    /// Only the host can accept a fresh Enter against a verified row.
    pub(super) fn edit_tab_name(&mut self, key: KeyEvent, windows: bool) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.tabs.action_frame = None;
        let control = key.modifiers == KeyModifiers::CONTROL;
        if key.code == KeyCode::Esc || (control && matches!(key.code, KeyCode::Char('c' | 'C'))) {
            if self
                .tabs
                .rename
                .as_mut()
                .is_some_and(|edit| edit.stop_suggestion())
            {
                self.suppress_repeat = true;
                return;
            }
            if self
                .tabs
                .rename
                .take()
                .is_some_and(|edit| edit.chat_draft.is_some())
            {
                self.close_overlay();
                self.clipboard_barrier = true;
            }
            self.suppress_repeat = true;
            return;
        }
        let Some(rename) = &mut self.tabs.rename else {
            return;
        };
        let editor = &mut rename.editor;
        let previous_len = editor.chars().len();
        if control && matches!(key.code, KeyCode::Char('u' | 'U')) {
            *editor = super::sessions::SessionTitleEditor::prefilled("");
        } else if let Some(ch) = altgr_candidate(key, windows) {
            if super::fork_picker::unsafe_character(ch) || !editor.insert(ch) {
                return;
            }
        } else if (key.modifiers - KeyModifiers::SHIFT).is_empty() {
            match key.code {
                KeyCode::Left => editor.move_left(),
                KeyCode::Right => editor.move_right(),
                KeyCode::Home => editor.home(),
                KeyCode::End => editor.end(),
                KeyCode::Backspace => {
                    editor.backspace();
                }
                KeyCode::Delete => {
                    editor.delete();
                }
                KeyCode::Char(ch) if !super::fork_picker::unsafe_character(ch) => {
                    editor.insert(ch);
                }
                _ => return,
            }
        } else {
            return;
        }
        // A manual edit owns the draft, even if the reply is already queued.
        // Cursor motion alone cannot turn a clipped preview into a manual edit.
        if editor.chars().len() != previous_len
            || rename
                .suggestion
                .as_ref()
                .is_some_and(|title| title.running())
        {
            rename.suggestion = None;
        }
        // Keep the editor safe to paint without reading the credential
        // store on every keystroke. The host rechecks a fresh guard on save.
        if !rename.guard.safe(&editor.text()) {
            *editor = super::sessions::SessionTitleEditor::prefilled("");
            rename.error = Some("Protected text was discarded.");
        } else {
            rename.error = None;
        }
    }

    /// Translate one terminal key event into state changes and host effects.
    ///
    /// Release events (sent by some terminals under the Kitty keyboard
    /// protocol) are ignored. The clock controls both the Ctrl+X shortcut
    /// timeout and the idle double-tap quit window.
    pub fn handle_key(&mut self, key: KeyEvent, now: Instant) -> Vec<Effect> {
        self.route_platform_key(key, now, cfg!(windows), None, None, None::<fn() -> _>)
    }

    /// The host checks the active credential stores lazily. A cursor move,
    /// modal key or tool-card selection must not read a credential file.
    #[cfg(test)]
    pub(super) fn handle_key_with_recall(
        &mut self,
        key: KeyEvent,
        now: Instant,
        protect: impl FnOnce() -> Result<super::editor::ProtectedValues, &'static str>,
    ) -> Vec<Effect> {
        self.handle_platform_key(key, now, cfg!(windows), protect)
    }

    // A queued shortcut cannot confirm a picker or create another chat
    // before the click result is visible. Keep normal typing and cancel.
    pub(super) fn tab_button_blocks(&self, key: KeyEvent, windows: bool) -> bool {
        if !self.tabs.button_barrier || !self.prompt_available() {
            return false;
        }
        let picker = match &self.overlay {
            Overlay::Tabs { .. } => true,
            Overlay::Sessions { action, .. } => action.is_browse(),
            Overlay::Workspaces(menu) => self.paging_chats && menu.can_page(),
            _ => false,
        };
        if self.overlay.is_modal() && !picker {
            return false;
        }
        let cancel = key.code == KeyCode::Esc
            || key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C'));
        let typing = matches!(key.code, KeyCode::Char(_))
            && (key.modifiers - KeyModifiers::SHIFT).is_empty();
        let navigation = self.paging_chats
            && picker
            && self.picker_navigation(key).is_some_and(|navigation| {
                navigation.modifiers.is_empty()
                    && matches!(
                        navigation.code,
                        KeyCode::PageUp
                            | KeyCode::PageDown
                            | KeyCode::Home
                            | KeyCode::End
                            | KeyCode::Up
                            | KeyCode::Down
                            | KeyCode::Backspace
                    )
            });
        !(cancel || typing || navigation || altgr_candidate(key, windows).is_some())
    }

    #[cfg(test)]
    pub(super) fn handle_platform_key(
        &mut self,
        key: KeyEvent,
        now: Instant,
        windows: bool,
        protect: impl FnOnce() -> Result<super::editor::ProtectedValues, &'static str>,
    ) -> Vec<Effect> {
        self.route_platform_key(key, now, windows, None, None, Some(protect))
    }

    pub(super) fn route_platform_key(
        &mut self,
        key: KeyEvent,
        now: Instant,
        windows: bool,
        busy_enter: Option<super::queue::BusyEnter>,
        direct: Option<LiveKey<'_>>,
        mut guard: Option<impl FnOnce() -> Result<super::editor::ProtectedValues, &'static str>>,
    ) -> Vec<Effect> {
        self.discard_archive_review();
        self.tab_pointer.button_press = None;
        if matches!(
            self.overlay,
            Overlay::Sessions { .. } | Overlay::Workspaces(_)
        ) {
            self.tabs.picker = None;
        }
        if key.kind == KeyEventKind::Release || self.tab_button_blocks(key, windows) {
            return Vec::new();
        }
        self.queue_help = None;
        if matches!(self.overlay, Overlay::Tabs { .. }) {
            self.tabs.picker = None;
            self.tabs.action_frame = None;
            if self.tabs.rename.is_some() && self.prompt_available() {
                self.edit_tab_name(key, windows);
                return Vec::new();
            }
        }
        // A keyboard edit between a press and release also cancels a
        // disclosure when keys are routed directly through this reducer.
        self.tool_pointer = None;
        self.tab_pointer.leave();
        self.status_typed = false;
        // Redo, history and editor commands may reconstruct the identical
        // text. Never recover a previous file selection along with it.
        if self.overlay.is_none()
            && self.prompt_available()
            && key.kind == KeyEventKind::Press
            && !matches!(key.code, KeyCode::Enter | KeyCode::Modifier(_))
            && self.picked_context_stamp().is_some()
        {
            self.composer.typed_context = None;
        }
        if self.status_folder.is_some() {
            let closing = self.status_location().is_some()
                && key.modifiers.is_empty()
                && key.code == KeyCode::Esc;
            self.status_folder = None;
            if closing {
                self.suppress_repeat = true;
                return Vec::new();
            }
        }
        let forget = key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('d' | 'D'))
            && self.file_menu.directory
            && matches!(&self.overlay,Overlay::Files{query,..} if query.is_empty());
        if !forget || !self.prompt_available() {
            self.file_menu.cancel_forget();
        }
        self.clear_variant_request();
        self.suppress_repeat &= key.kind == KeyEventKind::Repeat;
        if self.suppress_repeat {
            return Vec::new();
        }
        use super::leader::NextKey;
        let leader_at = self.leader_at;
        let leader = match self.take_leader(key, now) {
            NextKey::Ordinary => false,
            NextKey::Interrupted => return Vec::new(),
            NextKey::Shortcut => true,
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        // Restoration cannot immediately turn into a send, another steer,
        // or automatic follow-up through typeahead or held shortcuts.
        let submits = (key.code == KeyCode::Enter && !shift && !alt && !ctrl)
            || (key.code == KeyCode::F(8) && key.modifiers.is_empty())
            || self.keymap.queue_binding(key, leader)
            || (ctrl && !alt && matches!(key.code, KeyCode::Char('s' | 'S' | 'q' | 'Q')));
        if (submits || (key.code == KeyCode::Tab && self.overlay.is_completion()))
            && !self.overlay.is_modal()
            && self.prompt_available()
        {
            if self.picker_barrier || self.clipboard_barrier || self.context_paint_pending() {
                self.suppress_repeat = true;
                return Vec::new();
            }
            if self.composer.clipboard_command() {
                self.push_notice(NoticeKind::Warning,"Clipboard commands stay in the draft. Add a prompt before the text or clear it and type the command.");
                return Vec::new();
            }
        }
        if submits
            && self.overlay.is_none()
            && self.prompt_available()
            && self
                .composer
                .restored_steer
                .is_some_and(|r| !r.painted || key.kind != KeyEventKind::Press)
        {
            return Vec::new();
        }
        // Legacy terminals encode held Ctrl+U as new presses. It must
        // not fall through from Undo Turn into file-only undo on the
        // first key after the host has committed the reviewed changes.
        if submits && self.history_barrier && self.find_focus.is_some() && self.overlay.is_none() {
            return Vec::new();
        }
        if self.history_barrier
            && self.overlay.is_none()
            && self.prompt_available()
            && ctrl
            && !alt
            && matches!(key.code, KeyCode::Char('u' | 'U' | 'r' | 'R' | 'y' | 'Y'))
        {
            return Vec::new();
        }
        // Win32 preserves the layout's Unicode result but reports AltGr
        // as Ctrl+Alt. Keep every ASCII letter/digit shortcut, and leave
        // the leader path (notably Ctrl+X @) in charge of its next key.
        if !leader {
            if let Some(ch) = altgr_candidate(key, windows) {
                if self.prompt_available()
                    && !self.draft_picker_blurred()
                    && self.draft_filter_active()
                {
                    let typed = KeyEvent {
                        modifiers: KeyModifiers::NONE,
                        ..key
                    };
                    if !self.edit_memory_filter(typed) {
                        self.edit_saved_filter(typed);
                    }
                    return Vec::new();
                }
                if matches!(self.overlay, Overlay::Help) && self.prompt_available() {
                    if self.help_filter.is_some() {
                        self.filter_help_key(KeyEvent {
                            modifiers: KeyModifiers::NONE,
                            ..key
                        });
                        return Vec::new();
                    }
                    // The unfiltered shortcut list is read-only. Keep the
                    // original modifiers and never turn AltGr into a plain
                    // key or route it into any editable field behind it.
                    if self.help_scroll.browser.is_some()
                        && key.kind == KeyEventKind::Press
                        && self.browse_help_key(key)
                    {
                        self.suppress_repeat = true;
                        return Vec::new();
                    }
                }
                return self.edit_altgr(key, ch);
            }
        }
        if matches!(self.overlay, Overlay::Credentials(_)) {
            return self.credential_key(key);
        }
        if matches!(self.overlay, Overlay::AttachmentReview(_)) && self.prompt_available() {
            // Confirmation is handled only by the host's physical key path.
            if key.kind == KeyEventKind::Press
                && (key.code == KeyCode::Esc && key.modifiers.is_empty()
                    || matches!(key.code, KeyCode::Char('c' | 'C'))
                        && key.modifiers == KeyModifiers::CONTROL)
            {
                self.close_attachment_review();
            }
            return Vec::new();
        }
        if self.prompt_available() && !self.overlay.is_modal() {
            if self.composer.rejected_setup {
                if key.kind == KeyEventKind::Press
                    && (matches!(key.code, KeyCode::Esc | KeyCode::Backspace | KeyCode::Enter)
                        || ctrl && matches!(key.code, KeyCode::Char('c' | 'C')))
                {
                    self.composer.clear();
                    self.suppress_repeat = true;
                }
                return Vec::new();
            }
            if self.discard_inline_credentials() {
                return Vec::new();
            }
        }
        if self.saved_search.is_some() && self.prompt_available() {
            return self.saved_search_key(key);
        }
        let recall = direct.as_ref().map(|key| key.recall);
        // Only a live host can attest that Clear will keep no sensitive text.
        let mut protect = || match guard.take() {
            Some(read) => read(),
            None => Err("Draft check unavailable."),
        };
        if leader {
            if self.keymap.clear_editor_suffix(key)
                && !self
                    .current_editor()
                    .is_some_and(|selection| selection.armed_for(leader_at))
            {
                return Vec::new();
            }
            if let Some(effects) = self.mapped_key(key, true, &mut protect, recall) {
                return effects;
            }
            return self.leader_key(key);
        }
        // A focused list owns its own movement keys. Unmodified navigation
        // then follows the same path as the physical arrows, including any
        // selection, pending review, pointer and repaint checks.
        let Some(navigation) = self.picker_navigation(key) else {
            return Vec::new();
        };
        // A remapped step can be adjacent to Enter in a single terminal
        // read. Use the page-jump barrier until the new row has painted.
        if navigation != key
            && matches!(
                self.overlay,
                Overlay::Tabs { .. } | Overlay::Sessions { .. } | Overlay::Workspaces(_)
            )
        {
            self.await_picker_frame();
        }
        let key = navigation;
        // A shortcut must never end up in a masked value, a form or a
        // shell draft, including the Super+K variant on enhanced terminals.
        if super::palette::shortcut(key) && !matches!(self.overlay, Overlay::Palette(_)) {
            if key.kind == KeyEventKind::Press {
                self.open_palette();
            }
            return Vec::new();
        }

        // 1. The T101 ask-user question form owns every key while it is open
        // (it is drawn above the permission modal if both are pending).
        if self.focused_question().is_some() {
            return self.handle_question_key(key);
        }

        // 1b. T111: the masked secret prompt owns every key while it is open
        // (typed characters must never leak into the composer or the form).
        if self.pending_secret.is_some() {
            return self.handle_secret_key(key);
        }

        // 2. The permission modal owns every key while it is open.
        if self.pending_permission.is_some() {
            return self.handle_permission_key(key);
        }

        // A physical confirmation must belong to the current, complete
        // interactive frame. The standalone reducer does not own a terminal.
        if matches!(self.overlay, Overlay::ConfirmExit) {
            if let Some(live) = direct.as_ref() {
                return self.exit_key(key, true, live.exit_allowed);
            }
        }

        // 3. Modal overlays (model picker, session switcher, help) consume keys.
        if self.overlay.is_modal() {
            return self.handle_overlay_key(key, &mut protect);
        }

        if key.kind == KeyEventKind::Press && self.keymap.is_leader(self.view, key) {
            self.reset_interrupt();
            self.leader_at = Some(now);
            self.arm_editor_context(now);
            self.suppress_repeat = true;
            if !self.leader_available() {
                // Keep the final key from leaking into a draft while
                // a shell, cancellation or backlog owns this tab.
                self.interrupt_leader();
            }
            return Vec::new();
        }

        if let Some(effects) = self.mapped_key(key, false, &mut protect, recall) {
            return effects;
        }
        // Preserve the standalone editor's in-memory recall behavior.
        let protect = || guard.map_or_else(|| Ok(Default::default()), |read| read());

        if key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Esc | KeyCode::Enter)
            && self.selected_attachment().is_some()
        {
            // Dismissing a label must never submit its underlying prompt.
            self.composer.clear_file_selection();
            self.suppress_repeat = true;
            self.picker_barrier = true;
            self.reset_interrupt();
            return Vec::new();
        }

        if !self.user_shell.running()
            && ((key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('w' | 'W')))
                || (key.code == KeyCode::Backspace
                    && matches!(key.modifiers, KeyModifiers::ALT | KeyModifiers::CONTROL)))
        {
            self.reset_interrupt();
            self.composer.delete_previous_word();
            if self.user_shell == UserShell::Off {
                self.refresh_completion_overlay();
            }
            return Vec::new();
        }
        if self.user_shell != UserShell::Off {
            return self.handle_shell_key(key, now);
        }
        if key.code == KeyCode::Char('!')
            && key.kind == KeyEventKind::Press
            && !ctrl
            && !alt
            && self.composer.is_empty()
            && self.overlay.is_none()
            && self.worker_parent.is_none()
        {
            self.reset_interrupt();
            self.composer.start_shell_edit();
            self.user_shell = UserShell::Editing;
            return Vec::new();
        }

        if let Some(effects) = self.navigation_effects(key, false) {
            return effects;
        }

        // 4. Ctrl+C always means cancel (busy) or arm/complete double-tap quit.
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            return self.interrupt(now);
        }

        // Escape may reveal a different submit action. Drain queued
        // Enter against the old frame before accepting the new one.
        if key.code == KeyCode::Esc {
            if self.overlay.is_completion() {
                self.close_overlay();
            } else if self.composer.selection().is_some() {
                self.composer.deselect();
                self.suppress_repeat = true;
                self.reset_interrupt();
            } else if self.fast_prompt(&self.composer.text()).is_some() {
                self.composer.cancel_fast_prefix();
                self.suppress_repeat = true;
            } else {
                return self.interrupt(now);
            }
            self.picker_barrier = true;
            return Vec::new();
        }

        // Any other key disarms a pending idle quit.
        self.reset_interrupt();

        if key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('b' | 'B'))
            && self.overlay.is_none()
        {
            if let Some(effect) = self.background_request() {
                return vec![effect];
            }
        }
        #[cfg(unix)]
        if key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('z' | 'Z'))
        {
            if self.busy || self.cancelling {
                self.push_notice(
                    NoticeKind::Warning,
                    "Wait for the turn to finish before suspending.",
                );
                return Vec::new();
            }
            self.suppress_repeat = true;
            return vec![Effect::Terminal(crate::tui::state::TerminalAction::Suspend)];
        }

        // Terminals report Shift+Tab as either BackTab or a modified Tab.
        // Keep ordinary Tab and the completion popup's selection independent.
        let next_agent =
            !ctrl && !alt && (key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && shift));
        let previous_agent = key.code == KeyCode::F(4) && key.modifiers.is_empty();
        let cycle_variant =
            key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('t' | 'T'));
        if next_agent || previous_agent || cycle_variant {
            if key.kind != KeyEventKind::Press || self.overlay.is_completion() {
                return Vec::new();
            }
            return self.cycle_primary_or_variant(previous_agent, cycle_variant);
        }

        // Session-manager F2 and modal approvals have priority. No shortcut
        // should discard an unsent draft, or interrupt a running model turn.
        if ctrl && !alt && key.kind == KeyEventKind::Press && key.code == KeyCode::F(2) {
            return self.cycle_favorite_request(shift);
        }
        if !ctrl && !alt && key.kind == KeyEventKind::Press {
            match key.code {
                KeyCode::F(2) => return self.cycle_recent_request(shift),
                KeyCode::F(3) if !shift => {
                    if self.overlay.is_none() {
                        self.open_view();
                    }
                    return Vec::new();
                }
                KeyCode::F(5) if !shift => {
                    if self.worker_parent.is_some() {
                        self.worker_notice();
                        return Vec::new();
                    }
                    return vec![Effect::OpenSkills(String::new())];
                }
                KeyCode::F(6 | 7) => {
                    self.handle_visibility_key(key);
                    return Vec::new();
                }
                KeyCode::F(9) => {
                    self.draft_shortcut(shift);
                    return Vec::new();
                }
                KeyCode::F(10) => {
                    if self.worker_parent.is_some() {
                        self.worker_notice();
                    } else {
                        self.open_stash();
                    }
                    return Vec::new();
                }
                _ => {}
            }
        }

        // Check modified navigation before Ctrl+U (undo) and Ctrl+E (end).
        if ctrl && alt {
            let motion = match key.code {
                KeyCode::Char('y' | 'Y') => TranscriptMotion::LineUp,
                KeyCode::Char('e' | 'E') => TranscriptMotion::LineDown,
                KeyCode::Char('u' | 'U') => TranscriptMotion::HalfPageUp,
                KeyCode::Char('d' | 'D') => TranscriptMotion::HalfPageDown,
                KeyCode::Char('b' | 'B') => TranscriptMotion::PageUp,
                KeyCode::Char('f' | 'F') => TranscriptMotion::PageDown,
                KeyCode::Char('g' | 'G') => TranscriptMotion::Latest,
                _ => return Vec::new(),
            };
            motion.apply(self);
            return Vec::new();
        }
        if key.modifiers == (KeyModifiers::SUPER | KeyModifiers::ALT)
            && matches!(key.code, KeyCode::Char('[' | ']'))
        {
            if self.overlay.is_none() {
                self.adjacent_prompt(key.code == KeyCode::Char(']'));
            }
            return Vec::new();
        }
        if alt && key.code == KeyCode::End {
            self.last_prompt();
            return Vec::new();
        }
        if key.modifiers == KeyModifiers::ALT
            && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown)
        {
            if self.overlay.is_none() {
                self.adjacent_message(key.code == KeyCode::PageDown, false);
            }
            return Vec::new();
        }

        // F8 also works on terminals that intercept Ctrl+Q for flow control.
        let queue_key = (ctrl && matches!(key.code, KeyCode::Char('q' | 'Q')))
            || (key.code == KeyCode::F(8) && key.modifiers.is_empty());
        if self.worker_parent.is_some()
            && (queue_key
                || (ctrl && matches!(key.code, KeyCode::Char('s' | 'S' | 'u' | 'U' | 'k' | 'K'))))
        {
            self.worker_notice();
            return Vec::new();
        }
        if key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('s' | 'S'))
        {
            if let Some(receipt) = self.pending_steer_id() {
                return vec![Effect::PendingSteer(receipt)];
            }
            if let (Some(item), Some(session)) = (self.recoverable_steer(), self.session_id) {
                return vec![Effect::RestoreSteer {
                    session,
                    receipt: item.receipt,
                }];
            }
        }
        if !alt && (queue_key || (ctrl && matches!(key.code, KeyCode::Char('s' | 'S')))) {
            if key.kind != KeyEventKind::Press || (ctrl && key.modifiers != KeyModifiers::CONTROL) {
                return Vec::new();
            }
            return self.deliver_followup(queue_key);
        }

        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Up | KeyCode::Down)
        {
            if self.overlay.is_none() {
                self.recall_prompt(key.code == KeyCode::Down, false, recall, protect);
            }
            return Vec::new();
        }

        // Explicit shortcuts and modal keys already had priority. Neither
        // Super+F nor a shifted Ctrl+F may revive a displaced Find binding.
        if matches!(key.code, KeyCode::Char('f' | 'F'))
            && (key.modifiers == KeyModifiers::SUPER || ctrl && !alt)
        {
            if key.kind == KeyEventKind::Press
                && self.keymap.default_find()
                && self.prompt_available()
                && !self.picker_barrier
                && !self.clipboard_barrier
                && !self.context_paint_pending()
            {
                self.open_navigation(false, "");
            }
            return Vec::new();
        }
        if forget {
            return if key.kind == KeyEventKind::Press {
                self.forget_recent(now)
            } else {
                Vec::new()
            };
        }
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('d' | 'D')) {
            if let Some(effects) = self.review_adjacent_attachment(true) {
                return effects;
            }
        }
        if self.edit_draft(key, windows) {
            return Vec::new();
        }

        // When a terminal handles paste itself we receive Event::Paste
        // instead. Only an actual unmodified Ctrl+V may query the OS.
        if key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('v' | 'V')) {
            if key.kind != KeyEventKind::Press
                || self.clipboard_barrier
                || !self.tab_idle()
                || self.worker_parent.is_some()
                || !(self.overlay.is_none()
                    || self.file_menu.directory
                        && matches!(self.overlay, Overlay::Files { .. })
                        && self.accepts_directory_paste())
                || self.composer.rejected_setup
                || self.composer.has_recall_draft()
            {
                return Vec::new();
            }
            if !self.overlay.is_none() {
                // Replace the visible /cd completion with a deliberate
                // path paste, never with the highlighted suggestion.
                self.close_overlay();
                self.file_menu.reset();
            }
            self.suppress_repeat = true;
            return self
                .session_id
                .map(Effect::PasteClipboard)
                .into_iter()
                .collect();
        }

        // 6. Global control shortcuts.
        if ctrl {
            match key.code {
                KeyCode::Home | KeyCode::Char('g' | 'G') => {
                    TranscriptMotion::First.apply(self);
                    return Vec::new();
                }
                KeyCode::End => {
                    TranscriptMotion::Latest.apply(self);
                    return Vec::new();
                }
                // Restoring a prompt also pauses the remaining queue.
                KeyCode::Char('k' | 'K')
                    if key.kind == KeyEventKind::Press
                        && key.modifiers == KeyModifiers::CONTROL
                        && !self.picker_barrier
                        && !self.clipboard_barrier
                        && !self.context_paint_pending() =>
                {
                    return self.queue_request(QueueAction::First);
                }
                KeyCode::Char(c @ ('n' | 'N' | 'l' | 'L' | 'r' | 'R')) => {
                    // Explicit bindings ran first. A modified fallback may
                    // use only its own original key, so replacing Ctrl+R
                    // leaves Ctrl+L intact and never revives Ctrl+Shift+R.
                    let original = KeyEvent::new(key.code, KeyModifiers::CONTROL);
                    if key.kind != KeyEventKind::Press
                        || !self.keymap.unassigned(original)
                        || !self.prompt_available()
                        || self.picker_barrier
                        || self.clipboard_barrier
                        || self.context_paint_pending()
                    {
                        return Vec::new();
                    }
                    if matches!(c, 'n' | 'N') {
                        self.overlay = Overlay::None;
                        return vec![Effect::NewSession];
                    }
                    return vec![Effect::OpenSessions];
                }
                // This legacy shortcut writes files. Enhanced terminals
                // distinguish held keys and unrelated chords like Ctrl+Shift+U.
                KeyCode::Char('u' | 'U')
                    if key.modifiers == KeyModifiers::CONTROL
                        && key.kind == KeyEventKind::Press
                        && self.prompt_available() =>
                {
                    if self.busy {
                        self.push_notice(
                            NoticeKind::Warning,
                            "Undo is unavailable while a turn is running — press Esc to cancel first",
                        );
                        return Vec::new();
                    }
                    return vec![Effect::Undo];
                }
                KeyCode::Char('o') | KeyCode::Char('O') => {
                    return self.toggle_tool_from_key(self.selected_tool, key);
                }
                _ => return Vec::new(),
            }
        }

        // An explicitly highlighted path owns acceptance even when
        // surrounded by /context, /copy or another typed verb. Let the
        // guarded file picker below fill it; never submit both actions.
        let path_choice = self.context_file_menu()
            || self.file_menu.navigated && matches!(self.overlay, Overlay::Files { .. });
        if key.code == KeyCode::Enter && !alt && !shift && !path_choice {
            let text = self.composer.text();
            if self.exit_command(&text) {
                if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
                    if self.tab_idle() && direct.as_ref().is_some_and(|live| !live.exit_allowed) {
                        self.refuse_exit();
                    } else {
                        self.begin_exit(direct.is_some() || super::followups::exit_word(&text));
                    }
                }
                return Vec::new();
            }
            if (key.kind != KeyEventKind::Press || !key.modifiers.is_empty())
                && self
                    .composer
                    .text()
                    .split_whitespace()
                    .next()
                    .is_some_and(|verb| {
                        verb.eq_ignore_ascii_case("/cd") || verb.eq_ignore_ascii_case("/rename")
                    })
            {
                return Vec::new();
            }
            if let Some(effects) = self.preferred_diff(key) {
                return effects;
            }
            if super::clipboard::command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return self.copy_request();
            }
            if super::excerpt::command(&self.composer.text()) {
                if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
                    return self.request_context();
                }
                return Vec::new();
            }
            if super::goal::command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return self.request_goal(true);
            }
            if let Some(effects) = self.typed_mcp_prompt(key.kind == KeyEventKind::Press) {
                return effects;
            }
            if let Some(effects) = self.typed_paste_image(key.kind == KeyEventKind::Press) {
                return effects;
            }
            if super::aside::command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return self.request_aside(true);
            }
            if super::app::update::command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return self.request_update(true);
            }
            if super::terminal_commands::command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return self.request_terminal(super::terminal_commands::Request::Typed);
            }
            if super::app::approvals::command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return self.request_approvals(true);
            }
            if super::app::session_settings::command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return self.request_handoffs(true);
            }
            if let Some(effects) = self.typed_credentials() {
                return effects;
            }
        }

        // 7. A file completion owns Enter even inside a slash-command draft.
        // Choosing a filename must never also run /cd or request Fast mode.
        let popup_open = self.overlay.is_completion();
        if popup_open {
            if matches!(key.code, KeyCode::Enter | KeyCode::Tab)
                && (self.init_selected()
                    || self.command_selected(super::completions::BuiltinCommand::Exit)
                    || self.command_selected(super::completions::BuiltinCommand::Update)
                    || self.command_selected(super::completions::BuiltinCommand::Terminal)
                    || self.command_selected(super::completions::BuiltinCommand::Approvals)
                    || self.command_selected(super::completions::BuiltinCommand::Export)
                    || self.command_selected(super::completions::BuiltinCommand::Review))
                && (key.kind != KeyEventKind::Press || !key.modifiers.is_empty())
            {
                return Vec::new();
            }
            if matches!(self.overlay, Overlay::Files { .. })
                && (key.kind != KeyEventKind::Press
                    || !key.modifiers.is_empty() && self.selected_worker().is_some())
                && matches!(key.code, KeyCode::Enter | KeyCode::Tab)
            {
                return Vec::new();
            }
            if matches!(self.overlay, Overlay::Files { .. })
                && key.modifiers.is_empty()
                && matches!(key.code, KeyCode::PageUp | KeyCode::PageDown)
                && self.file_menu.page_path(key.code == KeyCode::PageDown)
            {
                return Vec::new();
            }
            // /cd keeps plain Enter for a typed path. Only an explicit
            // selection may replace it. An empty argument can be completed
            // but never executed by the same keystroke.
            if self.file_menu.directory
                && !self.file_menu.navigated
                && matches!(&self.overlay, Overlay::Files{query,..} if !query.is_empty())
                && key.code == KeyCode::Enter
                && !alt
                && !shift
            {
                self.overlay = Overlay::None;
                self.file_menu.reset();
                return self.typed_navigation().unwrap_or_default();
            }
            match key.code {
                KeyCode::Up => {
                    self.move_overlay_selection(-1);
                    return Vec::new();
                }
                KeyCode::Down => {
                    self.move_overlay_selection(1);
                    return Vec::new();
                }
                KeyCode::Enter if !alt && !shift => return self.accept_overlay_selection(),
                KeyCode::Tab => {
                    return self
                        .expand_folder()
                        .unwrap_or_else(|| self.accept_overlay_selection())
                }
                _ => {}
            }
        }

        if !alt && !shift && key.code == KeyCode::Enter {
            if let Some(command) = self.native_prompt_command(&self.composer.text()) {
                if key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
                    return Vec::new();
                }
                return match command {
                    super::completions::BuiltinCommand::Init => self.prepare_init(false),
                    super::completions::BuiltinCommand::Review => self.prepare_git_review(false),
                    super::completions::BuiltinCommand::Export => self.typed_export(),
                    _ => Vec::new(),
                };
            }
            if let Some(effects) = self.typed_diff() {
                return effects;
            }
            if let Some(effects) = self.typed_workers() {
                return effects;
            }
            if let Some(effects) = self.typed_jobs() {
                return effects;
            }
            if let Some(effects) = self.typed_navigation() {
                return effects;
            }
        }

        // 8. Tab toggles BUILD <-> PLAN when no completion popup is open.
        if key.code == KeyCode::Tab && !alt {
            // Repeated physical Tab presses can arrive as separate Press events.
            // Never change mode until a newly inserted draft has painted.
            if (self.picker_barrier || self.clipboard_barrier) && key.modifiers.is_empty() {
                return Vec::new();
            }
            return self.toggle_mode();
        }

        // 9. Enter sends, Shift/Alt+Enter inserts a newline.
        if key.code == KeyCode::Enter {
            if shift || alt {
                self.insert_prompt_newline(key.kind);
                self.refresh_completion_overlay();
                return Vec::new();
            }
            if self.worker_parent.is_some() && (!self.composer.is_empty() || self.has_files()) {
                self.worker_notice();
                return Vec::new();
            }
            if self.composer.text().trim().eq_ignore_ascii_case("/new") && self.new_is_alias() {
                self.composer.clear();
                return vec![Effect::NewSession];
            }
            if let Some(effects) = self.typed_fork() {
                return effects;
            }
            if let Some(effects) = self
                .submit_file_command(key.kind == KeyEventKind::Press && key.modifiers.is_empty())
            {
                return effects;
            }
            if self.composer.is_empty() && !self.has_files() {
                if self.selected_tool.is_some() {
                    return self.toggle_tool_from_key(self.selected_tool, key);
                }
                if matches!(busy_enter, Some(super::queue::BusyEnter::Review))
                    && self.queue_enter_available()
                {
                    return self.inspect_clicked_prompt(super::queue::ENTER_LABEL);
                }
                return Vec::new();
            }
            // T98: typed `/agent ...` (the bare `/agent` is consumed by the
            // completion popup above; once arguments are typed the popup is
            // closed and this path opens the picker or selects the agent).
            if let Some(effects) = self.submit_agent_draft() {
                return effects;
            }
            if self.busy {
                if self.has_typed_custom_command() {
                    self.push_notice(
                        NoticeKind::Warning,
                        "Cannot run a command while a turn is running — press Esc to cancel first; your draft was kept",
                    );
                } else if matches!(busy_enter, Some(super::queue::BusyEnter::Steer))
                    && self.may_steer_by_enter()
                {
                    return self.deliver_followup(false);
                } else if matches!(busy_enter, Some(super::queue::BusyEnter::Explain)) {
                    self.explain_busy_enter();
                }
                return Vec::new();
            }
            if self.has_files() && self.has_typed_custom_command() {
                self.warn_files_with_command();
                return Vec::new();
            }
            // T98: a typed `/name args…` for a loaded custom command expands
            // its template and applies per-invocation overrides. Popup
            // selection still only prefills the template (T33).
            match self.submit_custom_command_draft() {
                CustomCommandSubmit::NotCommand => {}
                CustomCommandSubmit::Rejected => return Vec::new(),
                CustomCommandSubmit::Run(invocation) => {
                    self.composer.clear();
                    self.overlay = Overlay::None;
                    self.on_submission();
                    self.busy = true;
                    self.cancelling = false;
                    self.last_error = None;
                    self.last_stop = None;
                    self.turn_finished_seen = false;
                    self.stream_assistant = None;
                    self.stream_reasoning = None;
                    return vec![Effect::SendCommand(invocation)];
                }
            }
            if self.pending_files.has_recordings() {
                return if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
                    self.submit_recordings()
                } else {
                    Vec::new()
                };
            }
            // The live host must verify the current chat before recording
            // or clearing a draft. Standalone key handling keeps its API.
            if let Some(request) = direct {
                *request.submit = true;
                return Vec::new();
            }
            return self
                .take_direct_prompt()
                .map(Submission::into_effect)
                .into_iter()
                .collect();
        }

        // 10. Editing, history, tool-card selection and scrolling.
        let worker_navigation = self.worker_parent.is_some()
            && self.composer.is_empty()
            && self.overlay.is_none()
            && key.modifiers.is_empty();
        // A typed suffix cannot grant authority to a restored, pasted or
        // programmatically replaced prefix. Carry only a weak revision.
        let exit_edit = key.kind == KeyEventKind::Press
            && (key.modifiers - KeyModifiers::SHIFT).is_empty()
            && direct.as_ref().is_none_or(|live| live.exit_allowed)
            && (self.typed_exit()
                || self.composer.chars().is_empty()
                    && matches!(key.code, KeyCode::Char('e' | 'q' | ':' | '/' | ' ')));
        match key.code {
            KeyCode::Char(ch) if !alt => {
                if self.composer.is_empty() {
                    match ch {
                        't' | 'T'
                            if !self.view.hide_tool_details
                                && !self.has_files()
                                && !self.busy
                                && self.tool_count() > 0 =>
                        {
                            return self.toggle_tool_from_key(None, key);
                        }
                        '?' => {
                            self.open_help();
                            return Vec::new();
                        }
                        _ => {}
                    }
                }
                self.composer.insert_char(ch);
                self.note_direct_edit(key.kind);
                self.refresh_after_file_edit();
            }
            KeyCode::Backspace => {
                if let Some(effects) = self.review_adjacent_attachment(false) {
                    return effects;
                }
                self.composer.backspace();
                self.note_direct_edit(key.kind);
                self.refresh_after_file_edit();
            }
            KeyCode::Delete => {
                if let Some(effects) = self.review_adjacent_attachment(true) {
                    return effects;
                }
                self.composer.delete();
                self.note_direct_edit(key.kind);
                self.refresh_completion_overlay();
            }
            KeyCode::Left | KeyCode::Right => {
                let forward = key.code == KeyCode::Right;
                if key.modifiers.is_empty() {
                    self.move_prompt(forward, false, false);
                } else {
                    self.move_across_files(forward, false, false);
                }
                self.refresh_completion_overlay();
            }
            KeyCode::Home if worker_navigation => TranscriptMotion::First.apply(self),
            KeyCode::End if worker_navigation => TranscriptMotion::Latest.apply(self),
            KeyCode::Home => {
                self.composer.home();
                self.refresh_completion_overlay();
            }
            KeyCode::End => {
                self.composer.end();
                self.refresh_completion_overlay();
            }
            KeyCode::Up | KeyCode::Down => {
                let down = key.code == KeyCode::Down;
                if down
                    && key.kind == KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && self.down_opens_activity()
                {
                    return self.open_activity();
                }
                if self.composer.is_empty() && (down || self.tool_count() > 0) {
                    if down {
                        self.select_next_tool();
                    } else {
                        self.select_prev_tool();
                    }
                } else if !self.move_prompt_row(down, key.modifiers.is_empty())
                    && key.modifiers.is_empty()
                {
                    let plain_up = !down && key.kind == KeyEventKind::Press;
                    if self.keymap.history_arrow(key, down) {
                        self.recall_prompt(down, plain_up, recall, protect);
                    } else if plain_up
                        && self.worker_parent.is_none()
                        && self.prompt_available()
                        && self.overlay.is_none()
                    {
                        self.move_to_draft_edge(false);
                    }
                }
            }
            KeyCode::PageUp => self.scroll_page_up(),
            KeyCode::PageDown => self.scroll_page_down(),
            KeyCode::F(1) => self.open_help(),
            _ => {}
        }
        if matches!(
            key.code,
            KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete
        ) {
            if exit_edit && !self.composer.chars().is_empty() {
                self.remember_exit_input();
            } else {
                self.exit_input = None;
            }
        }
        Vec::new()
    }

    pub(super) fn exit_key(
        &mut self,
        key: KeyEvent,
        interactive: bool,
        allowed: bool,
    ) -> Vec<Effect> {
        if key.kind != KeyEventKind::Press || !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return Vec::new();
        }
        match key.code {
            KeyCode::Char('y' | 'Y') => {
                if allowed
                    && self.exit_ready()
                    && (!interactive || self.exit_frame.take().is_some())
                {
                    self.close_overlay();
                    return vec![Effect::Quit];
                }
                self.exit_frame = None;
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => self.close_overlay(),
            _ => {}
        }
        Vec::new()
    }

    // Keep multiline typing consistent across enhanced Enter events and
    // raw Ctrl+J. A line break can continue an existing command, but
    // cannot authorize an identical line from paste, recall or a template.
    fn insert_prompt_newline(&mut self, kind: KeyEventKind) {
        let goal = self.composer.goal_id();
        let local = self.direct_command_id();
        self.composer.insert_char('\n');
        self.note_direct_edit(kind);
        if goal.is_none() {
            self.composer.typed_goal = None;
        }
        if local.is_none() {
            self.composer.typed_context = None;
        }
    }

    fn note_direct_edit(&mut self, kind: KeyEventKind) {
        self.status_typed = kind == KeyEventKind::Press
            && self.composer.chars().len() == 7
            && self.composer.text().eq_ignore_ascii_case("/status");
        self.record_context_edit(kind == KeyEventKind::Press);
        self.composer.copy_intent = if kind == KeyEventKind::Press {
            super::clipboard::Intent::current(self)
        } else {
            None
        };
        self.composer.typed_goal = if kind == KeyEventKind::Press {
            super::goal::Typed::capture(&self.composer)
        } else {
            None
        };
    }

    pub(super) fn background_request(&self) -> Option<Effect> {
        let session = self.session_id?;
        let (message, _) = self.foreground_shells().next()?;
        let calls = self
            .foreground_shells()
            .take_while(|(id, _)| *id == message)
            .map(|(_, call)| call.to_owned())
            .collect();
        Some(Effect::BackgroundShells {
            session,
            message,
            calls,
        })
    }

    pub(super) fn editor_shortcut_ready(&self) -> bool {
        !self.busy && self.prompt_shortcut_ready() && self.can_edit_externally(false)
    }

    pub(super) fn editor_shortcut(&mut self) -> Vec<Effect> {
        if self.editor_shortcut_ready() {
            self.request_editor(false)
        } else {
            Vec::new()
        }
    }

    pub(super) fn queue_shortcut(&mut self) -> Vec<Effect> {
        if self.worker_parent.is_some() {
            self.worker_notice();
            return Vec::new();
        }
        self.deliver_followup(true)
    }

    fn deliver_followup(&mut self, queue_key: bool) -> Vec<Effect> {
        let draft = self.composer.text();
        let warning = if !self.busy || self.cancelling {
            "No active turn. Your draft was kept."
        } else if self.has_files() {
            "Detach staged files or wait for the next prompt. This shortcut accepts text only."
        } else if !super::followups::plain_prompt(&draft) || self.overlay.is_completion() {
            "Enter plain text. Commands and completions cannot be queued or steered."
        } else if let Some(session) = self.session_id {
            if queue_key {
                return self.queue_request(QueueAction::Add);
            }
            let ticket = self.issue_steer(session);
            return vec![Effect::Steer { session, ticket }];
        } else {
            "No active session. Your draft was kept."
        };
        self.push_notice(NoticeKind::Warning, warning);
        Vec::new()
    }

    // Unbound sequences are consumed. Their final key must never edit
    // the draft, submit it, enter a shell, or act on a completion popup.
    fn leader_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if super::leader::reference_key(key) {
            return self.choose_reference();
        }
        if let Some(effects) = self.navigation_effects(key, true) {
            return effects;
        }
        if key.code == KeyCode::Char('?')
            || (key.modifiers == KeyModifiers::SHIFT && key.code == KeyCode::Char('/'))
        {
            self.open_help();
            self.help_scroll.leader = true;
            return Vec::new();
        }
        if key.code == KeyCode::Enter && key.modifiers.is_empty() {
            return self.queue_shortcut();
        }

        if matches!(key.code, KeyCode::Char('e' | 'E')) {
            return self.editor_shortcut();
        }
        use super::workspace::WorkspaceList;
        match key.code {
            KeyCode::Char('=') if key.modifiers.is_empty() => {
                self.open_overview();
                return Vec::new();
            }
            KeyCode::Char('f' | 'F') => return self.review_fast(false),
            KeyCode::Char('i' | 'I') => return self.request_media(false),
            KeyCode::Char(';') if key.modifiers.is_empty() => {
                return self.shortcut_picker(super::completions::BuiltinCommand::Terminal);
            }
            KeyCode::Char('o' | 'O') => return self.request_tool_output(),
            KeyCode::Char('k' | 'K') if key.kind == KeyEventKind::Press => {
                self.suppress_repeat = true;
                return self.request_activity();
            }
            KeyCode::Char('y' | 'Y') => return self.request_paste_image(false),
            KeyCode::Char('-')
                if key.modifiers.is_empty() && self.attachment_review_key().is_some() =>
            {
                if let Some(session) = self
                    .session_id
                    .filter(|id| self.overlay.is_none() && self.workspace_idle(*id))
                {
                    return vec![Effect::ReviewAttachment(session)];
                }
                return Vec::new();
            }
            KeyCode::Char(ch @ ('a' | 'A' | 'n' | 'N' | 'h' | 'H'))
                if key.kind == KeyEventKind::Press =>
            {
                use super::editor_context::Action;
                let action = match ch.to_ascii_lowercase() {
                    'a' => Action::Review,
                    'n' => Action::Next,
                    _ => return self.clear_editor_shortcut(),
                };
                let id = self.current_editor().map(|selection| selection.id);
                return self.editor_action(action, id);
            }
            KeyCode::Char('g' | 'G') => {
                if self.overlay.is_none() {
                    self.jump_file_reference();
                }
                return Vec::new();
            }
            KeyCode::Char('j' | 'J') => {
                if self.overlay.is_none() {
                    self.toggle_prompt_fold();
                }
                return Vec::new();
            }
            KeyCode::Char('v' | 'V') => {
                if self.overlay.is_none() {
                    self.toggle_pastes();
                }
                return Vec::new();
            }
            KeyCode::Char('x' | 'X') => return self.request_export(false),
            KeyCode::Char('b' | 'B') => return self.fork_picker(false),
            KeyCode::Char('s' | 'S')
                if key.kind == KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && self.overlay.is_none()
                    && self.tab_idle()
                    && self.last_stop == Some(opencode_core::TurnStopReason::Cancelled) =>
            {
                self.suppress_repeat = true;
                return self
                    .session_id
                    .map(Effect::ReviewInterruption)
                    .into_iter()
                    .collect();
            }
            KeyCode::Char('l' | 'L') => {
                self.open_diagnostics("", false);
                return Vec::new();
            }
            KeyCode::Char('m' | 'M') => {
                self.suppress_repeat = true;
                self.open_models();
                return Vec::new();
            }
            KeyCode::Char('.' | ',') => {
                return self.cycle_favorite_request(key.code == KeyCode::Char(','))
            }
            KeyCode::Char('q' | 'Q') => {
                return self.queue_request(QueueAction::Inspect { slash: false })
            }
            KeyCode::Char('p' | 'P') => {
                return self.workspace_command(Some(WorkspaceList::Projects), String::new(), false)
            }
            KeyCode::Char('w' | 'W') => {
                return self.workspace_command(Some(WorkspaceList::Worktrees), String::new(), false)
            }
            KeyCode::Char('r' | 'R') => return self.workspace_command(None, String::new(), false),
            _ => {}
        }
        if matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.suppress_repeat = true;
            if self.overlay.is_none() {
                self.toggle_summary();
            }
            return Vec::new();
        }
        let relative = match key.code {
            KeyCode::Down => Some(RelativeSession::FirstChild),
            KeyCode::Up => Some(RelativeSession::Parent),
            KeyCode::Left => Some(RelativeSession::PreviousSibling),
            KeyCode::Right => Some(RelativeSession::NextSibling),
            _ => None,
        };
        if let Some(relative) = relative {
            self.suppress_repeat = true;
            return if self.overlay.is_none() {
                self.open_relative(relative)
            } else {
                Vec::new()
            };
        }
        Vec::new()
    }

    pub(super) fn needs_command_review(&self, text: &str) -> bool {
        self.native_prompt_command(text).is_some()
            || super::terminal_commands::command(text)
            || super::clipboard::command(text)
            || super::goal::command(text)
            || super::excerpt::command(text)
            || super::mcp_prompt::command(text).is_some()
            || super::credentials::reserved(text)
    }

    // Shared by ordinary Enter and a confirmed Fast turn. Capture history
    // and file markers only after the host has accepted the paid request.
    pub(super) fn take_direct_prompt(&mut self) -> Option<Submission> {
        if self.needs_command_review(&self.composer.text()) || self.composer.rejected_setup {
            return None;
        }
        if !self.files_compatible() {
            return None;
        }
        let prompt = match self.composer.take_submission() {
            Some(value) => value,
            None if self.has_files() => {
                self.composer.clear();
                Submission::default()
            }
            None => return None,
        };
        self.record_submission(&prompt);
        Some(prompt)
    }

    pub(super) fn record_submission(&mut self, prompt: &str) {
        self.overlay = Overlay::None;
        self.on_submission();
        self.busy = true;
        self.cancelling = false;
        self.last_error = None;
        self.last_stop = None;
        self.turn_finished_seen = false;
        self.stream_assistant = None;
        self.stream_reasoning = None;
        if !prompt.is_empty() {
            if self.has_files() {
                self.partial_prompts.insert(self.transcript.len());
            }
            self.transcript
                .push(crate::tui::state::TranscriptEntry::User {
                    text: prompt.to_owned(),
                });
        }
        self.show_staged_files();
    }

    /// Translate a wheel event into transcript or overlay scrolling. The
    /// host routes coordinate-bearing scrollbar gestures separately.
    pub fn handle_mouse(&mut self, kind: MouseEventKind) {
        self.discard_archive_review();
        self.scrollbar_input = None;
        if self.focused_question().is_some() || self.pending_secret.is_some() {
            return;
        }
        if self.pending_permission.is_some() {
            if self.view.mouse_capture {
                self.scroll_permission(kind);
            }
            return;
        }
        if !self.view.mouse_capture
            || matches!(
                self.overlay,
                Overlay::Credentials(_)
                    | Overlay::Handoffs(_)
                    | Overlay::Approvals(_)
                    | Overlay::Update(_)
                    // Only the host knows the painted row and pointer position.
                    | Overlay::Skills { .. }
                    | Overlay::Tabs { .. }
                    | Overlay::Sessions { .. }
            )
        {
            return;
        }
        if matches!(kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown) {
            self.leader_at = None;
        }
        if let Some(review) = self
            .timeline_menu_mut()
            .and_then(|menu| menu.review.as_mut())
        {
            match kind {
                MouseEventKind::ScrollUp => review.scroll(KeyCode::Up),
                MouseEventKind::ScrollDown => review.scroll(KeyCode::Down),
                _ => {}
            }
            return;
        }
        if let Overlay::Goal(menu) = &mut self.overlay {
            match kind {
                MouseEventKind::ScrollUp => menu.scroll(KeyCode::Up),
                MouseEventKind::ScrollDown => menu.scroll(KeyCode::Down),
                _ => {}
            }
            return;
        }
        if let Overlay::TurnRedo(menu) = &mut self.overlay {
            match kind {
                MouseEventKind::ScrollUp => menu.scroll(KeyCode::Up),
                MouseEventKind::ScrollDown => menu.scroll(KeyCode::Down),
                _ => {}
            }
            return;
        }
        if let Overlay::PendingSteers(menu) = &mut self.overlay {
            match kind {
                MouseEventKind::ScrollUp => menu.navigate(-1),
                MouseEventKind::ScrollDown => menu.navigate(1),
                _ => {}
            }
            return;
        }
        if let Overlay::Aside(menu) = &mut self.overlay {
            menu.wheel(kind);
            return;
        }
        if matches!(self.overlay, Overlay::Help) {
            match kind {
                MouseEventKind::ScrollUp => self.help_scroll.back(3),
                MouseEventKind::ScrollDown => self.help_scroll.advance(3),
                _ => {}
            }
            return;
        }
        if let Overlay::Diff(menu) = &mut self.overlay {
            match kind {
                MouseEventKind::ScrollUp => menu.scroll(false, 3),
                MouseEventKind::ScrollDown => menu.scroll(true, 3),
                _ => {}
            }
            return;
        }
        if let Overlay::Workers(menu) = &mut self.overlay {
            // Without the painted pane and coordinates a wheel cannot select a worker.
            menu.disarm();
            return;
        }
        if let Overlay::Jobs(menu) = &mut self.overlay {
            // Only the host has coordinates for the painted shell dialog.
            menu.disarm();
            return;
        }
        if matches!(
            self.overlay,
            Overlay::Diagnostics(_) | Overlay::Excerpt(_) | Overlay::Fork(_)
        ) {
            let code = match kind {
                MouseEventKind::ScrollUp => KeyCode::Up,
                MouseEventKind::ScrollDown => KeyCode::Down,
                _ => return,
            };
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            if let Overlay::Fork(menu) = &mut self.overlay {
                menu.navigate(code);
            } else if matches!(self.overlay, Overlay::Excerpt(_)) {
                self.excerpt_key(key);
            } else {
                self.handle_diagnostic_key(key);
            }
            return;
        }
        if matches!(
            self.overlay,
            Overlay::Transcript { .. }
                | Overlay::Settings(_)
                | Overlay::Palette(_)
                | Overlay::ToolOutput(_)
                | Overlay::Overview(_)
                | Overlay::Highlights(_)
                | Overlay::UsageHistory(_)
                | Overlay::Stats(_)
                | Overlay::Todos(_)
                | Overlay::Debug(_)
                | Overlay::Lineage(_)
                | Overlay::Mcp(_)
                | Overlay::McpPrompt(_)
                | Overlay::Workspaces(_)
                | Overlay::Navigation { .. }
                | Overlay::Queue(_)
                | Overlay::Media(_)
                | Overlay::Export(_)
        ) {
            match kind {
                MouseEventKind::ScrollUp => self.move_overlay_selection(-1),
                MouseEventKind::ScrollDown => self.move_overlay_selection(1),
                _ => {}
            }
            return;
        }
        // A modal without its own wheel handler still owns the surface.
        if self.overlay.is_modal() {
            return;
        }
        let up = match kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            _ => return,
        };
        let lines = self.wheel.lines(self.view, up, Instant::now());
        if lines == 0 {
            return;
        }
        if up {
            self.scroll_up(lines);
        } else {
            self.scroll_down(lines);
        }
    }

    // Shell editing never enters prompt history, completions, slash commands,
    // attachment handling, follow-ups, or the agent steering path.
    fn handle_shell_key(&mut self, key: KeyEvent, now: Instant) -> Vec<Effect> {
        self.reset_interrupt();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let cancel =
            key.code == KeyCode::Esc || (ctrl && matches!(key.code, KeyCode::Char('c' | 'C')));
        if self.user_shell.running() {
            if cancel {
                return self.interrupt(now);
            }
            match key.code {
                KeyCode::PageUp => self.scroll_page_up(),
                KeyCode::PageDown => self.scroll_page_down(),
                _ => {}
            }
            return Vec::new();
        }
        if cancel || (key.code == KeyCode::Backspace && self.composer.cursor() == 0) {
            self.composer.clear();
            self.user_shell = UserShell::Off;
            return Vec::new();
        }
        match key.code {
            KeyCode::Enter if key.modifiers.is_empty() && key.kind == KeyEventKind::Press => {
                if self.busy {
                    self.push_notice(
                        NoticeKind::Warning,
                        "Wait for the current turn to finish. Your command was kept.",
                    );
                } else if self.mode.is_read_only() || self.worker_parent.is_some() {
                    self.push_notice(
                        NoticeKind::Warning,
                        "Shell requires Build mode. Esc discards the command.",
                    );
                } else if self.has_files() {
                    self.push_notice(
                        NoticeKind::Warning,
                        "Detach files before running a command. Esc exits shell mode.",
                    );
                } else if self.composer.text().contains(['\r', '\n']) {
                    self.push_notice(NoticeKind::Warning, "Run one line at a time.");
                } else if let Some(session) = self.session_id {
                    if !self.composer.text().trim().is_empty() {
                        return vec![Effect::RunShell { session }];
                    }
                }
            }
            KeyCode::Char('a' | 'A') if ctrl => self.composer.home(),
            KeyCode::Char('e' | 'E') if ctrl => self.composer.end(),
            KeyCode::Char(ch)
                if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) && !ch.is_control() =>
            {
                self.composer.insert_char(ch)
            }
            KeyCode::Home => self.composer.home(),
            KeyCode::End => self.composer.end(),
            KeyCode::Left => self.composer.move_left(),
            KeyCode::Right => self.composer.move_right(),
            KeyCode::Delete => {
                self.composer.delete();
            }
            KeyCode::Backspace => {
                self.composer.backspace();
            }
            KeyCode::PageUp => self.scroll_page_up(),
            KeyCode::PageDown => self.scroll_page_down(),
            _ => {}
        }
        Vec::new()
    }

    pub(super) fn draft_shortcut(&mut self, restore: bool) {
        if self.worker_parent.is_some() {
            self.worker_notice();
        } else if restore {
            self.restore_stash(0);
        } else {
            self.stash_draft();
        }
    }

    fn interrupt(&mut self, now: Instant) -> Vec<Effect> {
        if self.busy {
            self.cancelling = true;
            self.last_interrupt_at = None;
            self.quit_armed = false;
            return vec![Effect::CancelTurn];
        }
        let armed = self
            .last_interrupt_at
            .is_some_and(|first| now.saturating_duration_since(first) <= INTERRUPT_WINDOW);
        if armed {
            self.reset_interrupt();
            vec![Effect::Quit]
        } else {
            self.last_interrupt_at = Some(now);
            self.quit_armed = true;
            Vec::new()
        }
    }

    /// Only real terminal grants consume a credited frame. Denial, cancel,
    /// editing and scrolling stay immediately available on a partial frame.
    pub(super) fn tool_grant_key(&self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press || self.focused_question().is_some() {
            return false;
        }
        if self.pending_secret.is_some() {
            return key.code == KeyCode::Enter && key.modifiers.is_empty();
        }
        self.pending_permission.is_some()
            && (key.modifiers - KeyModifiers::SHIFT).is_empty()
            && matches!(key.code, KeyCode::Char('y' | 'Y' | 'a' | 'A'))
    }

    fn handle_permission_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.reset_interrupt();
        if self.keymap.permission_shortcut(key) {
            if self.permission_note.is_none() && self.permission_selection.is_none() {
                self.toggle_permission_fullscreen();
            }
            return Vec::new();
        }
        use opencode_core::permission::PermissionDecision;
        let cancel = matches!(self.overlay, Overlay::Excerpt(_) | Overlay::Jobs(_))
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('c' | 'C'));
        if (!(key.modifiers - KeyModifiers::SHIFT).is_empty() && !cancel)
            || self
                .pending_permission
                .as_ref()
                .is_none_or(|modal| modal.answered.is_some())
        {
            return Vec::new();
        }
        if let Some(view) = self.permission_view.as_mut().filter(|v| {
            self.pending_permission
                .as_ref()
                .is_some_and(|modal| modal.request.id == v.id)
        }) {
            view.offset = match key.code {
                KeyCode::Up => view.offset.saturating_sub(1),
                KeyCode::Down => view.offset.saturating_add(1).min(view.max),
                KeyCode::PageUp => view.offset.saturating_sub(view.page),
                KeyCode::PageDown => view.offset.saturating_add(view.page).min(view.max),
                KeyCode::Home => 0,
                KeyCode::End => view.max,
                _ => view.offset,
            };
        }
        // A held key can scroll but cannot answer a new queued request.
        if key.kind != KeyEventKind::Press {
            return Vec::new();
        }
        let decision = match key.code {
            KeyCode::Char('y' | 'Y') => PermissionDecision::Allow,
            KeyCode::Char('a' | 'A') => PermissionDecision::AllowAlways,
            KeyCode::Char('n' | 'N') | KeyCode::Esc => PermissionDecision::Deny,
            _ if cancel => PermissionDecision::Deny,
            _ => return Vec::new(),
        };
        self.answer_permission(decision)
    }

    pub(super) fn answer_permission(
        &mut self,
        decision: opencode_core::permission::PermissionDecision,
    ) -> Vec<Effect> {
        use opencode_core::permission::{engine::requires_one_time_consent, PermissionDecision};
        if self.previewing_rule() {
            return Vec::new();
        }
        let Some(modal) = self
            .pending_permission
            .as_ref()
            .filter(|m| m.answered.is_none())
        else {
            return Vec::new();
        };
        if decision != PermissionDecision::Deny {
            let jobs = matches!(self.overlay, Overlay::Jobs(_));
            let visible = self.permission_view.filter(|v| v.id == modal.request.id);
            let hidden = !self.permission_ready()
                || matches!(&self.overlay, Overlay::Excerpt(review) if review.grant_visible!=Some(modal.request.id))
                || (super::render::requires_full_review(&modal.request)
                    && visible.is_none_or(|view| !view.review_complete))
                || (super::render::file_proposal(&modal.request) && visible.is_none())
                || (jobs && visible.is_none_or(|view| view.max != 0));
            if hidden
                || (decision == PermissionDecision::AllowAlways
                    && (self.user_shell == UserShell::Running
                        || matches!(self.overlay, Overlay::Excerpt(_))
                        || jobs
                        || requires_one_time_consent(modal.request.action, &modal.request.target)))
            {
                return Vec::new();
            }
        }
        let Some(modal) = self.pending_permission.as_mut() else {
            return Vec::new();
        };
        let request_id = modal.request.id;
        modal.answered = Some(decision);
        vec![Effect::AnswerPermission {
            request_id,
            decision,
        }]
    }

    /// Avoid owner lookups for mouse motion and events outside the form.
    pub(super) fn question_mouse_active(&self, mouse: MouseEvent) -> bool {
        self.focused_question().is_some()
            && self.view.mouse_capture
            && !self.awaiting_question_frame()
            && mouse.modifiers.is_empty()
            && match mouse.kind {
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                    self.question_pointer.inside(mouse.column, mouse.row)
                }
                MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                    self.question_pointer
                        .target(mouse.column, mouse.row)
                        .is_some()
                }
                _ => false,
            }
    }

    /// Mouse events can only navigate or select. The broker is never
    /// answered by a click, even on the Submit tab.
    pub(super) fn question_mouse(&mut self, mouse: MouseEvent) -> bool {
        use super::render::QuestionTarget;
        match mouse.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.question_pointer.cancel();
                self.page_question(mouse.kind == MouseEventKind::ScrollDown);
                return true;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.question_pointer.press(mouse.column, mouse.row);
                return false;
            }
            MouseEventKind::Up(MouseButton::Left) => {}
            _ => return false,
        }
        let Some(target) = self.question_pointer.release(mouse.column, mouse.row) else {
            return false;
        };
        match target {
            QuestionTarget::Tab(index) if self.question_tab().is_some() => {
                self.show_question_tab(index)
            }
            QuestionTarget::Choice(index) if !self.reviewing_questions() => {
                return self.choose_question_row(index)
            }
            _ => return false,
        }
        true
    }

    fn choose_question_row(&mut self, index: usize) -> bool {
        let Some(modal) = self.pending_question.as_mut() else {
            return false;
        };
        if index >= modal.row_count() {
            return false;
        }
        self.question_page = None;
        if !modal.editing_custom || Some(index) != modal.other_row() {
            modal.highlighted = index;
            modal.editing_custom = false;
            select_question_choice(modal);
        }
        true
    }

    /// Resolve the same shortcut for broker checks and dispatch. The
    /// ordinary editor keeps every printable key on an Other row.
    pub(super) fn question_shortcut(&self, key: KeyEvent) -> Option<KeyCode> {
        let modal = self.focused_question()?;
        if modal.submitting || key.kind != KeyEventKind::Press || !key.modifiers.is_empty() {
            return None;
        }
        let review = self.reviewing_questions();
        if !review && !modal.choice_shortcuts() {
            return None;
        }
        match key.code {
            KeyCode::Char('a') if !review && modal.toggle_options_action().is_some() => {
                Some(key.code)
            }
            KeyCode::Char('1'..='9') if !review => Some(key.code),
            KeyCode::Char('h') if self.question_tab().is_some() => Some(KeyCode::Left),
            KeyCode::Char('l') if self.question_tab().is_some() => Some(KeyCode::Right),
            KeyCode::Char('j') => Some(if review {
                KeyCode::PageDown
            } else {
                KeyCode::Down
            }),
            KeyCode::Char('k') => Some(if review { KeyCode::PageUp } else { KeyCode::Up }),
            _ => None,
        }
    }

    /// Opening an empty Other field edits the form without exposing any
    /// answer. Advancing, including a default choice, needs fresh consent.
    pub(super) fn question_answer_key(&self, key: KeyEvent) -> bool {
        key.code == KeyCode::Enter
            && key.kind == KeyEventKind::Press
            && key.modifiers.is_empty()
            && self.focused_question().is_some_and(|form| {
                self.reviewing_questions()
                    || form.editing_custom
                    || form.other_row() != Some(form.highlighted)
                    || form.draft().is_some_and(|d| d.custom_answer().is_some())
            })
    }

    fn handle_question_key(&mut self, mut key: KeyEvent) -> Vec<Effect> {
        self.reset_interrupt();
        // Headless reducer callers may advance ordinary questions. Sharing
        // with a server always requires the interactive, paged review.
        if self.question_answer_key(key)
            && self
                .pending_question
                .as_ref()
                .is_some_and(|form| form.mcp.is_some())
            && (self.question_tab().is_none() || !self.question_frame_ready())
        {
            return Vec::new();
        }
        if let Some(shortcut) = self.question_shortcut(key) {
            // Selecting Other can hand the very next key to its editor.
            // Never type a held shortcut into the user's answer.
            self.suppress_repeat = true;
            if self.awaiting_question_frame() {
                return Vec::new();
            }
            if shortcut == KeyCode::Char('a') {
                self.toggle_question_options();
                return Vec::new();
            }
            if let KeyCode::Char(ch) = shortcut {
                let index = usize::from(ch as u8 - b'1');
                if self.question_choice_painted(index) {
                    self.choose_question_row(index);
                } else {
                    // A buffered Enter must not confirm an earlier choice.
                    self.reject_question_answer();
                }
                return Vec::new();
            }
            key.code = shortcut;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            // Existing cancel-turn path: close the form immediately; the host's
            // `Effect::CancelTurn` cancels the runner and resolves the broker's
            // pending wait so the tool future (and turn) winds down as cancelled.
            self.cancelling = true;
            self.clear_questions();
            return vec![Effect::CancelTurn];
        }
        if key.code == KeyCode::Enter
            && (key.kind != KeyEventKind::Press || !key.modifiers.is_empty())
        {
            return Vec::new();
        }
        if matches!(key.code, KeyCode::PageUp | KeyCode::PageDown) && key.modifiers.is_empty() {
            self.page_question(key.code == KeyCode::PageDown);
            return Vec::new();
        }
        let tab = self.question_tab();
        let review = self.reviewing_questions();
        let Some(modal) = self.pending_question.as_mut() else {
            return Vec::new();
        };
        // A submitted answer/skip ignores every key except Ctrl+C above until
        // the broker's resolved event closes the form.
        if modal.submitting {
            return Vec::new();
        }
        let question_id = modal.question_id;
        if let Some(tab) = tab {
            if let Some(next) = question_tab_direction(key, review || !modal.editing_custom) {
                if key.kind == KeyEventKind::Press {
                    let count = modal.questions.len() + 1;
                    self.show_question_tab(if next {
                        (tab + 1) % count
                    } else {
                        (tab + count - 1) % count
                    });
                }
                return Vec::new();
            }
        }
        if review && !matches!(key.code, KeyCode::Esc | KeyCode::Enter) {
            return Vec::new();
        }
        self.question_page = None;
        if key.code == KeyCode::Esc {
            if !review && modal.editing_custom {
                // First Esc leaves the Other… editor without discarding the
                // typed text; a second Esc skips the form.
                modal.editing_custom = false;
                modal.error = None;
                return Vec::new();
            }
            modal.submitting = true;
            modal.error = None;
            return vec![Effect::SkipQuestion { question_id }];
        }
        if review {
            // A jump to Submit may have skipped fields. Return to the first
            // missing answer without choosing a default or discarding edits.
            if let Some(missing) = modal.drafts.iter().position(|d| !d.has_answer()) {
                self.show_question_tab(missing);
                return Vec::new();
            }
        } else {
            if matches!(apply_question_key(modal, &key), QuestionKeyStep::Consumed) {
                return Vec::new();
            }
            let next = modal.index + 1;
            if next < modal.questions.len() || tab.is_some() {
                self.show_question_tab(next);
                return Vec::new();
            }
        }
        finish_question_set(modal)
    }

    /// T111: key handling for the masked write-only secret prompt. Printable
    /// characters append to the write-only value (rendered only as `•`),
    /// Tab/←/→ switch the save scope, Enter validates and emits the save
    /// effect, Esc skips (non-error), Ctrl+C cancels the turn. The value never
    /// leaves this modal except in the save effect handed to the host.
    fn handle_secret_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.reset_interrupt();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            // Existing cancel-turn path: close the prompt immediately; the
            // host's `Effect::CancelTurn` cancels the runner and resolves the
            // broker's pending wait so the tool future (and turn) winds down.
            self.cancelling = true;
            self.clear_secret_requests();
            return vec![Effect::CancelTurn];
        }
        let Some(modal) = self.pending_secret.as_mut() else {
            return Vec::new();
        };
        // A submitted save/skip ignores every key except Ctrl+C above until
        // the broker's resolved event closes the prompt.
        if modal.submitting {
            return Vec::new();
        }
        let request_id = modal.request_id;
        if key.code == KeyCode::Esc {
            modal.submitting = true;
            modal.error = None;
            return vec![Effect::SkipSecretRequest {
                secret_request_id: request_id,
            }];
        }
        let scope = matches!(
            key.code,
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right
        );
        if scope
            && (key.kind != KeyEventKind::Press
                || !(key.modifiers - KeyModifiers::SHIFT).is_empty())
            || key.code == KeyCode::Enter
                && (key.kind != KeyEventKind::Press || !key.modifiers.is_empty())
        {
            return Vec::new();
        }
        // Editing or changing the scope clears the previous inline error.
        self.editing_secret = Some(request_id);
        self.painted_tool = None;
        modal.error = None;
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                modal.toggle_scope();
            }
            KeyCode::Enter => {
                match validate_env_secret_value(&modal.name, &modal.value) {
                    Ok(()) => {
                        modal.submitting = true;
                        let value = modal.value.clone();
                        let scope = modal.scope;
                        return vec![Effect::AnswerSecretRequest {
                            secret_request_id: request_id,
                            value,
                            scope,
                        }];
                    }
                    Err(error) => {
                        // T107's message never contains the value.
                        modal.error = Some(error.to_string());
                    }
                }
            }
            KeyCode::Backspace => {
                modal.backspace();
            }
            KeyCode::Char(ch) => {
                if ctrl
                    || alt
                    || key
                        .modifiers
                        .intersects(KeyModifiers::SUPER | KeyModifiers::META | KeyModifiers::HYPER)
                {
                    return Vec::new();
                }
                if !modal.insert_char(ch) && !ch.is_control() {
                    modal.error = Some(format!(
                        "Values are limited to {} KiB.",
                        MAX_ENV_SECRET_VALUE_BYTES / 1024
                    ));
                }
            }
            _ => {}
        }
        Vec::new()
    }

    // Return false only for normal help keys and scrolling. In particular,
    // neither a typed O nor a held Enter can leave a search or run an action.
    fn filter_help_key(&mut self, key: KeyEvent) -> bool {
        let plain = key.modifiers.is_empty();
        let control = key.modifiers == KeyModifiers::CONTROL;
        let pressed = key.kind == KeyEventKind::Press;
        let Some(filter) = &mut self.help_filter else {
            if pressed && self.prompt_available() && self.browse_help_key(key) {
                self.suppress_repeat = true;
                return true;
            }
            if pressed
                && self.prompt_available()
                && (plain && key.code == KeyCode::Char('/')
                    || control && matches!(key.code, KeyCode::Char('f' | 'F')))
            {
                self.help_filter = Some(Box::new(super::state::HelpFilter {
                    query: String::new(),
                    previous: self.help_scroll,
                }));
                self.help_scroll.offset = 0;
                self.suppress_repeat = true;
                return true;
            }
            return false;
        };
        if control && matches!(key.code, KeyCode::Char('c' | 'C')) {
            self.close_overlay();
            self.suppress_repeat = true;
            return true;
        }
        if plain && key.code == KeyCode::Esc && pressed {
            self.help_scroll = filter.previous;
            self.help_filter = None;
            self.suppress_repeat = true;
            return true;
        }
        if control && matches!(key.code, KeyCode::Char('u' | 'U')) {
            filter.query.clear();
        } else if plain && key.code == KeyCode::Backspace {
            filter.query.pop();
        } else if (key.modifiers - KeyModifiers::SHIFT).is_empty() {
            match key.code {
                KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End => return false,
                KeyCode::Char(ch)
                    if !ch.is_control()
                        && !super::fork_picker::unsafe_character(ch)
                        && filter.query.chars().count() < 80 =>
                {
                    filter.query.push(ch)
                }
                _ => return true,
            }
        } else {
            return true;
        }
        self.help_scroll.offset = 0;
        true
    }

    fn page_chat_picker(&mut self, key: KeyEvent) -> bool {
        let (current, count) = match &self.overlay {
            Overlay::Sessions {
                action: SessionAction::Browse,
                selected,
                matches,
                ..
            } if self.saved_search.is_none() => (*selected, matches.len()),
            Overlay::Tabs {
                selected, matches, ..
            } if self.tabs.rename.is_none() => (*selected, matches.len()),
            Overlay::Workspaces(menu)
                if menu.can_page()
                    && Some(menu.session) == self.session_id
                    && self.worker_parent.is_none()
                    && self.tab_idle() =>
            {
                (menu.selected, menu.matches.len())
            }
            _ => return false,
        };
        let Some(next) = picker_jump(key, current, count) else {
            return false;
        };
        match &mut self.overlay {
            Overlay::Sessions { pins, .. } => pins.disarm(),
            Overlay::Tabs { .. } => {
                self.tab_lookup_ticket = None;
                self.tab_mention = None;
            }
            _ => {}
        }
        let current = current.min(count - 1);
        self.move_overlay_selection(next as isize - current as isize);
        self.await_picker_frame();
        true
    }

    fn handle_visibility_key(&mut self, key: KeyEvent) {
        if self.prompt_available() && !self.picker_barrier && !self.clipboard_barrier {
            if let Some(setting) = self.keymap.visibility_key(key) {
                self.change_view(setting, false);
            }
        }
    }

    fn handle_overlay_key(&mut self, key: KeyEvent, protect: PromptGuard<'_>) -> Vec<Effect> {
        self.reset_interrupt();
        if self.returning_to_memory() {
            return Vec::new();
        }
        if self.draft_picker_blurred()
            && key.code != KeyCode::Esc
            && !(key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Model { .. }) && self.model_menu.gateway.is_some() {
            return self.gateway_key(key);
        }
        if self.page_chat_picker(key) {
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Help) && self.filter_help_key(key) {
            return Vec::new();
        }
        if let Overlay::TurnRedo(menu) = &mut self.overlay {
            if key.kind == KeyEventKind::Press
                && (key.modifiers.is_empty() && matches!(key.code, KeyCode::Esc | KeyCode::Tab)
                    || key.modifiers == KeyModifiers::CONTROL
                        && matches!(key.code, KeyCode::Char('c' | 'C')))
            {
                self.close_overlay();
                self.suppress_repeat = true;
            } else if key.modifiers.is_empty() {
                menu.scroll(key.code);
            }
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::PendingSteers(_)) {
            return self.pending_steer_key(key);
        }
        if self.settings_key(key) {
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Excerpt(_)) {
            return self.excerpt_key(key);
        }
        if matches!(self.overlay, Overlay::Export(_)) {
            return self.export_key(key);
        }
        if matches!(self.overlay, Overlay::Fork(_)) {
            return self.fork_key(key);
        }
        if matches!(self.overlay, Overlay::Palette(_)) {
            return self.handle_palette_key(key, protect);
        }
        if matches!(self.overlay, Overlay::McpPrompt(_)) {
            return self.mcp_prompt_key(key);
        }
        if matches!(self.overlay, Overlay::Mcp(_)) {
            return self.mcp_key(key);
        }
        if matches!(self.overlay, Overlay::Lineage(_)) {
            return self.lineage_key(key);
        }
        if matches!(self.overlay, Overlay::Debug(_)) {
            return self.debug_key(key);
        }
        if matches!(&self.overlay, Overlay::Workspaces(menu) if menu.checkout.is_some()) {
            return self.checkout_key(key);
        }
        if matches!(self.overlay, Overlay::SavedDrafts(_)) {
            return self.saved_draft_key(key);
        }
        if self.edit_memory_filter(key) {
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Todos(_)) {
            self.handle_todo_key(key);
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::ToolOutput(_)) {
            self.tool_output_key(key);
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Overview(_)) {
            self.overview_key(key);
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Highlights(_)) {
            self.highlights_key(key);
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::UsageHistory(_)) {
            self.usage_history_key(key);
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Stats(_)) {
            return self.handle_stats_key(key);
        }
        if matches!(self.overlay, Overlay::Diagnostics(_)) {
            self.handle_diagnostic_key(key);
            return Vec::new();
        }
        if matches!(&self.overlay, Overlay::Workers(menu) if menu.filtering()) {
            return self.handle_workers_key(key);
        }
        if key.kind == KeyEventKind::Press
            && key.modifiers.is_empty()
            && key.code == KeyCode::F(2)
            && self.activity_terminal_ready()
        {
            return self.select_activity_terminal();
        }
        if key.kind == KeyEventKind::Press
            && key.modifiers.is_empty()
            && matches!(key.code, KeyCode::Left | KeyCode::Right)
            && self.activity_switch_available()
        {
            return self.switch_activity();
        }
        if super::find::active(self) {
            if let Some(step) = self.keymap.find_step(key) {
                if !self.directory_blurred
                    && (key.kind == KeyEventKind::Press
                        || key.code != KeyCode::Enter
                        || key.modifiers == KeyModifiers::SHIFT)
                {
                    self.move_overlay_selection(step);
                }
                return Vec::new();
            }
            if key.code == KeyCode::Enter
                || (key.code == KeyCode::Tab && self.keymap.find_enter_cycles())
            {
                if key.kind == KeyEventKind::Press
                    && key.modifiers.is_empty()
                    && !self.directory_blurred
                    && (key.code != KeyCode::Tab
                        || self.navigation_page.is_some() && !self.awaiting_navigation_page())
                {
                    self.suppress_repeat = true;
                    return self.accept_overlay_selection();
                }
                return Vec::new();
            }
        }
        if self.timeline_review_key(key) {
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Navigation { .. })
            && key.kind == KeyEventKind::Press
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('u' | 'U'))
        {
            self.clear_navigation_filter();
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::ChatCopy(_)) {
            // Only the host can confirm a copy with a physical key.
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Esc
                && key.modifiers.is_empty()
            {
                self.close_overlay();
            }
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::DirectoryCopy(_)) {
            return self.directory_copy_key(key);
        }
        if matches!(self.overlay, Overlay::Goal(_)) {
            return self.goal_key(key);
        }
        if matches!(self.overlay, Overlay::Aside(_)) {
            return self.aside_key(key);
        }
        if matches!(self.overlay, Overlay::Update(_)) {
            return self.update_key(key);
        }
        if matches!(self.overlay, Overlay::Approvals(_)) {
            return self.approval_key(key);
        }
        if matches!(self.overlay, Overlay::Handoffs(_)) {
            return self.handoff_key(key);
        }
        if matches!(self.overlay, Overlay::Diff(_)) {
            if let Some(effects) = self.diff_image_key(key) {
                return effects;
            }
            if let Some(effects) = self.git_review_key(key) {
                return effects;
            }
            if self.diff_find_key(key) {
                return Vec::new();
            }
            if let Some(effects) = self.diff_base_key(key) {
                return effects;
            }
            if key.kind == KeyEventKind::Press
                && key.code == KeyCode::Enter
                && key.modifiers.is_empty()
                && self
                    .displayed_diff()
                    .is_some_and(|menu| menu.choice.is_some())
            {
                return self.confirm_diff_source();
            }
            self.handle_diff_key(key);
            return Vec::new();
        }
        if matches!(self.overlay, Overlay::Workers(_)) {
            return self.handle_workers_key(key);
        }
        if matches!(self.overlay, Overlay::Jobs(_)) {
            return self.handle_jobs_key(key);
        }
        if matches!(self.overlay, Overlay::Media(_)) {
            return self.handle_media_key(key);
        }
        if matches!(self.overlay, Overlay::Queue(_)) {
            return self.handle_queue_key(key);
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            self.overlay = Overlay::None;
            return Vec::new();
        }
        match &self.overlay {
            Overlay::Transcript { selected } if !ctrl && !alt => {
                match key.code {
                    KeyCode::Esc | KeyCode::F(3) => {
                        self.close_overlay();
                        self.suppress_repeat = true;
                    }
                    KeyCode::Up => self.move_overlay_selection(-1),
                    KeyCode::Down => self.move_overlay_selection(1),
                    KeyCode::Home | KeyCode::End | KeyCode::PageUp | KeyCode::PageDown => {
                        let last = Setting::ALL.len() - 1;
                        let page = 8;
                        let selected = match key.code {
                            KeyCode::Home => 0,
                            KeyCode::End => last,
                            KeyCode::PageUp => selected.saturating_sub(page),
                            _ => selected.saturating_add(page).min(last),
                        };
                        self.overlay = Overlay::Transcript { selected };
                    }
                    KeyCode::Left if key.kind == KeyEventKind::Press => {
                        if let Some(&option) = Setting::ALL.get(*selected) {
                            self.change_view(option, true);
                        }
                    }
                    KeyCode::F(_) => self.handle_visibility_key(key),
                    KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ')
                        if key.kind == KeyEventKind::Press =>
                    {
                        return self.accept_overlay_selection();
                    }
                    KeyCode::Char('r' | 'R') if key.kind == KeyEventKind::Press => {
                        self.view = Default::default();
                        self.folded_summaries.clear();
                        self.clear_prompt_folds();
                        self.reanchor_view();
                    }
                    _ => {}
                }
                Vec::new()
            }
            Overlay::Stash { selected, deleting } if !alt => {
                if *deleting && key.code == KeyCode::Esc && self.memory_filter().active() {
                    self.page_stash(*selected);
                    return Vec::new();
                }
                if let Some(next) = self.memory_filter().jump(*selected, self.stash_len(), key) {
                    self.page_stash(next);
                    return Vec::new();
                }
                if !*deleting
                    && self.memory_filter().active()
                    && key.code == KeyCode::Tab
                    && key.modifiers.is_empty()
                    && key.kind == KeyEventKind::Press
                {
                    return self.open_saved_drafts(false);
                }
                if self.paged_draft_waiting()
                    && !matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::Esc)
                {
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Right
                        if !*deleting
                            && key.kind == KeyEventKind::Press
                            && key.modifiers.is_empty() =>
                    {
                        return self.open_memory_read();
                    }
                    KeyCode::Char('s' | 'S')
                        if key.modifiers == KeyModifiers::CONTROL
                            && self.memory_filter().active()
                            && key.kind == KeyEventKind::Press =>
                    {
                        return self.open_saved_drafts(true);
                    }
                    KeyCode::Char('s' | 'S')
                        if (key.modifiers - KeyModifiers::SHIFT).is_empty()
                            && key.kind == KeyEventKind::Press =>
                    {
                        return self.open_saved_drafts(true);
                    }
                    KeyCode::Tab if key.modifiers.is_empty() && key.kind == KeyEventKind::Press => {
                        return self.open_saved_drafts(false);
                    }
                    KeyCode::Esc => self.close_overlay(),
                    KeyCode::Up if !ctrl => self.move_overlay_selection(-1),
                    KeyCode::Down if !ctrl => self.move_overlay_selection(1),
                    KeyCode::Enter if !ctrl && key.kind == KeyEventKind::Press => {
                        return self.accept_overlay_selection();
                    }
                    _ if self.stash_delete_key(key) => self.delete_stashed(),
                    _ => {}
                }
                Vec::new()
            }
            Overlay::Skills { .. } | Overlay::Navigation { .. } if !ctrl && !alt => {
                if self.page_navigation(key) {
                    return Vec::new();
                }
                if let Overlay::Skills {
                    selected, matches, ..
                } = &self.overlay
                {
                    if (key.code == KeyCode::Enter && !key.modifiers.is_empty())
                        || (key.code != KeyCode::Esc
                            && self.skill_menu.as_ref().is_none_or(|menu| !menu.focused))
                    {
                        return Vec::new();
                    }
                    if let Some(next) = picker_jump(key, *selected, matches.len()) {
                        if self.worker_parent.is_none()
                            && self
                                .skill_menu
                                .as_ref()
                                .is_some_and(|menu| menu.current(self))
                        {
                            let current = (*selected).min(matches.len() - 1);
                            self.move_overlay_selection(next as isize - current as isize);
                        }
                        return Vec::new();
                    }
                }
                match key.code {
                    KeyCode::Esc => {
                        self.suppress_repeat = true;
                        self.close_overlay();
                    }
                    KeyCode::Up => self.move_overlay_selection(-1),
                    KeyCode::Down => self.move_overlay_selection(1),
                    KeyCode::Enter if key.kind == KeyEventKind::Press => {
                        self.suppress_repeat = true;
                        return self.accept_overlay_selection();
                    }
                    KeyCode::Backspace => self.edit_navigation(None),
                    KeyCode::Char(ch) if !ch.is_control() => {
                        self.edit_navigation(Some(&ch.to_string()))
                    }
                    _ => {}
                }
                Vec::new()
            }
            Overlay::Help => {
                if !self.help_scroll.leader
                    && self.help_scroll.browser.is_none()
                    && key.code == KeyCode::Char('o')
                    && key.modifiers.is_empty()
                    && key.kind == KeyEventKind::Press
                    && self.prompt_available()
                {
                    self.suppress_repeat = true;
                    if let Some(session) = self.session_id {
                        return vec![Effect::OpenDocs(session)];
                    }
                }
                if !ctrl && !alt {
                    match key.code {
                        KeyCode::Down => self.help_scroll.advance(1),
                        KeyCode::Up => self.help_scroll.back(1),
                        KeyCode::PageDown => self.help_scroll.advance(self.help_scroll.page),
                        KeyCode::PageUp => self.help_scroll.back(self.help_scroll.page),
                        KeyCode::Home => self.help_scroll.offset = 0,
                        KeyCode::End => self.help_scroll.offset = self.help_scroll.max,
                        _ => {}
                    }
                }
                if !ctrl
                    && !alt
                    && matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?'))
                {
                    self.suppress_repeat = true;
                    self.overlay = Overlay::None;
                }
                Vec::new()
            }
            Overlay::Sessions { .. } => self.handle_sessions_overlay_key(key),
            Overlay::Tabs {
                query,
                selected,
                matches,
                closed,
                painted,
                ..
            } if !alt => {
                let closed = *closed;
                let focus = matches.get(*selected).copied();
                let press = key.kind == KeyEventKind::Press;
                match key.code {
                    KeyCode::Esc => {
                        self.close_overlay();
                        self.suppress_repeat = true;
                    }
                    KeyCode::Up if !ctrl => self.move_overlay_selection(-1),
                    KeyCode::Down if !ctrl => self.move_overlay_selection(1),
                    KeyCode::Enter if !ctrl && press => return self.accept_overlay_selection(),
                    KeyCode::Left | KeyCode::Right
                        if !closed
                            && press
                            && *painted == focus
                            && key.modifiers == KeyModifiers::SHIFT =>
                    {
                        let adjacent = if key.code == KeyCode::Left {
                            selected.checked_sub(1)
                        } else {
                            selected.checked_add(1)
                        };
                        if let (Some(id), Some(&anchor)) =
                            (focus, adjacent.and_then(|i| matches.get(i)))
                        {
                            let action = TabAction::Move {
                                id,
                                anchor,
                                query: Some(query.clone()),
                            };
                            return self.tab_request(action, false);
                        }
                    }
                    KeyCode::Delete if !ctrl && press && !closed => {
                        if let Some(id) = focus {
                            return self.tab_request(TabAction::Close(id), false);
                        }
                    }
                    KeyCode::F(5) if press => {
                        let query = query.clone();
                        let action = if closed {
                            TabAction::Closed { query, focus }
                        } else {
                            TabAction::Browse { query, focus }
                        };
                        return self.tab_request(action, false);
                    }
                    KeyCode::Char('l' | 'L') if ctrl && press => {
                        let query = String::new();
                        let action = if closed {
                            TabAction::Browse {
                                query,
                                focus: self.session_id,
                            }
                        } else {
                            TabAction::Closed { query, focus: None }
                        };
                        return self.tab_request(action, false);
                    }
                    KeyCode::Char('r' | 'R') if ctrl && press && !closed => {
                        return self.tab_request(TabAction::Reopen, false);
                    }
                    KeyCode::Char('t' | 'T')
                        if ctrl
                            && key.modifiers.contains(KeyModifiers::SHIFT)
                            && press
                            && !closed =>
                    {
                        return self.tab_request(TabAction::Reopen, false);
                    }
                    KeyCode::Char('u' | 'U') if press && key.modifiers == KeyModifiers::CONTROL => {
                        self.clear_tab_query();
                    }
                    KeyCode::Backspace if !ctrl => self.edit_tab_query(None),
                    KeyCode::Char(c) if !ctrl && !c.is_control() => {
                        self.edit_tab_query(Some(&c.to_string()))
                    }
                    _ => {}
                }
                Vec::new()
            }
            Overlay::Fast(_) => {
                if key.kind == KeyEventKind::Press {
                    if key.modifiers == KeyModifiers::CONTROL
                        && matches!(key.code, KeyCode::Char('y' | 'Y'))
                        && !self.directory_blurred
                    {
                        self.suppress_repeat = true;
                        if let Overlay::Fast(review) = &mut self.overlay {
                            return review
                                .claim()
                                .map(Effect::ConfirmFast)
                                .into_iter()
                                .collect();
                        }
                    }
                    if !ctrl && !alt && matches!(key.code, KeyCode::Esc | KeyCode::Char('n' | 'N'))
                    {
                        self.close_overlay();
                        self.suppress_repeat = true;
                    }
                }
                Vec::new()
            }
            Overlay::Workspaces(menu) if menu.review.is_some() => {
                if key.kind == KeyEventKind::Press && !ctrl && !alt {
                    match key.code {
                        KeyCode::Char('y' | 'Y') => return self.confirm_workspace_move(),
                        KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                            self.close_overlay();
                            self.suppress_repeat = true;
                        }
                        _ => {}
                    }
                }
                Vec::new()
            }
            Overlay::Workspaces(menu) if !alt => {
                let key = if menu.current_worktrees() {
                    let Some(mapped) = self.keymap.worktree_key(key) else {
                        self.suppress_repeat = true;
                        return Vec::new();
                    };
                    mapped
                } else {
                    key
                };
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                let press = key.kind == KeyEventKind::Press;
                match key.code {
                    KeyCode::Right if press && key.modifiers.is_empty() => {
                        if matches!(&self.overlay,Overlay::Workspaces(menu) if menu.list==super::workspace::WorkspaceList::Projects)
                        {
                            return self.inspect_project();
                        }
                    }
                    KeyCode::Left if press && key.modifiers.is_empty() => {
                        self.leave_project();
                    }
                    KeyCode::Esc if press => {
                        if !self.leave_project() {
                            self.close_overlay();
                        }
                    }
                    KeyCode::Up if !ctrl => self.move_overlay_selection(-1),
                    KeyCode::Down if !ctrl => self.move_overlay_selection(1),
                    KeyCode::Enter if key.modifiers.is_empty() && press => {
                        return self.accept_overlay_selection()
                    }
                    KeyCode::Tab if !ctrl && press => return self.refresh_workspaces(true),
                    KeyCode::Char('g' | 'G') if press && key.modifiers == KeyModifiers::CONTROL => {
                        return self.search_older_chats()
                    }
                    KeyCode::Char('u' | 'U') if press && key.modifiers == KeyModifiers::CONTROL => {
                        if let Overlay::Workspaces(menu) = &mut self.overlay {
                            if self.session_id == Some(menu.session) {
                                menu.clear_filter();
                            }
                        }
                    }
                    KeyCode::Char('n' | 'N' | 'a' | 'A')
                        if press && key.modifiers == KeyModifiers::CONTROL =>
                    {
                        let stage = matches!(key.code, KeyCode::Char('a' | 'A'));
                        if stage
                            && !matches!(&self.overlay, Overlay::Workspaces(menu) if menu.list == super::workspace::WorkspaceList::Worktrees && menu.projects.is_none())
                        {
                            return self.switch_session_scope();
                        }
                        if let Overlay::Workspaces(menu) = &mut self.overlay {
                            if menu.filter_rejected {
                                return Vec::new();
                            }
                            menu.invalidate();
                        }
                        self.open_checkout(stage);
                    }
                    KeyCode::Char('f' | 'F') if ctrl && press => {
                        return self.toggle_workspace_chats()
                    }
                    KeyCode::Char('m' | 'M') if key.modifiers == KeyModifiers::CONTROL && press => {
                        return self.choose_workspace(true)
                    }
                    KeyCode::Char('d' | 'D') if key.modifiers == KeyModifiers::CONTROL && press => {
                        return self.inspect_removal();
                    }
                    KeyCode::F(5) if press => return self.refresh_workspaces(false),
                    KeyCode::Char('r' | 'R') if ctrl && press => {
                        return self.refresh_workspaces(false)
                    }
                    _ if !ctrl => {
                        if let Overlay::Workspaces(menu) = &mut self.overlay {
                            match key.code {
                                KeyCode::Backspace => menu.edit(None),
                                KeyCode::Char(ch) if !ch.is_control() => {
                                    menu.edit(Some(&ch.to_string()))
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                Vec::new()
            }
            Overlay::ConfirmExit => self.exit_key(key, false, true),
            Overlay::Model { .. } => self.handle_model_key(key),
            Overlay::Agent { .. } => self.agent_picker_key(key),
            Overlay::Variants { .. } => {
                if ctrl || alt {
                    return Vec::new();
                }
                match key.code {
                    KeyCode::Esc => {
                        self.overlay = Overlay::None;
                        Vec::new()
                    }
                    KeyCode::Up => {
                        self.move_overlay_selection(-1);
                        Vec::new()
                    }
                    KeyCode::Down => {
                        self.move_overlay_selection(1);
                        Vec::new()
                    }
                    KeyCode::Enter | KeyCode::Tab => self.accept_overlay_selection(),
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    fn agent_picker_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Overlay::Agent { selected } = self.overlay else {
            return vec![];
        };
        let plain = key.modifiers.is_empty();
        let press = key.kind == KeyEventKind::Press;
        let page = self.current_agent_menu().map_or(1, |menu| menu.page.max(1));
        match key.code {
            KeyCode::Esc if press && plain => {
                self.close_overlay();
                self.suppress_repeat = true;
            }
            KeyCode::Char('u' | 'U') if press && key.modifiers == KeyModifiers::CONTROL => {
                self.edit_agent_query(Some(""))
            }
            KeyCode::Char(c)
                if (plain || key.modifiers == KeyModifiers::SHIFT) && !c.is_control() =>
            {
                self.edit_agent_query(Some(&c.to_string()))
            }
            KeyCode::Backspace if plain => self.edit_agent_query(None),
            KeyCode::Up if plain => self.move_overlay_selection(-1),
            KeyCode::Down if plain => self.move_overlay_selection(1),
            KeyCode::Home if plain => self.position_agent(0),
            KeyCode::End if plain => self.position_agent(usize::MAX),
            KeyCode::PageUp if plain => self.position_agent(selected.saturating_sub(page)),
            KeyCode::PageDown if plain => self.position_agent(selected.saturating_add(page)),
            KeyCode::Enter | KeyCode::Tab if plain && press => {
                self.suppress_repeat = true;
                return self.accept_overlay_selection();
            }
            _ => {}
        }
        vec![]
    }

    // The host checks the same physical keys before consuming the last
    // displayed review. A remap must never bypass that fresh-frame check.
    fn stash_delete_key(&self, key: KeyEvent) -> bool {
        key.kind == KeyEventKind::Press
            && (key.code == KeyCode::Delete && key.modifiers.is_empty()
                || self
                    .keymap
                    .modal_shortcut(super::keymap::Action::StashDelete, key))
    }

    /// These are the only keys that can finish a pending deletion. A
    /// higher-priority form (including a permission denial) owns its input.
    pub(super) fn delete_confirmation_key(&self, key: KeyEvent) -> bool {
        if key.kind != KeyEventKind::Press
            || self.pending_permission.is_some()
            || self.pending_question.is_some()
            || self.pending_secret.is_some()
        {
            return false;
        }
        match &self.overlay {
            Overlay::Stash { deleting: true, .. } => self.stash_delete_key(key),
            Overlay::Sessions {
                action: SessionAction::ConfirmDelete { .. },
                ..
            } => {
                key.code == KeyCode::Enter && key.modifiers.is_empty()
                    || matches!(key.code, KeyCode::Char('y' | 'Y'))
                        && (key.modifiers - KeyModifiers::SHIFT).is_empty()
            }
            _ => false,
        }
    }

    fn handle_sessions_overlay_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.session_filter_rejected() {
            let edit = (key.modifiers - KeyModifiers::SHIFT).is_empty()
                && matches!(
                    key.code,
                    KeyCode::Char(_) | KeyCode::Esc | KeyCode::Backspace
                );
            let clear = key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('u' | 'U'));
            if !edit && !clear {
                return Vec::new();
            }
        }
        let confirming = self.delete_confirmation_key(key);
        let plain_press = key.kind == KeyEventKind::Press && key.modifiers.is_empty();
        let pin = self.keymap.session_pin_shortcut(key);
        // During the return from an all-project search, the UUID and the
        // selected local row must have been shown together before acting.
        if let Some(view) = &self.local_scope {
            if matches!(
                self.overlay,
                Overlay::Sessions {
                    action: SessionAction::Browse,
                    ..
                }
            ) && (pin || matches!(key.code, KeyCode::F(2) | KeyCode::F(3) | KeyCode::Delete))
                && (!self.can_change_session_scope()
                    || self
                        .selected_session_record()
                        .is_none_or(|row| Some(row.id) != view.painted))
            {
                return Vec::new();
            }
        }
        let Overlay::Sessions {
            action,
            sessions,
            pins,
            ..
        } = &mut self.overlay
        else {
            return Vec::new();
        };
        pins.disarm();
        if pin && action.is_browse() {
            return self.request_session_pin();
        }
        if matches!(key.code, KeyCode::Char('g' | 'G'))
            && key.modifiers == KeyModifiers::CONTROL
            && action.is_browse()
        {
            if key.kind == KeyEventKind::Press {
                self.open_saved_search();
            }
            return Vec::new();
        }
        if matches!(key.code, KeyCode::Char('a' | 'A'))
            && key.modifiers == KeyModifiers::CONTROL
            && key.kind == KeyEventKind::Press
            && action.is_browse()
        {
            return self.switch_session_scope();
        }
        if let Some(slot) = pin_shortcut(key) {
            return if key.kind == KeyEventKind::Press {
                self.request_pinned(slot, false)
            } else {
                Vec::new()
            };
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            return Vec::new();
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.kind != KeyEventKind::Press || key.modifiers != KeyModifiers::CONTROL {
                return Vec::new();
            }
            return match key.code {
                KeyCode::Char('u' | 'U') => {
                    self.clear_session_filter();
                    Vec::new()
                }
                KeyCode::Char('r' | 'R') => vec![Effect::RefreshSessions],
                KeyCode::Char('n') if sessions.is_empty() => vec![Effect::NewSession],
                _ => Vec::new(),
            };
        }
        if key.code == KeyCode::F(5) && plain_press {
            return vec![Effect::RefreshSessions];
        }
        match action {
            SessionAction::Browse => match key.code {
                KeyCode::Esc => self.close_overlay(),
                KeyCode::Up => self.move_overlay_selection(-1),
                KeyCode::Down => self.move_overlay_selection(1),
                KeyCode::Enter | KeyCode::Tab if plain_press => {
                    return self.accept_overlay_selection()
                }
                KeyCode::F(2) if plain_press => {
                    self.begin_session_rename();
                }
                KeyCode::F(3) if plain_press => {
                    let Some(row) = self.selected_session_record() else {
                        return Vec::new();
                    };
                    if row.parent_id.is_some() {
                        self.sessions_refresh_failed(
                            "Only top-level chats can be archived.".into(),
                        );
                        return Vec::new();
                    }
                    return self.request_picker_archive();
                }
                KeyCode::Delete if plain_press => {
                    if self.begin_session_delete() {
                        return vec![Effect::PrepareSessionDelete];
                    }
                }
                KeyCode::Backspace => {
                    self.backspace_session_filter();
                }
                KeyCode::Char(ch) => {
                    self.push_session_filter_char(ch);
                }
                _ => {}
            },
            SessionAction::Rename { editor, error, .. } => {
                match key.code {
                    KeyCode::Esc => {
                        self.cancel_session_action();
                        return Vec::new();
                    }
                    KeyCode::Enter if plain_press => return self.confirm_session_rename(),
                    KeyCode::Left => editor.move_left(),
                    KeyCode::Right => editor.move_right(),
                    KeyCode::Home => editor.home(),
                    KeyCode::End => editor.end(),
                    KeyCode::Backspace => {
                        editor.backspace();
                    }
                    KeyCode::Delete => {
                        editor.delete();
                    }
                    KeyCode::Char(ch) => {
                        editor.insert(ch);
                    }
                    _ => return Vec::new(),
                }
                *error = None;
            }
            SessionAction::ConfirmDelete { .. } => match key.code {
                KeyCode::Esc | KeyCode::Char('n' | 'N') => {
                    self.cancel_session_action();
                }
                _ if confirming => return self.confirm_session_delete(),
                _ => {}
            },
        }
        Vec::new()
    }
}

/// Horizontal arrows belong to the inline editor. Tab is always available
/// for moving fields, including terminals that encode Shift+Tab as BackTab.
fn question_tab_direction(key: KeyEvent, arrows: bool) -> Option<bool> {
    match key.code {
        KeyCode::Tab if (key.modifiers - KeyModifiers::SHIFT).is_empty() => {
            Some(key.modifiers.is_empty())
        }
        KeyCode::BackTab if (key.modifiers - KeyModifiers::SHIFT).is_empty() => Some(false),
        KeyCode::Left | KeyCode::Right if arrows && key.modifiers.is_empty() => {
            Some(key.code == KeyCode::Right)
        }
        _ => None,
    }
}

/// Result of applying one non-Esc / non-Ctrl+C key to the active question form.
enum QuestionKeyStep {
    /// The key was handled in place (or ignored).
    Consumed,
    /// The current field is ready to advance.
    Validated,
}

fn select_question_choice(modal: &mut QuestionModal) {
    let multiple = modal.question().is_some_and(|q| q.multiple);
    let other = modal.other_row();
    let Some(draft) = modal.drafts.get_mut(modal.index) else {
        return;
    };
    if Some(modal.highlighted) == other {
        if !multiple {
            draft.selected.clear();
        }
        draft.cursor = draft.custom.len();
        modal.editing_custom = true;
    } else {
        draft.toggle_option(modal.highlighted, multiple);
    }
    modal.error = None;
}

/// Pure question-form key handling: navigation, selection, custom text
/// editing and answer validation/submission. Esc and Ctrl+C are handled by
/// [`AppState::handle_question_key`] because they change form/session state.
fn apply_question_key(modal: &mut QuestionModal, key: &KeyEvent) -> QuestionKeyStep {
    if key.modifiers.contains(KeyModifiers::ALT) || key.modifiers.contains(KeyModifiers::CONTROL) {
        return QuestionKeyStep::Consumed;
    }
    let Some(question) = modal.question().cloned() else {
        return QuestionKeyStep::Consumed;
    };
    let other_row = modal.other_row();
    match key.code {
        KeyCode::Up | KeyCode::Down => {
            let rows = modal.row_count();
            if rows == 0 {
                return QuestionKeyStep::Consumed;
            }
            // Arrow keys leave the Other… editor (the typed text is kept) and
            // wrap the highlight around the option rows.
            modal.editing_custom = false;
            let delta: isize = if key.code == KeyCode::Up { -1 } else { 1 };
            let current = modal.highlighted.min(rows.saturating_sub(1)) as isize;
            modal.highlighted = (current + delta).rem_euclid(rows as isize) as usize;
            modal.error = None;
        }
        KeyCode::Enter => {
            // The previous answer is still valid after a rejected edit.
            // A trailing Enter must never silently submit that older value.
            if modal.error.as_deref() == Some(crate::questions::UNSUPPORTED_ANSWER) {
                return QuestionKeyStep::Consumed;
            }
            if modal.editing_custom {
                return submit_current_question(modal);
            }
            let Some(draft) = modal.drafts.get_mut(modal.index) else {
                return QuestionKeyStep::Consumed;
            };
            let on_other = Some(modal.highlighted) == other_row;
            if on_other && draft.custom_answer().is_none() {
                // Open the Other… editor. Single-select switches away from any
                // selected option (the desktop's either/or rule).
                if !question.multiple {
                    draft.selected.clear();
                }
                draft.cursor = draft.custom.len();
                modal.editing_custom = true;
                modal.error = None;
                return QuestionKeyStep::Consumed;
            }
            if !question.multiple && !on_other {
                // As on a tabbed form, Enter confirms the highlighted radio
                // row. Navigation alone leaves the previous answer intact.
                if modal.highlighted >= question.options.len() {
                    return QuestionKeyStep::Consumed;
                }
                draft.toggle_option(modal.highlighted, false);
            }
            return submit_current_question(modal);
        }
        KeyCode::Char(' ') if !modal.editing_custom => select_question_choice(modal),
        KeyCode::Char(ch) => {
            if crate::questions::unsupported_answer_char(ch) {
                if modal.editing_custom || Some(modal.highlighted) == other_row {
                    modal.error = Some(crate::questions::UNSUPPORTED_ANSWER.into());
                }
                return QuestionKeyStep::Consumed;
            }
            if !modal.editing_custom {
                // Typing on the Other… row opens the editor with that first
                // character; printable keys on option rows never leak into the
                // composer (there is no type-to-filter).
                if Some(modal.highlighted) != other_row {
                    return QuestionKeyStep::Consumed;
                }
                let Some(draft) = modal.drafts.get_mut(modal.index) else {
                    return QuestionKeyStep::Consumed;
                };
                if !question.multiple {
                    draft.selected.clear();
                }
                draft.cursor = draft.custom.len();
                if draft.insert_char(ch, MAX_CUSTOM_ANSWER_CHARS) {
                    modal.error = None;
                } else {
                    modal.error = Some(format!(
                        "Custom answers are limited to {MAX_CUSTOM_ANSWER_CHARS} characters."
                    ));
                }
                modal.editing_custom = true;
            } else if let Some(draft) = modal.drafts.get_mut(modal.index) {
                if draft.insert_char(ch, MAX_CUSTOM_ANSWER_CHARS) {
                    modal.error = None;
                } else {
                    modal.error = Some(format!(
                        "Custom answers are limited to {MAX_CUSTOM_ANSWER_CHARS} characters."
                    ));
                }
            }
        }
        KeyCode::Backspace => {
            if modal.editing_custom {
                if let Some(draft) = modal.drafts.get_mut(modal.index) {
                    draft.backspace();
                }
                modal.error = None;
            }
        }
        KeyCode::Delete => {
            if modal.editing_custom {
                if let Some(draft) = modal.drafts.get_mut(modal.index) {
                    draft.delete();
                }
                modal.error = None;
            }
        }
        KeyCode::Left => {
            if modal.editing_custom {
                if let Some(draft) = modal.drafts.get_mut(modal.index) {
                    draft.move_left();
                }
            }
        }
        KeyCode::Right => {
            if modal.editing_custom {
                if let Some(draft) = modal.drafts.get_mut(modal.index) {
                    draft.move_right();
                }
            }
        }
        KeyCode::Home => {
            if modal.editing_custom {
                if let Some(draft) = modal.drafts.get_mut(modal.index) {
                    draft.home();
                }
            }
        }
        KeyCode::End => {
            if modal.editing_custom {
                if let Some(draft) = modal.drafts.get_mut(modal.index) {
                    draft.end();
                }
            }
        }
        _ => {}
    }
    QuestionKeyStep::Consumed
}

/// Validate the currently shown question before leaving its editor.
fn submit_current_question(modal: &mut QuestionModal) -> QuestionKeyStep {
    let Some(question) = modal.question().cloned() else {
        return QuestionKeyStep::Consumed;
    };
    let Some(draft) = modal.drafts.get(modal.index) else {
        return QuestionKeyStep::Consumed;
    };
    let input = normalized_question_input(&question, draft);
    if input.selected.is_empty() && input.custom.is_none() {
        modal.error = Some(question_validation_message(&question));
        return QuestionKeyStep::Consumed;
    }
    if let Err(error) = validate_answers(
        std::slice::from_ref(&question),
        std::slice::from_ref(&input),
    ) {
        modal.error = Some(format!("That answer is not valid: {error}"));
        return QuestionKeyStep::Consumed;
    }
    QuestionKeyStep::Validated
}

impl QuestionModal {
    pub(super) fn answers(&self) -> Vec<QuestionAnswerInput> {
        self.questions
            .iter()
            .zip(self.drafts.iter())
            .map(|(question, draft)| normalized_question_input(question, draft))
            .collect()
    }
}

fn finish_question_set(modal: &mut QuestionModal) -> Vec<Effect> {
    let answers = modal.answers();
    match validate_answers(&modal.questions, &answers) {
        Ok(_) => {
            modal.submitting = true;
            modal.error = None;
            vec![Effect::AnswerQuestion {
                question_id: modal.question_id,
                answers,
            }]
        }
        Err(error) => {
            modal.error = Some(format!("That answer is not valid: {error}"));
            Vec::new()
        }
    }
}

/// Normalize one draft to the broker answer shape: in-range sorted unique
/// indices, at most one option for single-select, custom text only when the
/// question allows it, and single-select never both an option and custom text
/// (an option wins; the UI clears the other side while editing).
fn normalized_question_input(
    question: &QuestionPrompt,
    draft: &crate::tui::state::QuestionDraft,
) -> QuestionAnswerInput {
    let mut selected: Vec<usize> = draft
        .selected
        .iter()
        .copied()
        .filter(|&choice| choice < question.options.len())
        .collect();
    selected.sort_unstable();
    selected.dedup();
    if !question.multiple {
        selected.truncate(1);
    }
    let custom = if question.custom {
        draft.custom_answer()
    } else {
        None
    };
    let custom = if !question.multiple && !selected.is_empty() {
        None
    } else {
        custom
    };
    QuestionAnswerInput { selected, custom }
}

/// Friendly inline validation message for an unanswered question.
fn question_validation_message(question: &QuestionPrompt) -> String {
    if question.options.is_empty() {
        "Type an answer or press Esc to skip.".to_owned()
    } else if question.multiple {
        if question.custom {
            "Select at least one option or type an Other… answer, then press Enter.".to_owned()
        } else {
            "Select at least one option, then press Enter.".to_owned()
        }
    } else if question.custom {
        "Choose an option or type an Other… answer, then press Enter.".to_owned()
    } else {
        "Choose an option, then press Enter.".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::completions::tui_builtin_commands;
    use opencode_core::mode::AgentMode;
    use opencode_core::permission::PermissionRequest;
    use opencode_core::permission::{PermissionAction, PermissionDecision};
    use uuid::Uuid;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn press_mod(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn state() -> AppState {
        AppState::new("/tmp/demo-workspace")
            .with_model("test-model")
            .with_commands(tui_builtin_commands())
    }

    #[test]
    fn background_key_ignores_unlaunched_calls_stale_messages_cancellation_and_overlays() {
        use opencode_core::AgentEvent;
        let mut app = state();
        let session = Uuid::new_v4();
        app.session_id = Some(session);
        app.busy = true;
        let message = Uuid::new_v4();
        let now = Instant::now();
        let key = press_mod(KeyCode::Char('b'), KeyModifiers::CONTROL);
        for (message_id, call_id, name) in [
            (Uuid::new_v4(), "old", "bash"),
            (message, "actual", "bash"),
            (message, "different", "read"),
            (message, "pending", "bash"),
        ] {
            app.apply_event(&AgentEvent::ToolCallStarted {
                session_id: session,
                message_id,
                call_id: call_id.into(),
                name: name.into(),
                arguments: serde_json::json!({}),
            });
            if call_id != "pending" {
                app.apply_event(&AgentEvent::ToolCallProgress {
                    session_id: session,
                    call_id: call_id.into(),
                    delta: "Running in foreground".into(),
                });
            }
        }
        assert_eq!(
            app.handle_key(key, now),
            vec![Effect::BackgroundShells {
                session,
                message,
                calls: vec!["actual".into()],
            }]
        );
        app.cancelling = true;
        assert!(app.handle_key(key, now).is_empty());
        app.cancelling = false;
        app.worker_parent = Some(Uuid::new_v4());
        assert!(app.handle_key(key, now).is_empty());
        app.worker_parent = None;
        let mut repeat = key;
        repeat.kind = KeyEventKind::Repeat;
        assert!(app.handle_key(repeat, now).is_empty());
        app.handle_key(press(KeyCode::F(1)), now);
        assert!(app.overlay.is_modal());
        assert!(app.handle_key(key, now).is_empty());
    }

    #[test]
    fn external_editor_chord_is_idle_only_and_never_submits_the_current_draft() {
        use crate::tui::state::TerminalAction;
        let mut state = state();
        let now = Instant::now();
        let prefix = press_mod(KeyCode::Char('x'), KeyModifiers::CONTROL);
        let edit = press(KeyCode::Char('e'));
        state.composer.set_text("a λ");
        state.composer.move_left();
        assert!(state.handle_key(prefix, now).is_empty());
        assert_eq!(
            state.handle_key(edit, now),
            vec![Effect::Terminal(TerminalAction::Editor { slash: false })]
        );
        assert_eq!(state.composer.text(), "a λ");
        assert_eq!(state.composer.cursor(), 2);
        assert!(state.composer.history().is_empty());
        let mut held = press(KeyCode::Enter);
        held.kind = KeyEventKind::Repeat;
        assert!(state.handle_key(held, now).is_empty());
        assert!(state.handle_key(prefix, now).is_empty());
        assert!(state
            .handle_key(edit, now + std::time::Duration::from_secs(2))
            .is_empty());
        assert_eq!(state.composer.text(), "a eλ");
        state.busy = true;
        state.handle_key(prefix, now);
        assert!(state.handle_key(edit, now).is_empty());
        state.busy = false;
        state.worker_parent = Some(Uuid::new_v4());
        state.handle_key(prefix, now);
        assert!(state.handle_key(edit, now).is_empty());
        assert_eq!(state.composer.text(), "a eλ");
        assert!(state.composer.history().is_empty());
    }

    #[test]
    fn editor_slash_and_leader_preserve_history_stash_and_pastes() {
        use crate::tui::state::TerminalAction;
        let mut state = state();
        let now = Instant::now();
        for prompt in ["/editor", "/editor seed text"] {
            state.composer.set_text(prompt);
            state.refresh_completion_overlay();
            assert_eq!(
                state.handle_key(press(KeyCode::Enter), now),
                vec![Effect::Terminal(TerminalAction::Editor { slash: true })]
            );
            assert_eq!(state.composer.text(), prompt);
        }
        let prefix = press_mod(KeyCode::Char('x'), KeyModifiers::CONTROL);
        state.composer.set_text("draft");
        state.handle_key(prefix, now);
        state.handle_paste("!");
        assert!(state.handle_key(press(KeyCode::Char('e')), now).is_empty());
        assert_eq!(state.composer.text(), "draft!e");
        state.composer.record_prompt("earlier");
        state.composer.history_prev();
        state.handle_key(prefix, now);
        assert!(state.handle_key(press(KeyCode::Char('e')), now).is_empty());
        assert!(state.composer.history_next());
        assert_eq!(state.composer.text(), "draft!e");
        state.handle_key(press(KeyCode::F(9)), now);
        state.composer.set_text("!not a command");
        state.handle_key(prefix, now);
        assert_eq!(
            state.handle_key(press(KeyCode::Char('e')), now),
            vec![Effect::Terminal(TerminalAction::Editor { slash: false })]
        );
        assert_eq!(state.user_shell, UserShell::Off);
        assert_eq!(state.stash_len(), 1);
    }

    #[test]
    fn suspend_shortcut_is_unix_only_and_disabled_during_turns_and_modal_input() {
        let mut state = state();
        let now = Instant::now();
        let suspend = press_mod(KeyCode::Char('z'), KeyModifiers::CONTROL);
        state.composer.set_text("keep");
        let effects = state.handle_key(suspend, now);
        #[cfg(unix)]
        assert_eq!(
            effects,
            vec![Effect::Terminal(crate::tui::state::TerminalAction::Suspend)]
        );
        #[cfg(not(unix))]
        assert!(effects.is_empty());
        state.busy = true;
        assert!(state.handle_key(suspend, now).is_empty());
        state.busy = false;
        state.open_help();
        assert!(state.handle_key(suspend, now).is_empty());
        assert_eq!(state.composer.text(), "keep");
    }

    #[test]
    fn help_filter_consumes_docs_and_submit_keys_without_editing_the_draft() {
        let mut app = state();
        let session = Uuid::new_v4();
        app.session_id = Some(session);
        let now = Instant::now();
        app.composer.set_text("unsent message");
        let cursor = app.composer.cursor();
        for trigger in [
            press(KeyCode::Char('/')),
            press_mod(KeyCode::Char('f'), KeyModifiers::CONTROL),
        ] {
            app.open_help();
            app.handle_key(press(KeyCode::PageDown), now);
            let initial = app.help_scroll.offset;
            assert!(app.handle_key(trigger, now).is_empty());
            for key in [
                KeyCode::Char('o'),
                KeyCode::Char('?'),
                KeyCode::Enter,
                KeyCode::Enter,
            ] {
                assert!(app.handle_key(press(key), now).is_empty(), "{key:?}");
                assert!(matches!(app.overlay, Overlay::Help));
            }
            app.handle_paste("/new\n!echo private");
            assert!(app.handle_key(press(KeyCode::Esc), now).is_empty());
            assert!(matches!(app.overlay, Overlay::Help));
            assert_eq!(app.help_scroll.offset, initial);
            assert_eq!(
                app.handle_key(press(KeyCode::Char('o')), now),
                vec![Effect::OpenDocs(session)]
            );
            app.handle_key(press(KeyCode::Esc), now);
            assert!(app.overlay.is_none());
            assert_eq!(app.composer.text(), "unsent message");
            assert_eq!(app.composer.cursor(), cursor);
            assert!(app.composer.history().is_empty());
        }
    }

    #[test]
    fn help_filter_uses_active_bindings_and_yields_to_painted_permissions() {
        let mut app = state();
        let now = Instant::now();
        let session_id = Uuid::new_v4();
        app.session_id = Some(session_id);
        app.view.f11_leader = true;
        app.view.alt_arrow_tabs = true;
        let page = |app: &mut AppState, query: &str| {
            app.handle_key(press_mod(KeyCode::Char('u'), KeyModifiers::CONTROL), now);
            for ch in query.chars() {
                assert!(app.handle_key(press(KeyCode::Char(ch)), now).is_empty());
            }
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(132, 30)).unwrap();
            terminal
                .draw(|frame| crate::tui::render::draw_interactive(frame, app))
                .unwrap();
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|c| c.symbol())
                .collect::<String>()
        };
        app.handle_key(press(KeyCode::F(11)), now);
        app.handle_key(press(KeyCode::Char('?')), now);
        app.handle_key(press(KeyCode::Char('/')), now);
        assert!(app.help_scroll.leader);
        let filtered = page(&mut app, "f11 o");
        assert!(
            filtered.contains("Ctrl+X O / F11 O")
                && filtered.contains("Inspect visible tool output")
        );
        assert!(page(&mut app, "F11 W").contains("Git worktrees"));
        assert!(page(&mut app, "ctrl+x U").contains("reopen tab"));
        assert!(page(&mut app, "permission modal").contains("No matches"));
        app.handle_key(press_mod(KeyCode::Char('c'), KeyModifiers::CONTROL), now);
        assert!(app.overlay.is_none() && app.help_filter.is_none());
        app.open_help();
        app.handle_key(press(KeyCode::Char('/')), now);
        let filtered = page(&mut app, "previous or next tab");
        assert!(filtered.contains("Alt+↑ / ↓") && filtered.contains("Previous or next tab"));
        assert!(page(&mut app, "permission modal").contains("y allow once"));

        app.present_permission(PermissionRequest {
            id: Uuid::new_v4(),
            session_id,
            action: PermissionAction::Read,
            target: "example".to_owned(),
            description: None,
        });
        assert!(app.overlay.is_none() && app.help_filter.is_none());
        for ch in ['y', 'a'] {
            assert!(app.handle_key(press(KeyCode::Char(ch)), now).is_empty());
        }
        assert!(app.pending_permission.as_ref().unwrap().answered.is_none());
    }

    #[test]
    fn help_filter_handles_windows_altgr_and_ignores_controls_and_releases() {
        let mut app = state();
        app.session_id = Some(Uuid::new_v4());
        let now = Instant::now();
        app.open_help();
        app.handle_key(press(KeyCode::Char('/')), now);
        let mut altgr = press_mod(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        );
        for kind in [KeyEventKind::Press, KeyEventKind::Release] {
            altgr.kind = kind;
            assert!(app
                .handle_platform_key(altgr, now, true, || panic!("reading secrets in help"))
                .is_empty());
        }
        for ch in "abcd\u{202e}\n\t\x1b".chars() {
            app.handle_key(press(KeyCode::Char(ch)), now);
        }
        assert_eq!(app.help_filter.as_ref().unwrap().query, "@abcd");
        assert!(!format!("{:?}", app.help_filter).contains("@abcd"));
        for _ in 0..100 {
            app.handle_key(press(KeyCode::Char('語')), now);
        }
        assert_eq!(app.help_filter.as_ref().unwrap().query.chars().count(), 80);
        assert!(app.composer.text().is_empty());
    }

    #[test]
    fn help_wheel_and_pages_clamp_to_wrapped_rows_after_resize() {
        use crate::tui::render;
        let mut state = state();
        state.view.mouse_capture = true;
        state.open_help();
        let draw = |state: &mut AppState, width, height| {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| render::draw_interactive(frame, state))
                .unwrap();
        };
        let now = Instant::now();
        draw(&mut state, 50, 12);
        assert_eq!(state.help_scroll.page, 7);
        state.handle_key(press(KeyCode::PageDown), now);
        assert_eq!(state.help_scroll.offset, 7);
        state.handle_mouse(MouseEventKind::ScrollUp);
        assert_eq!(state.help_scroll.offset, 4);
        state.handle_key(press(KeyCode::End), now);
        let last = state.help_scroll.max;
        assert_eq!(state.help_scroll.offset, last);
        for _ in 0..20 {
            state.handle_key(press(KeyCode::PageDown), now);
        }
        state.handle_key(press(KeyCode::Up), now);
        assert_eq!(state.help_scroll.offset, last - 1);
        state.handle_mouse(MouseEventKind::ScrollDown);
        assert_eq!(state.help_scroll.offset, last);
        draw(&mut state, 150, 48);
        assert!(state.help_scroll.max < last);
        assert_eq!(state.help_scroll.offset, state.help_scroll.max);
        state.handle_key(press(KeyCode::Home), now);
        assert_eq!(state.help_scroll.offset, 0);
        assert_eq!(state.scroll_back, 0);
    }

    #[test]
    fn worker_home_and_end_leave_parent_input_and_modified_keys_alone() {
        let mut state = state();
        let now = Instant::now();
        state
            .transcript
            .push(crate::tui::state::TranscriptEntry::User {
                text: "earlier".into(),
            });
        state.handle_key(press(KeyCode::Home), now);
        assert!(state.follow_latest);
        state.worker_parent = Some(Uuid::new_v4());
        state.handle_key(press_mod(KeyCode::Home, KeyModifiers::SHIFT), now);
        assert!(state.follow_latest);
        let mut release = press(KeyCode::Home);
        release.kind = KeyEventKind::Release;
        state.handle_key(release, now);
        assert!(state.follow_latest);
        state.handle_key(press(KeyCode::Home), now);
        assert_eq!(state.pending_jump, Some(0));
        state.handle_key(press_mod(KeyCode::End, KeyModifiers::SHIFT), now);
        assert!(!state.follow_latest);
        state.handle_key(press(KeyCode::End), now);
        assert!(state.follow_latest);
    }

    #[test]
    fn transcript_shortcuts_use_visible_rows_and_do_not_trigger_undo_or_edit() {
        use crate::tui::{render, state::TranscriptEntry};
        let mut state = state();
        let now = Instant::now();
        for i in 0..100 {
            state.transcript.push(TranscriptEntry::User {
                text: format!("message {i}"),
            });
        }
        state.composer.set_text("keep");
        state.composer.move_left();
        let draw = |state: &mut AppState, height| {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, height)).unwrap();
            terminal
                .draw(|frame| render::draw_interactive(frame, state))
                .unwrap();
        };
        let shortcut = |key| {
            press_mod(
                KeyCode::Char(key),
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            )
        };
        draw(&mut state, 25);
        assert_eq!(state.viewport_rows, 20);
        for (key, offset) in [
            ('y', 1),
            ('u', 11),
            ('b', 31),
            ('e', 30),
            ('d', 20),
            ('f', 0),
        ] {
            assert!(state.handle_key(shortcut(key), now).is_empty());
            draw(&mut state, 25);
            assert_eq!(state.scroll_back, offset);
            assert_eq!(state.follow_latest, offset == 0);
        }
        draw(&mut state, 17);
        state.handle_key(shortcut('u'), now);
        assert_eq!(state.scroll_back, 6);
        state.scroll_up(usize::MAX);
        draw(&mut state, 17);
        let max = state.scroll_back;
        assert!(max > 0 && max < usize::MAX);
        state.handle_key(shortcut('e'), now);
        draw(&mut state, 17);
        assert_eq!(state.scroll_back, max - 1);
        state.handle_key(press_mod(KeyCode::Char('g'), KeyModifiers::CONTROL), now);
        assert_eq!(state.pending_jump, Some(0));
        state.handle_key(press_mod(KeyCode::End, KeyModifiers::ALT), now);
        assert_eq!(state.pending_jump, Some(99));
        state.handle_key(shortcut('g'), now);
        assert!(state.follow_latest);
        assert_eq!(state.composer.text(), "keep");
        assert_eq!(state.composer.cursor(), 3);
    }

    #[test]
    fn tab_toggles_build_and_plan() {
        let mut state = state();
        let now = Instant::now();
        let effects = state.handle_key(press(KeyCode::Tab), now);
        assert_eq!(effects, vec![Effect::SetMode(AgentMode::Plan)]);
        assert_eq!(state.mode, AgentMode::Plan);
        let effects = state.handle_key(press(KeyCode::Tab), now);
        assert_eq!(effects, vec![Effect::SetMode(AgentMode::Build)]);
        assert_eq!(state.mode, AgentMode::Build);
    }

    #[test]
    fn enter_sends_prompt_clears_composer_and_adds_user_entry() {
        let mut state = state();
        let now = Instant::now();
        for ch in "hello world".chars() {
            state.handle_key(press(KeyCode::Char(ch)), now);
        }
        let effects = state.handle_key(press(KeyCode::Enter), now);
        assert_eq!(effects, vec![Effect::SendPrompt("hello world".to_owned())]);
        assert!(state.composer.is_empty());
        assert!(state.busy);
        assert!(matches!(
            &state.transcript[0],
            crate::tui::state::TranscriptEntry::User { text } if text == "hello world"
        ));
        // Enter while busy must not send a second prompt.
        state.handle_key(press(KeyCode::Char('x')), now);
        assert!(state.handle_key(press(KeyCode::Enter), now).is_empty());
        assert_eq!(state.composer.text(), "x");
    }

    #[test]
    fn shift_and_alt_enter_insert_newlines() {
        let mut state = state();
        let now = Instant::now();
        state.handle_key(press(KeyCode::Char('a')), now);
        state.handle_key(press_mod(KeyCode::Enter, KeyModifiers::SHIFT), now);
        state.handle_key(press_mod(KeyCode::Enter, KeyModifiers::ALT), now);
        state.handle_key(press(KeyCode::Char('b')), now);
        assert_eq!(state.composer.text(), "a\n\nb");
        assert!(!state.busy);
    }

    #[test]
    fn esc_or_ctrl_c_cancels_active_turn_without_quitting() {
        let mut state = state();
        let now = Instant::now();
        state.busy = true;
        let effects = state.handle_key(press(KeyCode::Esc), now);
        assert_eq!(effects, vec![Effect::CancelTurn]);
        assert!(state.cancelling);
        assert!(!state.quit_armed);
        let effects = state.handle_key(press_mod(KeyCode::Char('c'), KeyModifiers::CONTROL), now);
        assert_eq!(effects, vec![Effect::CancelTurn]);
    }

    #[test]
    fn idle_double_tap_quits_within_window_and_resets_after_timeout() {
        let mut state = state();
        let t0 = Instant::now();
        assert!(state.handle_key(press(KeyCode::Esc), t0).is_empty());
        assert!(state.quit_armed);
        let late = t0 + INTERRUPT_WINDOW + std::time::Duration::from_millis(50);
        assert!(state.handle_key(press(KeyCode::Esc), late).is_empty());
        assert!(state.quit_armed);
        let quit_time = late + std::time::Duration::from_millis(100);
        assert_eq!(
            state.handle_key(press(KeyCode::Esc), quit_time),
            vec![Effect::Quit]
        );
        assert!(!state.quit_armed);
    }

    #[test]
    fn double_tap_shared_between_esc_and_ctrl_c_and_broken_by_typing() {
        let mut state = state();
        let t0 = Instant::now();
        state.handle_key(press(KeyCode::Esc), t0);
        let quit = state.handle_key(
            press_mod(KeyCode::Char('c'), KeyModifiers::CONTROL),
            t0 + std::time::Duration::from_millis(200),
        );
        assert_eq!(quit, vec![Effect::Quit]);

        let t0 = Instant::now();
        state.handle_key(press(KeyCode::Esc), t0);
        state.handle_key(
            press(KeyCode::Char('a')),
            t0 + std::time::Duration::from_millis(50),
        );
        let after_typing = state.handle_key(
            press(KeyCode::Esc),
            t0 + std::time::Duration::from_millis(100),
        );
        assert!(after_typing.is_empty(), "typing disarms the quit");
    }

    #[test]
    fn snapshot_shortcut_keeps_modified_navigation_editing_and_custom_keys_local() {
        use KeyModifiers as Mods;
        let mut state = state();
        let now = Instant::now();
        let ctrl = Mods::CONTROL;
        let stroke = |mods, kind| KeyEvent::new_with_kind(KeyCode::Char('u'), mods, kind);
        state.composer.set_text("draft");
        state.viewport_rows = 14;
        for mods in [Mods::SHIFT, Mods::SUPER, Mods::HYPER, Mods::META] {
            assert!(state
                .handle_key(stroke(ctrl | mods, KeyEventKind::Press), now)
                .is_empty());
        }
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            assert!(state.handle_key(stroke(ctrl, kind), now).is_empty());
        }
        assert!(state
            .handle_key(stroke(ctrl | Mods::ALT, KeyEventKind::Press), now)
            .is_empty());
        assert_eq!(state.scroll_back, 7);
        assert_eq!(state.composer.text(), "draft");
        state.keymap =
            serde_json::from_str(r#"{"input.delete":"ctrl+u","settings.open":"ctrl+shift+u"}"#)
                .unwrap();
        state.composer.move_left();
        assert!(state
            .handle_key(stroke(ctrl, KeyEventKind::Press), now)
            .is_empty());
        assert_eq!(state.composer.text(), "draf");
        assert!(state
            .handle_key(stroke(ctrl | Mods::SHIFT, KeyEventKind::Press), now)
            .is_empty());
        assert!(matches!(state.overlay, Overlay::Transcript { .. }));
        state.handle_key(press(KeyCode::Esc), now);
        assert!(state.overlay.is_none());
        state.cancelling = true;
        assert!(state
            .handle_key(stroke(ctrl, KeyEventKind::Press), now)
            .is_empty());
        assert_eq!(state.composer.text(), "draf");
    }

    #[test]
    fn ctrl_n_l_r_and_u_shortcuts() {
        let mut state = state();
        let now = Instant::now();
        let ctrl = |ch: char| press_mod(KeyCode::Char(ch), KeyModifiers::CONTROL);
        assert_eq!(state.handle_key(ctrl('n'), now), vec![Effect::NewSession]);
        assert_eq!(state.handle_key(ctrl('l'), now), vec![Effect::OpenSessions]);
        assert_eq!(state.handle_key(ctrl('r'), now), vec![Effect::OpenSessions]);
        assert_eq!(state.handle_key(ctrl('u'), now), vec![Effect::Undo]);
        state.busy = true;
        assert!(state.handle_key(ctrl('u'), now).is_empty());
        assert!(state
            .transcript
            .iter()
            .any(|entry| matches!(entry, crate::tui::state::TranscriptEntry::Notice { .. })));
    }

    #[test]
    fn proposal_scroll_pins_choices_clamps_after_resize_and_cannot_answer_a_hidden_successor() {
        use crate::tui::render;
        let mut state = state();
        let now = Instant::now();
        let draw = |state: &mut AppState, width, height| {
            let mut t =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
            t.draw(|f| render::draw_interactive(f, state)).unwrap();
            let cells = t.backend().buffer().content();
            cells.iter().map(|cell| cell.symbol()).collect::<String>()
        };
        let id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        state.session_id = Some(session_id);
        let request = PermissionRequest {
            id,
            session_id,
            action: PermissionAction::Edit,
            target: "src/app.rs".into(),
            description: Some(format!(
                "Proposed file change · Apply patch\n- original\n{}\n+ final replacement",
                "+ more lines\n".repeat(40)
            )),
        };
        state.pending_permission = Some(crate::tui::state::PermissionModal {
            request,
            answered: None,
        });
        state.composer.set_text("keep draft");
        for key in ['y', 'a'] {
            assert!(state.handle_key(press(KeyCode::Char(key)), now).is_empty());
        }
        let start = draw(&mut state, 64, 16);
        assert!(start.contains("src/app.rs") && start.contains("Proposed file change"));
        assert!(
            start.contains("PgUp/Dn") && start.contains("allow once") && start.contains("deny")
        );
        assert!(!start.contains("final replacement"));
        let mut repeat = press(KeyCode::Char('y'));
        repeat.kind = KeyEventKind::Repeat;
        assert!(state.handle_key(repeat, now).is_empty());
        assert!(state.handle_key(press(KeyCode::PageDown), now).is_empty());
        let middle = draw(&mut state, 64, 16);
        assert!(middle.contains("more lines") && !middle.contains("original"));
        assert!(state.handle_key(press(KeyCode::End), now).is_empty());
        let end = draw(&mut state, 50, 12);
        assert!(
            end.contains("final replacement") && end.contains("allow once") && end.contains("deny"),
            "{end}"
        );
        assert!(state.handle_key(press(KeyCode::Home), now).is_empty());
        assert!(draw(&mut state, 64, 16).contains("src/app.rs"));
        assert!(state.handle_key(press(KeyCode::End), now).is_empty());
        let next = Uuid::new_v4();
        state.pending_permission.as_mut().unwrap().request.id = next;
        assert!(state.handle_key(press(KeyCode::Char('a')), now).is_empty());
        draw(&mut state, 20, 7);
        assert!(state.handle_key(press(KeyCode::Char('y')), now).is_empty());
        assert!(draw(&mut state, 64, 16).contains("src/app.rs"));
        assert_eq!(
            state.handle_key(press(KeyCode::Char('y')), now),
            vec![Effect::AnswerPermission {
                request_id: next,
                decision: PermissionDecision::Allow
            }]
        );
        assert_eq!(state.composer.text(), "keep draft");
    }

    #[test]
    fn permission_modal_owns_all_keys_and_answers_correctly() {
        let mut state = state();
        let now = Instant::now();
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            action: PermissionAction::Shell,
            target: "cargo test".to_owned(),
            description: None,
        };
        state.pending_permission = Some(crate::tui::state::PermissionModal {
            request: request.clone(),
            answered: None,
        });
        state.busy = true;
        // Typing letters that are not choices must not leak into the composer.
        for ch in "hello world".chars() {
            let effects = state.handle_key(press(KeyCode::Char(ch)), now);
            assert!(effects.is_empty());
        }
        assert!(state.composer.is_empty());
        assert!(!state.cancelling);

        let effects = state.handle_key(press(KeyCode::Char('y')), now);
        assert_eq!(
            effects,
            vec![Effect::AnswerPermission {
                request_id: request.id,
                decision: PermissionDecision::Allow,
            }]
        );
        assert_eq!(
            state
                .pending_permission
                .as_ref()
                .and_then(|modal| modal.answered),
            Some(PermissionDecision::Allow)
        );
        // Answered modal ignores repeats until PermissionResolved arrives.
        assert!(state.handle_key(press(KeyCode::Char('a')), now).is_empty());
        assert!(state.composer.is_empty());
    }

    #[test]
    fn permission_modal_maps_a_n_and_esc_to_the_right_decisions() {
        let now = Instant::now();
        for (code, expected) in [
            (KeyCode::Char('a'), PermissionDecision::AllowAlways),
            (KeyCode::Char('n'), PermissionDecision::Deny),
            (KeyCode::Esc, PermissionDecision::Deny),
        ] {
            let mut state = state();
            let request = PermissionRequest {
                id: Uuid::new_v4(),
                session_id: Uuid::new_v4(),
                action: PermissionAction::Edit,
                target: "a.txt".to_owned(),
                description: None,
            };
            state.pending_permission = Some(crate::tui::state::PermissionModal {
                request: request.clone(),
                answered: None,
            });
            let effects = state.handle_key(press(code), now);
            assert_eq!(
                effects,
                vec![Effect::AnswerPermission {
                    request_id: request.id,
                    decision: expected,
                }]
            );
            assert!(!state.quit_armed);
        }
    }

    #[test]
    fn history_call_prompt_only_offers_an_explicit_one_time_decision() {
        let mut state = state();
        let now = Instant::now();
        let request = PermissionRequest {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            action: PermissionAction::Read,
            target: format!("history://calls/{}", Uuid::new_v4()),
            description: None,
        };
        let theme = crate::tui::theme::Theme::default();
        let lines = crate::tui::render::permission_modal_lines(&request, None, 80, &theme);
        assert!(!lines.iter().any(|line| line.to_string().contains("always")));
        state.pending_permission = Some(crate::tui::state::PermissionModal {
            request: request.clone(),
            answered: None,
        });
        let footer = crate::tui::render::footer_line(&state, &theme).to_string();
        assert!(footer.contains("allow once") && !footer.contains("always"));
        let mut repeat = press(KeyCode::Char('y'));
        repeat.kind = KeyEventKind::Repeat;
        for key in [repeat, press(KeyCode::Char('a')), press(KeyCode::Char('A'))] {
            assert!(state.handle_key(key, now).is_empty());
        }
        assert_eq!(
            state.handle_key(press(KeyCode::Char('y')), now),
            vec![Effect::AnswerPermission {
                request_id: request.id,
                decision: PermissionDecision::Allow,
            }]
        );
    }

    #[test]
    fn empty_composer_arrows_select_and_enter_toggles_tool_cards() {
        let mut state = state();
        let now = Instant::now();
        state
            .transcript
            .push(crate::tui::state::TranscriptEntry::Tool(Box::new(
                crate::tui::state::ToolCard::new("c1", "read", serde_json::json!({"path": "a"})),
            )));
        state
            .transcript
            .push(crate::tui::state::TranscriptEntry::Tool(Box::new(
                crate::tui::state::ToolCard::new("c2", "edit", serde_json::json!({"path": "b"})),
            )));
        state.handle_key(press(KeyCode::Up), now);
        assert_eq!(state.selected_tool, Some(1));
        assert!(!state.tool_card(1).expect("card").expanded);
        state.handle_key(press(KeyCode::Enter), now);
        assert!(state.tool_card(1).expect("card").expanded);
        state.handle_key(press(KeyCode::Up), now);
        assert_eq!(state.selected_tool, Some(0));
        state.handle_key(press(KeyCode::Up), now);
        assert_eq!(state.selected_tool, Some(0));
        state.handle_key(press(KeyCode::Down), now);
        assert_eq!(state.selected_tool, Some(1));
        state.composer.set_text("not empty");
        state.handle_key(press(KeyCode::Char('t')), now);
        assert!(
            state.tool_card(1).expect("card").expanded,
            "typing t is text"
        );
        assert_eq!(state.composer.text(), "not emptyt");
    }

    #[test]
    fn t_toggles_latest_card_and_pgup_disables_follow() {
        let mut state = state();
        let now = Instant::now();
        state
            .transcript
            .push(crate::tui::state::TranscriptEntry::Tool(Box::new(
                crate::tui::state::ToolCard::new("c1", "read", serde_json::json!({})),
            )));
        state.handle_key(press(KeyCode::Char('t')), now);
        assert_eq!(state.selected_tool, Some(0));
        assert!(state.tool_card(0).expect("card").expanded);
        state.handle_key(press(KeyCode::PageUp), now);
        assert!(!state.follow_latest);
        assert_eq!(state.scroll_back, crate::tui::state::PAGE_LINES);
        state.handle_key(press(KeyCode::PageDown), now);
        assert!(state.follow_latest);
        assert_eq!(state.scroll_back, 0);
    }

    #[test]
    fn typing_slash_opens_filtered_palette_and_enter_runs_plan() {
        let mut state = state();
        let now = Instant::now();
        state.handle_key(press(KeyCode::Char('/')), now);
        assert!(matches!(state.overlay, Overlay::Slash { .. }));
        state.handle_key(press(KeyCode::Char('p')), now);
        state.handle_key(press(KeyCode::Char('l')), now);
        assert!(matches!(state.overlay, Overlay::Slash { .. }));
        let effects = state.handle_key(press(KeyCode::Enter), now);
        assert_eq!(effects, vec![Effect::SetMode(AgentMode::Plan)]);
        assert_eq!(state.mode, AgentMode::Plan);
        assert!(state.composer.is_empty());
    }

    #[test]
    fn custom_command_loads_template_and_model_picker_lists_catalog() {
        use opencode_core::model::ModelSpec;
        let mut state = state()
            .with_catalog(vec![
                ModelSpec {
                    id: "test-model".to_owned(),
                    provider: "anthropic".to_owned(),
                    context_window: 1000,
                    max_input: None,
                    max_output: 100,
                    supports_thinking: false,
                    reasoning_efforts: None,
                    retired_replacement: None,
                    input_media: None,
                    supports_tools: None,
                    release: None,
                    edit_tools: None,
                    supports_caching: false,
                    input_cost_per_mtok: 0.0,
                    output_cost_per_mtok: 0.0,
                },
                ModelSpec {
                    id: "other-model".to_owned(),
                    provider: "anthropic".to_owned(),
                    context_window: 1000,
                    max_input: None,
                    max_output: 100,
                    supports_thinking: false,
                    reasoning_efforts: None,
                    retired_replacement: None,
                    input_media: None,
                    supports_tools: None,
                    release: None,
                    edit_tools: None,
                    supports_caching: false,
                    input_cost_per_mtok: 0.0,
                    output_cost_per_mtok: 0.0,
                },
            ])
            .with_commands({
                let mut commands = tui_builtin_commands();
                commands.push(crate::tui::completions::SlashCommand::custom(
                    "review",
                    "Review the diff",
                    "Review this diff: $ARGUMENTS",
                ));
                commands
            });
        let now = Instant::now();
        for ch in "/rev".chars() {
            state.handle_key(press(KeyCode::Char(ch)), now);
        }
        let effects = state.handle_key(press(KeyCode::Enter), now);
        assert!(effects.is_empty());
        assert_eq!(state.composer.text(), "Review this diff: $ARGUMENTS");
        assert!(matches!(state.overlay, Overlay::None));

        state.composer.clear();
        state.handle_key(press(KeyCode::Char('/')), now);
        for ch in "model".chars() {
            state.handle_key(press(KeyCode::Char(ch)), now);
        }
        let effects = state.handle_key(press(KeyCode::Enter), now);
        assert!(effects.is_empty());
        match &state.overlay {
            Overlay::Model { selected } => {
                assert_eq!(*selected, 0);
                assert_eq!(state.catalog_models.len(), 2);
            }
            other => panic!("expected model picker, got {other:?}"),
        }
        state.handle_key(press(KeyCode::Down), now);
        let effects = state.handle_key(press(KeyCode::Enter), now);
        assert_eq!(effects, vec![Effect::SwitchModel("other-model".to_owned())]);
    }

    #[test]
    fn at_popup_navigates_and_inserts_file() {
        let mut state = state().with_workspace_files(vec![
            "README.md".to_owned(),
            "crates/tui/src/main.rs".to_owned(),
            "crates/tui/src/render.rs".to_owned(),
        ]);
        let now = Instant::now();
        for ch in "show @main".chars() {
            state.handle_key(press(KeyCode::Char(ch)), now);
        }
        assert!(matches!(state.overlay, Overlay::Files { .. }));
        let effects = state.handle_key(press(KeyCode::Tab), now);
        assert!(effects.is_empty());
        assert_eq!(state.composer.text(), "show crates/tui/src/main.rs ");
        assert!(matches!(state.overlay, Overlay::None));
        // Esc closes the popup and leaves the typed text intact.
        state.composer.set_text("x @read");
        state.refresh_completion_overlay();
        state.handle_key(press(KeyCode::Esc), now);
        assert!(matches!(state.overlay, Overlay::None));
        assert_eq!(state.composer.text(), "x @read");
    }
}
