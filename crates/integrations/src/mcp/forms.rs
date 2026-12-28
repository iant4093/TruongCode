//! Bounded form elicitation for a single ongoing MCP tool call. The handler
//! receives display data only. Server continuation state, routing keys and
//! the original arguments stay in the RPC layer.

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::McpTransport;

mod field;
pub(crate) use field::safe as safe_form_label;
use field::{checked, Field};

type Checked<T> = Result<T, &'static str>;

const UNSUPPORTED: &str = "Unsupported or unsafe MCP form. No answers sent.";
const INVALID: &str = "Check the highlighted fields and the sharing choice before submitting.";
const MAX_FIELDS: usize = 7;
const MAX_INPUTS: usize = 4;

/// Source provided by the host, separate from all server-specified text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpFormOrigin {
    /// Trusted local connection name.
    pub server: String,
    /// Original tool name bound at permission time.
    pub tool: String,
    /// Transport used for this invocation.
    pub transport: McpTransport,
}

/// One choice. The label always displays the value that will be sent.
pub struct McpFormOption {
    /// Wire value or an explicit local action.
    pub label: String,
    /// Optional explanatory text, never sent in a response.
    pub description: Option<String>,
}

/// One user-facing field. Hosts display the trusted origin separately.
pub struct McpFormPrompt {
    /// Plain text request, field name and constraints.
    pub question: String,
    /// Short tab title.
    pub header: String,
    /// Exact selectable labels.
    pub options: Vec<McpFormOption>,
    /// Accept a set of options.
    pub multiple: bool,
    /// Accept editable text for this field.
    pub custom: bool,
}

/// Untrusted answers are always validated against the original fields.
pub struct McpFormAnswer {
    /// Zero-based indices, checked for duplicates, range and cardinality.
    pub selected: Vec<usize>,
    /// A single typed input for a text or numeric field only.
    pub custom: Option<String>,
}

/// Result of showing the form. Dropping the wait must clear the pending UI.
pub enum McpFormOutcome {
    /// Reviewed answers, including the final sharing choice.
    Answered(Vec<McpFormAnswer>),
    /// The user explicitly declined.
    Skipped,
    /// The request was abandoned. Do not make another RPC.
    Cancelled,
    /// No active UI or capacity. Never answer on the user's behalf.
    Unavailable,
}

/// A host bound to its own tool handles, never to a shared connection.
#[async_trait]
pub trait McpFormHandler: Send + Sync {
    /// Interactive hosts can review elicitation. A headless observer opts
    /// out of both the advertised capability and any form continuation.
    fn accepts_forms(&self) -> bool {
        true
    }

    /// A tool result requested unadvertised elicitation. No form contents,
    /// routing keys or request state are exposed to an observing host.
    fn input_rejected(&self, _session_id: Uuid) {}

    /// Display for the exact tool owner. Drop removes the pending form.
    async fn ask(&self, session_id: Uuid, call_id: &str, form: Arc<McpForm>) -> McpFormOutcome;
}

// A rejected elicitation need not have a valid or supported schema. Look
// only at the method in the input request slots. Text, errors and arbitrary
// nested metadata must never be interpreted as a demand for input.
pub(super) fn requested_input(result: &Value) -> bool {
    if result["resultType"] != "input_required" {
        return false;
    }
    let requests = &result["inputRequests"];
    let asks = |item: &Value| item["method"] == "elicitation/create";
    asks(requests)
        || requests
            .as_object()
            .is_some_and(|map| map.values().any(asks))
        || requests
            .as_array()
            .is_some_and(|list| list.iter().any(asks))
}

/// One validated form. A form with no fields still needs an explicit
/// agreement. A form with data always ends with a separate sharing choice.
pub struct McpForm {
    /// Display outside the untrusted question body.
    pub origin: McpFormOrigin,
    /// Ordered prompts followed by a confirmation.
    pub prompts: Vec<McpFormPrompt>,
    fields: Vec<Field>,
}

