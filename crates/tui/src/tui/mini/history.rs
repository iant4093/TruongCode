//! Irreversible terminal output. Start with a narrow allowlist of visible
//! entries, group text deltas by stable assistant identity, and inspect a
//! whole reply before any truncation, wrapping or display.
use opencode_core::{event::TurnStopReason, secret_redaction::Redactor};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};
use uuid::Uuid;

use crate::tui::{
    editor::ProtectedValues,
    state::{AppState, TranscriptEntry},
};

const MAX_SCAN: usize = 512;
const MAX_BATCH: usize = 96 * 1024;
const MAX_LINES: usize = 512;
const MAX_SEEN: usize = 16_384;
pub(super) const MAX_REPLY: usize = 32 * 1024;
const OMITTED: &str = "Reply kept private. Press F12 to review.";
const CLIPPED: &str = "Only recent replies shown. Press F12 for the transcript.\r\n";

pub(super) struct Protection {
    protected: ProtectedValues,
    redactor: Redactor,
}

impl From<ProtectedValues> for Protection {
    fn from(protected: ProtectedValues) -> Self {
        let redactor = protected.output_redactor();
        Self {
            protected,
            redactor,
        }
    }
}

impl Protection {
    fn clean(&self, raw: &str) -> Option<String> {
        if raw.len() > MAX_REPLY || self.protected.contains(raw) {
            return None;
        }
        // Do not turn OSC, bidi or DCS payloads into printable history by
        // merely stripping their introducer. A suspicious reply stays in
        // the private screen. Ordinary line endings and tabs are canonical.
        if raw.chars().any(|c|
            c.is_control() && !matches!(c,'\n'|'\r'|'\t')
            || matches!(c,'\u{061c}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{206f}' | '\u{feff}')
        ) {
            return None;
        }
        let normalized = raw
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\t', "    ");
        if self.protected.contains(&normalized) {
            return None;
        }
        Some(normalized)
    }

    pub(super) fn preview(&self, raw: &str) -> Option<String> {
        let text = self.clean(raw)?;
        // Hold incomplete encoded credentials across deltas. The final
        // five bytes also protect values below Redactor's six-byte minimum.
        let mut safe = self.redactor.streaming().push_str(&text);
        let mut end = safe.len().saturating_sub(5);
        while !safe.is_char_boundary(end) {
            end -= 1;
        }
        safe.truncate(end);
        Some(safe)
    }

    fn complete(&self, raw: &str) -> Option<String> {
        let text = self.clean(raw)?;
        Some(self.redactor.redact(&text))
    }
}

struct Reply<'a> {
    id: Uuid,
    prompt: bool,
    text: Option<Cow<'a, str>>,
    tools: usize,
    summary: Option<&'a super::summary::TurnSummary>,
}

impl Reply<'_> {
    fn display(&self, guard: Option<&Protection>, interrupted: bool, quiet: bool) -> String {
        let mut rendered = String::new();
        if self.prompt && !quiet {
            rendered.push_str("  > Prompt sent\r\n");
        }
        if self.tools != 0 {
            rendered.push_str(&format!("  Tools used  {}\r\n", self.tools));
        }
        if self.text.as_deref() == Some("") && self.tools != 0 {
            return rendered;
        }
        rendered.push_str("  Assistant\r\n");
        let text = if interrupted {
            None
        } else {
            self.text.as_deref().and_then(|text| guard?.complete(text))
        };
        for line in text.as_deref().unwrap_or(OMITTED).lines() {
            rendered.push_str("  ");
            rendered.push_str(line);
            rendered.push_str("\r\n");
        }
        rendered
    }
}

#[derive(Default)]
pub(super) struct History {
    epoch: Option<u64>,
    cursor: usize,
    seen: HashSet<Uuid>,
}

impl History {
    pub(super) fn reset_cursor(&mut self) {
        self.epoch = None;
        self.cursor = 0;
    }

    pub(super) fn full(&self) -> bool {
        self.seen.len() >= MAX_SEEN
    }

