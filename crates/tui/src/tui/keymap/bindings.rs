//! A binding is one physical accelerator or one key after the leader.
//! There are no macros, arbitrary shell commands, or synthetic text events.
use super::Action;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mods};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stroke {
    pub(super) leader: bool,
    code: KeyCode,
    mods: Mods,
}

impl Stroke {
    pub(super) const PLAIN_ENTER: Self = Self {
        code: KeyCode::Enter,
        mods: Mods::NONE,
        leader: false,
    };

    pub(super) const MCP_SPACE: Self = Self {
        code: KeyCode::Char(' '),
        mods: Mods::NONE,
        leader: false,
    };

    pub(super) const ESCAPE: Self = Self {
        code: KeyCode::Esc,
        ..Self::PLAIN_ENTER
    };
    // Enhanced terminals may report a physical Ctrl+M. Never accept a
    // plain carriage return as a substitute, including in a key profile.
    pub(super) const MOVE_REVIEW: Self = Self {
        code: KeyCode::Char('m'),
        mods: Mods::CONTROL,
        leader: false,
    };
    const PALETTE: Self = Self {
        code: KeyCode::Char('p'),
        mods: Mods::CONTROL,
        leader: false,
    };

    // Only an open, unfiltered key browser can use these Ctrl+Alt
    // combinations. They may produce ordinary text on AltGr layouts.
    pub(super) fn browser_key(raw: &str) -> Option<Self> {
        if !raw.is_ascii() || raw.len() > 48 || raw.bytes().any(|b| b.is_ascii_control()) {
            return None;
        }
        let token = raw.trim().to_ascii_lowercase();
        let Some(rest) = token.strip_prefix("ctrl+alt+") else {
            return Self::parse(raw);
        };
        let (mods, key) = match rest.strip_prefix("shift+") {
            Some(key) => (Mods::CONTROL | Mods::ALT | Mods::SHIFT, key),
            None => (Mods::CONTROL | Mods::ALT, rest),
        };
        let code = match key {
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "pageup" => KeyCode::PageUp,
            "pagedown" => KeyCode::PageDown,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "[" => KeyCode::Char('['),
            "]" => KeyCode::Char(']'),
            "n" => KeyCode::Char('n'),
            "p" => KeyCode::Char('p'),
            "k" => KeyCode::Char('k'),
            _ => return None,
        };
        Some(Self {
            leader: false,
            code,
            mods,
        })
    }

    pub(super) fn popup_key(raw: &str) -> Option<Self> {
        if raw.eq_ignore_ascii_case("esc") || raw.eq_ignore_ascii_case("escape") {
            return Some(Self::ESCAPE);
        }
        if raw.eq_ignore_ascii_case("ctrl+p") {
            return Some(Self::PALETTE);
        }
        Self::plain_enter(raw).or_else(|| Self::parse(raw))
    }

    pub(super) fn plain_enter(raw: &str) -> Option<Self> {
        (raw.eq_ignore_ascii_case("enter") || raw.eq_ignore_ascii_case("return"))
            .then_some(Self::PLAIN_ENTER)
    }

    pub(super) fn pressed(key: KeyEvent, leader: bool) -> Self {
        let mut mods = key.modifiers;
        let code = match key.code {
            KeyCode::BackTab => {
                mods.insert(Mods::SHIFT);
                KeyCode::Tab
            }
            KeyCode::Char(c) => {
                if leader {
                    // The legacy shortcut table accepts both cases.
                    mods.remove(Mods::SHIFT);
                }
                KeyCode::Char(c.to_ascii_lowercase())
            }
            other => other,
        };
        Self { code, mods, leader }
    }

    pub(super) fn matches(self, pressed: Self) -> bool {
        self == pressed ||
        // Legacy Unix Ctrl+\ arrives as FS (0x1c), which Crossterm
        // reports as Ctrl+4. Enhanced terminals report the punctuation.
        cfg!(unix) && self.code == KeyCode::Char('\\') && self.mods == Mods::CONTROL
            && pressed == Self { code:KeyCode::Char('4'), ..self }
    }

