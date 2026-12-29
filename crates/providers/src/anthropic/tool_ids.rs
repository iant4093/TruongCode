//! Scrub foreign tool IDs after signed history checks and row merging.

use super::{ProviderError, WireBlock, WireMessage};
use crate::tool_ids::{self, Id};

fn allowed(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_')
}

fn scrub(id: &str) -> Option<String> {
    (!id.chars().all(allowed)).then(|| {
        id.chars()
            .map(|c| if allowed(c) { c } else { '_' })
            .collect()
    })
}

pub(super) fn normalize(messages: &mut [WireMessage]) -> Result<(), ProviderError> {
    let ids = messages
        .iter_mut()
        .flat_map(|message| &mut message.content)
        .filter_map(|block| match block {
            WireBlock::ToolUse { id, .. } => Some(Id::Call(id)),
            WireBlock::ToolResult { tool_use_id, .. } => Some(Id::Result(tool_use_id)),
            _ => None,
        });
    tool_ids::normalize(ids, scrub, |base, suffix| format!("{base}_{suffix}"))
}
