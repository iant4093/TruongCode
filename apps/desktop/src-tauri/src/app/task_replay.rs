//! Project the last successful plan for the visible chat only. Full session
//! exports still use the original messages. No read mutates stored history.
use super::PreparedDisplay;
use crate::dto::{MessageDto, RecordingPreview};
use opencode_core::agent::{
    latest_todo_arguments, parse_todo_list, todo_text_is_safe, TODO_SECTION_HEADING,
};
use opencode_core::MessagePart;
use opencode_storage::repository::SessionRecord;
use opencode_tui::runtime::Runtime;
use serde_json::{json, Value};

pub(super) fn visible(
    runtime: &Runtime,
    expected: &SessionRecord,
) -> Result<Option<PreparedDisplay>, String> {
    if expected.workspace_path != runtime.workspace_key {
        return Ok(None);
    }
    let Some(projection) = runtime
        .repository
        .project_timeline(expected, RecordingPreview::new)
        .map_err(|_| "Could not load the chat history.".to_owned())?
    else {
        return Ok(None);
    };
    // The repository lock is released before consulting the task guard.
    let messages = projection.messages();
    // Only primary display responses receive these previews. Session
    // transfer and drafts always use the original, metadata-free rows.
    let mut changes = std::collections::HashMap::<_, Vec<_>>::new();
    for change in runtime.saved_tool_changes(&projection.session, messages) {
        changes.entry(change.result_id).or_default().push(change);
    }
    let last = latest_todo_arguments(messages, expected.id);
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
    let rendered = messages
        .iter()
        .enumerate()
        .map(|(index, source)| {
            let mut message = match projection.previews(index) {
                Some(previews) => MessageDto::with_previews(source, previews),
                None => MessageDto::history(source),
            };
            if projection.session.parent_id.is_none() && source.role == opencode_core::Role::Tool {
                message.display_changes(changes.remove(&source.id).unwrap_or_default());
            }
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
        .collect();
    Ok(Some(PreparedDisplay {
        session: projection.session,
        messages: rendered,
    }))
}
