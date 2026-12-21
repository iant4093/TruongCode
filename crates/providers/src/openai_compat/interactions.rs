//! Stateless Google Interactions on the direct Gemini route only.
//! <https://aistudio.google.com/docs/interactions-overview>
//! The ordinary Chat endpoint remains the default. A PDF requires a native
//! document step. Use full local history and no retained server-side session.

use super::{google, CompletionRequest, Message, MessagePart, ProviderError, Role, StreamChunk};
use opencode_core::{ProviderReplay, TokenUsage};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

mod replay;
mod request;
mod stream;
#[cfg(test)]
mod tests;

pub(super) use stream::Decoder;

pub(super) const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";
pub(super) const MAX_EVENT: usize = 4 * 1024 * 1024;
const MAX_STEP_COUNT: usize = 1024;
const PROVIDER: &str = "google_interactions";

pub(super) struct Scope {
    capabilities: google::Scope,
    key: [u8; 32],
    session: Option<Uuid>,
}

impl Scope {
    pub(super) fn new(provider: &str, key: &str, request: &CompletionRequest) -> Option<Self> {
        let capabilities = google::Scope::new(provider, google::ENDPOINT, &request.model_id, key)?;
        let session = request.messages.last().map(|message| message.session_id);
        Some(Self {
            capabilities,
            key: crate::replay_key(
                "TruongCode Google Interactions replay key v1",
                provider,
                ENDPOINT,
                &request.model_id,
                key,
            ),
            session,
        })
    }
}

fn invalid() -> ProviderError {
    ProviderError::Unsupported {
        message: "This history cannot be sent to Google Interactions. Check attachments and tool call pairs.".into(),
    }
}

fn malformed() -> ProviderError {
    ProviderError::Stream {
        message: "Malformed or incomplete Google Interactions stream. No tool calls were accepted."
            .into(),
    }
}

fn identifier(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
}

#[derive(Serialize)]
struct Call {
    id: String,
    name: String,
    arguments: Value,
}

impl Call {
    fn new(id: String, name: String, mut arguments: Value) -> Option<Self> {
        if !identifier(&id) || !identifier(&name) || !arguments.is_object() {
            return None;
        }
        arguments.sort_all_objects();
        Some(Self {
            id,
            name,
            arguments,
        })
    }

    fn step(&self) -> Value {
        json!({"type":"function_call", "id":self.id, "name":self.name, "arguments":self.arguments})
    }
}
