//! Opt-in Mini scrollback. Keep all interactive editors, prompts and
//! reviews in the ordinary protected alternate screen. Only a small,
//! non-editable footer is repainted on the normal terminal surface.
mod footer;
mod history;
pub(super) mod quiet;
pub(super) mod splash;
pub(super) mod summary;

#[cfg(test)]
pub(super) mod tests;

use super::{
    editor::ProtectedValues,
    state::{AppState, UserShell},
    terminal::{inline, TuiTerminal},
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers};
use history::{History, Protection};
use ratatui::layout::Size;
use std::{
    io::{self, Write},
    path::PathBuf,
};
use uuid::Uuid;

pub(super) struct Surface {
    pub(super) splash: splash::Splash,
    start: Uuid,
    workspace: PathBuf,
    replay_end: Option<(u64, usize)>,
    history: History,
    preview: footer::Preview,
    size: Option<Size>,
    last: Option<String>,
    primary: bool,
    clear_epoch: Option<u64>,
    review: bool,
    // A message undo cannot retract an answer already printed in the
    // primary terminal. Keep its receipt private until F12 returns there.
    dismissed_undo: Option<Uuid>,
    editing: bool,
}

impl AppState {
    pub(super) fn can_close_shell_review(&self) -> bool {
        self.mini_shell_review
            && self.tab_idle()
            && self.overlay.is_none()
            && self.composer.is_empty()
            && !self.composer.rejected_setup
            && !self.composer.has_recall_draft()
            && !self.has_files()
            && !self.quit_armed
            && !self.leader_pending()
    }
}

impl Surface {
    pub(super) fn new(state: &AppState, requested: bool) -> Option<Self> {
        if !requested || state.mini_replay.is_none() || state.worker_parent.is_some() {
            return None;
        }
        Some(Self {
            splash: splash::Splash::default(),
            start: state.session_id?,
            workspace: state.workspace_root.clone(),
            replay_end: Some((state.transcript_epoch, state.transcript.len())),
            history: History::default(),
            preview: footer::Preview::default(),
            size: None,
            last: None,
            primary: false,
            clear_epoch: None,
            review: false,
            dismissed_undo: None,
            editing: false,
        })
    }

    fn home(&self, state: &AppState) -> bool {
        state.session_id == Some(self.start)
            && state.workspace_root == self.workspace
            && state.worker_parent.is_none()
            && state.mini_replay.is_some()
    }

    /// Keep local output visible without copying commands, credentials,
    /// or arbitrary notice text to irreversible terminal scrollback.
    pub(super) fn review_shell(&self, state: &mut AppState) {
        if self.home(state) && !self.history.full() && state.user_shell == UserShell::Running {
            state.mini_shell_review = true;
        }
    }

    pub(super) fn toggle(&mut self, state: &mut AppState, event: &Event) -> bool {
        let Event::Key(key) = event else { return false };
        if key.kind == KeyEventKind::Release
            || !self.home(state)
            || state.permission_note.is_some()
            || !state.prompt_available()
            || state.overlay.is_modal()
        {
            return false;
        }
        if state.leader_pending() && (key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return false;
        }
        // Ctrl+L belongs to the normal terminal only while its footer
        // is actually on screen. Ctrl+R still opens the session list.
        if key.modifiers == KeyModifiers::CONTROL
            && matches!(key.code, KeyCode::Char('l' | 'L'))
            && self.primary
            && self.last.is_some()
            && self.size.is_some_and(|size| self.eligible(state, size))
        {
            if key.kind == KeyEventKind::Press {
                state.clear_variant_request();
                state.reset_interrupt();
                state.suppress_repeat = true;
                self.clear_epoch = Some(state.transcript_epoch);
            }
            return true;
        }
        // Deleting the last character is still editing. Keep the protected
        // composer and its caret on screen until the user submits, cancels
        // or explicitly returns to the footer. Pass all editing keys through.
        if state.keymap.editor_key(*key, state.leader_pending())
            || matches!(key.code, KeyCode::Backspace | KeyCode::Delete)
            || (key.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(
                    key.code,
                    KeyCode::Char('w' | 'W' | 'd' | 'D' | '-' | '_' | '.')
                ))
            || super::input::draft_undo_key(*key, cfg!(windows))
            || (key.modifiers == KeyModifiers::ALT
                && matches!(
                    key.code,
                    KeyCode::Char('d' | 'D' | 'k' | 'K' | 'u' | 'U' | '-' | '_' | '.')
                ))
        {
            self.editing |= !state.composer.is_empty();
        } else if matches!(key.code, KeyCode::Enter | KeyCode::Esc | KeyCode::F(9))
            || (key.modifiers == KeyModifiers::CONTROL
                && matches!(key.code, KeyCode::Char('c' | 'C')))
        {
            self.editing = false;
        }
        let close = key.code == KeyCode::Esc && state.can_close_shell_review();
        if key.kind != KeyEventKind::Press
            || (!close && key.code != KeyCode::F(12))
            || !key.modifiers.is_empty()
            || !state.overlay.is_none()
            || !state.composer.is_empty()
            || state.composer.rejected_setup
            || state.has_files()
        {
            return false;
        }
        if state.mini_quiet
            && !self.primary
            && !self.review
            && !state.mini_shell_review
            && (self.history.full() || self.size.is_some_and(|size| !Self::fits(size)))
        {
            // Let F12 inspect the private transcript even when the normal
            // terminal is too small or its scrollback limit was reached.
            return false;
        }
        self.editing = false;
        state.status_folder = None;
        let closing_shell = std::mem::take(&mut state.mini_shell_review);
        if closing_shell {
            state.suppress_repeat = true;
        }
        state.reset_interrupt();
        if !self.primary && !closing_shell {
            self.dismissed_undo = state.reviewable_turn().map(|(id, _)| id);
        }
        self.review = self.primary && !closing_shell;
        state.mini_inspect = state.mini_quiet && self.review;
        if !self.review {
            state.follow_latest();
            state.selected_tool = None;
        }
        true
    }

