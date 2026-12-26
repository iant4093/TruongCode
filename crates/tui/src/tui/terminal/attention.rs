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

/// A closed set of static OSC 9 payloads. Provider, repository and
/// user strings must never reach this terminal escape sequence.
/// A burst of events favors an actionable request over an outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(in crate::tui) enum Alert {
    Done,
    Failed,
    Input,
}

impl Alert {
    fn bytes(self) -> &'static [u8] {
        match self {
            Self::Done => b"\x1b]9;TruongCode session finished\x1b\\",
            Self::Failed => b"\x1b]9;TruongCode session failed\x1b\\",
            Self::Input => b"\x1b]9;TruongCode needs input\x1b\\",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::tui) struct Pulse {
    pub ring: bool,
    pub alert: Option<Alert>,
}

#[derive(Default)]
pub(in crate::tui) struct Screen {
    blurred: bool,
    watching: bool,
    results: bool,
    alerts: bool,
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
        signal: Pulse,
        results: bool,
        alerts: bool,
    ) -> io::Result<()> {
        self.results = results;
        self.alerts = alerts;
        if mode == Bell::Off && !self.watching && !results && !alerts {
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
        signal: Pulse,
    ) -> io::Result<()> {
        if self.failed {
            return Ok(());
        }
        if !available {
            self.handoff();
            return Ok(());
        }
        let watch = self.results || self.alerts || mode == Bell::Unfocused;
        if self.watching != watch {
            self.blurred = false;
            self.watching = watch;
        }
        let ring =
            signal.ring && (mode == Bell::Always || (mode == Bell::Unfocused && self.blurred));
        let alert = signal.alert.filter(|_| self.alerts && self.blurred);
        let result = reporting(out, active, watch).and_then(|()| {
            if let Some(value) = alert {
                out.write_all(value.bytes())?;
            }
            if ring {
                out.write_all(b"\x07")?;
            }
            if ring || alert.is_some() {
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

    fn pulse(ring: bool) -> Pulse {
        Pulse { ring, alert: None }
    }

    #[test]
    fn only_unfocused_interactive_terminals_get_static_alerts_separate_from_the_bell() {
        let active = AtomicBool::new(false);
        let mut screen = Screen::default();
        let mut out = vec![];
        let input = Pulse {
            ring: true,
            alert: Some(Alert::Input),
        };
        screen
            .write(&mut out, &active, true, Bell::Off, input)
            .unwrap();
        assert!(out.is_empty());
        screen.alerts = true;
        screen.input(&Event::FocusLost);
        screen
            .write(&mut out, &active, true, Bell::Off, input)
            .unwrap();
        let enabled = out.clone();
        assert!(!enabled.windows(4).any(|w| w == b"\x1b]9;"));
        screen.input(&Event::FocusLost);
        for alert in [Alert::Done, Alert::Failed, Alert::Input] {
            let size = out.len();
            screen
                .write(
                    &mut out,
                    &active,
                    true,
                    Bell::Off,
                    Pulse {
                        ring: true,
                        alert: Some(alert),
                    },
                )
                .unwrap();
            assert_eq!(&out[size..], alert.bytes());
        }
        let size = out.len();
        screen
            .write(&mut out, &active, true, Bell::Unfocused, input)
            .unwrap();
        assert_eq!(&out[size..], b"\x1b]9;TruongCode needs input\x1b\\\x07");
        let size = out.len();
        screen.input(&Event::Paste("private".into()));
        screen
            .write(&mut out, &active, true, Bell::Off, input)
            .unwrap();
        screen.input(&Event::FocusLost);
        screen.input(&Event::FocusGained);
        screen
            .write(&mut out, &active, true, Bell::Off, input)
            .unwrap();
        screen.input(&Event::FocusLost);
        screen
            .write(&mut out, &active, false, Bell::Always, input)
            .unwrap();
        screen
            .write(&mut out, &active, true, Bell::Off, input)
            .unwrap();
        assert_eq!(out.len(), size);
        screen.input(&Event::FocusLost);
        screen.alerts = false;
        screen.results = true;
        screen
            .write(&mut out, &active, true, Bell::Off, input)
            .unwrap();
        assert_eq!(out.len(), size);
        screen.results = false;
        screen
            .write(&mut out, &active, true, Bell::Off, input)
            .unwrap();
        assert!(!active.load(Ordering::Acquire));
    }

    #[test]
    fn focus_reporting_lifecycle_never_rings_from_focus_changes_or_handoffs() {
        let mut screen = Screen::default();
        let active = AtomicBool::new(false);
        let mut out = vec![];
        let watch = Bell::Unfocused;
        screen.input(&Event::FocusLost);
        screen
            .write(&mut out, &active, true, Bell::Off, pulse(true))
            .unwrap();
        assert!(out.is_empty() && !active.load(Ordering::Acquire));
        screen
            .write(&mut out, &active, true, watch, pulse(true))
            .unwrap();
        let enabled = out.clone();
        assert!(active.load(Ordering::Acquire) && !out.contains(&7));
        screen.input(&Event::FocusLost);
        screen
            .write(&mut out, &active, true, watch, pulse(false))
            .unwrap();
        assert_eq!(out, enabled);
        screen
            .write(&mut out, &active, true, watch, pulse(true))
            .unwrap();
        assert_eq!(&out[enabled.len()..], b"\x07");
        screen.input(&Event::FocusGained);
        screen
            .write(&mut out, &active, true, watch, pulse(true))
            .unwrap();
        screen.input(&Event::FocusLost);
        screen.input(&Event::Key(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE,
        )));
        screen
            .write(&mut out, &active, true, watch, pulse(true))
            .unwrap();
        assert_eq!(&out[enabled.len()..], b"\x07");
        screen.input(&Event::FocusLost);
        screen.handoff();
        reporting(&mut out, &active, false).unwrap();
        let after = out.clone();
        reporting(&mut out, &active, false).unwrap();
        assert_eq!(out, after);
        assert!(!active.load(Ordering::Acquire));
        screen
            .write(&mut out, &active, true, watch, pulse(true))
            .unwrap();
        assert_eq!(&out[after.len()..], enabled.as_slice());
        screen
            .write(&mut out, &active, true, Bell::Off, pulse(true))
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
                screen
                    .write(&mut out, &active, ok, mode, pulse(true))
                    .unwrap();
            }
        }
        assert!(out.is_empty());
        screen
            .write(&mut out, &active, true, Bell::Always, pulse(true))
            .unwrap();
        for _ in 0..60 {
            screen
                .write(&mut out, &active, true, Bell::Always, pulse(false))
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
            .write(&mut bounded, &active, true, Bell::Always, pulse(true))
            .is_err());
        let mut out = vec![];
        screen
            .write(&mut out, &active, true, Bell::Always, pulse(true))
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
            .write(&mut out, &active, true, Bell::Off, pulse(true))
            .unwrap();
        assert!(active.load(Ordering::Acquire));
        screen.input(&Event::FocusLost);
        assert!(screen.blurred());
        screen
            .write(&mut out, &active, true, Bell::Off, pulse(true))
            .unwrap();
        assert!(!out.contains(&7));
        screen.input(&Event::FocusGained);
        assert!(!screen.blurred());
        screen
            .write(&mut out, &active, true, Bell::Always, pulse(true))
            .unwrap();
        assert_eq!(out.last(), Some(&7));
        screen.input(&Event::FocusLost);
        screen.handoff();
        assert!(!screen.blurred());
        screen.results = false;
        screen
            .write(&mut out, &active, true, Bell::Off, pulse(false))
            .unwrap();
        assert!(!active.load(Ordering::Acquire));
    }
}