    /// The TUI's visible entries already reflect --replay-limit or
    /// --no-replay. Never re-open a session or ask for its hidden messages.
    /// Between loads this is strictly incremental, even for long histories.
    pub(super) fn append(
        &mut self,
        state: &AppState,
        end: usize,
        width: usize,
        protect: impl FnOnce() -> Option<Protection>,
    ) -> String {
        let epoch = state.transcript_epoch;
        let end = end.min(state.transcript.len());
        if self.epoch != Some(epoch) || self.cursor > end {
            self.cursor = 0;
            self.epoch = Some(epoch);
        }
        let start = self.cursor.max(end.saturating_sub(MAX_SCAN));
        let mut clipped = start != self.cursor;
        let mut hidden = if state.mini_quiet {
            super::quiet::hidden(state, start, end)
        } else {
            HashSet::new()
        };
        // Reassemble only chains verified against the runner's exact
        // completed answer. Redaction must see a secret split by a model's
        // output limit, even if the user opted to show tool activity.
        let mut groups = HashMap::new();
        for entry in &state.transcript[start..end] {
            let TranscriptEntry::TurnSummary(turn) = entry else {
                continue;
            };
            let Some(answer) = turn.answer else {
                continue;
            };
            if turn.fragments.is_empty() {
                continue;
            }
            if !turn.owns(state)
                || turn.first_entry < start
                || turn.fragments.iter().any(|id| self.seen.contains(id))
            {
                hidden.insert(answer);
            }
            for id in &turn.fragments {
                groups.insert(*id, answer);
            }
        }
        self.cursor = end;
        let mut pending = Vec::new();
        let mut indices = HashMap::new();
        let mut prompt = false;
        let mut boundary = clipped;
        for entry in &state.transcript[start..end] {
            let (id, text) = match entry {
                TranscriptEntry::Assistant { message_id, text } => {
                    (*message_id, Some(text.as_str()))
                }
                TranscriptEntry::Tool(card) => {
                    let Some(id) = card.message_id else { continue };
                    (id, None)
                }
                TranscriptEntry::User { .. } => {
                    prompt = true;
                    boundary = false;
                    continue;
                }
                TranscriptEntry::TurnSummary(summary) => {
                    // An owned completion record has no model-provided text.
                    // Keep its position to protect interrupted replies even
                    // when multiple jobs finish under an overlay.
                    prompt = false;
                    boundary = false;
                    if !self.seen.contains(&summary.id) {
                        pending.push(Reply {
                            id: summary.id,
                            prompt: false,
                            text: None,
                            tools: 0,
                            summary: Some(summary),
                        });
                    }
                    continue;
                }
                TranscriptEntry::Notice { .. }
                | TranscriptEntry::Reasoning { .. }
                | TranscriptEntry::Compaction { .. } => continue,
            };
            let id = groups.get(&id).copied().unwrap_or(id);
            if boundary {
                // The tail may begin in the middle of a credential. Skip
                // the entire first record, not just its first visible part.
                if !self.full() {
                    self.seen.insert(id);
                }
                boundary = false;
            }
            if self.seen.contains(&id) {
                prompt = false;
                continue;
            }
            let index = *indices.entry(id).or_insert_with(|| {
                let index = pending.len();
                pending.push(Reply {
                    id,
                    prompt: std::mem::take(&mut prompt),
                    text: Some(Cow::Borrowed("")),
                    tools: 0,
                    summary: None,
                });
                index
            });
            let reply = &mut pending[index];
            if let Some(delta) = text {
                if let Some(body) = reply.text.as_mut() {
                    if delta.len() > MAX_REPLY - body.len() {
                        reply.text = None;
                    } else if body.is_empty() {
                        *body = Cow::Borrowed(delta);
                    } else {
                        body.to_mut().push_str(delta);
                    }
                }
            } else {
                reply.tools += 1;
            }
        }
        for id in groups.keys() {
            if self.full() {
                break;
            }
            self.seen.insert(*id);
        }
        if pending.is_empty() {
            return String::new();
        }
        let guard = protect();
        let mut lines = 0;
        let mut bytes = 0;
        let mut output = Vec::new();
        let mut exhausted = false;
        let mut interrupted = matches!(
            state.last_stop,
            Some(TurnStopReason::Cancelled | TurnStopReason::Error)
        );
        for reply in pending.into_iter().rev() {
            if self.full() {
                clipped = true;
                break;
            }
            self.seen.insert(reply.id);
            // Remember even the clipped portion. A resize or a tab round
            // trip must not unexpectedly reveal older omitted messages.
            if exhausted || hidden.contains(&reply.id) {
                continue;
            }
            let mut rendered = if let Some(summary) = reply.summary {
                interrupted = matches!(
                    summary.reason,
                    TurnStopReason::Cancelled | TurnStopReason::Error
                );
                if !summary.visible(state) {
                    continue;
                }
                format!(
                    "  {}\r\n",
                    summary.line(width.saturating_sub(3), state.monochrome(), true)
                )
            } else {
                reply.display(guard.as_ref(), interrupted, state.mini_quiet)
            };
            if rendered.lines().count() > MAX_LINES {
                rendered = format!("  {OMITTED}\r\n");
            }
            let count = rendered.lines().count();
            if bytes + rendered.len() > MAX_BATCH || lines + count > MAX_LINES {
                exhausted = true;
                clipped = true;
                continue;
            }
            lines += count;
            bytes += rendered.len();
            output.push(rendered);
        }
        let mut result = if clipped {
            CLIPPED.to_owned()
        } else {
            String::new()
        };
        for chunk in output.into_iter().rev() {
            result.push_str(&chunk);
        }
        result
    }
}
