//! An oversized auxiliary request can be smaller than the session history
//! and still exceed a provider limit. Only a definitive input rejection
//! before streaming or billing may try a shorter view. No adapter retries
//! a rejected projection unchanged.

use super::summary_messages;
use crate::agent::{budget, view, InputLimit};
use crate::{Message, MessagePart, ProviderError, Role};

const LEVELS: [(u64, usize); 4] = [(85, 8192), (70, 4096), (50, 1024), (35, 256)];
const CLIPPED: &str = "\n[Tool output shortened for this summary.]\n";
pub(super) const NOTICE: &str =
    "The provider rejected the full summary request. Some older context or tool output was shortened. The original conversation is still saved.";

pub(super) const RESERVED: &str =
    "Some tool output was shortened to leave room for the summary. The original conversation is still saved.";

/// Match the budget estimator's four UTF-16 units per token. Work through
/// observations oldest first, keeping the beginning and tail of each. Never
/// crop the task, a tool argument, a signed part or a complete exchange.
fn trim_observations(rows: &mut [Message], excess: u64) -> bool {
    const MIN_SIDE: usize = 512;
    let mut needed = usize::try_from(excess)
        .unwrap_or(usize::MAX)
        .saturating_mul(4);
    let mut changed = false;
    for part in rows.iter_mut().flat_map(|row| &mut row.parts) {
        if needed == 0 {
            break;
        }
        let MessagePart::ToolResult {
            output, truncated, ..
        } = part
        else {
            continue;
        };
        let total = output.encode_utf16().count();
        if total <= MIN_SIDE * 2 + CLIPPED.len() + 4 {
            continue;
        }
        let side =
            (total.saturating_sub(needed.saturating_add(CLIPPED.len() + 4)) / 2).max(MIN_SIDE);
        let edge = |chars: &mut dyn Iterator<Item = char>| {
            let (mut units, mut bytes) = (0, 0);
            for c in chars {
                if units + c.len_utf16() > side {
                    break;
                }
                units += c.len_utf16();
                bytes += c.len_utf8();
            }
            bytes
        };
        let start = edge(&mut output.chars());
        let end = output.len() - edge(&mut output.chars().rev());
        output.replace_range(start..end, CLIPPED);
        *truncated = true;
        needed = needed.saturating_sub(total - 2 * side - CLIPPED.len() - 4);
        changed = true;
    }
    changed
}

/// Keep the real history as the source for every attempt. The normal path
/// allocates only the same single sanitized projection as before.
pub(super) struct Reductions<'a> {
    view: &'a [Message],
    level: usize,
    reserved: u64,
    original: u64,
    last: u64,
}

impl<'a> Reductions<'a> {
    pub(super) fn new(view: &'a [Message]) -> Self {
        Self {
            view,
            level: 0,
            reserved: 0,
            original: 0,
            last: 0,
        }
    }

    pub(super) fn reduced(&self) -> bool {
        self.level > 0
    }

    /// At most one local adjustment before the very first request. Preserve
    /// that projection as the starting point for any actual HTTP rejection.
    pub(super) fn reserve(&mut self, excess: u64) -> Option<Vec<Message>> {
        if excess == 0 || self.reserved != 0 || self.reduced() {
            return None;
        }
        let mut rows = summary_messages(self.view);
        if !trim_observations(&mut rows, excess) {
            return None;
        }
        self.reserved = excess;
        Some(rows)
    }

    pub(super) fn notice(&self) -> Option<&'static str> {
        if self.reduced() {
            Some(NOTICE)
        } else if self.reserved != 0 {
            Some(RESERVED)
        } else {
            None
        }
    }

    pub(super) fn next(&mut self, error: &ProviderError) -> Option<Vec<Message>> {
        if self.level >= LEVELS.len()
            || !matches!(
                error,
                ProviderError::Http {
                    retry_after: None,
                    ..
                }
            )
            || !matches!(
                InputLimit::from_error(error),
                Some(InputLimit::Context | InputLimit::Payload)
            )
        {
            return None;
        }
        // Work on the same text-only view, never on raw media or references.
        let mut rows = summary_messages(self.view);
        if self.reserved != 0 {
            trim_observations(&mut rows, self.reserved);
        }
        if self.level == 0 {
            self.original = budget::messages(&rows);
            self.last = self.original;
        }
        while let Some(&(percent, cap)) = LEVELS.get(self.level) {
            self.level += 1;
            let target = self.original.saturating_mul(percent) / 100;
            // Shrink only expendable output. Signed reasoning, replay,
            // arguments and user prompts cannot be sliced or rewritten.
            for part in rows.iter_mut().flat_map(|row| &mut row.parts) {
                if let MessagePart::ToolResult { output, .. } = part {
                    if output.len() > cap {
                        let half = (cap - CLIPPED.len()) / 2;
                        let begin = output.floor_char_boundary(half);
                        let end = output.ceil_char_boundary(output.len() - half);
                        output.replace_range(begin..end, CLIPPED);
                    }
                }
            }
            // Keep any checkpoint intact. Count whole exchanges after it,
            // including all the tool calls and results they own. Never drop
            // the newest exchange or cut between an assistant and its tools.
            let lead = rows
                .iter()
                .rposition(|row| row.role == Role::System || view::summary_row(row))
                .map_or(0, |i| i + 1);
            let mut remaining = budget::messages(&rows);
            let mut start = lead;
            let mut omitted = 0;
            for (index, row) in rows.iter().enumerate().skip(lead + 1) {
                if remaining <= target || row.role != Role::User {
                    continue;
                }
                remaining = remaining.saturating_sub(budget::messages(&rows[start..index]));
                start = index;
                omitted += 1;
            }
            if omitted > 0 {
                let mut note = Message::text(
                    rows[lead].session_id,
                    Role::User,
                    format!("[{omitted} older {} omitted from the summary request to fit the input limit.]", if omitted == 1 { "exchange" } else { "exchanges" }),
                    rows[lead].created_at,
                );
                note.id = rows[lead].id;
                let size = remaining.saturating_add(budget::messages(std::slice::from_ref(&note)));
                if size < self.last {
                    rows.splice(lead..start, [note]);
                    self.last = size;
                    return Some(rows);
                }
            }
            if omitted == 0 && remaining < self.last {
                self.last = remaining;
                return Some(rows);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn protects_the_system_and_single_latest_prompt_even_when_they_do_not_fit() {
        let id = Uuid::new_v4();
        let error = ProviderError::Http {
            status: 413,
            message: String::new(),
            retry_after: None,
        };
        let system = Message::text(id, Role::System, "trusted rules".repeat(50), 1);
        let latest = Message::text(id, Role::User, "important requirement".repeat(300), 3);
        let immutable = [system.clone(), latest.clone()];
        assert!(Reductions::new(&immutable).next(&error).is_none());
        let rows = [
            system.clone(),
            Message::text(id, Role::User, "old".repeat(500), 2),
            latest.clone(),
        ];
        let mut requests = Reductions::new(&rows);
        let reduced = requests.next(&error).unwrap();
        assert_eq!(reduced[0], system);
        assert_eq!(reduced[2], latest);
        assert!(
            matches!(&reduced[1].parts[0],MessagePart::Text{text} if text.contains("1 older exchange omitted"))
        );
        assert!(requests.next(&error).is_none());
    }
}
