//! A single temporary stderr line while an interactive sign-in is pending.
//! No raw mode, hidden cursor, background task or detached timer.
use std::future::Future;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;

const LABEL: &str = "Waiting for sign-in";
const FRAMES: [&str; 3] = [".  ", ".. ", "..."];
const INTERVAL: Duration = Duration::from_millis(500);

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

#[derive(Default)]
struct Line {
    visible: bool,
    frame: usize,
}

impl Line {
    fn advance(&mut self) -> io::Result<()> {
        let mut out = io::stderr().lock();
        if self.visible {
            out.write_all(b"\r")?;
        }
        self.visible = true;
        write!(out, "{LABEL} {}", FRAMES[self.frame])?;
        self.frame = (self.frame + 1) % FRAMES.len();
        out.flush()
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        if self.visible {
            let mut out = io::stderr().lock();
            if fits() {
                let width = LABEL.len() + 1 + FRAMES[0].len();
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

pub(super) async fn during<F: Future>(
    work: F,
    printed: Option<Arc<Notify>>,
    interactive: bool,
    data: &Path,
) -> F::Output {
    if !interactive || !enabled(data) {
        return work.await;
    }
    tokio::pin!(work);
    if let Some(ready) = printed {
        tokio::select! {
            result = &mut work => return result,
            () = ready.notified() => {}
        }
    }
    let mut line = Line::default();
    loop {
        tokio::select! {
            biased;
            result = &mut work => return result,
            () = tokio::time::sleep(INTERVAL) => {
                if !fits() || line.advance().is_err() {
                    // Losing terminal geometry must not interrupt sign-in.
                    drop(line);
                    return work.await;
                }
            }
        }
    }
}