    pub(super) fn parse(binding: &str) -> Option<Self> {
        if !binding.is_ascii()
            || binding.len() > 48
            || binding.bytes().any(|b| b.is_ascii_control())
        {
            return None;
        }
        let lower = binding.trim().to_ascii_lowercase();
        let chord = lower
            .strip_prefix("<leader>")
            .or_else(|| lower.strip_prefix("leader+"));
        let mut tokens = chord.unwrap_or(&lower).split('+').rev();
        let key = tokens.next()?;
        let mut mods = Mods::empty();
        for m in tokens {
            let flag = match m {
                "ctrl" => Mods::CONTROL,
                "alt" => Mods::ALT,
                "shift" => Mods::SHIFT,
                _ => return None,
            };
            if mods.contains(flag) {
                return None;
            }
            mods.insert(flag);
        }
        // Ctrl+Alt is also AltGr. Never capture a composed character.
        if mods.contains(Mods::CONTROL | Mods::ALT) {
            return None;
        }
        let code = match key {
            "tab" => KeyCode::Tab,
            "enter" | "return" => KeyCode::Enter,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "backspace" => KeyCode::Backspace,
            "delete" => KeyCode::Delete,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "pageup" => KeyCode::PageUp,
            "pagedown" => KeyCode::PageDown,
            "comma" => KeyCode::Char(','),
            _ if key.len() == 1 && key.as_bytes()[0].is_ascii_graphic() => {
                KeyCode::Char(key.as_bytes()[0] as char)
            }
            _ => {
                let n = key.strip_prefix('f')?.parse::<u8>().ok()?;
                // Keep Help and Mini's private screen. Shift+F9 is
                // reserved for restoring a stash in accepted_by below.
                if !(2..=11).contains(&n)
                    || n == 8 && !mods.is_empty()
                    || n == 9 && !matches!(mods, Mods::NONE | Mods::SHIFT)
                    || format!("f{n}") != key
                {
                    return None;
                }
                KeyCode::F(n)
            }
        };
        if chord.is_some() {
            if !mods.is_empty()
                || !matches!(
                    code,
                    KeyCode::Char(_)
                        | KeyCode::Tab
                        | KeyCode::Enter
                        | KeyCode::Left
                        | KeyCode::Right
                        | KeyCode::Up
                        | KeyCode::Down
                )
            {
                return None;
            }
        } else {
            match code {
                // A physical key can be valid in a loaded diff but never
                // in a prompt. Keep draft, filter, find, menu and base keys
                // out of the review keymap as well.
                KeyCode::Char('a' | 'g' | '/') if mods.is_empty() => return None,
                KeyCode::Char('a' | 'b' | 'd' | 'f' | 'm' | '?' | '/') if mods == Mods::SHIFT => {
                    return None
                }
                KeyCode::Char('b') if mods == Mods::CONTROL => {}
                KeyCode::Enter if !matches!(mods, Mods::SHIFT | Mods::CONTROL | Mods::ALT) => {
                    return None
                }
                // Interruption, flow control, paste, suspend and the command
                // menu must never turn into a configurable action.
                KeyCode::Char('j') if mods == Mods::CONTROL => {}
                KeyCode::Char('c' | 'p' | 'v' | 's' | 'q' | 'z' | 'b' | 'h' | 'i' | 'j' | 'm')
                    if mods.contains(Mods::CONTROL) =>
                {
                    return None
                }
                KeyCode::Char('z') if mods == Mods::ALT => return None,
                _ => {}
            }
        }
        Some(Self {
            leader: chord.is_some(),
            code,
            mods,
        })
    }

