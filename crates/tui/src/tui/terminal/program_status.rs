//! Opt-in OSC 7501 program status. The wire format accepts no strings
//! from a workspace or conversation. Terminal-local numbers live only
//! while their turns are active or unseen, including across foreground switches.
use crate::tui::tabs::{Identity, RunState, TerminalResult};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tui) enum State {
    Active(RunState),
    Unseen(TerminalResult),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Record {
    owner: Identity,
    number: u64,
    state: State,
}

#[derive(Default)]
pub(in crate::tui) struct Screen {
    failed: bool,
    root: Option<State>,
    tabs: Vec<Record>,
    counter: u64,
}

fn summary(tabs: &[Record]) -> Option<State> {
    use State::{Active, Unseen};
    use TerminalResult::{Done, Error};
    tabs.iter()
        .map(|tab| tab.state)
        .reduce(|left, right| match (left, right) {
            (Unseen(Done), other) | (other, Unseen(Done)) => other,
            (Unseen(Error), other) | (other, Unseen(Error)) => other,
            (Active(RunState::Running), other) | (other, Active(RunState::Running)) => other,
            (a, b) if a == b => a,
            _ => Active(RunState::Input),
        })
}

fn emit(out: &mut impl Write, state: Option<State>, number: Option<u64>) -> io::Result<()> {
    use State::{Active, Unseen};
    let value = match state {
        None => "idle",
        Some(Active(RunState::Running)) => "working",
        Some(Active(RunState::Permission)) => "blocked:kind=permission",
        Some(Active(RunState::Question)) => "blocked:kind=question",
        Some(Active(RunState::Input)) => "blocked",
        Some(Unseen(TerminalResult::Done)) => "done",
        Some(Unseen(TerminalResult::Error)) => "error",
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
        active: impl FnOnce() -> Vec<(Identity, State)>,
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
        active: Option<&[(Identity, State)]>,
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
        active: Option<&[(Identity, State)]>,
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
