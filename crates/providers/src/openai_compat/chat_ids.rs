//! Chat Completions bounds historical tool IDs by character count.
//! Responses and gateways have their own wire contracts.

use super::{ProviderError, WireMessage};
use crate::tool_ids::{self, Id};

const MAX_CHARS: usize = 40;

fn shorten(id: &str) -> Option<String> {
    id.char_indices()
        .nth(MAX_CHARS)
        .map(|(end, _)| id[..end].to_owned())
}

fn disambiguate(prefix: &str, n: usize) -> String {
    let suffix = format!("_{n}");
    let mut id: String = prefix.chars().take(MAX_CHARS - suffix.len()).collect();
    id.push_str(&suffix);
    id
}

pub(super) fn normalize(messages: &mut [WireMessage]) -> Result<(), ProviderError> {
    let ids = messages.iter_mut().flat_map(|row| {
        row.tool_calls
            .iter_mut()
            .map(|call| Id::Call(&mut call.id))
            .chain(row.tool_call_id.iter_mut().map(Id::Result))
    });
    tool_ids::normalize(ids, shorten, disambiguate)
}