    // Labels are for display. Only round-trip exact, representable
    // physical strokes through the same parser used at startup.
    pub(super) fn token(self) -> Option<String> {
        if self == Self::PLAIN_ENTER {
            return Some("enter".into());
        }
        let mut token = self.label("").trim().to_ascii_lowercase();
        if token.ends_with(',') {
            token.pop();
            token.push_str("comma");
        }
        if self.leader {
            token.insert_str(0, "<leader>");
        }
        (Self::parse(&token)? == self).then_some(token)
    }

    // These tokens are legal only through the scoped popup parser. The
    // generic stroke parser still rejects Escape, Ctrl+P and plain Enter.
    pub(super) fn config_token(self) -> Option<String> {
        if self == Self::ESCAPE {
            return Some("escape".into());
        }
        if self == Self::MCP_SPACE {
            return Some("space".into());
        }
        if self == Self::MOVE_REVIEW {
            return Some("ctrl+m".into());
        }
        if self == Self::PALETTE {
            return Some("ctrl+p".into());
        }
        if self.mods.contains(Mods::CONTROL | Mods::ALT) {
            let token = self.label("").to_ascii_lowercase();
            return (Self::browser_key(&token)? == self).then_some(token);
        }
        self.token()
    }

    // The recorder shares these allowlists with validation. Keep ordinary
    // text, approval decisions and each picker's built-in operations reserved.
    pub(super) fn modal_keys(action: Action) -> Option<(&'static str, impl Iterator<Item = Self>)> {
        let (note, functions): (_, &[u8]) = match action {
            Action::AsideFullscreen => (
                "Only expands or restores the side question.",
                &[2, 3, 4, 5, 6, 7, 10],
            ),
            Action::AsideClose => (
                "Closes the side thread, discarding any unsaved answers.",
                &[2, 3, 4, 5, 6, 7, 10],
            ),
            Action::PermissionFullscreen => (
                "Only changes the permission prompt layout.",
                &[2, 3, 4, 5, 6, 7, 10],
            ),
            Action::McpToggle => (
                "Opens a connection review. Space is text inside a search.",
                &[2, 3, 4, 6, 7, 10],
            ),
            Action::ModelConnect => (
                "Only opens a provider review in the model picker.",
                &[2, 3, 4, 6, 7, 10],
            ),
            Action::StashDelete => (
                "Only in the memory stash. Delete stays available.",
                &[2, 3, 4, 6, 7],
            ),
            Action::ModelFavorite => (
                "Only adds or removes a favorite in the model picker.",
                &[2, 3, 4, 6, 7, 10],
            ),
            Action::SessionPin => (
                "Only pins or unpins the selected chat in Sessions.",
                &[4, 6, 7, 10],
            ),
            _ => return None,
        };
        let primary = if action == Action::McpToggle {
            Self::MCP_SPACE
        } else {
            Self {
                code: KeyCode::Char(match action {
                    Action::ModelConnect => 'a',
                    Action::StashDelete => 'd',
                    _ => 'f',
                }),
                mods: Mods::CONTROL,
                leader: false,
            }
        };
        // Closing an unsaved thread is opt-in. Never repurpose a text,
        // approval, or Ctrl+F gesture for that action.
        let keys = (action != Action::AsideClose)
            .then_some(primary)
            .into_iter()
            .chain(functions.iter().map(|&n| Self {
                code: KeyCode::F(n),
                mods: Mods::NONE,
                leader: false,
            }));
        Some((note, keys))
    }

