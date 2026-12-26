//! One terminal bell, with no payload. Focus reporting is requested only
//! for unfocused alerts or explicit unread result reporting. The outer terminal guard also owns teardown
//! during editor handoffs, suspension, errors and panic-hook restoration.
use std::{
    io::{self, IsTerminal, Write},
    sync::atomic::{AtomicBool, Ordering},
};

use crate::tui::display::Bell;
use crossterm::{
    event::{DisableFocusChange, EnableFocusChange, Event},
    execute,
};

static REPORTING: AtomicBool = AtomicBool::new(false);

fn reporting(out: &mut impl Write, active: &AtomicBool, enable: bool) -> io::Result<()> {
    if active.load(Ordering::Acquire) == enable {
        return Ok(());
    }
    if enable {
        // The terminal may already have processed the command when a flush
        // fails. Keep cleanup armed until a disable succeeds.
        active.store(true, Ordering::Release);
        execute!(out, EnableFocusChange)?;
    } else {
        execute!(out, DisableFocusChange)?;
        active.store(false, Ordering::Release);
    }
    Ok(())
}

pub(super) fn restore() {
    if REPORTING.load(Ordering::Acquire) && io::stdout().is_terminal() {
        let _ = reporting(&mut io::stdout(), &REPORTING, false);
    }
}

#[derive(Default)]
pub(in crate::tui) struct Screen {
    blurred: bool,
    watching: bool,
    results: bool,
    failed: bool,
}

impl Screen {
    pub(in crate::tui) fn input(&mut self, event: &Event) {
        if self.watching {
            match event {
                Event::FocusLost => self.blurred = true,
                Event::FocusGained | Event::Key(_) | Event::Paste(_) => self.blurred = false,
                _ => {}
            }
        }
    }

    pub(in crate::tui) fn handoff(&mut self) {
        self.watching = false;
        self.blurred = false;
    }

    pub(in crate::tui) fn blurred(&self) -> bool {
        self.watching && self.results && self.blurred
    }

    pub(in crate::tui) fn update(
        &mut self,
        mode: Bell,
        signal: bool,
        results: bool,
    ) -> io::Result<()> {
        self.results = results;
        if mode == Bell::Off && !self.watching && !results {
            return Ok(());
        }
        let available = interactive(
            io::stdin().is_terminal(),
            io::stdout().is_terminal(),
            super::inline::supported(),
            super::inline::active(),
        );
        if !available {
            restore();
        }
        self.write(&mut io::stdout(), &REPORTING, available, mode, signal)
    }

    fn write(
        &mut self,
        out: &mut impl Write,
        active: &AtomicBool,
        available: bool,
        mode: Bell,
        signal: bool,
    ) -> io::Result<()> {
        if self.failed {
            return Ok(());
        }
        if !available {
            self.handoff();
            return Ok(());
        }
        let watch = self.results || mode == Bell::Unfocused;
        if self.watching != watch {
            self.blurred = false;
            self.watching = watch;
        }
        let ring = signal && (mode == Bell::Always || (mode == Bell::Unfocused && self.blurred));
        let result = reporting(out, active, watch).and_then(|()| {
            if ring {
                out.write_all(b"\x07")?;
                out.flush()?;
            }
            Ok(())
        });
        if result.is_err() {
            self.failed = true;
            self.handoff();
            let _ = reporting(out, active, false);
        }
        result
    }
}

