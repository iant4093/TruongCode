//! A denial note travels only on the originating call's reply channel.
//! It is never part of a rule, approval, shared event or permission target.

use super::{PermissionDecision, PermissionEngine, Uuid};
use std::fmt;

/// One explicit instruction to the requesting assistant. Hosts check for
/// protected text before constructing the final reply. Never log the text.
#[derive(Clone, PartialEq, Eq)]
pub struct PermissionFeedback(String);

impl fmt::Debug for PermissionFeedback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PermissionFeedback").finish_non_exhaustive()
    }
}

impl PermissionFeedback {
    /// Byte limit before trimming. Never silently truncate an instruction.
    pub const MAX_BYTES: usize = 512;

    /// Accept a nonblank single line with no terminal or directional controls.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() > Self::MAX_BYTES || text.trim().is_empty() || text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' |
                '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' |
                '\u{e0000}'..='\u{e007f}')
        }) {
            return None;
        }
        Some(Self(text.trim().to_owned()))
    }

    /// Use only for validation, explicit review and the originating tool result.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl PermissionEngine {
    /// Only tool dispatch can carry a denial note back to the assistant.
    /// A local action has no receiving call and cannot collect feedback.
    pub fn can_deny_with_feedback(&self, request_id: Uuid, session_id: Uuid) -> bool {
        !self.is_cancelled()
            && self
                .state
                .lock_queue()
                .active
                .as_ref()
                .is_some_and(|active| {
                    active.for_tool
                        && !active.claimed
                        && active.request.id == request_id
                        && active.request.session_id == session_id
                        && active
                            .sender
                            .as_ref()
                            .is_some_and(|sender| !sender.is_closed())
                })
    }

    /// Decline one active tool request. A stale or mismatched recipient
    /// leaves the current prompt untouched. Automatic replies cannot add text.
    pub fn deny_with_feedback(
        &self,
        request_id: Uuid,
        session_id: Uuid,
        note: PermissionFeedback,
    ) -> bool {
        self.resolve(
            request_id,
            PermissionDecision::Deny,
            false,
            Some((session_id, note)),
        )
    }
}