    // Permit plain editing keys only within the editor. They must never
    // switch chats, move focus out of the prompt or become a prefix.
    pub(super) fn accepted_by(self, action: Action) -> bool {
        if let Some((_, mut keys)) = Self::modal_keys(action) {
            return keys.any(|key| key == self);
        }
        if self.mods.contains(Mods::CONTROL | Mods::ALT) {
            return action.scope() == super::Scope::KeyBrowser
                && !self.leader
                && self.config_token().is_some();
        }
        if action.scope() == super::Scope::KeyBrowser {
            return !self.leader
                && match self.code {
                    KeyCode::F(2..=7 | 10) => (self.mods - Mods::SHIFT).is_empty(),
                    KeyCode::Left
                    | KeyCode::Right
                    | KeyCode::Up
                    | KeyCode::Down
                    | KeyCode::PageUp
                    | KeyCode::PageDown
                    | KeyCode::Home
                    | KeyCode::End => self.mods == Mods::ALT,
                    KeyCode::Char('g') => self.mods == Mods::CONTROL,
                    _ => false,
                };
        }
        if action.scope() == super::Scope::Pip {
            // Never intercept submitted input, text, navigation or interruption.
            // Both shifted F4 variants are reserved for moving the player.
            return if self.leader {
                self.mods.is_empty() && matches!(self.code, KeyCode::Char('a'..='z'))
            } else {
                matches!(self.code, KeyCode::F(2..=7 | 10))
                    && (self.mods.is_empty()
                        || self.code != KeyCode::F(4)
                            && (self.mods == Mods::SHIFT
                                || self.mods == Mods::SHIFT | Mods::CONTROL))
            };
        }
        if action == Action::PromptEditor || action.copy_target().is_some() {
            // Opening an external editor or copying requires an intentional two-stroke
            // shortcut, never an ordinary editing, submit or function key.
            return self.leader
                && self.mods.is_empty()
                && matches!(self.code, KeyCode::Char('a'..='z'));
        }
        if matches!(
            action.scope(),
            super::Scope::Worktree | super::Scope::WorktreeName
        ) {
            return !self.leader
                && match (self.code, self.mods) {
                    (KeyCode::Char('a'), Mods::CONTROL) => action == Action::WorktreeNew,
                    (KeyCode::Char('m'), Mods::CONTROL) => action == Action::WorktreeMove,
                    (KeyCode::Char('d'), Mods::CONTROL) => action == Action::WorktreeDelete,
                    (KeyCode::Char('r'), Mods::CONTROL) | (KeyCode::F(5), Mods::NONE) => {
                        action == Action::WorktreeRefresh
                    }
                    (KeyCode::Tab, Mods::NONE) => action == Action::WorktreeGenerate,
                    (KeyCode::F(2..=4 | 6..=7 | 10), Mods::NONE) => true,
                    _ => false,
                };
        }
        if action.scope() == super::Scope::TerminalMenu {
            // Keep the menu's direct slots, mouse, n/x, F2, Escape and
            // F12 fixed. No binding can supply a shell confirmation.
            return !self.leader
                && self.mods.is_empty()
                && match self.code {
                    KeyCode::Up | KeyCode::Down | KeyCode::Char('j' | 'k') => {
                        matches!(action, Action::TerminalUp | Action::TerminalDown)
                    }
                    KeyCode::Enter => action == Action::TerminalSelect,
                    KeyCode::F(3..=7 | 10) => true,
                    _ => false,
                };
        }
        if matches!(action.scope(), super::Scope::Workers | super::Scope::Jobs) {
            // Keep paging, history, details, output copying, refresh, switching
            // lists and physical confirmation independent of user mappings.
            return !self.leader
                && match (self.code, self.mods) {
                    (KeyCode::Up | KeyCode::Down, Mods::NONE)
                    | (KeyCode::Char('j' | 'k'), Mods::ALT) => matches!(
                        action,
                        Action::WorkerUp | Action::WorkerDown | Action::JobUp | Action::JobDown
                    ),
                    (KeyCode::Enter, Mods::NONE) => {
                        matches!(action, Action::WorkerSelect | Action::JobSelect)
                    }
                    (KeyCode::Char('d'), Mods::CONTROL) => {
                        matches!(action, Action::WorkerStop | Action::JobStop)
                    }
                    (KeyCode::F(2..=4 | 6..=7 | 10), Mods::NONE) => true,
                    _ => false,
                };
        }
        if action == Action::PickerSubmit {
            // Keep editor text, pin/rename/archive, refresh, cycling, global
            // controls and list navigation independent of row selection.
            return !self.leader
                && match self.code {
                    KeyCode::F(6 | 7 | 10) => self.mods.is_empty(),
                    KeyCode::Enter => matches!(
                        self.mods,
                        Mods::NONE | Mods::SHIFT | Mods::ALT | Mods::CONTROL
                    ),
                    _ => false,
                };
        }
        if action.scope() == super::Scope::Picker {
            // No text, confirmation, cancellation, modifier chords used by
            // IMEs, pin toggles, or model and session operations.
            return !self.leader
                && match (self.code, self.mods) {
                    (KeyCode::Char('p'), Mods::CONTROL) => action == Action::PickerPrevious,
                    (KeyCode::Char('n'), Mods::CONTROL) => action == Action::PickerNext,
                    (KeyCode::Char('j' | 'k'), Mods::ALT) => true,
                    (
                        KeyCode::Up
                        | KeyCode::Down
                        | KeyCode::Home
                        | KeyCode::End
                        | KeyCode::PageUp
                        | KeyCode::PageDown,
                        Mods::NONE,
                    ) => true,
                    _ => false,
                };
        }
        if action.scope() == super::Scope::Autocomplete {
            if self.leader {
                return false;
            }
            return match (self.code, self.mods) {
                (KeyCode::Up, Mods::NONE) | (KeyCode::Char('p'), Mods::CONTROL) => {
                    action == Action::AutocompletePrevious
                }
                (KeyCode::Down, Mods::NONE) | (KeyCode::Char('n'), Mods::CONTROL) => {
                    action == Action::AutocompleteNext
                }
                (KeyCode::Enter, Mods::NONE) => action == Action::AutocompleteSelect,
                (KeyCode::Esc, Mods::NONE) => action == Action::AutocompleteHide,
                (KeyCode::Tab, Mods::NONE) => action == Action::AutocompleteComplete,
                (KeyCode::F(2..=7 | 10), Mods::NONE | Mods::SHIFT)
                | (KeyCode::Char('g' | 'k'), Mods::CONTROL)
                | (KeyCode::Char('j' | 'k'), Mods::ALT) => true,
                _ => false,
            };
        }
        if self == Self::ESCAPE || self == Self::PALETTE {
            return false;
        }
        if action.enter_steer() || self == Self::PLAIN_ENTER {
            return (action.enter_steer() || action == Action::FindNext)
                && self == Self::PLAIN_ENTER;
        }
        if action.scope() == super::Scope::Find {
            // Keep printable input, IME chords, page keys, Tab, Escape,
            // Shift+Enter, interruption and all queue controls untouched.
            return !self.leader
                && match self.code {
                    KeyCode::F(2..=7 | 10) => (self.mods - Mods::SHIFT).is_empty(),
                    KeyCode::Char('g') => self.mods - Mods::SHIFT == Mods::CONTROL,
                    _ => false,
                };
        }
        if action.scope() == super::Scope::Queue {
            // Preserve filter text, motion and the fixed review controls.
            // Ctrl+X and F11 are the two built-in prefix keys.
            return !self.leader
                && match self.code {
                    KeyCode::F(2..=7 | 10) => self.mods.is_empty(),
                    KeyCode::Char('b' | 'j' | 'x') if self.mods == Mods::CONTROL => false,
                    KeyCode::Char(c) => {
                        c.is_ascii_alphanumeric() && matches!(self.mods, Mods::CONTROL | Mods::ALT)
                    }
                    _ => false,
                };
        }
        // F8 queues text and F9 stashes it by default. Only an explicit
        // view preference may displace either. Ctrl+Q and the prompt
        // palette remain available for queueing and stashing.
        if matches!(self.code, KeyCode::F(8 | 9)) {
            if self.code == KeyCode::F(9) && !self.leader {
                if self.mods == Mods::SHIFT {
                    return action == Action::RestorePrompt;
                }
                if self.mods.is_empty() && action == Action::StashPrompt {
                    return true;
                }
            }
            return self.mods.is_empty()
                && !self.leader
                && matches!(
                    action,
                    Action::Animations
                        | Action::Diffs
                        | Action::FileContext
                        | Action::PasteSummary
                        | Action::TerminalTitle
                );
        }
        if action.review() {
            if self.leader {
                return false;
            }
            return match self.code {
                KeyCode::Enter
                | KeyCode::F(7)
                | KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::Tab => false,
                KeyCode::Char('j') => self.mods != Mods::CONTROL,
                KeyCode::PageUp | KeyCode::PageDown => self.mods != Mods::ALT,
                KeyCode::Left | KeyCode::Right => !self.mods.is_empty(),
                _ => true,
            };
        }
        if !self.leader && self.mods.is_empty() {
            match self.code {
                KeyCode::Up => return matches!(action, Action::HistoryPrevious | Action::MoveUp),
                KeyCode::Down => return matches!(action, Action::HistoryNext | Action::MoveDown),
                _ => {}
            }
        }
        if !self.leader
            && (matches!(self.code, KeyCode::Char(_)) && (self.mods - Mods::SHIFT).is_empty()
                || self.code == KeyCode::Char('b') && self.mods == Mods::CONTROL)
        {
            return false;
        }
        match self.code {
            // A queue shortcut can move text out of the composer. Require
            // a prefix for Enter and keep ordinary Tab for editing.
            KeyCode::Enter if self.leader => action == Action::QueuePrompt,
            KeyCode::Enter => action == Action::Newline,
            KeyCode::Tab if !self.leader && action == Action::QueuePrompt => false,
            KeyCode::Char('j') if self.mods == Mods::CONTROL => action == Action::Newline,
            KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
                if !self.leader && (self.mods - Mods::SHIFT).is_empty() =>
            {
                action.editor()
            }
            _ => true,
        }
    }

