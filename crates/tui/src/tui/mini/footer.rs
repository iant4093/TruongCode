//! A three-row footer with no paths, drafts, tool names, arguments,
//! permission text or arbitrary notice content. The native cursor returns
//! to its first column after each draw, independent of the shell's row.
use super::history::{Protection, MAX_REPLY};
use crate::tui::{
    markdown::{char_display_width, truncate_display},
    state::{AppState, NoticeKind, ToolStatus, TranscriptEntry},
};
use opencode_core::event::TurnStopReason;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Preview {
    stream: Option<(Uuid, usize)>,
    protection: Option<Protection>,
    last: Option<(Instant, usize, String)>,
}

fn tail(line: &str, limit: usize) -> &str {
    let mut width = 0;
    let mut start = line.len();
    for (offset, c) in line.char_indices().rev() {
        width += char_display_width(c);
        if width > limit {
            break;
        }
        start = offset;
    }
    &line[start..]
}

impl Preview {
    fn partial(
        &mut self,
        state: &AppState,
        protect: &impl Fn() -> Option<Protection>,
    ) -> Option<String> {
        let Some(message) = state
            .stream_assistant
            .filter(|_| !state.mini_quiet && state.busy && !state.cancelling)
        else {
            *self = Self::default();
            return None;
        };
        // Wait through the first server burst. A short reply can otherwise
        // appear once in the ephemeral status row and again above it on commit.
        // The host's busy ticks wake us even if no further text arrives.
        if state
            .stream_text_since
            .is_some_and(|at| at.elapsed() < Duration::from_millis(180))
        {
            return None;
        }
        let Some(TranscriptEntry::Assistant { message_id, text }) = state.transcript.last() else {
            return None;
        };
        if *message_id != message || text.len() > MAX_REPLY {
            return None;
        }
        let key = (message, state.transcript.len());
        if self.stream != Some(key) {
            self.stream = Some(key);
            self.last = None;
            // A notice, tool call or reasoning block may split one response.
            // Never preview only its tail: it could start mid-credential.
            // The final commit groups all parts before redaction.
            let fragmented = state.transcript.iter().rev().skip(1)
                .take_while(|entry| !matches!(entry,TranscriptEntry::User {..}))
                .enumerate().any(|(index,entry)| index>=512 ||
                    matches!(entry,TranscriptEntry::Assistant{message_id,..} if *message_id == message));
            self.protection = if fragmented { None } else { protect() };
        }
        let guard = self.protection.as_ref()?;
        if let Some((when, len, tail)) = &self.last {
            if *len == text.len() || when.elapsed() < Duration::from_millis(60) {
                return Some(tail.clone());
            }
        }
        let safe = guard.preview(text)?;
        let line = safe.lines().rev().find(|line| !line.trim().is_empty())?;
        // Keep the recent end of the partial line. Never crop the raw
        // source before checking the whole string for credentials.
        let tail = tail(line, 120).to_owned();
        self.last = Some((Instant::now(), text.len(), tail.clone()));
        Some(tail)
    }

    pub(super) fn draw(
        &mut self,
        state: &AppState,
        width: u16,
        settled: bool,
        protect: &impl Fn() -> Option<Protection>,
    ) -> String {
        let status = if state.cancelling {
            "Stopping"
        } else if state.goal_active() {
            if state.retrying.is_some() {
                "Goal retrying"
            } else {
                "Goal running"
            }
        } else if state.busy && state.retrying.is_some() {
            "Retrying"
        } else if state.busy {
            if state.stream_reasoning.is_some() {
                "Thinking"
            } else if matches!(state.transcript.last(),Some(TranscriptEntry::Tool(card)) if card.status==ToolStatus::Running)
            {
                "Running tool"
            } else {
                "Working"
            }
        } else if !settled {
            // TurnFinished can arrive before the host confirms the outcome.
            // The preview may already show the last line of a reply, but
            // nothing can be retained until the whole turn is settled.
            "Finishing"
        } else {
            match state.last_stop {
                Some(TurnStopReason::Cancelled) => "Cancelled",
                Some(TurnStopReason::Error) => "Error",
                Some(TurnStopReason::MaxSteps) => "Step limit",
                _ => "Ready",
            }
        };
        let first = format!(
            " {}   {}   {}   F12 transcript",
            if state.mini_quiet {
                "Mini quiet"
            } else {
                "Mini"
            },
            state.mode.as_str(),
            status
        );
        const EDIT: &str = " > Type to edit   / commands   F1 help   Ctrl+L clear";
        const SCROLLBACK: &str = " Scrollback on for the starting chat   Ctrl+R sessions";
        const NOTICE: &str = " Notice available   F12 to review   Ctrl+R sessions";
        let room = usize::from(width.saturating_sub(2));
        let leader = state.leader_pending();
        let action = if leader {
            " T tabs  M models  Q queue  E editor"
        } else if state.quit_armed {
            " Press Ctrl+C or Esc again to quit"
        } else if state.goal_active() {
            " Esc pauses   /goal for details"
        } else if state.busy {
            " Esc cancels   Type to edit a follow-up"
        } else if room >= EDIT.len() {
            EDIT
        } else {
            " > Type to edit  F1 help  Ctrl+L clear"
        };
        let detail = if leader {
            format!(" {}   ? guide   Esc cancel", state.view.leader_label())
        } else if let Some(partial) = self.partial(state, protect) {
            format!(" | {}", tail(&partial, room.saturating_sub(3)))
        } else if state.busy {
            let mark = if state.view.animations {
                ["-", "\\", "|", "/"][(state.tick % 4) as usize]
            } else {
                ">"
            };
            format!(" {mark} Waiting for the current step")
        } else if !settled {
            " Waiting for the final result".to_owned()
        } else if matches!(
            state
                .transcript
                .iter()
                .rev()
                .find(|entry| !matches!(entry, TranscriptEntry::TurnSummary(_))),
            Some(TranscriptEntry::Notice {
                kind: NoticeKind::Warning | NoticeKind::Error,
                ..
            })
        ) {
            if room >= NOTICE.len() {
                NOTICE.to_owned()
            } else {
                " Notice available   Ctrl+R sessions".to_owned()
            }
        } else if room >= SCROLLBACK.len() {
            SCROLLBACK.to_owned()
        } else {
            " Scrollback on   Ctrl+R sessions".to_owned()
        };
        let (heading, keys) = if state.monochrome() {
            ("\x1b[1m", "\x1b[4m")
        } else {
            ("\x1b[38;2;255;176;102m", "\x1b[38;2;96;214;199m")
        };
        format!(
            "{heading}{}\x1b[0m\r\n{}\r\n{keys}{}\x1b[0m\r\x1b[2A",
            truncate_display(&first, room),
            truncate_display(&detail, room),
            truncate_display(action, room)
        )
    }
}
