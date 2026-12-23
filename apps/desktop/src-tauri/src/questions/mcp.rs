//! Route approved MCP tool forms to the main workbench. Unlike the model's
//! question tool this path never formats the submitted answers as output.

use std::sync::Arc;

use async_trait::async_trait;
use opencode_integrations::mcp::{McpForm, McpFormAnswer, McpFormHandler, McpFormOutcome};
use uuid::Uuid;

use super::{AnswerValue, QuestionBroker, QuestionOption, QuestionOutcome, QuestionPrompt};

pub(crate) struct DesktopMcpForms(pub Arc<QuestionBroker>);

pub(super) fn answers(values: &[AnswerValue]) -> Vec<McpFormAnswer> {
    values
        .iter()
        .map(|item| McpFormAnswer {
            selected: item.selected.clone(),
            custom: item.custom.clone(),
        })
        .collect()
}

#[async_trait]
impl McpFormHandler for DesktopMcpForms {
    async fn ask(&self, session_id: Uuid, call_id: &str, form: Arc<McpForm>) -> McpFormOutcome {
        let prompts = form
            .prompts
            .iter()
            .map(|prompt| QuestionPrompt {
                question: prompt.question.clone(),
                header: Some(prompt.header.clone()),
                options: prompt
                    .options
                    .iter()
                    .map(|item| QuestionOption {
                        label: item.label.clone(),
                        description: item.description.clone(),
                    })
                    .collect(),
                multiple: prompt.multiple,
                custom: prompt.custom,
            })
            .collect();
        let Ok(wait) = self
            .0
            .begin(session_id, call_id.to_owned(), prompts, Some(form))
        else {
            return McpFormOutcome::Unavailable;
        };
        // Dropping this future during cancellation, timeout or a server
        // disconnect also releases the broker's activity lease.
        let _guard = self.0.guard(wait.id());
        let (_, response) = wait.into_receiver();
        match response.await {
            Ok(QuestionOutcome::Answered(values)) => McpFormOutcome::Answered(answers(&values)),
            Ok(QuestionOutcome::Skipped) => McpFormOutcome::Skipped,
            Ok(QuestionOutcome::Cancelled) | Err(_) => McpFormOutcome::Cancelled,
        }
    }
}
