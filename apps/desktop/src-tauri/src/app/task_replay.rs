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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Audience {
    Desktop,
    Paired,
}

pub(super) fn visible(
    runtime: &Runtime,
    expected: &SessionRecord,
) -> Result<Option<PreparedDisplay>, String> {
    project(runtime, expected, Audience::Desktop)
}

pub(super) fn project(
    runtime: &Runtime,
    expected: &SessionRecord,
    audience: Audience,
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
    // The phone does not render local before/after previews. Don't look
    // them up or serialize original workspace text on its polling path.
    let with_changes = audience == Audience::Desktop && projection.session.parent_id.is_none();
    if with_changes {
        for change in runtime.saved_tool_changes(&projection.session, messages) {
            changes.entry(change.result_id).or_default().push(change);
        }
    }
    // An older database or an unreadable optional table still has a
    // perfectly usable transcript. Never propagate SQLite details here.
    let mut failures = runtime
        .repository
        .prompt_failures(&projection.session, messages)
        .unwrap_or_default();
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

    // A repeated call id or identical arguments must never select another
    // invocation. Capture the exact public position while the projection
    // is borrowed, before transferring its allocations into the response.
    let selected =
        last.and_then(|leader| {
            messages.iter().enumerate().rev().find_map(|(index, row)| {
                row.public_parts().position(|part| matches!(part,
                MessagePart::ToolCall { arguments, .. } if std::ptr::eq(leader, arguments)
            )).map(|part| (index, part))
            })
        });
    let marker = format!("\n\n{TODO_SECTION_HEADING}\n- [");
    let (session, rows) = projection.into_rows();
    let rendered = rows
        .enumerate()
        .map(|(index, (source, previews))| {
            let mut message = MessageDto::with_previews(source, previews);
            if let Some(failure) = failures.remove(&message.id) {
                message.display_failure(failure);
            }
            if with_changes && message.role == opencode_core::Role::Tool {
                message.display_changes(changes.remove(&message.id).unwrap_or_default());
            }
            for (part_index, part) in message.parts.iter_mut().enumerate() {
                // Release the large bodies before the paired JSON conversion.
                // The final projection still emits the same readable labels.
                if audience == Audience::Paired {
                    match part {
                        MessagePart::Image { data, .. }
                        | MessagePart::Document { data, .. }
                        | MessagePart::Recording { data, .. } => *data = String::new(),
                        MessagePart::ToolResult {
                            images,
                            documents,
                            recordings,
                            ..
                        } => {
                            images.clear();
                            documents.clear();
                            recordings.clear();
                        }
                        _ => {}
                    }
                }
                match part {
                    MessagePart::ToolCall {
                        name, arguments, ..
                    } if name == "todowrite" => {
                        *arguments = if selected == Some((index, part_index)) {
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
                        *output = String::new();
                        *images = Vec::new();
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
        session,
        messages: rendered,
    }))
}
