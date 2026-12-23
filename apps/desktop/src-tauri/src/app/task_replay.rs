//! Project the last successful plan for the visible chat only. Full session
//! exports still use the original messages. No read mutates stored history.
use crate::dto::MessageDto;
use opencode_core::agent::{
    latest_todo_arguments, parse_todo_list, todo_text_is_safe, TODO_SECTION_HEADING,
};
use opencode_core::{Message, MessagePart};
use opencode_tui::runtime::Runtime;
use serde_json::{json, Value};
use uuid::Uuid;

pub(super) fn visible(
    runtime: &Runtime,
    session: Option<Uuid>,
    messages: &[Message],
) -> Vec<MessageDto> {
    let last = session.and_then(|id| latest_todo_arguments(messages, id));
    // Avoid credential-store reads entirely on chats without a matched plan.
    let mut safe = last.and_then(|args| {
        let mut rows = parse_todo_list(args).ok()?;
        if !rows.is_empty() {
            let load = runtime.task_guard();
            let check = load()?;
            if !todo_text_is_safe(&rows, &check) {
                return None;
            }
        }
        for (index, row) in rows.iter_mut().enumerate() {
            row.id = (index + 1).to_string();
        }
        Some(json!({"todos":rows}))
    });

    let marker = format!("\n\n{TODO_SECTION_HEADING}\n- [");
    messages
        .iter()
        .map(|source| {
            let mut message = MessageDto::history(source);
            // Compare identity to the original part, not its content or an ID
            // which a user can import more than once. public_parts skips private
            // provider replay items, just as MessageDto::history does.
            for (original, part) in source.public_parts().zip(&mut message.parts) {
                match part {
                    MessagePart::ToolCall {
                        name, arguments, ..
                    } if name == "todowrite" => {
                        let selected = matches!(original, MessagePart::ToolCall{arguments:row,..}
                        if last.is_some_and(|leader|std::ptr::eq(leader,row)));
                        *arguments = if selected {
                            safe.take().unwrap_or(Value::Null)
                        } else {
                            Value::Null
                        };
                    }
                    MessagePart::ToolResult {
                        name,
                        output,
                        images,
                        ..
                    } if name == "todowrite" => {
                        output.clear();
                        images.clear();
                    }
                    MessagePart::Compaction { summary, .. } => {
                        // Generated summaries repeat task labels and server IDs.
                        if let Some((body, _)) = summary.split_once(&marker) {
                            summary.truncate(body.len());
                        }
                    }
                    _ => {}
                }
            }
            message
        })
        .collect()
}
