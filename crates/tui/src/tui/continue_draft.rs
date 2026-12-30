//! Review the startup text when there is no eligible chat to continue.
//! There is no session, runner, saved tab or command dispatcher here.
use std::{io, time::Instant};

use super::terminal::input::Input;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    layout::Rect,
    widgets::{Clear, Paragraph},
    Frame,
};

use super::{
    completions::SlashCommand,
    display::TranscriptDisplay,
    fork_picker::unsafe_character,
    leader::NextKey,
    render,
    state::{AgentChoice, AppState, Composer, Effect, NoticeKind, Overlay},
    terminal::{ExitSignals, TuiTerminal},
    theme::{colors::ColorOverride, Theme},
    TuiOptions,
};
use crate::runtime::{PreparedRuntime, PrimaryModels, Runtime, RuntimeError};

enum Step {
    Edit,
    Quit,
    Commit,
}

/// Own terminal closure from the first editable frame through startup.
/// No input reader or service is started by installing this guard.
pub(crate) struct Review {
    signals: ExitSignals,
    missing_fork: bool,
}

impl Review {
    pub(crate) fn listen(
        missing_fork: bool,
        ready: &mut super::onboarding::Ready,
    ) -> io::Result<Self> {
        let signals = match ready.signals.take() {
            Some(existing) => existing,
            None => ExitSignals::listen()?,
        };
        Ok(Self {
            signals,
            missing_fork,
        })
    }

    pub(super) fn into_signals(self) -> ExitSignals {
        self.signals
    }

    pub(crate) fn interrupted(&self) -> Option<i32> {
        self.signals.received().map(|signal| 128 + signal)
    }

    pub(crate) async fn read(
        &self,
        terminal: &mut TuiTerminal,
        options: &TuiOptions,
        models: PrimaryModels<'_>,
        agent: Option<&str>,
        commands: Vec<SlashCommand>,
        prompt: Option<&str>,
    ) -> io::Result<Option<Composer>> {
        let paths = options
            .paths
            .as_ref()
            .ok_or_else(|| io::Error::other("Missing startup configuration"))?;
        let mut state = AppState::new(&options.workspace_root)
            .with_mode(options.mode)
            .with_commands(commands)
            .with_model(&models.selected.id);
        // No picker or runner here. Install only the displayed base and
        // selected labels through the live host's protected label check.
        let labels = std::iter::once("build")
            .chain(agent)
            .map(|id| AgentChoice {
                id: id.to_owned(),
                model: models.effective_model_for_agent(id).id.clone(),
                description: String::new(),
                tools: String::new(),
                primary: true,
            })
            .collect();
        state.install_agent_choices(labels, paths);
        state.set_active_agent(agent.map(str::to_owned));
        state.workspace_name = label(&state.workspace_name);
        state.session_title = "Unsent draft".into();
        state.colors = options.colors;
        state.auto_approve = options.auto_approve;
        state.mini_replay = options.mini_replay;
        state.view = TranscriptDisplay::load(&paths.data_dir);
        if let Some(wide) = options.wide_emoji {
            state.view.wide_emoji = wide;
        }
        state.view.prompt_hints = true;
        state.push_notice(
            NoticeKind::Info,
            if self.missing_fork {
                "No active chat to fork. Review your unsent draft before starting a new chat."
            } else {
                "No active chat to continue. Review this unsent draft before starting a new chat."
            },
        );
        if let Some(text) = prompt {
            state.composer.set_external_prompt(text);
            state.discard_inline_credentials();
        }
        let mut colors = ColorOverride::default();
        colors.apply(state.colors, state.view.colors);

        let result = tokio::select! {
            biased;
            _ = self.signals.wait() => Ok(None),
            result = review_editor(terminal, state, self.missing_fork) => result,
        };
        // Recheck after dropping the reader. A ready Enter or an I/O error
        // may have won the poll just before the signal timer woke.
        if self.interrupted().is_some() {
            Ok(None)
        } else {
            result
        }
    }

    pub(crate) async fn start(
        &self,
        prepared: PreparedRuntime,
    ) -> Result<Option<Runtime>, RuntimeError> {
        tokio::select! {
            biased;
            _ = self.signals.wait() => Ok(None),
            result = Runtime::build_prepared(prepared) => result.map(Some),
        }
    }
}

fn label(text: &str) -> String {
    text.replace(|c: char| c.is_control() || unsafe_character(c), " ")
}

