//! A two- or three-row footer with no paths, drafts, tool names, arguments,
//! permission text or arbitrary notice content. The native cursor returns
//! to its first column after each draw, independent of the shell's row.
use super::history::{Protection, MAX_REPLY};
use crate::tui::{
    display::MiniFooter,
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

fn has_notice(state: &AppState) -> bool {
    matches!(
        state
            .transcript
            .iter()
            .rev()
            .find(|entry| !matches!(entry, TranscriptEntry::TurnSummary(_))),
        Some(TranscriptEntry::Notice {
            kind: NoticeKind::Warning | NoticeKind::Error,
            ..
        })
    )
}

fn session_key(state: &AppState) -> String {
    // Ctrl+L belongs to the primary terminal while this footer is visible.
    state
        .key_hint("session.list", "Ctrl+R")
        .split(" / ")
        .find(|key| !key.is_empty() && *key != "Ctrl+L")
        .unwrap_or("/sessions")
        .to_owned()
}
fn leader_guide(state: &AppState, room: usize) -> String {
    let live = state.leader_controls();
    let line = |compact: bool| {
        live.iter()
            .filter(|(_, label)| !compact || *label != "models")
            .map(|(key, label)| format!(" {key} {label}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let actions = line(false);
    if let Some(key) = state.idle_editor_suffix() {
        let extra = format!("  {key} editor when idle");
        // Keep the qualifier together with its key. A truncated notice
        // would suggest the editor was already available.
        for mut row in [actions.clone(), line(true)] {
            if row.len() + extra.len() <= room {
                row.push_str(&extra);
                return row;
            }
        }
    }
    actions
}

// Only the activity aggregate already authorized for this screen. Never
// inspect a shell ID, a command line or its output from native scrollback.
fn shell_status(state: &AppState, status: &str, room: usize) -> Option<String> {
    if state.mini_replay.is_none() || state.mini_quiet || state.directory_blurred {
        return None;
    }
    let (_, count) = state.running_shells()?;
    let plural = if count == 1 { "" } else { "s" };
    let active = format!("{status}  {count} shell{plural} active");
    (active.len() <= room).then_some(active)
}

// Keep navigation and status intact. Native scrollback can retain only
// a full aggregate and its local review command, never result details.
fn add_shell_results(state: &AppState, title: &mut String, room: usize) {
    if state.mini_replay.is_none() || state.mini_quiet {
        return;
    }
    let Some(count) = state.shell_results() else {
        return;
    };
    let plural = if count == 1 { "" } else { "s" };
    let hint = format!("   {count} shell result{plural}   /jobs");
    if title.len() + hint.len() <= room {
        title.push_str(&hint);
    }
}

// Native scrollback may retain this row. Only show a current count and a
// usable review shortcut, never an excerpt or a notice from the queue.
fn add_waiting(state: &AppState, title: &mut String, room: usize, settled: bool) {
    let count = state.waiting_count();
    if count == 0
        || state.mini_replay.is_none()
        || state.mini_quiet
        || state.directory_blurred
        || !state.overlay.is_none()
        || state.leader_pending()
        || state.quit_armed
        || state.goal_active()
        || state.pending_steer_id().is_some()
        || state.steer_hint().is_some()
        || (state.busy && state.turn_finished_seen)
        || (!state.busy && !settled)
    {
        return;
    }
    let Some(session) = state.session_id else {
        return;
    };
    let Some(key) = state.queue_review_hint(session) else {
        return;
    };
    // Starting a different turn does not automatically resume this queue.
    let status = if state.followups.running(session) {
        "queued"
    } else {
        "paused"
    };
    let label = format!("  {count} {status}");
    let used = title.chars().map(char_display_width).sum::<usize>() + label.len();
    if used <= room {
        title.push_str(&label);
        if used + 2 + key.chars().map(char_display_width).sum::<usize>() <= room {
            title.push_str("  ");
            title.push_str(&key);
        }
    }
}

fn compact_title(state: &AppState, status: &str, room: usize) -> String {
    if state.leader_pending() {
        return format!(" {}   ? guide   Esc cancel", state.leader_label());
    }
    let (label, short) = if state.mini_quiet {
        ("Mini quiet", "quiet")
    } else {
        ("Mini", "Mini")
    };
    let mode = state.mode.as_str();
    let full = format!(" {label} {mode} {status}");
    let narrow = format!("{short} {mode} {status}");
    let sessions = session_key(state);
    let controls = format!("  F12 chat  {sessions} sessions");
    if let Some(active) = shell_status(state, &full, room.saturating_sub(controls.len())) {
        return active + &controls;
    }
    for keys in [
        controls,
        format!(" F12 {sessions} sessions"),
        format!(" F12 {sessions}"),
    ] {
        for title in [&full, &narrow] {
            if title.len() + keys.len() <= room {
                return format!("{title}{keys}");
            }
        }
    }
    narrow
}

// Only the existing owner-checked meter can supply these labels. Append
// whole fields in order so a narrow window cannot change a number.
fn add_meter(title: &mut String, state: &AppState, room: usize) {
    let Some(meter) = state.meter() else { return };
    let mut tokens = state.token_label();
    if state.monochrome() {
        tokens = tokens.replace('≥', ">=");
    }
    let mut width = title.len();
    for label in [
        Some(format!("ctx {}", meter.context)),
        Some(format!("shown {tokens}")),
        meter.cache.map(|n| format!("cache {n}")),
        state.output_rate(),
    ]
    .into_iter()
    .flatten()
    {
        width += 3 + label.chars().map(char_display_width).sum::<usize>();
        if width > room {
            break;
        }
        title.push_str("   ");
        title.push_str(&label);
    }
}

const STEP_REVIEW: &str = " F12 to review this step's reply";

// Only the alternate screen may show an unsettled reply alongside its
// tools. The native footer has already passed Surface::eligible. F12 is
// reserved there and opens that private transcript, even during a turn.
fn step_reply(state: &AppState) -> bool {
    if state.mini_quiet
        || state.view.hide_tool_details
        || state.leader_pending()
        || state.quit_armed
        || !state.prompt_available()
        || state.directory_blurred
        || state.stream_assistant.is_some()
        || state.stream_reasoning.is_some()
        || state.tool_input.is_some()
        || state.retrying.is_some()
    {
        return false;
    }
    let Some(turn) = &state.mini_turn else {
        return false;
    };
    let Some(entries) = state.transcript.get(turn.first_entry..) else {
        return false;
    };
    let Some(TranscriptEntry::Tool(card)) = entries.last() else {
        return false;
    };
    let Some(id) = card.message_id else {
        return false;
    };
    if card.status != ToolStatus::Running
        || card.started_at.is_none()
        || !turn.current_step(state, id)
    {
        return false;
    }
    // A same-batch tool or thought can appear after the text. Never
    // search an earlier step, cross a prompt or inspect the tool payload.
    for row in entries
        .iter()
        .rev()
        .take(opencode_core::agent::MAX_TOOL_CALLS_PER_STEP + 2)
    {
        match row {
            TranscriptEntry::Tool(sibling) if sibling.message_id == Some(id) => {}
            TranscriptEntry::Reasoning { message_id, .. } if *message_id == id => {}
            TranscriptEntry::Assistant { message_id, text } if *message_id == id => {
                return text
                    .chars()
                    .take(512)
                    .any(|ch| !ch.is_whitespace() && char_display_width(ch) > 0);
            }
            _ => break,
        }
    }
    false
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
        let compact = state.view.mini_footer == MiniFooter::Compact;
        let workers = state.active_worker_count();
        let status = if state.cancelling {
            "Stopping"
        } else if let Some((_, label)) = state.tool_input.as_ref().filter(|_| state.busy) {
            if state.mini_quiet {
                "Working"
            } else {
                label.as_str()
            }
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
            } else if !state.mini_quiet && workers > 0 {
                "Worker active"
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
                _ if compact && has_notice(state) => "Notice",
                _ => "Ready",
            }
        };
        const EDIT: &str = " > Type to edit   / commands   F1 help   Ctrl+L clear";
        let room = usize::from(width.saturating_sub(2));
        let leader = state.leader_pending();
        // Leave room for the mode and navigation keys. A clipped count
        // can be mistaken for a different number of running workers.
        let counted = (workers > 0 && !leader && !state.mini_quiet)
            .then(|| {
                let plural = if workers == 1 { "" } else { "s" };
                if status == "Worker active" {
                    format!("Worker{plural} active ({workers})")
                } else {
                    format!("{status}  {workers} worker{plural}")
                }
            })
            .filter(|label| label.len() + 40 <= room);
        let status = counted.as_deref().unwrap_or(status);
        let controls;
        let action = if leader {
            controls = leader_guide(state, room);
            controls.as_str()
        } else if state.quit_armed {
            " Press Ctrl+C or Esc again to quit"
        } else if state.goal_active() {
            " Esc pauses   /goal for details"
        } else if state.pending_steer_id().is_some() {
            " Ctrl+S Review pending   Esc cancels"
        } else if state.busy {
            if compact {
                " Esc cancels  Type for a follow-up"
            } else {
                " Esc cancels   Type to edit a follow-up"
            }
        } else if compact && !settled {
            " Waiting for the final result"
        } else if let Some(hint) = state.steer_hint().filter(|_| settled) {
            hint
        } else if settled && state.goal_badge().is_some() {
            // This surface goes into the terminal's normal history. The
            // status, objective and pause reason belong in the private UI.
            " /goal for details   Type to edit"
        } else if compact {
            const FULL: &str = " Scrollback on   Type to edit   F1 help   Ctrl+L clear";
            if room >= FULL.len() {
                FULL
            } else {
                " Scrollback on  Type  Ctrl+L clear  F1"
            }
        } else if room >= EDIT.len() {
            EDIT
        } else {
            " > Type to edit  F1 help  Ctrl+L clear"
        };
        let (heading, keys) = if state.monochrome() {
            ("\x1b[1m", "\x1b[4m")
        } else {
            ("\x1b[38;2;255;176;102m", "\x1b[38;2;96;214;199m")
        };
        if compact {
            // A layout change can happen during a stream. Discard any
            // cached text and never ask for its protection in this layout.
            *self = Self::default();
            let mut title = compact_title(state, status, room);
            if settled {
                add_shell_results(state, &mut title, room);
            }
            add_waiting(state, &mut title, room, settled);
            return format!(
                "{heading}{}\x1b[0m\r\n{keys}{}\x1b[0m\r\x1b[1A",
                truncate_display(&title, room),
                truncate_display(action, room)
            );
        }
        // Keep the worker count, mode and complete F12 label ahead of
        // optional shell activity on narrow terminals.
        let with_shells = shell_status(state, status, room.saturating_sub(40));
        let status = with_shells.as_deref().unwrap_or(status);
        let review = !settled && room >= STEP_REVIEW.len() && step_reply(state);
        let transcript = if review { "" } else { "   F12 transcript" };
        let mut first = format!(
            " {}   {}   {}{transcript}",
            if state.mini_quiet {
                "Mini quiet"
            } else {
                "Mini"
            },
            state.mode.as_str(),
            status
        );
        if state.view.mini_footer == MiniFooter::Detailed {
            if first.len() > room {
                let mini = if state.mini_quiet {
                    "Mini quiet"
                } else {
                    "Mini"
                };
                first = format!(" {mini} {status}  F12 chat");
            } else {
                add_meter(&mut first, state, room);
            }
        }
        if settled {
            add_shell_results(state, &mut first, room);
        }
        add_waiting(state, &mut first, room, settled);
        let detail = if leader {
            format!(" {}   ? guide   Esc cancel", state.leader_label())
        } else if let Some(partial) = self.partial(state, protect) {
            format!(" | {}", tail(&partial, room.saturating_sub(3)))
        } else if review {
            STEP_REVIEW.to_owned()
        } else if state.busy {
            let mark = if state.view.animations {
                ["-", "\\", "|", "/"][(state.tick % 4) as usize]
            } else {
                ">"
            };
            format!(" {mark} Waiting for the current step")
        } else if !settled {
            " Waiting for the final result".to_owned()
        } else {
            let sessions = session_key(state);
            let (short, full) = if has_notice(state) {
                ("Notice available", "Notice available   F12 to review")
            } else {
                ("Scrollback on", "Scrollback on for the starting chat")
            };
            let detail = format!(" {full}   {sessions} sessions");
            if detail.len() <= room {
                detail
            } else {
                format!(" {short}   {sessions} sessions")
            }
        };
        format!(
            "{heading}{}\x1b[0m\r\n{}\r\n{keys}{}\x1b[0m\r\x1b[2A",
            truncate_display(&first, room),
            truncate_display(&detail, room),
            truncate_display(action, room)
        )
    }
}
