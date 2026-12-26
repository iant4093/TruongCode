//! A temporary stderr line owned by its caller. No raw mode, escape codes
//! or independent writers. Drop before any other terminal output.
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::time::Duration;

const FRAMES: [&str; 3] = [".  ", ".. ", "..."];
pub(super) const INTERVAL: Duration = Duration::from_millis(500);

fn fits() -> bool {
    crate::cli::wizard::screen::stderr_area().is_ok_and(|area| area.width >= 32 && area.height >= 3)
}

fn enabled(data: &Path) -> bool {
    let term = std::env::var("TERM").unwrap_or_default();
    let term = term.trim();
    !term.is_empty()
        && !term.eq_ignore_ascii_case("dumb")
        && !term.eq_ignore_ascii_case("unknown")
        && !["NO_COLOR", "REDUCE_MOTION", "REDUCED_MOTION"]
            .iter()
            .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
        && fits()
        && crate::tui::animations_enabled(data)
}

pub(super) struct Line {
    label: &'static str,
    visible: bool,
    frame: usize,
}

impl Line {
    pub(super) fn new(label: &'static str, data: &Path) -> Option<Self> {
        enabled(data).then_some(Self {
            label,
            visible: false,
            frame: 0,
        })
    }

    pub(super) fn for_run(data: &Path) -> Option<Self> {
        if !io::stdin().is_terminal()
            || !io::stdout().is_terminal()
            || !io::stderr().is_terminal()
            || ["CI", "GITHUB_ACTIONS"]
                .iter()
                .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
            || crate::tui::mini_defaults(data, false).1
        {
            return None;
        }
        Self::new("Waiting for response", data)
    }

    pub(super) fn visible(&self) -> bool {
        self.visible
    }

    pub(super) fn tick(&mut self) -> bool {
        fits() && self.advance().is_ok()
    }

    fn advance(&mut self) -> io::Result<()> {
        let mut out = io::stderr().lock();
        if self.visible {
            out.write_all(b"\r")?;
        }
        self.visible = true;
        write!(out, "{} {}", self.label, FRAMES[self.frame])?;
        self.frame = (self.frame + 1) % FRAMES.len();
        out.flush()
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if self.visible {
            let mut out = io::stderr().lock();
            if fits() {
                let width = self.label.len() + 1 + FRAMES[0].len();
                let _ = write!(out, "\r{:width$}\r", "");
            } else {
                // A resize may have wrapped the line. Leave it in place
                // instead of attempting to erase any other terminal row.
                let _ = writeln!(out);
            }
            let _ = out.flush();
        }
    }
}
