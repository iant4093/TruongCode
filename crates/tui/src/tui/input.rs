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
//! | `Shift+Enter` / `Alt+Enter` | Insert newline |
//! | `Esc` / `Ctrl+C` | Cancel the active turn; when idle double-tap to quit |
//! | `Ctrl+N` | New session |
//! | `Ctrl+L` / `Ctrl+R` | Session switcher |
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
//! `y` = allow once, `a` = allow always, `n` / `Esc` = deny; every other key is
//! swallowed so nothing leaks into the composer.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind};

use crate::tui::state::{
    AppState, CustomCommandSubmit, Effect, NoticeKind, Overlay, INTERRUPT_WINDOW,
    MOUSE_SCROLL_LINES,
};

/// Full keymap shown in the help overlay (key, action).
pub const KEY_BINDINGS: &[(&str, &str)] = &[
    ("Tab", "Toggle BUILD / PLAN mode (or accept a completion)"),
    (
        "Enter",
        "Send prompt; with an empty composer toggle the selected tool card",
    ),
    ("Shift+Enter / Alt+Enter", "Insert a newline"),
    (
        "Esc / Ctrl+C",
        "Cancel the active turn; when idle double-tap to quit",
    ),
    ("Ctrl+N", "Start a new session"),
    ("Ctrl+L / Ctrl+R", "Open the session switcher"),
    ("Ctrl+U", "Undo the latest snapshot for this session"),
    ("Ctrl+O", "Toggle the selected (or latest) tool card"),
    (
        "Up / Down",
        "Select tool cards (empty composer) or browse prompt history",
    ),
    ("t", "Toggle the latest tool card (empty composer)"),
    (
        "PgUp / PgDn",
        "Scroll the transcript; PgDn at the bottom follows latest",
    ),
    ("Mouse wheel", "Scroll the transcript"),
    ("?", "Open this help (empty composer)"),
    ("F1", "Open this help from anywhere"),
    ("/", "Slash command palette at the start of the composer"),
    ("@", "Fuzzy workspace file completion at the current token"),
    (
        "y / a / n",
        "Permission modal: allow once / allow always / deny",
    ),
];

impl AppState {
    /// Translate one terminal key event into state changes and host effects.
    ///
    /// Release events (sent by some terminals under the Kitty keyboard
    /// protocol) are ignored. `now` is used only for the idle double-tap quit
    /// window so tests can advance time deterministically.
    pub fn handle_key(&mut self, key: KeyEvent, now: Instant) -> Vec<Effect> {
        if key.kind == KeyEventKind::Release {
            return Vec::new();
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        // 1. The permission modal owns every key while it is open.
        if self.pending_permission.is_some() {
            return self.handle_permission_key(key);
        }

        // 2. Modal overlays (model picker, session switcher, help) consume keys.
        if self.overlay.is_modal() {
            return self.handle_overlay_key(key);
        }

        // 3. Ctrl+C always means cancel (busy) or arm/complete double-tap quit.
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            return self.interrupt(now);
        }

        // 4. Esc closes a completion popup, otherwise cancels / double-tap quits.
        if key.code == KeyCode::Esc {
            if self.overlay.is_completion() {
                self.close_overlay();
                return Vec::new();
            }
            return self.interrupt(now);
        }

        // Any other key disarms a pending idle quit.
        self.reset_interrupt();

        // 5. Global control shortcuts.
        if ctrl {
            match key.code {
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.overlay = Overlay::None;
                    return vec![Effect::NewSession];
                }
                KeyCode::Char('l')
                | KeyCode::Char('L')
                | KeyCode::Char('r')
                | KeyCode::Char('R') => {
                    return vec![Effect::OpenSessions];
                }
                KeyCode::Char('u') | KeyCode::Char('U') => {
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
                    if let Some(selected) = self.selected_tool {
                        self.toggle_tool_card(selected);
                    } else {
                        self.toggle_latest_tool();
                    }
                    return Vec::new();
                }
                KeyCode::Char('a') => {
                    self.composer.home();
                    self.refresh_completion_overlay();
                    return Vec::new();
                }
                KeyCode::Char('e') => {
                    self.composer.end();
                    self.refresh_completion_overlay();
                    return Vec::new();
                }
                _ => return Vec::new(),
            }
        }