fn interactive(input: bool, output: bool, supported: bool, inline: bool) -> bool {
    input && output && supported && !inline
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    #[test]
    fn focus_reporting_lifecycle_never_rings_from_focus_changes_or_handoffs() {
        let mut screen = Screen::default();
        let active = AtomicBool::new(false);
        let mut out = vec![];
        let watch = Bell::Unfocused;
        screen.input(&Event::FocusLost);
        screen
            .write(&mut out, &active, true, Bell::Off, true)
            .unwrap();
        assert!(out.is_empty() && !active.load(Ordering::Acquire));
        screen.write(&mut out, &active, true, watch, true).unwrap();
        let enabled = out.clone();
        assert!(active.load(Ordering::Acquire) && !out.contains(&7));
        screen.input(&Event::FocusLost);
        screen.write(&mut out, &active, true, watch, false).unwrap();
        assert_eq!(out, enabled);
        screen.write(&mut out, &active, true, watch, true).unwrap();
        assert_eq!(&out[enabled.len()..], b"\x07");
        screen.input(&Event::FocusGained);
        screen.write(&mut out, &active, true, watch, true).unwrap();
        screen.input(&Event::FocusLost);
        screen.input(&Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )));
        screen.write(&mut out, &active, true, watch, true).unwrap();
        assert_eq!(&out[enabled.len()..], b"\x07");
        screen.input(&Event::FocusLost);
        screen.handoff();
        reporting(&mut out, &active, false).unwrap();
        let after = out.clone();
        reporting(&mut out, &active, false).unwrap();
        assert_eq!(out, after);
        assert!(!active.load(Ordering::Acquire));
        screen.write(&mut out, &active, true, watch, true).unwrap();
        assert_eq!(&out[after.len()..], enabled.as_slice());
        screen
            .write(&mut out, &active, true, Bell::Off, true)
            .unwrap();
        assert!(!active.load(Ordering::Acquire));
        assert_eq!(out.iter().filter(|&&b| b == 7).count(), 1);
        #[cfg(unix)]
        {
            assert_eq!(enabled, b"\x1b[?1004h");
            assert_eq!(after, b"\x1b[?1004h\x07\x1b[?1004l");
        }
    }

    #[test]
    fn only_opted_in_interactive_screens_write_one_bell_byte() {
        let active = AtomicBool::new(false);
        let mut screen = Screen::default();
        let mut out = vec![];
        for flags in 0u8..16 {
            let ok = interactive(
                flags & 1 != 0,
                flags & 2 != 0,
                flags & 4 != 0,
                flags & 8 != 0,
            );
            assert_eq!(ok, flags == 7);
            if ok {
                continue;
            }
            for mode in [Bell::Always, Bell::Unfocused, Bell::Off] {
                screen.write(&mut out, &active, ok, mode, true).unwrap();
            }
        }
        assert!(out.is_empty());
        screen
            .write(&mut out, &active, true, Bell::Always, true)
            .unwrap();
        for _ in 0..60 {
            screen
                .write(&mut out, &active, true, Bell::Always, false)
                .unwrap();
        }
        assert_eq!(out, b"\x07");
        assert!(!active.load(Ordering::Acquire));
    }

    #[test]
    fn broken_writer_disarms_the_screen_without_retrying_a_signal() {
        let active = AtomicBool::new(false);
        let mut screen = Screen::default();
        let mut bounded: &mut [u8] = &mut [];
        assert!(screen
            .write(&mut bounded, &active, true, Bell::Always, true)
            .is_err());
        let mut out = vec![];
        screen
            .write(&mut out, &active, true, Bell::Always, true)
            .unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn result_focus_does_not_enable_or_mute_the_bell() {
        let active = AtomicBool::new(false);
        let mut out = Vec::new();
        let mut screen = Screen {
            results: true,
            ..Screen::default()
        };
        screen
            .write(&mut out, &active, true, Bell::Off, true)
            .unwrap();
        assert!(active.load(Ordering::Acquire));
        screen.input(&Event::FocusLost);
        assert!(screen.blurred());
        screen
            .write(&mut out, &active, true, Bell::Off, true)
            .unwrap();
        assert!(!out.contains(&7));
        screen.input(&Event::FocusGained);
        assert!(!screen.blurred());
        screen
            .write(&mut out, &active, true, Bell::Always, true)
            .unwrap();
        assert_eq!(out.last(), Some(&7));
        screen.input(&Event::FocusLost);
        screen.handoff();
        assert!(!screen.blurred());
        screen.results = false;
        screen
            .write(&mut out, &active, true, Bell::Off, false)
            .unwrap();
        assert!(!active.load(Ordering::Acquire));
    }
}
