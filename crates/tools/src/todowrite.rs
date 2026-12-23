//! Todo list tool (owned by T1.B2).
//!
//! `todowrite` is internal: it has no permission action, never calls
//! `check_permission`, and is available in every agent mode. It publishes the
//! new list on the shared [`opencode_core::EventBus`] and mirrors it in
//! `ToolOutput.metadata["todos"]` so the runner can persist the latest list
//! across compaction.

use async_trait::async_trait;
use opencode_core::{
    AgentEvent, TodoItem, TodoStatus, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput,
};
use serde_json::{json, Value};

const DESCRIPTION: &str = "Create and update a todo list for the current session. The user sees it as your \
working plan.\n\nUse it proactively when a task has 3 or more distinct steps, or when the user gives several \
tasks or asks for a todo list. Skip it for a single simple task or a purely conversational request. When in \
doubt, use it.\n\n- Send the full list on every call; it replaces the previous one.\n- Mark items `in_progress` \
when you start them and `completed` as soon as they're actually done.\n- Only call it when the list changes.";

/// Create and replace the session todo list.
#[derive(Debug, Default, Clone, Copy)]
pub struct TodoWriteTool;

impl TodoWriteTool {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Tool for TodoWriteTool {
    fn name(&self) -> &str {
        "todowrite"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            DESCRIPTION,
            json!({
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "description": "The updated todo list. Send the full list on every call; it replaces the previous list.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "id": {
                                    "type": "string",
                                    "description": "Optional stable identifier. Omit to generate one. Preserve supplied IDs across updates."
                                },
                                "content": {
                                    "type": "string",
                                    "description": "Brief description of the task."
                                },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "completed", "cancelled"],
                                    "description": "Current status of the task."
                                }
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
        )
    }

    /// `todowrite` is internal and always allowed.
    fn permission_action(&self) -> Option<opencode_core::PermissionAction> {
        None
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let todos = opencode_core::agent::parse_todo_list(&args)?;

        let content = summarize(&todos);
        ctx.events.publish(AgentEvent::TodoListUpdated {
            session_id: ctx.session_id,
            todos: todos.clone(),
        });

        Ok(ToolOutput {
            content,
            diff: None,
            metadata: json!({ "todos": todos }),
            truncated: false,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        })
    }
}

/// Short human-readable confirmation of the new todo list.
fn summarize(todos: &[TodoItem]) -> String {
    if todos.is_empty() {
        return "Todos cleared".to_owned();
    }
    let count = |status: TodoStatus| todos.iter().filter(|todo| todo.status == status).count();
    let mut parts = vec![format!(
        "{}/{} completed",
        count(TodoStatus::Completed),
        todos.len()
    )];
    for (status, label) in [
        (TodoStatus::InProgress, "in progress"),
        (TodoStatus::Pending, "pending"),
        (TodoStatus::Cancelled, "cancelled"),
    ] {
        let number = count(status);
        if number > 0 {
            parts.push(format!("{number} {label}"));
        }
    }
    let mut text = format!("Todos updated: {}", parts.join(", "));
    let mut first = true;
    for item in todos
        .iter()
        .filter(|row| row.status == TodoStatus::InProgress)
    {
        let label = Value::String(item.content.clone()).to_string();
        if text.len() + label.len() > 2048 {
            text.push_str(" …");
            break;
        }
        text.push_str(if first { ". In progress: " } else { ", " });
        text.push_str(&label);
        first = false;
    }
    text
}
