//! Shared normalization for the built-in task list. Inputs may omit item IDs.
//! Only successful paired calls can restore a plan for a new runner.
use super::{
    call::{CallArguments, ParsedCall},
    AgentRunner,
};
use crate::{Message, MessagePart, Role, TodoItem, ToolError};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, OnceLock},
};
use uuid::Uuid;

const MAX_TASKS: usize = 512;
const MAX_LABEL: usize = 1024;
const MAX_ID: usize = 256;
const MAX_TEXT: usize = 32 * 1024;
const MAX_IDS: usize = 16 * 1024;

fn invalid(reason: &str) -> ToolError {
    ToolError::InvalidArguments(format!("Invalid arguments: {reason}"))
}

fn line(raw: &str, limit: usize) -> bool {
    !raw.trim().is_empty()
        && raw.len() <= limit
        && !raw
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
}

/// Validate the model input and fill only omitted IDs. Reserve every supplied
/// ID first, so mixed input cannot shadow an implicit ID later in the list.
/// Automatic IDs depend only on position, never on task text or credentials.
pub fn parse_todo_list(arguments: &Value) -> Result<Vec<TodoItem>, ToolError> {
    let rows = arguments
        .get("todos")
        .ok_or_else(|| invalid("missing field `todos`"))?
        .as_array()
        .ok_or_else(|| invalid("todos must be a list"))?;
    if rows.len() > MAX_TASKS {
        return Err(invalid("too many todo items"));
    }
    let mut ids = HashSet::new();
    let mut total = 0;
    for row in rows {
        if let Some(id) = row.get("id") {
            let id = id
                .as_str()
                .filter(|v| line(v, MAX_ID))
                .ok_or_else(|| invalid("expected a short single-line todo id"))?;
            if !ids.insert(id.to_owned()) {
                return Err(ToolError::InvalidInput("duplicate todo id".to_owned()));
            }
        }
        let label = row
            .get("content")
            .and_then(Value::as_str)
            .filter(|c| line(c, MAX_LABEL))
            .ok_or_else(|| invalid("expected a short single-line todo description"))?;
        total += label.len();
        if total > MAX_TEXT {
            return Err(invalid("todo list is too long"));
        }
    }
    let mut next = 1;
    let mut id_bytes = 0;
    let mut todos = Vec::with_capacity(rows.len());
    for row in rows {
        let id = match row.get("id").and_then(Value::as_str) {
            Some(id) => id.to_owned(),
            None => loop {
                let candidate = format!("todo-{next}");
                next += 1;
                if ids.insert(candidate.clone()) {
                    break candidate;
                }
            },
        };
        // Re-parsing the normalized list must preserve the same budgets.
        // Count generated and supplied IDs exactly once, independently of labels.
        id_bytes += id.len();
        if id_bytes > MAX_IDS {
            return Err(invalid("todo IDs are too long"));
        }
        let status = row
            .get("status")
            .and_then(|v| serde::Deserialize::deserialize(v).ok())
            .ok_or_else(|| invalid("expected pending, in_progress, completed or cancelled"))?;
        let content = row
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("missing todo content"))?;
        todos.push(TodoItem {
            id,
            content: content.to_owned(),
            status,
        });
    }
    Ok(todos)
}

/// A host-side credential check for a single batch. The checking function,
/// including its access to secret values, never leaves the native process.
pub type TaskTextCheck = Box<dyn Fn(&str) -> bool + Send + Sync>;
type Checks = Box<dyn Fn() -> Option<TaskTextCheck> + Send + Sync>;

/// Verify both individual text and credentials split across adjacent rows.
/// Do not expose a partial plan if the complete plan cannot be displayed.
pub fn todo_text_is_safe(rows: &[TodoItem], check: &dyn Fn(&str) -> bool) -> bool {
    if rows.is_empty() {
        return true;
    }
    let mut labels = String::new();
    let mut ids = String::new();
    for row in rows {
        labels.push_str(&row.content);
        ids.push_str(&row.id);
    }
    check(&labels) && check(&ids) && check(&super::compaction::append_todo_section("", rows))
}

#[derive(Default, Clone)]
pub(super) struct TaskPolicy(Arc<OnceLock<Checks>>);

impl TaskPolicy {
    pub(super) fn guard(&self) -> Guard<'_> {
        Guard {
            policy: self,
            loaded: None,
        }
    }
}

pub(super) struct Guard<'a> {
    policy: &'a TaskPolicy,
    loaded: Option<Option<TaskTextCheck>>,
}

