//! Ctrl+X is a timed prefix, never text for the composer.
//! Shortcuts are dispatched by input and documented by its key table.
use super::state::{AppState, Overlay};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::time::Instant;

pub(super) enum NextKey {
    Ordinary,
    Shortcut,
    Interrupted,
}

// Some terminals send the composed symbol, while others report the
// shifted US key or preserve the Ctrl+Alt modifiers for AltGr.
pub(super) fn reference_key(key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('@') => {
            let mods = key.modifiers - KeyModifiers::SHIFT;
            mods.is_empty() || mods == KeyModifiers::CONTROL | KeyModifiers::ALT
        }
        KeyCode::Char('2') => key.modifiers == KeyModifiers::SHIFT,
        _ => false,
    }
}

impl AppState {
    pub(super) fn leader_available(&self) -> bool {
        self.prompt_available() && !self.overlay.is_modal() && !self.composer.rejected_setup
    }

    pub(super) fn leader_deadline(&self) -> Option<Instant> {
        self.leader_at.map(|at| at + self.view.leader_window())
    }

    pub(super) fn leader_pending(&self) -> bool {
        self.leader_deadline()
            .is_some_and(|end| Instant::now() < end)
            && self.leader_available()
    }

    /// A newly painted request must not interpret a pending Ctrl+X Y
    /// (paste image) or Ctrl+X A (editor selection) as approval.
    pub(super) fn interrupt_leader(&mut self) {
        if let Some(deadline) = self.leader_deadline() {
            self.interrupted_leader = Some(deadline);
            self.leader_at = None;
        }
        if matches!(self.overlay, Overlay::Help) && self.help_scroll.leader {
            self.close_overlay();
        }
    }

