//! A short-context model can receive a 32 KiB tool result on its very
//! first follow-up. Fit that observation before spending another call.
//! Only the provider projection changes. History, tool inputs, receipts
//! and user-supplied instructions are never shortened here.

use super::{
    ceiling, header_tokens, measured_step, messages, tokens, units, Header, Input, RouteBudget,
};
use crate::{CompletionRequest, Message, MessagePart, ModelSpec, Role};

#[cfg(test)]
mod tests;

const MIN_EDGE: usize = 128;
const NOTICE: &str = "\n[Middle omitted for context. Request a smaller range.]\n";
const END_GUIDANCE: &str = "[End directory guidance]\n";

pub(in crate::agent) fn reserve_reply(
    request: &mut CompletionRequest,
    model: &ModelSpec,
    route: RouteBudget<'_>,
    history: &[Message],
    previous: Option<Header>,
) -> bool {
    let window = model.input_window();
    if !matches!(window, 1..=12_288)
        || route.adapter != "openai_compat"
        || request
            .messages
            .iter()
            .flat_map(|m| &m.parts)
            .any(protected)
    {
        return false;
    }
    let reserve = ceiling(model, request).min(window / 8).min(1024);
    if reserve < 2 {
        return false;
    }
    let target = u64::from(super::input_after_reserve(model, reserve));
    let header = header_tokens(request).saturating_add(route.schema);
    let whole = header.saturating_add(messages(&request.messages));
    // A real usage report includes the already-sent prefix, not this
    // step's new observations. Keep room using both bounds. Always check
    // the whole projection, since it is rebuilt from intact history.
    let measured = Input::since_step(request, history, route, header, previous, None);
    let recent = measured.as_ref().map_or(0, |input| {
        input
            .measured
            .saturating_add(input.estimated)
            .saturating_sub(target)
    });
    let excess = whole.saturating_sub(target);
    if excess == 0 && recent == 0 {
        return false;
    }
    let boundary = if measured.is_some() {
        measured_step(request, history).map_or(0, |(index, _)| index + 1)
    } else {
        0
    };
    let (old, new) = request.messages.split_at_mut(boundary);
    let prior = shorten(old, excess.saturating_sub(recent));
    let latest = shorten(new, recent.max(excess.saturating_sub(prior)));
    prior > 0 || latest > 0
}

fn protected(part: &MessagePart) -> bool {
    match part {
        MessagePart::Reasoning {
            signature: Some(_), ..
        }
        | MessagePart::ProviderReplay(_)
        | MessagePart::Image { .. }
        | MessagePart::Recording { .. }
        | MessagePart::Document { .. } => true,
        MessagePart::ToolResult {
            images,
            recordings,
            documents,
            ..
        } => !(images.is_empty() && recordings.is_empty() && documents.is_empty()),
        _ => false,
    }
}

fn shorten(rows: &mut [Message], need: u64) -> u64 {
    let mut saved = 0_u64;
    for row in rows.iter_mut().filter(|m| m.role == Role::Tool) {
        for part in &mut row.parts {
            if saved >= need {
                return saved;
            }
            let MessagePart::ToolResult {
                name,
                output,
                truncated,
                cancelled: false,
                ..
            } = part
            else {
                continue;
            };
            if !matches!(
                name.as_str(),
                "read"
                    | "list"
                    | "glob"
                    | "grep"
                    | "lsp"
                    | "webfetch"
                    | "websearch"
                    | "bash"
                    | "bash_wait"
                    | "bash_output"
            ) {
                continue;
            }
            let reduced = excerpt(output, need - saved, *truncated);
            if reduced > 0 {
                *truncated = true;
                saved = saved.saturating_add(reduced);
            }
        }
    }
    saved
}

fn edge(chars: impl Iterator<Item = char>, size: usize) -> usize {
    let (mut length, mut bytes) = (0, 0);
    for c in chars {
        length += c.len_utf16();
        if length > size {
            break;
        }
        bytes += c.len_utf8();
    }
    bytes
}

// Keep the runtime-issued paging line inside an already abbreviated
// response. Do not invent an output handle or interpret its target.
fn paging(text: &str) -> Option<&str> {
    text.lines().find(|line| {
        line.len() <= 180
            && line.starts_with("... [output truncated: ")
            && line
                .split_once("; read output://")
                .and_then(|(_, suffix)| suffix.strip_suffix(" with offset and limit for more] ..."))
                .is_some_and(|id| id.len() == 36 && uuid::Uuid::try_parse(id).is_ok())
    })
}

fn excerpt(output: &mut String, needed: u64, already_short: bool) -> u64 {
    let body = if output.starts_with("[Directory guidance ") {
        let Some((_, body)) = output.rsplit_once(END_GUIDANCE) else {
            return 0;
        };
        body
    } else {
        output.as_str()
    };
    let total = body.encode_utf16().count();
    let retain = if already_short { paging(body) } else { None };
    let mut marker = match retain {
        Some(line) => format!("{NOTICE}{line}\n"),
        None => NOTICE.to_owned(),
    };
    if total <= MIN_EDGE * 2 + marker.len() + 8 {
        return 0;
    }
    let omit = usize::try_from(needed.saturating_mul(4)).unwrap_or(usize::MAX);
    let limit = total.saturating_sub(omit.saturating_add(marker.len() + 4)) / 2;
    let side = limit.max(MIN_EDGE);
    let mut start = output.len() - body.len() + edge(body.chars(), side);
    let mut end = output.len() - edge(body.chars().rev(), side);
    if let Some(line) = retain {
        let Some(offset) = body.find(line) else {
            return 0;
        };
        let left = output.len() - body.len() + offset;
        let right = left + line.len();
        if right <= start || left >= end {
            marker.truncate(NOTICE.len());
        } else {
            start = start.min(left);
            end = end.max(right);
        }
    }
    let original = tokens(units(output));
    output.replace_range(start..end, &marker);
    original.saturating_sub(tokens(units(output)))
}