    pub(super) fn resized(&self, size: Size) -> bool {
        self.size != Some(size)
    }

    fn fits(size: Size) -> bool {
        size.width >= 40 && size.height >= 6
    }

    fn eligible(&self, state: &AppState, size: Size) -> bool {
        self.home(state)
            && state.permission_note.is_none()
            && !state.terminals.visible()
            && state.pip.is_none()
            && !self.review
            && state
                .reviewable_turn()
                .is_none_or(|(id, _)| self.dismissed_undo == Some(id))
            && !state.mini_inspect
            && !state.mini_shell_review
            && state.status_location().is_none()
            && !self.editing
            && !self.history.full()
            && Self::fits(size)
            && state.overlay.is_none()
            && state.prompt_available()
            && state.composer.is_empty()
            && !state.composer.rejected_setup
            && !state.composer.has_recall_draft()
            && !state.has_files()
            && state.follow_latest
            && state.pending_jump.is_none()
            && state.selected_tool.is_none()
    }

    pub(super) fn fullscreen(&mut self, terminal: &mut TuiTerminal) -> io::Result<()> {
        self.clear_epoch = None;
        if self.primary {
            self.preview = footer::Preview::default();
            self.last = None;
            inline::fullscreen(terminal)?;
            self.primary = false;
        }
        Ok(())
    }

    pub(super) fn draw(
        &mut self,
        terminal: &mut TuiTerminal,
        state: &AppState,
        settled: bool,
        mouse: &mut bool,
        protect: impl Fn() -> Option<ProtectedValues>,
        review: impl FnOnce() -> Option<splash::Review>,
    ) -> io::Result<bool> {
        let size = terminal.size()?;
        if !self.home(state) {
            self.splash = splash::Splash::default();
            self.replay_end = None;
            self.editing = false;
            self.history.reset_cursor();
        }
        if !self.eligible(state, size) {
            self.size = Some(size);
            self.fullscreen(terminal)?;
            return Ok(false);
        }
        if !self.primary {
            if *mouse {
                super::terminal::set_mouse_capture(terminal.backend_mut(), false)?;
                *mouse = false;
            }
            inline::begin(terminal)?;
            self.primary = true;
        }
        let header = self.splash.entry(state, size, review);
        self.paint(
            terminal.backend_mut(),
            state,
            settled,
            size,
            &header,
            || protect().map(Protection::from),
        )?;
        Ok(true)
    }

    fn paint(
        &mut self,
        output: &mut impl Write,
        state: &AppState,
        settled: bool,
        size: Size,
        header: &str,
        protect: impl Fn() -> Option<Protection>,
    ) -> io::Result<()> {
        // A startup --prompt may already be running. The visible replay
        // prefix is stable even then. New responses wait for the host
        // result so a cancelled/retried stream never commits an early delta.
        let replay = self
            .replay_end
            .take()
            .filter(|(epoch, _)| *epoch == state.transcript_epoch);
        let end = if settled {
            Some(state.transcript.len())
        } else {
            replay.map(|(_, n)| n)
        };
        let saved = end.map_or_else(String::new, |n| {
            self.history
                .append(state, n, usize::from(size.width), &protect)
        });
        let frame = self.preview.draw(state, size.width, settled, &protect);
        let clear = self.clear_epoch.take() == Some(state.transcript_epoch)
            && self.primary
            && !self.resized(size);
        if !clear
            && header.is_empty()
            && saved.is_empty()
            && !self.resized(size)
            && self.last.as_ref() == Some(&frame)
        {
            return Ok(());
        }
        // One contiguous write prevents another worker's output and escape
        // sequences from splitting the erase/append/cursor-restore sequence.
        // On a clear, erase from home instead of the old footer row.
        // Never purge the terminal's saved lines or rewind history.
        let home = if clear { "\x1b[H" } else { "" };
        let text = [home, inline::ERASE, header, &saved, &frame].concat();
        output.write_all(text.as_bytes())?;
        output.flush()?;
        self.last = Some(frame);
        self.size = Some(size);
        Ok(())
    }
}