impl Guard<'_> {
    fn allowed(&mut self, text: &str) -> bool {
        let Some(load) = self.policy.0.get() else {
            return true;
        };
        self.loaded
            .get_or_insert_with(load)
            .as_ref()
            .is_some_and(|check| check(text))
    }

    pub(super) fn safe(&mut self, rows: &[TodoItem]) -> bool {
        if rows.is_empty() {
            return true;
        }
        let Some(load) = self.policy.0.get() else {
            return true;
        };
        self.loaded
            .get_or_insert_with(load)
            .as_ref()
            .is_some_and(|check| todo_text_is_safe(rows, check))
    }

    fn checked(&mut self, arguments: &Value) -> Result<Vec<TodoItem>, ToolError> {
        let rows = parse_todo_list(arguments)?;
        if !self.safe(&rows) {
            return Err(invalid("task list could not be safely displayed"));
        }
        Ok(rows)
    }

    // Some models put a JSON list inside a string or supply its only row
    // directly. Resolve that one layer for a live native call only. Stored
    // history must already contain the checked list and cannot opt in.
    fn checked_live(&mut self, arguments: &mut Value) -> Result<Vec<TodoItem>, ToolError> {
        if let Some(todos) = arguments.get_mut("todos") {
            match todos {
                // Allow escaped labels and IDs plus the keys of 512 rows.
                Value::String(text)
                    if text.len() <= 384 * 1024 && text.trim_start().starts_with('[') =>
                {
                    let rows = serde_json::from_str::<Vec<Value>>(text)
                        .map_err(|_| invalid("todos must be a list"))?;
                    *todos = Value::Array(rows);
                }
                Value::Object(_) => {
                    *todos = Value::Array(vec![todos.take()]);
                }
                _ => {}
            }
        }
        self.checked(arguments)
    }

    // For native hosts the same checked projection must reach the event bus,
    // replay history and the executable tool. Never persist unknown fields
    // or include model-provided data in an argument error.
    pub(super) fn check_call(&mut self, call: &mut ParsedCall) {
        if call.name != "todowrite" || self.policy.0.get().is_none() {
            return;
        }
        let CallArguments::Parsed(args) = &mut call.arguments else {
            return;
        };
        call.arguments = match self.checked_live(args) {
            Ok(rows) => CallArguments::Parsed(json!({"todos":rows})),
            Err(ToolError::InvalidInput(error) | ToolError::InvalidArguments(error)) => {
                CallArguments::Invalid {
                    error: error.trim_start_matches("Invalid arguments: ").to_owned(),
                }
            }
            Err(_) => CallArguments::Invalid {
                error: "invalid task list".to_owned(),
            },
        };
    }
}

// The store writes one assistant record, followed by one tool batch.
// In a parallel batch, result order is immaterial. An absent result, a
// duplicate ID or a failed write never replaces a successful earlier list.
/// Locate the arguments of the newest confirmed internal task replacement.
/// The caller must validate even an empty or malformed replacement and never
/// fall back to an older list when the replacement cannot be displayed.
pub fn latest_todo_arguments(history: &[Message], session: Uuid) -> Option<&Value> {
    for pair in history.windows(2).rev() {
        let (assistant, results) = (&pair[0], &pair[1]);
        if assistant.role != Role::Assistant
            || results.role != Role::Tool
            || assistant.session_id != session
            || results.session_id != session
        {
            continue;
        }
        if !assistant
            .parts
            .iter()
            .any(|p| matches!(p,MessagePart::ToolCall{name,..} if name=="todowrite"))
        {
            continue;
        }
        let mut successes = HashMap::new();
        for part in &results.parts {
            if let MessagePart::ToolResult {
                call_id,
                name,
                is_error,
                truncated,
                ..
            } = part
            {
                successes
                    .entry(call_id)
                    .and_modify(|s| *s = false)
                    .or_insert(name == "todowrite" && !is_error && !truncated);
            }
        }
        let mut seen = HashSet::new();
        for part in &assistant.parts {
            if let MessagePart::ToolCall { call_id, .. } = part {
                if !seen.insert(call_id) {
                    successes.remove(call_id);
                }
            }
        }
        for part in assistant.parts.iter().rev() {
            let MessagePart::ToolCall {
                call_id,
                name,
                arguments,
            } = part
            else {
                continue;
            };
            if name == "todowrite"
                && !call_id.trim().is_empty()
                && successes.get(call_id) == Some(&true)
            {
                return Some(arguments);
            }
        }
    }
    None
}

impl AgentRunner {
    /// Register a native task guard for this runner, its clones and workers.
    /// Resolve fresh credentials once per batch, and again when reloading or
    /// compacting. This only covers the internal todowrite tool.
    pub fn with_task_guard(
        self,
        load: impl Fn() -> Option<TaskTextCheck> + Send + Sync + 'static,
    ) -> Self {
        let _ = self.tasks.0.set(Box::new(load));
        self
    }

    pub(super) fn restore_tasks(&self, history: &mut [Message]) {
        if self.tasks.0.get().is_none() {
            return;
        }
        let mut guard = self.tasks.guard();
        let session = self.session_id();
        // Legacy/imported task arguments are untrusted. Recheck even an
        // earlier list before forwarding these messages to a summarizer.
        for message in history.iter_mut().filter(|m| m.session_id == session) {
            for part in &mut message.parts {
                match part {
                    MessagePart::ToolCall {
                        name, arguments, ..
                    } if name == "todowrite" => {
                        *arguments = guard
                            .checked(arguments)
                            .map(|rows| json!({"todos":rows}))
                            .unwrap_or(Value::Null);
                    }
                    MessagePart::ToolResult {
                        name,
                        output,
                        images,
                        ..
                    } if name == "todowrite" => {
                        // The built-in task tool never returns images.
                        images.clear();
                        if output.len() > 4096 || !guard.allowed(output) {
                            *output = "Task result withheld.".to_owned();
                        }
                    }
                    MessagePart::Compaction { summary, .. }
                        if summary.contains(super::TODO_SECTION_HEADING)
                            && !guard.allowed(summary) =>
                    {
                        // A previous summary may contain credentials since rotated.
                        *summary = "Task summary withheld.".to_owned();
                    }
                    _ => {}
                }
            }
        }
        let recovered =
            latest_todo_arguments(history, session).and_then(|args| parse_todo_list(args).ok());
        *self.todos.lock().unwrap_or_else(|e| e.into_inner()) = recovered;
    }
}