        // 6. Completion popup navigation and acceptance.
        let popup_open = self.overlay.is_completion();
        if popup_open {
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
                KeyCode::Tab => return self.accept_overlay_selection(),
                _ => {}
            }
        }

        // 7. Tab toggles BUILD <-> PLAN when no completion popup is open.
        if key.code == KeyCode::Tab && !alt {
            return self.toggle_mode();
        }

        // 8. Enter sends, Shift/Alt+Enter inserts a newline.
        if key.code == KeyCode::Enter {
            if shift || alt {
                self.composer.insert_char('\n');
                self.refresh_completion_overlay();
                return Vec::new();
            }
            if self.composer.is_empty() {
                if let Some(selected) = self.selected_tool {
                    self.toggle_tool_card(selected);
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
                }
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
                    self.follow_latest = true;
                    self.scroll_back = 0;
                    self.selected_tool = None;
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
            let Some(prompt) = self.composer.take_prompt() else {
                return Vec::new();
            };
            self.overlay = Overlay::None;
            self.follow_latest = true;
            self.scroll_back = 0;
            self.selected_tool = None;
            self.busy = true;
            self.cancelling = false;
            self.last_error = None;
            self.last_stop = None;
            self.turn_finished_seen = false;
            self.stream_assistant = None;
            self.stream_reasoning = None;
            self.transcript
                .push(crate::tui::state::TranscriptEntry::User {
                    text: prompt.clone(),
                });
            return vec![Effect::SendPrompt(prompt)];
        }

        // 9. Editing, history, tool-card selection and scrolling.
        match key.code {
            KeyCode::Char(ch) if !alt => {
                if self.composer.is_empty() {
                    match ch {
                        't' | 'T' => {
                            self.toggle_latest_tool();
                            return Vec::new();
                        }
                        '?' => {
                            self.open_help();
                            return Vec::new();
                        }
                        _ => {}
                    }
                }
                self.composer.insert_char(ch);
                self.refresh_completion_overlay();
            }
            KeyCode::Backspace => {
                self.composer.backspace();
                self.refresh_completion_overlay();
            }
            KeyCode::Delete => {
                self.composer.delete();
                self.refresh_completion_overlay();
            }
            KeyCode::Left => {
                self.composer.move_left();
                self.refresh_completion_overlay();
            }
            KeyCode::Right => {
                self.composer.move_right();
                self.refresh_completion_overlay();
            }
            KeyCode::Home => {
                self.composer.home();
                self.refresh_completion_overlay();
            }
            KeyCode::End => {
                self.composer.end();
                self.refresh_completion_overlay();
            }
            KeyCode::Up => {
                if self.composer.is_empty() {
                    self.select_prev_tool();
                } else if self.composer.history_prev() {
                    self.refresh_completion_overlay();
                }
            }
            KeyCode::Down => {
                if self.composer.is_empty() {
                    self.select_next_tool();
                } else if self.composer.history_next() {
                    self.refresh_completion_overlay();
                }
            }
            KeyCode::PageUp => self.scroll_page_up(),
            KeyCode::PageDown => self.scroll_page_down(),
            KeyCode::F(1) => self.open_help(),
            _ => {}
        }
        Vec::new()
    }

    /// Translate a mouse wheel event into transcript scrolling. Other mouse
    /// events (clicks, drags) are intentionally ignored.
    pub fn handle_mouse(&mut self, kind: MouseEventKind) {
        match kind {
            MouseEventKind::ScrollUp => self.scroll_up(MOUSE_SCROLL_LINES),
            MouseEventKind::ScrollDown => self.scroll_down(MOUSE_SCROLL_LINES),
            _ => {}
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

    fn handle_permission_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.reset_interrupt();
        let modifier = key.modifiers.contains(KeyModifiers::CONTROL)
            || key.modifiers.contains(KeyModifiers::ALT);
        let Some(modal) = self.pending_permission.as_mut() else {
            return Vec::new();
        };
        if modal.answered.is_some() || modifier {
            return Vec::new();
        }
        let decision = match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                Some(opencode_core::permission::PermissionDecision::Allow)
            }
            KeyCode::Char('a') | KeyCode::Char('A') => {
                Some(opencode_core::permission::PermissionDecision::AllowAlways)
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                Some(opencode_core::permission::PermissionDecision::Deny)
            }
            _ => None,
        };
        let Some(decision) = decision else {
            return Vec::new();
        };
        let request_id = modal.request.id;
        modal.answered = Some(decision);
        vec![Effect::AnswerPermission {
            request_id,
            decision,
        }]
    }

    fn handle_overlay_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        self.reset_interrupt();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        if ctrl && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C')) {
            self.overlay = Overlay::None;
            return Vec::new();
        }
        match self.overlay.clone() {
            Overlay::Help => {
                if !ctrl
                    && !alt
                    && matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?'))
                {
                    self.overlay = Overlay::None;
                }
                Vec::new()
            }
            Overlay::Model { .. } | Overlay::Sessions { .. } | Overlay::Agent { .. } => {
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
                    max_output: 100,
                    supports_thinking: false,
                    supports_caching: false,
                    input_cost_per_mtok: 0.0,
                    output_cost_per_mtok: 0.0,
                },
                ModelSpec {
                    id: "other-model".to_owned(),
                    provider: "anthropic".to_owned(),
                    context_window: 1000,
                    max_output: 100,
                    supports_thinking: false,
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
