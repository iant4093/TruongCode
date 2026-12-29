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
    app::agent_choices,
    display::TranscriptDisplay,
    fork_picker::unsafe_character,
    leader::NextKey,
    render,
    state::{AppState, Composer, Effect, NoticeKind},
    terminal::TuiTerminal,
    theme::{colors::ColorOverride, Theme},
    TuiOptions,
};
use crate::runtime::Runtime;

enum Step {
    Edit,
    Quit,
    Commit,
}

pub(crate) async fn review(
    terminal: &mut TuiTerminal,
    runtime: &Runtime,
    options: &TuiOptions,
    agent: Option<&str>,
    prompt: Option<&str>,
) -> io::Result<Option<Composer>> {
    let label = |s: &str| s.replace(|c: char| c.is_control() || unsafe_character(c), " ");
    let mut agents = agent_choices(runtime);
    for choice in &mut agents {
        choice.id = label(&choice.id);
        choice.model = label(&choice.model);
    }
    let mut state = AppState::new(&runtime.workspace_root)
        .with_mode(options.mode)
        .with_model(label(&runtime.model.id))
        .with_agents(agents);
    state.set_active_agent(agent.map(label));
    state.workspace_name = label(&state.workspace_name);
    state.session_title = "Unsent draft".into();
    state.colors = options.colors;
    state.auto_approve = options.auto_approve;
    state.mini_replay = options.mini_replay;
    state.view = TranscriptDisplay::load(&runtime.loaded.paths.data_dir);
    if let Some(wide) = options.wide_emoji {
        state.view.wide_emoji = wide;
    }
    state.view.prompt_hints = true;
    state.push_notice(
        NoticeKind::Info,
        "No active chat to continue. Review this unsent draft before starting a new chat.",
    );
    if let Some(text) = prompt {
        state.composer.set_external_prompt(text);
        state.discard_inline_credentials();
    }
    let mut colors = ColorOverride::default();
    colors.apply(state.colors, state.view.colors);
    let mut input = Input::new()?;
    loop {
        // A queued Enter must not authorize unseen startup text, a paste or a
        // resize. Drain ordinary editing and cancellation before arming.
        let buffered = input.buffered().await?;
        let mut painted = false;
        if !buffered {
            terminal.draw(|frame| painted = draw(frame, &mut state))?;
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
        match step(&mut state, event?, painted, Instant::now()) {
            Step::Quit => return Ok(None),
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
        frame.render_widget(Paragraph::new("Resize to review the draft"), area);
        return false;
    }
    render::draw_interactive(frame, state);
    // Keep Mini on the private screen. Its optional scrollback starts only
    // when the regular host owns a real chat and confirmed input.
    if !state.quit_armed {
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
        Event::FocusLost | Event::Resize(_, _) => state.interrupt_leader(),
        _ => {}
    }
    Step::Edit
}

fn edit(state: &mut AppState, key: KeyEvent, painted: bool, now: Instant) -> Step {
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
        return match text.trim() {
            "" => Step::Edit,
            "/quit" | "/exit" => Step::Quit,
            _ => Step::Commit,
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
