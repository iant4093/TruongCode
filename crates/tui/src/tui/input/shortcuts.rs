//! Resolve navigation before dispatch so that a leader digit selects
//! exactly one target. The existing tab and pin handlers still validate
//! the active session, draft, pending jobs and target identity.
use super::{
    pin_shortcut, AppState, Effect, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, TabAction,
};
use crate::tui::display::TranscriptDisplay;

pub(super) const ALT_ARROWS: &str = "Alt+↑ / ↓";
pub(super) const LEADER_DIGITS: &str = "Ctrl+X T / 1…0";

enum Navigation {
    Tab(TabAction),
    Pin(usize),
    Prompt { forward: bool },
}

impl AppState {
    fn navigation_key(&self, key: KeyEvent, leader: bool) -> Option<Navigation> {
        use KeyCode::*;
        let mods = key.modifiers;
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        let shift = mods.contains(KeyModifiers::SHIFT);
        let alt = mods.contains(KeyModifiers::ALT);
        if let Some(slot) = pin_shortcut(key) {
            return Some(Navigation::Pin(slot));
        }
        let tab = match key.code {
            Char(ch @ '0'..='9') if leader || (ctrl && !alt && !shift) => {
                let slot = (usize::from(ch as u8 - b'0') + 9) % 10;
                if leader && self.view.leader_pins && slot < 9 {
                    return Some(Navigation::Pin(slot));
                }
                TabAction::Slot(slot)
            }
            Char('t' | 'T') if leader => TabAction::Browse {
                query: String::new(),
                focus: self.session_id,
            },
            Char('u' | 'U') if leader => TabAction::Reopen,
            Char('d' | 'D') if leader => TabAction::Close(self.session_id?),
            // Only enhanced protocols distinguish Ctrl+I from Tab.
            Char('i' | 'I') if mods == KeyModifiers::CONTROL => {
                TabAction::History { forward: true }
            }
            Char('{' | '}') if leader => TabAction::History {
                forward: key.code == Char('}'),
            },
            Char('[' | ']') if leader => TabAction::Cycle {
                reverse: key.code == Char('['),
                unread: false,
            },
            Char('t' | 'T') if ctrl && shift && !alt => TabAction::Reopen,
            Char('w' | 'W') if ctrl && shift && !alt => TabAction::Close(self.session_id?),
            Tab | BackTab if ctrl && !alt => TabAction::Cycle {
                reverse: shift || key.code == BackTab,
                unread: false,
            },
            Up | Down if alt && shift && !ctrl => TabAction::Cycle {
                reverse: key.code == Up,
                unread: true,
            },
            // The input popup owns its arrow keys, even on a tab assignment.
            Up | Down if alt && !ctrl && !self.overlay.is_completion() => {
                if !self.view.alt_arrow_tabs || mods != KeyModifiers::ALT {
                    return Some(Navigation::Prompt {
                        forward: key.code == Down,
                    });
                }
                TabAction::Cycle {
                    reverse: key.code == Up,
                    unread: false,
                }
            }
            _ => return None,
        };
        Some(Navigation::Tab(tab))
    }

    pub(super) fn navigation_effects(
        &mut self,
        key: KeyEvent,
        leader: bool,
    ) -> Option<Vec<Effect>> {
        let action = self.navigation_key(key, leader)?;
        self.reset_interrupt();
        Some(match action {
            Navigation::Prompt { forward } => {
                self.adjacent_prompt(forward);
                Vec::new()
            }
            _ if key.kind != KeyEventKind::Press => Vec::new(),
            Navigation::Tab(action) => self.tab_request(action, false),
            Navigation::Pin(slot) => self.request_pinned(slot, false),
        })
    }
}