    pub(super) fn take_leader(&mut self, key: KeyEvent, now: Instant) -> NextKey {
        let active = self.leader_deadline().is_some_and(|end| now < end);
        self.leader_at = None;
        let interrupted = self.interrupted_leader.take().is_some_and(|end| now < end);
        if (!interrupted && (!active || self.keymap.is_leader(self.view, key)))
            || (key.code != KeyCode::Enter
                && !reference_key(key)
                && !(key.modifiers - KeyModifiers::SHIFT).is_empty())
        {
            return NextKey::Ordinary;
        }
        self.suppress_repeat = true;
        if interrupted || !self.leader_available() || key.kind != KeyEventKind::Press {
            NextKey::Interrupted
        } else {
            NextKey::Shortcut
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::{
        input::KEY_BINDINGS,
        render,
        state::{Effect, UserShell},
    };
    use opencode_core::permission::{PermissionAction, PermissionRequest};
    use std::time::Duration;
    use uuid::Uuid;

    fn state() -> AppState {
        let mut state = AppState::new("/local");
        state.session_id = Some(Uuid::new_v4());
        state.view.prompt_hints = false;
        state.view.scrollbar = true;
        state.view.mouse_capture = true;
        state
    }

    fn press(state: &mut AppState, code: KeyCode, now: Instant) -> Vec<Effect> {
        state.handle_key_with_recall(KeyEvent::new(code, KeyModifiers::NONE), now, || {
            panic!("unexpected credential access")
        })
    }

    fn prefix(state: &mut AppState, now: Instant) {
        let key = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
        let effects =
            state.handle_key_with_recall(key, now, || panic!("unexpected credential access"));
        assert!(effects.is_empty());
    }

    fn draw(state: &mut AppState, width: u16, height: u16) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| render::draw_interactive(frame, state))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(usize::from(width))
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn deadline_restores_pointer_and_unrelated_keys_without_an_extra_keystroke() {
        let mut state = state();
        let window = state.view.leader_window();
        let now = Instant::now();
        prefix(&mut state, now);
        assert_eq!(state.leader_deadline(), Some(now + window));
        assert!(!state.accepts_scrollbar());
        assert!(!state.tab_pointer_ready());
        let bar = draw(&mut state, 40, 9);
        assert!(bar.contains("Ctrl+X") && bar.contains("guide") && bar.contains("cancel"));
        assert!(press(
            &mut state,
            KeyCode::Char('z'),
            now + window - Duration::from_nanos(1)
        )
        .is_empty());
        assert!(state.composer.is_empty());
        prefix(&mut state, now - window);
        assert!(state.accepts_scrollbar());
        assert!(state.tab_pointer_ready());
        assert!(!draw(&mut state, 40, 9).contains("guide"));
        assert!(press(&mut state, KeyCode::Char('m'), now).is_empty());
        assert_eq!(state.composer.text(), "m");
        assert!(state.overlay.is_none());
        assert!(state.leader_deadline().is_none());
    }

    #[test]
    fn unknown_sequences_cancel_without_mutating_a_draft_or_starting_work() {
        let mut state = state();
        let now = Instant::now();
        prefix(&mut state, now);
        assert!(press(&mut state, KeyCode::Char('!'), now).is_empty());
        assert_eq!(state.user_shell, UserShell::Off);
        state.composer.set_text("unsent");
        for key in [
            KeyCode::Char('z'),
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Esc,
            KeyCode::Tab,
            KeyCode::Enter,
        ] {
            prefix(&mut state, now);
            assert!(press(&mut state, key, now).is_empty());
            assert_eq!(state.composer.text(), "unsent");
            assert!(!state.busy && !state.quit_armed && state.overlay.is_none());
            assert!(state.leader_at.is_none() && state.queued().is_none());
        }
        for mods in [KeyModifiers::SHIFT, KeyModifiers::ALT, KeyModifiers::SUPER] {
            prefix(&mut state, now);
            assert!(state
                .handle_key(KeyEvent::new(KeyCode::Enter, mods), now)
                .is_empty());
            assert_eq!(state.composer.text(), "unsent");
        }
        prefix(&mut state, now);
        let mut held = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        held.kind = KeyEventKind::Repeat;
        assert!(state.handle_key(held, now).is_empty());
        assert_eq!(state.composer.text(), "unsent");
        assert!(press(&mut state, KeyCode::Esc, now).is_empty());
        assert!(!state.quit_armed);
        state.user_shell = UserShell::Editing;
        prefix(&mut state, now);
        assert!(press(&mut state, KeyCode::Enter, now).is_empty());
        assert_eq!(state.composer.text(), "unsent");
        assert_eq!(state.user_shell, UserShell::Editing);
    }

    #[test]
    fn expanded_shortcuts_share_the_registered_keys_and_keep_help_independent() {
        let mut state = state();
        state.composer.set_text("no actions");
        let now = Instant::now();
        prefix(&mut state, now);
        assert!(press(&mut state, KeyCode::Char('?'), now).is_empty());
        let page = draw(&mut state, 150, 70);
        assert!(matches!(state.overlay, Overlay::Help));
        assert!(page.contains("Ctrl+X shortcuts") && page.contains("Press Ctrl+X, then the key"));
        for &(key, _) in KEY_BINDINGS
            .iter()
            .filter(|(key, _)| key.starts_with("Ctrl+X "))
        {
            assert!(page.contains(key), "missing binding {key}");
        }
        assert!(!page.contains("Slash commands") && !page.contains("README online"));
        assert!(press(&mut state, KeyCode::Char('o'), now).is_empty());
        let narrow = draw(&mut state, 40, 6);
        assert!(narrow.contains("Ctrl+X shortcuts"));
        assert!(press(&mut state, KeyCode::End, now).is_empty());
        assert!(state.help_scroll.offset > 0 && state.help_scroll.max == state.help_scroll.offset);
        draw(&mut state, 80, 30);
        assert!(state.help_scroll.offset <= state.help_scroll.max);
        assert!(press(&mut state, KeyCode::Esc, now).is_empty());
        assert!(state.overlay.is_none());
        prefix(&mut state, now);
        let slash = KeyEvent::new(KeyCode::Char('/'), KeyModifiers::SHIFT);
        assert!(state.handle_key(slash, now).is_empty());
        assert!(matches!(state.overlay, Overlay::Help) && state.help_scroll.leader);
        assert!(press(&mut state, KeyCode::Enter, now).is_empty());
        let mut held = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        held.kind = KeyEventKind::Repeat;
        assert!(state.handle_key(held, now).is_empty());
        assert_eq!(state.composer.text(), "no actions");
        state.open_help();
        assert!(draw(&mut state, 100, 40).contains("README online"));
        assert_eq!(state.composer.text(), "no actions");
    }

    #[test]
    fn permission_and_palette_take_ownership_without_accepting_a_stale_chord() {
        let now = Instant::now();
        for ch in ['a', 'y', 'n'] {
            let mut state = state();
            let session_id = state.session_id.unwrap();
            prefix(&mut state, now);
            state.present_permission(PermissionRequest {
                id: Uuid::new_v4(),
                session_id,
                action: PermissionAction::Read,
                target: "target".to_owned(),
                description: None,
            });
            assert!(!state.leader_pending() && state.leader_at.is_none());
            let page = draw(&mut state, 100, 28);
            assert!(!page.contains("? guide"));
            assert!(press(&mut state, KeyCode::Char(ch), now).is_empty());
            assert!(state
                .pending_permission
                .as_ref()
                .unwrap()
                .answered
                .is_none());
            assert!(!press(&mut state, KeyCode::Char('n'), now).is_empty());
        }
        let mut state = state().with_catalog(vec![opencode_core::model::ModelSpec {
            id: "fixture-model".into(),
            provider: "fixture".into(),
            context_window: 8192,
            max_input: None,
            max_output: 1024,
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
        }]);
        prefix(&mut state, now);
        let palette = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        assert!(state.handle_key(palette, now).is_empty());
        assert!(matches!(state.overlay, Overlay::Palette(_)) && state.leader_at.is_none());
        assert!(press(&mut state, KeyCode::Char('m'), now).is_empty());
        assert!(matches!(state.overlay, Overlay::Palette(_)));
        assert!(press(&mut state, KeyCode::Esc, now).is_empty());
        prefix(&mut state, now);
        assert!(press(&mut state, KeyCode::Char('m'), now).is_empty());
        assert!(matches!(state.overlay, Overlay::Model { .. }));
    }

    #[test]
    fn prompt_queue_chord_remaps_only_the_optional_leader_shortcut() {
        for (config, suffix) in [
            (r#"{"prompt.queue":"<leader>return"}"#, Some(KeyCode::Enter)),
            (r#"{"prompt_queue":"<leader>j"}"#, Some(KeyCode::Char('j'))),
            (r#"{"keybinds":{"prompt.queue":false}}"#, None),
        ] {
            let mut s = state();
            s.keymap = serde_json::from_str(config).unwrap();
            s.busy = true;
            let owner = s.session_id.unwrap();
            s.followups.begin(owner, 88, false);
            s.composer.set_text("preserve this draft");
            let now = Instant::now();
            let ctrl_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
            let original = s.handle_key(ctrl_q, now);
            assert!(matches!(&original[..], [Effect::Queue(_)]));
            assert_eq!(press(&mut s, KeyCode::F(8), now), original);
            if suffix != Some(KeyCode::Enter) {
                prefix(&mut s, now);
                assert!(press(&mut s, KeyCode::Enter, now).is_empty());
                assert!(!s.leader_pending());
            }
            if let Some(key) = suffix {
                prefix(&mut s, now);
                let mut effects = press(&mut s, key, now);
                assert_eq!(effects, original);
                let Effect::Queue(request) = effects.remove(0) else {
                    panic!("expected queue")
                };
                s.composer.set_text("updated");
                s.apply_queue_request(request, Some(88));
                assert!(s.queued().is_none());
                assert_eq!(s.composer.text(), "updated");
            } else {
                assert_eq!(s.composer.text(), "preserve this draft");
            }
            assert!(s.composer.history().is_empty());
        }
    }

    #[test]
    fn queue_chord_uses_the_existing_plain_text_owner_and_revision_guards() {
        let mut state = state();
        let now = Instant::now();
        let owner = state.session_id.unwrap();
        state.busy = true;
        state.followups.begin(owner, 7, false);
        state.composer.set_text("/new");
        prefix(&mut state, now);
        assert!(press(&mut state, KeyCode::Enter, now).is_empty());
        assert_eq!(state.composer.text(), "/new");
        state.composer.set_text("private draft");
        prefix(&mut state, now);
        let mut effects = press(&mut state, KeyCode::Enter, now);
        let ctrl_q = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL);
        assert_eq!(effects, state.handle_key(ctrl_q, now));
        assert_eq!(effects.len(), 1);
        let Effect::Queue(request) = effects.remove(0) else {
            panic!("expected queue only")
        };
        state.composer.set_text("replacement");
        state.apply_queue_request(request, Some(7));
        assert_eq!(state.composer.text(), "replacement");
        assert!(state.queued().is_none());
        prefix(&mut state, now);
        let mut effects = press(&mut state, KeyCode::Enter, now);
        let Effect::Queue(request) = effects.remove(0) else {
            panic!("expected queue only")
        };
        state.apply_queue_request(request, Some(7));
        assert!(state.composer.is_empty());
        assert_eq!(state.queued().unwrap().front().unwrap(), "replacement");
    }

    #[test]
    fn f11_opt_in_restarts_the_deadline_and_reflects_the_current_keys_in_help() {
        let mut state = state();
        let now = Instant::now();
        assert!(press(&mut state, KeyCode::F(11), now).is_empty());
        assert!(state.leader_at.is_none());
        state.view.f11_leader = true;
        state.view.alt_arrow_tabs = true;
        state.view.leader_pins = true;
        for modifier in [
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
            KeyModifiers::ALT,
        ] {
            assert!(state
                .handle_key(KeyEvent::new(KeyCode::F(11), modifier), now)
                .is_empty());
            assert!(state.leader_at.is_none());
        }
        prefix(&mut state, now);
        let later = now + Duration::from_millis(10);
        assert!(press(&mut state, KeyCode::F(11), later).is_empty());
        assert_eq!(
            state.leader_deadline(),
            Some(later + state.view.leader_window())
        );
        let line = draw(&mut state, 40, 9);
        assert!(
            line.contains("Ctrl+X/F11") && line.contains("guide") && line.contains("cancel"),
            "{line}"
        );
        assert!(press(&mut state, KeyCode::Char('?'), later).is_empty());
        let page = draw(&mut state, 118, 60);
        assert!(page.contains("Ctrl+X/F11 shortcuts") && page.contains("pins 1…9"));
        assert!(!page.contains("Browse tabs / select tab"));
        assert!(press(&mut state, KeyCode::Esc, later).is_empty());
        state.open_help();
        let page = draw(&mut state, 154, 92);
        let row = page.lines().find(|row| row.contains("Alt+↑ / ↓")).unwrap();
        assert!(row.contains("Previous or next tab"), "{row}");
        assert!(press(&mut state, KeyCode::Esc, later).is_empty());
        assert!(press(&mut state, KeyCode::F(11), later).is_empty());
        let deadline = state.leader_deadline().unwrap();
        assert!(press(&mut state, KeyCode::Char('4'), deadline).is_empty());
        assert_eq!(state.composer.text(), "4");
    }

    #[test]
    fn f11_and_ctrl_x_never_approve_a_new_permission_or_send_an_idle_draft() {
        let mut state = state();
        let now = Instant::now();
        state.view.f11_leader = true;
        state.composer.set_text("keep");
        assert!(press(&mut state, KeyCode::F(11), now).is_empty());
        assert!(press(&mut state, KeyCode::Enter, now).is_empty());
        assert_eq!(state.composer.text(), "keep");
        assert!(!state.busy);
        assert!(press(&mut state, KeyCode::F(11), now).is_empty());
        state.present_permission(PermissionRequest {
            id: Uuid::new_v4(),
            session_id: state.session_id.unwrap(),
            action: PermissionAction::Read,
            target: "file".into(),
            description: None,
        });
        draw(&mut state, 100, 28);
        assert!(press(&mut state, KeyCode::Char('y'), now).is_empty());
        assert!(press(&mut state, KeyCode::F(11), now).is_empty());
        assert!(state.leader_at.is_none());
        assert!(state
            .pending_permission
            .as_ref()
            .unwrap()
            .answered
            .is_none());
        assert_eq!(state.composer.text(), "keep");
    }
}