    // Only an unmodified matching arrow may do both jobs. Editor shortcuts
    // on any other key retain their normal priority over prompt history.
    pub(super) fn shares_arrow(self, left: Action, right: Action) -> bool {
        use Action::{HistoryNext, HistoryPrevious, MoveDown, MoveUp};
        !self.leader
            && self.mods.is_empty()
            && matches!(
                (self.code, left, right),
                (KeyCode::Up, MoveUp, HistoryPrevious)
                    | (KeyCode::Up, HistoryPrevious, MoveUp)
                    | (KeyCode::Down, MoveDown, HistoryNext)
                    | (KeyCode::Down, HistoryNext, MoveDown)
            )
    }

    // Direct popup navigation owns these keys, including modified forms.
    // BackTab is normalized to Shift+Tab by pressed().
    pub(super) fn completion_navigation(self) -> bool {
        !self.leader
            && matches!(
                self.code,
                KeyCode::Tab | KeyCode::Up | KeyCode::Down | KeyCode::PageDown | KeyCode::PageUp
            )
    }

    pub(super) fn reserved(self) -> bool {
        self.code == KeyCode::Char('l') && self.mods == Mods::CONTROL
            || self.leader && matches!(self.code, KeyCode::Char('?' | '@' | '/'))
    }

    pub(super) fn label(self, leader: &str) -> String {
        if self == Self::MCP_SPACE {
            return "Space".into();
        }
        let mut label = String::new();
        if self.leader {
            label.push_str(leader);
            label.push(' ');
        }
        for (flag, prefix) in [
            (Mods::CONTROL, "Ctrl+"),
            (Mods::ALT, "Alt+"),
            (Mods::SHIFT, "Shift+"),
        ] {
            if self.mods.contains(flag) {
                label.push_str(prefix);
            }
        }
        match self.code {
            KeyCode::Char(c) if !self.leader && self.mods.is_empty() => label.push(c),
            KeyCode::Char(c) => label.push(c.to_ascii_uppercase()),
            KeyCode::F(n) => label.push_str(&format!("F{n}")),
            other => label.push_str(&format!("{other:?}")),
        }
        label
    }
}
