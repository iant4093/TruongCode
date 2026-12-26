//! A binding is one physical accelerator or one key after the leader.
//! There are no macros, arbitrary shell commands, or synthetic text events.
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers as Mods};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Stroke {
    pub(super) leader: bool,
    code: KeyCode,
    mods: Mods,
}

impl Stroke {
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
                // Always leave help, queue and Mini's private screen accessible.
                if !matches!(n, 2..=7 | 10 | 11) || format!("f{n}") != key {
                    return None;
                }
                KeyCode::F(n)
            }
        };
        if chord.is_some() {
            if !mods.is_empty() || !matches!(code, KeyCode::Char(_) | KeyCode::Tab) {
                return None;
            }
        } else {
            match code {
                KeyCode::Char(_)
                | KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Up
                | KeyCode::Down
                    if !(mods - Mods::SHIFT).intersects(Mods::CONTROL | Mods::ALT) =>
                {
                    return None
                }
                // Interruption, flow control, paste, suspend and the command
                // menu must never turn into a configurable action.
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

    pub(super) fn reserved(self) -> bool {
        self.code == KeyCode::Char('l') && self.mods == Mods::CONTROL
            || self.leader && matches!(self.code, KeyCode::Char('?' | '@' | '/'))
    }

    pub(super) fn label(self, leader: &str) -> String {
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
            KeyCode::Char(c) => label.push(c.to_ascii_uppercase()),
            KeyCode::F(n) => label.push_str(&format!("F{n}")),
            other => label.push_str(&format!("{other:?}")),
        }
        label
    }
}