async fn review_editor(
    terminal: &mut TuiTerminal,
    mut state: AppState,
    missing_fork: bool,
) -> io::Result<Option<Composer>> {
    let mut input = Input::new()?;
    loop {
        // A queued Enter must not authorize unseen startup text, a paste or a
        // resize. Drain ordinary editing and cancellation before arming.
        let buffered = input.buffered().await?;
        let mut painted = None;
        if !buffered {
            terminal.draw(|frame| {
                let visible = if missing_fork {
                    let hint = if frame.area().width < 36 {
                        " No fork. Enter starts new chat"
                    } else {
                        " No fork. Enter sends in a new chat   Alt+Enter  New line   Ctrl+C twice  Quit"
                    };
                    draw_with_hint(frame, &mut state, hint)
                } else {
                    draw(frame, &mut state)
                };
                painted = visible.then_some(frame.area().as_size());
            })?;
        }
        let event = if let Some(deadline) = state.leader_deadline() {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline.into()) => {
                    state.leader_at = None;
                    continue;
                }
                event = input.next() => event,
            }
        } else {
            input.next().await
        };
        let Some(event) = event else {
            return Ok(None);
        };
        let actual = terminal.size()?;
        state.check_exit_screen(actual);
        match step(&mut state, event?, painted == Some(actual), Instant::now()) {
            Step::Quit => return Ok(None),
            Step::Commit
                if missing_fork && state.composer.text().trim_start().starts_with(['/', '!']) =>
            {
                state.push_notice(
                    NoticeKind::Warning,
                    "Enter plain text to start a new chat. This draft cannot run commands.",
                );
            }
            Step::Commit => return Ok(Some(state.composer)),
            Step::Edit => {}
        }
    }
}

fn draw(frame: &mut Frame, state: &mut AppState) -> bool {
    draw_with_hint(
        frame,
        state,
        " Enter  Start chat   Alt+Enter  New line   Ctrl+C twice  Quit",
    )
}

pub(super) fn draw_connecting(frame: &mut Frame, state: &mut AppState) {
    draw_with_hint(
        frame,
        state,
        " Connecting MCP · Type now, send when ready   Ctrl+C twice  Quit",
    );
}

/// Loading has no submission path, even for a painted prompt.
pub(super) fn edit_connecting(state: &mut AppState, event: Event) -> bool {
    matches!(step(state, event, false, Instant::now()), Step::Quit)
}

fn draw_with_hint(frame: &mut Frame, state: &mut AppState, default_hint: &str) -> bool {
    let area = frame.area();
    if area.width < 32 || area.height < 6 {
        state.exit_frame = None;
        frame.render_widget(Paragraph::new("Resize to review the draft"), area);
        return false;
    }
    render::draw_interactive(frame, state);
    // Keep Mini on the private screen. Its optional scrollback starts only
    // when the regular host owns a real chat and confirmed input.
    if !state.quit_armed && !matches!(state.overlay, Overlay::ConfirmExit) {
        let theme = Theme::default();
        let (hint, style) = if state.leader_pending() {
            (" V  Fold paste   Esc  Cancel shortcut", theme.keycap())
        } else {
            (default_hint, theme.muted_style())
        };
        let footer = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        frame.render_widget(Clear, footer);
        frame.render_widget(Paragraph::new(hint).style(style), footer);
        state.finish_colors(frame);
    }
    true
}

fn step(state: &mut AppState, event: Event, painted: bool, now: Instant) -> Step {
    match event {
        Event::Paste(text) => {
            state.exit_frame = None;
            state.interrupt_leader();
            if text.chars().any(|ch| ch != '\r' && unsafe_character(ch)) {
                state.push_notice(
                    NoticeKind::Warning,
                    "Paste contains unsafe control characters.",
                );
            } else {
                state.handle_paste(&zeroize::Zeroizing::new(text));
            }
        }
        Event::Key(key) if key.kind != KeyEventKind::Release => {
            return edit(state, key, painted, now);
        }
        Event::FocusLost | Event::FocusGained | Event::Resize(_, _) => {
            state.exit_frame = None;
            if !matches!(event, Event::Resize(..)) {
                state.directory_blurred = matches!(event, Event::FocusLost);
            }
            state.interrupt_leader();
        }
        _ => {}
    }
    Step::Edit
}

