//! Resolve historical IDs only on the prepared wire request. Both sides of
//! each pair use the same spelling, even if results arrived out of order.

use opencode_core::ProviderError;
use std::collections::{HashMap, HashSet};

pub(crate) enum Id<'a> {
    Call(&'a mut String),
    Result(&'a mut String),
}

enum State {
    Pending,
    Answered,
    Orphan,
}

fn ambiguous() -> ProviderError {
    ProviderError::Unsupported {
        message: "Ambiguous tool identifiers in conversation history.".into(),
    }
}

/// Resolve collisions in transcript order. The provider supplies its wire
/// spelling and a numbered alternative that retains its transport limits.
pub(crate) fn normalize<'a>(
    ids: impl Iterator<Item = Id<'a>>,
    rewrite: fn(&str) -> Option<String>,
    disambiguate: fn(&str, usize) -> String,
) -> Result<(), ProviderError> {
    let slots: Vec<_> = ids.collect();
    let mut original = HashMap::new();
    let mut foreign = Vec::new();
    for slot in &slots {
        let (Id::Call(id) | Id::Result(id)) = slot;
        if id.is_empty() {
            return Err(ambiguous());
        }
        // A window may start with an orphan result or end with a pending
        // call. Neither allows ID reuse until a complete exchange is known.
        let id = id.as_str();
        let state = match (slot, original.get(id)) {
            (Id::Call(_), None | Some(State::Answered)) => State::Pending,
            (Id::Result(_), Some(State::Pending)) => State::Answered,
            (Id::Result(_), None) => State::Orphan,
            _ => return Err(ambiguous()),
        };
        if original.insert(id, state).is_none() {
            if let Some(base) = rewrite(id) {
                foreign.push((id, base));
            }
        }
    }
    if foreign.is_empty() {
        return Ok(());
    }

    // Reserve every original first. Advance a single suffix across groups so
    // heavily colliding prefixes cannot repeatedly scan the same candidates.
    let mut aliases = HashMap::new();
    let mut generated = HashSet::new();
    let mut suffix = 0usize;
    for (id, base) in foreign {
        let mut wire = base.clone();
        while original.contains_key(wire.as_str()) || !generated.insert(wire.clone()) {
            suffix += 1;
            if suffix > slots.len().saturating_mul(2) {
                return Err(ambiguous());
            }
            wire = disambiguate(&base, suffix);
        }
        aliases.insert(id.to_owned(), wire);
    }
    for slot in slots {
        let (Id::Call(id) | Id::Result(id)) = slot;
        if let Some(wire) = aliases.get(id) {
            id.clone_from(wire);
        }
    }
    Ok(())
}
