//! Interactive MCP requests share the question channel, never the model
//! question tool. Only an authenticated tool invocation can set the origin.

use std::sync::Arc;

use async_trait::async_trait;
use opencode_integrations::mcp::{McpForm, McpFormAnswer, McpFormHandler, McpFormOutcome};
use uuid::Uuid;

use super::{AnswerValue, QuestionBroker, QuestionOption, QuestionOutcome, QuestionPrompt};

struct Forms(Arc<QuestionBroker>);

impl QuestionBroker {
    pub(crate) fn form_handler(self: &Arc<Self>) -> Arc<dyn McpFormHandler> {
        Arc::new(Forms(Arc::clone(self)))
    }
}

pub(super) fn answers(values: &[AnswerValue]) -> Vec<McpFormAnswer> {
    values
        .iter()
        .map(|value| McpFormAnswer {
            selected: value.selected.clone(),
            custom: value.custom.clone(),
        })
        .collect()
}

#[async_trait]
impl McpFormHandler for Forms {
    async fn ask(&self, session_id: Uuid, call_id: &str, form: Arc<McpForm>) -> McpFormOutcome {
        let questions = form
            .prompts
            .iter()
            .map(|prompt| QuestionPrompt {
                header: Some(prompt.header.clone()),
                question: prompt.question.clone(),
                multiple: prompt.multiple,
                custom: prompt.custom,
                options: prompt
                    .options
                    .iter()
                    .map(|option| QuestionOption {
                        label: option.label.clone(),
                        description: option.description.clone(),
                    })
                    .collect(),
            })
            .collect();
        let Ok(wait) = self
            .0
            .register(session_id, call_id.to_owned(), questions, Some(form))
        else {
            return McpFormOutcome::Unavailable;
        };
        let (id, receiver) = wait.into_receiver();
        // Tool cancellation, server retirement and timeout all drop this
        // future. A pending request must never survive its live invocation.
        let _guard = self.0.guard(id);
        match receiver.await {
            Ok(QuestionOutcome::Answered(values)) => McpFormOutcome::Answered(answers(&values)),
            Ok(QuestionOutcome::Skipped) => McpFormOutcome::Skipped,
            Ok(QuestionOutcome::Cancelled) | Err(_) => McpFormOutcome::Cancelled,
        }
    }
}
