//! Resolve historical IDs only on the prepared wire request. Both sides of
//! each pair use the same spelling, even if results arrived out of order.

use opencode_core::{CompletionRequest, Message, MessagePart, ProviderError, Role};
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

// A shorter ceiling than most native transports keeps switched conversations
// portable across chat adapters. The local catalog id includes a gateway's
// provider namespace and has not yet been translated to its remote wire id.
const PORTABLE_CHARS: usize = 40;

fn different_model(message: &Message, target: &str) -> bool {
    message.role == Role::Assistant
        && matches!(
            message.parts.last(),
            Some(MessagePart::StepMeta { model_id, .. })
                if !model_id.trim().is_empty() && model_id != target
        )
}

fn reserve_alias(original: &str, reserved: &mut HashSet<String>) -> Result<String, ProviderError> {
    use ring::digest::{Context, SHA256};
    use std::fmt::Write;
    let mut base = Context::new(&SHA256);
    base.update(original.as_bytes());
    for attempt in 0..=reserved.len() {
        let mut input = base.clone();
        if attempt > 0 {
            input.update(format!(":{attempt}").as_bytes());
        }
        let mut candidate = String::with_capacity(37);
        candidate.push_str("call_");
        for byte in &input.finish().as_ref()[..16] {
            write!(candidate, "{byte:02x}").map_err(|_| ambiguous())?;
        }
        if reserved.insert(candidate.clone()) {
            return Ok(candidate);
        }
    }
    Err(ambiguous())
}

/// Adapt only the outbound copy. Do not infer provenance from the spelling
/// of an ID. The same ID may be used again by the current model later.
pub(crate) fn across_models(request: &mut CompletionRequest) -> Result<(), ProviderError> {
    let mut reserved = None;
    let mut aliases = HashMap::new();
    for row in request
        .messages
        .iter()
        .filter(|row| different_model(row, &request.model_id))
    {
        for part in &row.parts {
            let MessagePart::ToolCall { call_id, .. } = part else {
                continue;
            };
            if call_id.chars().nth(PORTABLE_CHARS).is_none() || aliases.contains_key(call_id) {
                continue;
            }
            let occupied = reserved.get_or_insert_with(|| {
                request
                    .messages
                    .iter()
                    .flat_map(|m| &m.parts)
                    .filter_map(|p| match p {
                        MessagePart::ToolCall { call_id, .. }
                        | MessagePart::ToolResult { call_id, .. }
                            if call_id.len() == 37 && call_id.starts_with("call_") =>
                        {
                            Some(call_id.clone())
                        }
                        _ => None,
                    })
                    .collect::<HashSet<_>>()
            });
            aliases.insert(call_id.clone(), reserve_alias(call_id, occupied)?);
        }
    }
    if aliases.is_empty() {
        return Ok(());
    }

    let mut pending = HashMap::new();
    for row in &mut request.messages {
        let changed = different_model(row, &request.model_id);
        for part in &mut row.parts {
            let (call_id, is_call) = match part {
                MessagePart::ToolCall { call_id, .. } if row.role == Role::Assistant => {
                    (call_id, true)
                }
                MessagePart::ToolResult { call_id, .. } => (call_id, false),
                _ => continue,
            };
            let Some(alias) = aliases.get(call_id) else {
                continue;
            };
            let replace = if is_call {
                if pending.insert(call_id.clone(), changed).is_some() {
                    return Err(ambiguous());
                }
                changed
            } else {
                pending.remove(call_id).unwrap_or(false)
            };
            if replace {
                call_id.clone_from(alias);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn request(rows: Vec<Vec<MessagePart>>) -> CompletionRequest {
        CompletionRequest {
            model_id: "local".into(),
            system_prompt: String::new(),
            messages: rows
                .into_iter()
                .map(|parts| Message::new(Uuid::nil(), Role::Assistant, parts, 1))
                .collect(),
            tools: Vec::new(),
            max_tokens: 128,
            temperature: None,
            reasoning_effort: None,
            prompt_cache_breakpoints: Vec::new(),
        }
    }
    fn call(id: &str) -> MessagePart {
        MessagePart::tool_call(id, "list", json!({"argument":id}))
    }
    fn meta(id: &str) -> MessagePart {
        MessagePart::step_meta(id, 0, 0, 0, 0, 0.0)
    }

    #[test]
    fn a_pending_foreign_call_cannot_share_an_id_with_another_open_call() {
        let id = "x".repeat(41);
        let mut req = request(vec![
            vec![call(&id), meta("foreign")],
            vec![call(&id), meta("local")],
        ]);
        assert!(matches!(
            across_models(&mut req),
            Err(ProviderError::Unsupported { .. })
        ));
    }

    #[test]
    fn incomplete_foreign_calls_are_stable_without_changing_unknown_or_same_model_history() {
        let long = "🙂".repeat(41);
        let exact = "🙂".repeat(40);
        let mut req = request(vec![
            vec![call(&long), meta("other")],
            vec![call(&exact), meta("other")],
            vec![call(&"a".repeat(70)), meta("")],
            vec![call(&"b".repeat(64)), meta("local")],
        ]);
        let original = req.messages.clone();
        across_models(&mut req).unwrap();
        let MessagePart::ToolCall {
            call_id, arguments, ..
        } = &req.messages[0].parts[0]
        else {
            panic!()
        };
        assert!(call_id.starts_with("call_") && call_id.len() == 37 && call_id.is_ascii());
        assert_eq!(arguments["argument"], long);
        assert_eq!(original[1..], req.messages[1..]);
        let first = req.messages.clone();
        across_models(&mut req).unwrap();
        assert_eq!(first, req.messages);
    }
}