impl TranscriptDisplay {
    pub(in crate::tui) fn leader_key(self, key: KeyEvent) -> bool {
        key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('x' | 'X'))
            || self.f11_leader && key.modifiers.is_empty() && key.code == KeyCode::F(11)
    }

    pub(in crate::tui) fn leader_label(self) -> &'static str {
        if self.f11_leader {
            "Ctrl+X/F11"
        } else {
            "Ctrl+X"
        }
    }

    pub(in crate::tui) fn tab_hint(self, number: usize) -> String {
        if number > 10 {
            return "Ctrl+X T".into();
        }
        if self.leader_pins && number < 10 {
            return format!("Ctrl+{number}");
        }
        format!("Ctrl+X {}", number % 10)
    }

    pub(in crate::tui) fn prompt_hint(self, forward: bool) -> &'static str {
        match (self.alt_arrow_tabs, forward) {
            (true, true) => "Super+Alt+]",
            (true, false) => "Super+Alt+[",
            (false, true) => "Alt+↓",
            (false, false) => "Alt+↑",
        }
    }

    pub(in crate::tui) fn binding_action(self, key: &str, default: &'static str) -> &'static str {
        match key {
            ALT_ARROWS if self.alt_arrow_tabs => "Previous or next tab",
            LEADER_DIGITS if self.leader_pins => {
                "Browse tabs / pins 1…9 · 0 tab 10 · Ctrl+1…0 tabs"
            }
            _ => default,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::{Overlay, PinSource, TranscriptEntry, UserShell};
    use std::time::Instant;
    use uuid::Uuid;

    const CTRL: KeyModifiers = KeyModifiers::CONTROL;
    const ALT: KeyModifiers = KeyModifiers::ALT;
    const SHIFT: KeyModifiers = KeyModifiers::SHIFT;
    const NONE: KeyModifiers = KeyModifiers::NONE;

    fn key(state: &mut AppState, code: KeyCode, mods: KeyModifiers) -> Vec<Effect> {
        state.handle_key_with_recall(KeyEvent::new(code, mods), Instant::now(), || {
            panic!("navigation must not read credential files")
        })
    }

    #[test]
    fn numbered_keys_select_exactly_one_tab_or_pin_and_zero_stays_tab_ten() {
        let mut state = AppState::new(".");
        let session = Uuid::new_v4();
        state.session_id = Some(session);
        state.composer.set_text("kept");
        for pins in [false, true] {
            state.view.leader_pins = pins;
            state.view.f11_leader = true;
            for (slot, digit) in "1234567890".chars().enumerate() {
                let code = KeyCode::Char(digit);
                let tab = vec![Effect::Tab {
                    session,
                    action: TabAction::Slot(slot),
                }];
                let pin = vec![Effect::OpenPin {
                    session,
                    slot,
                    source: PinSource::Shortcut,
                }];
                for (prefix, mods) in [(KeyCode::Char('x'), CTRL), (KeyCode::F(11), NONE)] {
                    assert!(key(&mut state, prefix, mods).is_empty());
                    let expected = if pins && slot < 9 { &pin } else { &tab };
                    assert_eq!(&key(&mut state, code, NONE), expected);
                }
                assert_eq!(key(&mut state, code, CTRL), tab);
                if slot < 9 {
                    assert_eq!(key(&mut state, code, ALT), pin);
                }
                assert_eq!(
                    state.view.tab_hint(slot + 1),
                    if pins && slot < 9 {
                        format!("Ctrl+{digit}")
                    } else {
                        format!("Ctrl+X {digit}")
                    }
                );
            }
            assert_eq!(state.view.tab_hint(11), "Ctrl+X T");
            assert_eq!(state.composer.text(), "kept");
        }
    }

    #[test]
    fn arrow_choice_preserves_unread_prompt_shortcuts_completions_and_palette_hints() {
        let mut state = AppState::new(".");
        let session = Uuid::new_v4();
        state.session_id = Some(session);
        state.transcript.push(TranscriptEntry::User {
            text: "first".into(),
        });
        assert!(key(&mut state, KeyCode::Up, ALT).is_empty());
        assert_eq!(state.pending_jump, Some(0));
        assert!(key(&mut state, KeyCode::Down, ALT).is_empty());
        assert!(state.follow_latest);
        for tabs in [false, true] {
            state.view.alt_arrow_tabs = tabs;
            state.open_palette();
            let Overlay::Palette(menu) = &state.overlay else {
                panic!("palette unavailable")
            };
            for (title, hint) in [
                (
                    "Previous prompt",
                    if tabs { "Super+Alt+[" } else { "Alt+↑" },
                ),
                ("Next prompt", if tabs { "Super+Alt+]" } else { "Alt+↓" }),
            ] {
                assert!(menu
                    .rows
                    .iter()
                    .any(|row| row.title == title && row.key == hint));
            }
            assert!(key(&mut state, KeyCode::Esc, NONE).is_empty());
            for (code, reverse) in [(KeyCode::Up, true), (KeyCode::Down, false)] {
                let cycle = |unread| {
                    vec![Effect::Tab {
                        session,
                        action: TabAction::Cycle { reverse, unread },
                    }]
                };
                assert_eq!(key(&mut state, code, ALT | SHIFT), cycle(true));
                if tabs {
                    assert_eq!(key(&mut state, code, ALT), cycle(false));
                }
            }
        }
        assert!(key(&mut state, KeyCode::Char('['), ALT | KeyModifiers::SUPER).is_empty());
        assert_eq!(state.pending_jump, Some(0));
        assert!(key(&mut state, KeyCode::Char('/'), NONE).is_empty());
        assert!(state.overlay.is_completion());
        assert!(key(&mut state, KeyCode::Down, ALT).is_empty());
        assert!(state.overlay.is_completion());
        assert_eq!(state.composer.text(), "/");
    }

    #[test]
    fn reassigned_keys_do_not_retarget_a_shell_tab_change_or_pending_turn() {
        let mut state = AppState::new(".");
        state.session_id = Some(Uuid::new_v4());
        state.view.alt_arrow_tabs = true;
        state.view.f11_leader = true;
        state.view.leader_pins = true;
        state.composer.set_text("my draft");
        let now = Instant::now();
        for kind in [KeyEventKind::Repeat, KeyEventKind::Release] {
            for (code, mods) in [
                (KeyCode::F(11), NONE),
                (KeyCode::Up, ALT),
                (KeyCode::Char('3'), ALT),
            ] {
                let mut event = KeyEvent::new(code, mods);
                event.kind = kind;
                assert!(state.handle_key(event, now).is_empty());
                assert!(state.leader_at.is_none());
            }
        }
        state.user_shell = UserShell::Editing;
        assert!(key(&mut state, KeyCode::F(11), NONE).is_empty());
        assert!(key(&mut state, KeyCode::Enter, NONE).is_empty());
        assert_eq!(state.user_shell, UserShell::Editing);
        state.user_shell = UserShell::Off;
        state.busy = true;
        assert!(key(&mut state, KeyCode::Up, ALT).is_empty());
        assert!(key(&mut state, KeyCode::F(11), NONE).is_empty());
        assert!(key(&mut state, KeyCode::Char('1'), NONE).is_empty());
        assert_eq!(state.composer.text(), "my draft");
    }
}
