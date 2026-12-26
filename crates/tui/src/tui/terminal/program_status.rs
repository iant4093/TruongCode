//! Opt-in OSC 7501 program status. The wire format accepts no strings
//! from a workspace or conversation. Terminal-local numbers live only
//! while their turns are active, including across foreground switches.
use crate::tui::tabs::{Identity, RunState};
use std::{
    io::{self, IsTerminal, Write},
    sync::atomic::{AtomicBool, Ordering},
};

static ARMED: AtomicBool = AtomicBool::new(false);

pub(super) fn restore() {
    if ARMED.load(Ordering::Acquire) && io::stdout().is_terminal() {
        let _ = clear(&mut io::stdout().lock(), &ARMED);
    }
}

fn clear(out: &mut impl Write, armed: &AtomicBool) -> io::Result<()> {
    if armed.load(Ordering::Acquire) {
        // Clearing the root also clears its child records.
        out.write_all(b"\x1b]7501;state=clear\x1b\\")?;
        out.flush()?;
        armed.store(false, Ordering::Release);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Record {
    owner: Identity,
    number: u64,
    state: RunState,
}

#[derive(Default)]
pub(in crate::tui) struct Screen {
    failed: bool,
    root: Option<RunState>,
    tabs: Vec<Record>,
    counter: u64,
}

fn summary(tabs: &[Record]) -> Option<RunState> {
    use RunState::*;
    tabs.iter()
        .map(|tab| tab.state)
        .reduce(|left, right| match (left, right) {
            (Running, next) | (next, Running) => next,
            (a, b) if a == b => a,
            _ => Input,
        })
}

fn emit(out: &mut impl Write, state: Option<RunState>, number: Option<u64>) -> io::Result<()> {
    let value = match state {
        None => "idle",
        Some(RunState::Running) => "working",
        Some(RunState::Permission) => "blocked:kind=permission",
        Some(RunState::Question) => "blocked:kind=question",
        Some(RunState::Input) => "blocked",
    };
    write!(out, "\x1b]7501;state={value}:app=truongcode")?;
    if let Some(number) = number {
        write!(out, ":id=t{number}")?;
    }
    out.write_all(b"\x1b\\")
}

impl Screen {
    pub(in crate::tui) fn update(
        &mut self,
        enabled: bool,
        active: impl FnOnce() -> Vec<(Identity, RunState)>,
    ) -> io::Result<()> {
        if self.failed || (!enabled && !ARMED.load(Ordering::Acquire)) {
            return Ok(());
        }
        if !io::stdout().is_terminal() {
            return Ok(());
        }
        let ready = enabled
            && io::stdin().is_terminal()
            && super::inline::supported()
            && !super::inline::active();
        let jobs = ready.then(active);
        self.write(&mut io::stdout().lock(), &ARMED, jobs.as_deref())
    }

    fn write(
        &mut self,
        out: &mut impl Write,
        armed: &AtomicBool,
        active: Option<&[(Identity, RunState)]>,
    ) -> io::Result<()> {
        if self.failed {
            return Ok(());
        }
        let result = self.sync(out, armed, active);
        if result.is_err() {
            self.failed = true;
            // A partial write can already have changed terminal state.
            // Leave cleanup armed for the outer guard if this also fails.
            let _ = clear(out, armed);
        }
        result
    }

    fn sync(
        &mut self,
        out: &mut impl Write,
        armed: &AtomicBool,
        active: Option<&[(Identity, RunState)]>,
    ) -> io::Result<()> {
        let Some(active) = active else {
            self.tabs.clear();
            return clear(out, armed);
        };
        // An editor or suspend handoff may have released all records.
        let initial = !armed.load(Ordering::Acquire);
        if initial {
            self.tabs.clear();
        }
        let mut next = Vec::with_capacity(active.len());
        for &(owner, state) in active {
            let number = if let Some(tab) = self.tabs.iter().find(|t| t.owner == owner) {
                tab.number
            } else {
                self.counter = self
                    .counter
                    .checked_add(1)
                    .ok_or_else(|| io::Error::other("Too many terminal activities"))?;
                self.counter
            };
            next.push(Record {
                owner,
                number,
                state,
            });
        }
        let summary = summary(&next);
        if !initial && next == self.tabs {
            return Ok(());
        }
        armed.store(true, Ordering::Release);
        for old in &self.tabs {
            if !next.iter().any(|tab| tab.number == old.number) {
                write!(out, "\x1b]7501;state=clear:id=t{}\x1b\\", old.number)?;
            }
        }
        if initial || summary != self.root {
            emit(out, summary, None)?;
        }
        for record in &next {
            if !self.tabs.contains(record) {
                emit(out, Some(record.state), Some(record.number))?;
            }
        }
        out.flush()?;
        self.root = summary;
        self.tabs = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