fn edit(state: &mut AppState, key: KeyEvent, painted: bool, now: Instant) -> Step {
    if matches!(state.overlay, Overlay::ConfirmExit) {
        return if state.exit_key(key, true, painted).contains(&Effect::Quit) {
            Step::Quit
        } else {
            Step::Edit
        };
    }
    // A leader chord must never turn into text, a submission or a command
    // against a nonexistent session. Keep the regular leader timeout.
    match state.take_leader(key, now) {
        NextKey::Shortcut => {
            if matches!(key.code, KeyCode::Char('v' | 'V')) {
                state.toggle_pastes();
            }
            return Step::Edit;
        }
        NextKey::Interrupted => return Step::Edit,
        NextKey::Ordinary => {}
    }
    if key.code == KeyCode::Enter && key.modifiers.is_empty() && !state.composer.rejected_setup {
        if !painted || key.kind != KeyEventKind::Press || state.composer.clipboard_command() {
            return Step::Edit;
        }
        let text = state.composer.text();
        if state.exit_command(&text) {
            state.begin_exit(true);
            return Step::Edit;
        }
        return if text.trim().is_empty() || state.directory_blurred {
            Step::Edit
        } else {
            Step::Commit
        };
    }
    // Use the normal line editor, including platform key handling, undo,
    // selections and double-tap quit. No host effects are executed here.
    match key.code {
        KeyCode::Enter
            if !(key.modifiers - (KeyModifiers::ALT | KeyModifiers::SHIFT)).is_empty() =>
        {
            return Step::Edit
        }
        KeyCode::Char('q' | 'Q' | 's' | 'S') if key.modifiers == KeyModifiers::CONTROL => {
            return Step::Edit
        }
        KeyCode::Char(ch) if unsafe_character(ch) => return Step::Edit,
        KeyCode::Char(ch @ ('!' | '?'))
            if state.composer.is_empty() && (key.modifiers - KeyModifiers::SHIFT).is_empty() =>
        {
            state.reset_interrupt();
            state.composer.insert_char(ch);
            return Step::Edit;
        }
        KeyCode::Char(_)
        | KeyCode::Esc
        | KeyCode::Enter
        | KeyCode::Backspace
        | KeyCode::Delete
        | KeyCode::Home
        | KeyCode::End
        | KeyCode::Left
        | KeyCode::Right
        | KeyCode::Up
        | KeyCode::Down => {}
        _ if state.view.leader_key(key) => {}
        _ => return Step::Edit,
    }
    if state.handle_key(key, now).contains(&Effect::Quit) {
        return Step::Quit;
    }
    if !state.overlay.is_none() {
        state.close_overlay();
    }
    state.discard_inline_credentials();
    Step::Edit
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
        Event::Key(KeyEvent::new(code, modifiers))
    }

    #[test]
    fn only_a_fresh_unmodified_enter_after_a_visible_draft_commits() {
        let mut state = AppState::new(".");
        state.composer.set_external_prompt("REVIEW");
        let mut terminal = Terminal::new(TestBackend::new(20, 4)).unwrap();
        let mut painted = false;
        terminal
            .draw(|frame| painted = draw(frame, &mut state))
            .unwrap();
        assert!(!painted);
        let now = Instant::now();
        let enter = key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(matches!(
            step(&mut state, enter.clone(), painted, now),
            Step::Edit
        ));
        state.view.f11_leader = true;
        for event in [
            key(KeyCode::Enter, KeyModifiers::CONTROL),
            key(KeyCode::Char('s'), KeyModifiers::CONTROL),
            key(KeyCode::Char('q'), KeyModifiers::CONTROL),
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                KeyEventKind::Release,
            )),
            Event::Key(KeyEvent::new_with_kind(
                KeyCode::Enter,
                KeyModifiers::NONE,
                KeyEventKind::Repeat,
            )),
            key(KeyCode::F(11), KeyModifiers::NONE),
            enter.clone(),
        ] {
            assert!(matches!(step(&mut state, event, true, now), Step::Edit));
            assert_eq!(state.composer.text(), "REVIEW");
        }
        assert!(matches!(step(&mut state, enter, true, now), Step::Commit));
    }

    #[test]
    fn unsafe_keys_paste_and_inline_credentials_never_become_the_draft() {
        let mut state = AppState::new(".");
        let now = Instant::now();
        for event in [
            key(KeyCode::Char('\u{202e}'), KeyModifiers::NONE),
            Event::Paste("PRIVATE\x1b[2J".into()),
            Event::Paste("PRIVATE\u{2066}".into()),
            Event::Paste("/secret NAME PRIVATE".into()),
        ] {
            assert!(matches!(step(&mut state, event, true, now), Step::Edit));
            assert!(state.composer.text().is_empty());
        }
        assert!(state.composer.rejected_setup);
        let enter = key(KeyCode::Enter, KeyModifiers::NONE);
        assert!(matches!(
            step(&mut state, enter.clone(), true, now),
            Step::Edit
        ));
        assert!(!state.composer.rejected_setup);
        assert!(matches!(step(&mut state, enter, true, now), Step::Edit));
    }

    #[test]
    fn draft_preserves_inert_prefixes_multiline_input_and_cursor_edits() {
        let mut state = AppState::new(".");
        let now = Instant::now();
        for event in [
            key(KeyCode::Char('!'), KeyModifiers::NONE),
            key(KeyCode::Char('a'), KeyModifiers::NONE),
            key(KeyCode::Enter, KeyModifiers::ALT),
            Event::Paste("ab\r\nc".into()),
            key(KeyCode::Left, KeyModifiers::NONE),
            key(KeyCode::Char('z'), KeyModifiers::NONE),
        ] {
            assert!(matches!(step(&mut state, event, true, now), Step::Edit));
        }
        assert_eq!(state.composer.text(), "!a\nab\nzc");
    }
}