fn only(map: &Map<String, Value>, keys: &[&str]) -> Checked<()> {
    if map.keys().any(|key| !keys.contains(&key.as_str())) {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

impl McpForm {
    /// Parse form-mode elicitation params. Unsupported requests fail closed.
    pub fn from_request(origin: McpFormOrigin, params: &Value) -> Checked<Self> {
        for name in [&origin.server, &origin.tool] {
            if name.is_empty()
                || name.len() > 64
                || name.trim() != name
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b))
            {
                return Err(UNSUPPORTED);
            }
        }
        only(
            params.as_object().ok_or(UNSUPPORTED)?,
            &["mode", "message", "requestedSchema", "_meta"],
        )?;
        if params.get("mode").is_some_and(|mode| mode != "form") {
            return Err(UNSUPPORTED);
        }
        let message = checked(&params["message"], 220)?;
        let schema = params["requestedSchema"].as_object().ok_or(UNSUPPORTED)?;
        only(
            schema,
            &[
                "type",
                "properties",
                "required",
                "additionalProperties",
                "$schema",
            ],
        )?;
        if schema.get("type").and_then(Value::as_str) != Some("object")
            || schema
                .get("additionalProperties")
                .is_some_and(|v| v != false)
        {
            return Err(UNSUPPORTED);
        }
        let props = schema
            .get("properties")
            .and_then(Value::as_object)
            .ok_or(UNSUPPORTED)?;
        if props.len() > MAX_FIELDS {
            return Err(UNSUPPORTED);
        }
        let mut required = Vec::new();
        if let Some(keys) = schema.get("required") {
            for key in keys.as_array().ok_or(UNSUPPORTED)? {
                let key = key.as_str().ok_or(UNSUPPORTED)?;
                if !props.contains_key(key) || required.contains(&key) {
                    return Err(UNSUPPORTED);
                }
                required.push(key);
            }
        }
        let mut prompts = Vec::new();
        let mut fields = Vec::new();
        for (name, spec) in props {
            let (field, prompt) =
                Field::parse(name, spec, required.contains(&name.as_str()), message)?;
            fields.push(field);
            prompts.push(prompt);
        }
        let question = if fields.is_empty() {
            format!("{message}\n\nSend your agreement to {}?", origin.server)
        } else {
            format!("Share the reviewed answers with {}? The server may include them in its reply. Never share secrets.",origin.server)
        };
        prompts.push(McpFormPrompt {
            question,
            header: "Send?".into(),
            multiple: false,
            custom: false,
            options: vec![
                McpFormOption {
                    label: "Decline".into(),
                    description: None,
                },
                McpFormOption {
                    label: format!("Send to {}", origin.server),
                    description: None,
                },
            ],
        });
        Ok(Self {
            origin,
            prompts,
            fields,
        })
    }

    /// Before removing a pending form, validate all answers and show the
    /// returned non-sensitive message to the user on failure.
    pub fn validate(&self, answers: &[McpFormAnswer]) -> Checked<()> {
        self.response(answers).map(drop)
    }

    fn response(&self, answers: &[McpFormAnswer]) -> Checked<Value> {
        let (decision, values) = answers.split_last().ok_or(INVALID)?;
        if values.len() != self.fields.len() || decision.custom.is_some() {
            return Err(INVALID);
        }
        match decision.selected.as_slice() {
            [0] => return Ok(json!({"action":"decline"})),
            [1] => {}
            _ => return Err(INVALID),
        }
        let mut content = Map::new();
        for (field, answer) in self.fields.iter().zip(values) {
            if let Some(value) = field.value(answer)? {
                content.insert(field.name.clone(), value);
            }
        }
        Ok(json!({"action":"accept","content":content}))
    }
}

/// One pending round. Do not log, persist, display or give the broker
/// server-defined routing keys or continuation state.
pub(super) struct Round {
    forms: Vec<(String, Arc<McpForm>)>,
    state: Option<String>,
}

pub(super) struct Reply {
    values: Map<String, Value>,
    state: Option<String>,
    pub declined: bool,
}

impl Reply {
    pub(super) fn attach(self, params: &mut Value) {
        params["inputResponses"] = Value::Object(self.values);
        if let Some(state) = self.state {
            params["requestState"] = Value::String(state);
        }
    }
}

impl Round {
    pub(super) fn parse(result: &Value, origin: McpFormOrigin) -> Checked<Self> {
        only(
            result.as_object().ok_or(UNSUPPORTED)?,
            &["resultType", "inputRequests", "requestState", "_meta"],
        )?;
        let requests = result["inputRequests"].as_object().ok_or(UNSUPPORTED)?;
        if result["resultType"] != "input_required" || !(1..=MAX_INPUTS).contains(&requests.len()) {
            return Err(UNSUPPORTED);
        }
        let state = result
            .get("requestState")
            .map(|v| {
                v.as_str()
                    .filter(|s| s.len() <= 16 * 1024)
                    .map(str::to_owned)
                    .ok_or(UNSUPPORTED)
            })
            .transpose()?;
        let mut forms = Vec::new();
        for (key, request) in requests {
            if key.is_empty()
                || key.len() > 128
                || key.chars().any(char::is_control)
                || request["method"] != "elicitation/create"
            {
                return Err(UNSUPPORTED);
            }
            only(
                request.as_object().ok_or(UNSUPPORTED)?,
                &["method", "params"],
            )?;
            let form = McpForm::from_request(origin.clone(), &request["params"])?;
            forms.push((key.clone(), Arc::new(form)));
        }
        Ok(Self { forms, state })
    }

    pub(super) async fn ask(
        self,
        handler: &dyn McpFormHandler,
        owner: Uuid,
        call: &str,
    ) -> Result<Reply, opencode_core::tool::ToolError> {
        use opencode_core::tool::ToolError;
        let mut values = Map::new();
        let mut declined = false;
        for (key, form) in self.forms {
            let response = match handler.ask(owner, call, form.clone()).await {
                McpFormOutcome::Answered(answers) => form
                    .response(&answers)
                    .map_err(|err| ToolError::Other(err.into()))?,
                McpFormOutcome::Skipped => json!({"action":"decline"}),
                McpFormOutcome::Cancelled => return Err(ToolError::Cancelled),
                McpFormOutcome::Unavailable => {
                    return Err(ToolError::Other(
                        "No interactive host is available for this MCP form.".into(),
                    ))
                }
            };
            declined |= response["action"] == "decline";
            values.insert(key, response);
        }
        Ok(Reply {
            values,
            state: self.state,
            declined,
        })
    }
}

#[cfg(test)]
mod tests;
