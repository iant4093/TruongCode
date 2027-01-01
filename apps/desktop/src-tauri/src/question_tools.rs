//! T43 — the `question` agent tool (desktop-only).
//!
//! The model calls `question` with 1–8 structured questions (options, optional
//! header/description, single or multi select, optional custom "Other…"
//! answer). The tool validates the arguments, creates a pending question on
//! the shared [`QuestionBroker`], emits `question-asked` to the main webview
//! and **waits** for the user's answer. When the user submits, skips, cancels
//! the turn or the app shuts down, the waiting future resolves:
//!
//! * **answered** → [`ToolOutput`] text in OpenCode's model-facing shape
//!   (`User has answered your questions: "…"="…". You can now continue with
//!   the user's answers in mind.`) plus structured `metadata.answers`;
//! * **skipped** → a normal (non-error) tool result saying the user declined
//!   and the model should continue with its best judgment;
//! * **cancelled** → [`ToolError::Cancelled`], which the runner turns into its
//!   standard cancelled-tool outcome and the turn ends `Cancelled`.
//!
//! There is no timeout: the turn waits until one of those happens. The drop
//! guard in [`crate::questions::QuestionWait`] removes the pending entry even
//! when the runner drops the tool future on cancellation.
//!
//! Permissions: OpenCode gates `question` behind its `question` permission
//! action. TruongCode has no such contract action and does not add one — the
//! question form *is* the user interaction, so the tool performs no
//! [`ToolContext::check_permission`] call (`permission_action()` is `None`,
//! like `todowrite`) and asks directly. It is a read-only tool (asking has no
//! side effects), so it is offered in Build, Plan and Explore modes and never
//! takes the mutation lock while it waits.
//!
//! Registration is desktop-only: the app's internal `build_runtime` appends
//! this tool when a [`QuestionBroker`] is attached (always true for
//! [`crate::AppRuntime`]); the CLI/TUI `Runtime::build` never registers it.

use std::sync::Arc;

use async_trait::async_trait;
use opencode_core::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::questions::{
    AnswerValue, QuestionBroker, QuestionOutcome, QuestionPrompt, MAX_HEADER_CHARS, MAX_OPTIONS,
    MAX_OPTION_DESCRIPTION_CHARS, MAX_OPTION_LABEL_CHARS, MAX_QUESTIONS, MAX_QUESTION_CHARS,
};

/// Stable tool name used in tool-call JSON and model instructions.
pub const QUESTION_TOOL_NAME: &str = "question";

/// Model-facing tool description (adapted from OpenCode's `question` tool).
pub const QUESTION_TOOL_DESCRIPTION: &str = r#"Use this tool when you need to ask the user questions during execution. This allows you to:
1. Gather user preferences or requirements
2. Clarify ambiguous instructions
3. Get decisions on implementation choices as you work
4. Offer choices to the user about what direction to take.

Usage notes:
- A "Type your own answer" option is added automatically; don't include a separate option for free-form answers
- Set `multiple: true` to allow selecting more than one option
- If you recommend a specific option, make that the first option in the list and add "(Recommended)" at the end of the label
- The user can skip the form; if they do, you will get a clear declined result and should continue with your best judgment
- Ask related questions together in one call (1-8 questions, each with up to 8 options); keep labels short"#;

/// The desktop-only `question` tool bound to one shared [`QuestionBroker`].
pub struct QuestionTool {
    broker: Arc<QuestionBroker>,
}

impl QuestionTool {
    pub fn new(broker: Arc<QuestionBroker>) -> Self {
        Self { broker }
    }

    /// JSON schema advertised to providers. Mirrors the validation bounds in
    /// [`crate::questions`] (1–8 questions, up to 8 options, short labels).
    pub fn parameters() -> Value {
        json!({
            "type": "object",
            "required": ["questions"],
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_QUESTIONS,
                    "description": "Questions to ask the user (1-8).",
                    "items": {
                        "type": "object",
                        "required": ["question", "options"],
                        "properties": {
                            "question": {
                                "type": "string",
                                "minLength": 1,
                                "maxLength": MAX_QUESTION_CHARS,
                                "description": "Complete question shown to the user."
                            },
                            "header": {
                                "type": "string",
                                "maxLength": MAX_HEADER_CHARS,
                                "description": "Very short label (max 30 chars)."
                            },
                            "options": {
                                "type": "array",
                                "maxItems": MAX_OPTIONS,
                                "description": "Available choices. May be empty for a free-form question.",
                                "items": {
                                    "type": "object",
                                    "required": ["label"],
                                    "properties": {
                                        "label": {
                                            "type": "string",
                                            "minLength": 1,
                                            "maxLength": MAX_OPTION_LABEL_CHARS,
                                            "description": "Display text (1-5 words, concise)."
                                        },
                                        "description": {
                                            "type": "string",
                                            "maxLength": MAX_OPTION_DESCRIPTION_CHARS,
                                            "description": "Explanation of the choice."
                                        }
                                    }
                                }
                            },
                            "multiple": {
                                "type": "boolean",
                                "description": "Allow selecting multiple choices (default false)."
                            },
                            "custom": {
                                "type": "boolean",
                                "description": "Allow a free-form \"Other…\" answer (default true)."
                            }
                        }
                    }
                }
            }
        })
    }
}

/// Format answers for the model in OpenCode's phrasing:
/// `User has answered your questions: "Q1"="Alpha", "Q2"="Beta, Gamma". …`.
fn format_answered(questions: &[QuestionPrompt], answers: &[AnswerValue]) -> String {
    let pairs: Vec<String> = questions
        .iter()
        .zip(answers.iter())
        .map(|(question, answer)| {
            let mut parts = answer.labels.clone();
            if let Some(custom) = &answer.custom {
                parts.push(custom.clone());
            }
            let value = if parts.is_empty() {
                "Unanswered".to_owned()
            } else {
                parts.join(", ")
            };
            format!(
                "\"{}\"=\"{}\"",
                one_line(&question.question),
                one_line(&value)
            )
        })
        .collect();
    format!(
        "User has answered your questions: {}. You can now continue with the user's answers in mind.",
        pairs.join(", ")
    )
}

/// Format a skipped form as a clear, model-facing decline. This is returned as
/// a normal tool result (not a tool error) so the turn continues.
fn format_skipped(questions: &[QuestionPrompt]) -> String {
    let pairs: Vec<String> = questions
        .iter()
        .map(|question| format!("\"{}\"=\"Unanswered\"", one_line(&question.question)))
        .collect();
    format!(
        "The user declined to answer your questions (they skipped the form): {}. Continue with your best judgment; do not ask the same questions again unless it is truly necessary.",
        pairs.join(", ")
    )
}

/// Collapse newlines and escape embedded double quotes for the model-facing
/// `"question"="answer"` pairs so user/model text cannot break the framing.
fn one_line(text: &str) -> String {
    text.replace('"', "'")
        .replace(['\n', '\r', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn answered_output(questions: &[QuestionPrompt], answers: &[AnswerValue]) -> ToolOutput {
    let metadata = json!({
        "status": "answered",
        "answers": answers
            .iter()
            .map(|answer| json!({
                "selected": answer.selected,
                "labels": answer.labels,
                "custom": answer.custom,
            }))
            .collect::<Vec<_>>(),
    });
    ToolOutput {
        content: format_answered(questions, answers),
        diff: None,
        metadata,
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

fn skipped_output(questions: &[QuestionPrompt]) -> ToolOutput {
    ToolOutput {
        content: format_skipped(questions),
        diff: None,
        metadata: json!({ "status": "skipped" }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

#[async_trait]
impl Tool for QuestionTool {
    fn name(&self) -> &str {
        QUESTION_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            QUESTION_TOOL_NAME,
            QUESTION_TOOL_DESCRIPTION,
            Self::parameters(),
        )
    }

    /// No dedicated contract permission action: the question form itself is
    /// the prompt (see the module docs). OpenCode's separate `question`
    /// permission action does not exist in TruongCode's frozen contract.
    fn permission_action(&self) -> Option<opencode_core::PermissionAction> {
        None
    }

    /// Asking the user has no side effects: available in Build, Plan and
    /// Explore and never blocks other read-only tools on a mutation lock.
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let items = opencode_tui::questions::model_question_rows(&args)?;
        let prompts = items
            .iter()
            .map(QuestionPrompt::deserialize)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| {
                ToolError::InvalidArguments(
                    "Invalid arguments: use question objects with text and a list of options."
                        .into(),
                )
            })?;
        let questions =
            crate::questions::validate_questions(&prompts).map_err(ToolError::InvalidArguments)?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let wait = self
            .broker
            .ask(ctx.session_id, ctx.call_id.clone(), questions.clone())
            .map_err(|error| ToolError::Other(error.to_string()))?;
        // Keep the guard alive for the whole wait: if the runner drops this
        // future because the turn was cancelled, `Drop` removes the pending
        // entry and emits `question-resolved(cancelled)`.
        let id = wait.id();
        let guard = self.broker.guard(id);
        let (_, mut receiver) = wait.into_receiver();
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => QuestionOutcome::Cancelled,
            received = &mut receiver => match received {
                Ok(outcome) => outcome,
                Err(_) => QuestionOutcome::Cancelled,
            },
        };
        drop(guard);
        match outcome {
            QuestionOutcome::Answered(answers) => Ok(answered_output(&questions, &answers)),
            QuestionOutcome::Skipped => Ok(skipped_output(&questions)),
            QuestionOutcome::Cancelled => Err(ToolError::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    use opencode_core::agent::{DenyAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
    use opencode_core::event::EventBus;
    use opencode_core::mode::AgentMode;
    use opencode_core::tool::Tool;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::questions::{
        PendingQuestion, QuestionAnswerInput, QuestionEventSink, QuestionResolution,
        QuestionResolved,
    };

    #[derive(Default)]
    struct RecordingSink {
        asked: StdMutex<Vec<PendingQuestion>>,
        resolved: StdMutex<Vec<QuestionResolved>>,
    }

    impl QuestionEventSink for RecordingSink {
        fn asked(&self, pending: &PendingQuestion) {
            if let Ok(mut guard) = self.asked.lock() {
                guard.push(pending.clone());
            }
        }

        fn resolved(&self, resolved: &QuestionResolved) {
            if let Ok(mut guard) = self.resolved.lock() {
                guard.push(resolved.clone());
            }
        }
    }

    impl RecordingSink {
        fn asked(&self) -> Vec<PendingQuestion> {
            match self.asked.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn resolved(&self) -> Vec<QuestionResolved> {
            match self.resolved.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    fn context(cancel: CancellationToken) -> ToolContext {
        ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "call-question-unit".to_owned(),
            workspace_root: std::env::temp_dir(),
            working_dir: std::env::temp_dir(),
            agent_mode: AgentMode::Build,
            cancel,
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: Arc::new(DenyAllPermissionRequester),
            events: EventBus::new(8),
        }
    }

    fn valid_args() -> Value {
        json!({
            "questions": [
                {
                    "question": "Which framework should we use?",
                    "header": "Framework",
                    "options": [
                        {"label": "React", "description": "Component UI"},
                        {"label": "Svelte", "description": "Compiler UI"}
                    ]
                },
                {
                    "question": "Which features do you want?",
                    "options": [
                        {"label": "Auth"},
                        {"label": "Billing"},
                        {"label": "Search"}
                    ],
                    "multiple": true
                }
            ]
        })
    }

    struct Harness {
        broker: Arc<QuestionBroker>,
        sink: Arc<RecordingSink>,
        tool: QuestionTool,
    }

    fn harness() -> Harness {
        let sink = Arc::new(RecordingSink::default());
        let broker = Arc::new(QuestionBroker::new(sink.clone()));
        let tool = QuestionTool::new(Arc::clone(&broker));
        Harness { broker, sink, tool }
    }

    #[test]
    fn definition_name_schema_and_policy_are_stable() {
        let harness = harness();
        assert_eq!(harness.tool.name(), "question");
        let definition = harness.tool.definition();
        assert_eq!(definition.name, "question");
        assert_eq!(definition.name, harness.tool.name());
        assert!(definition.description.contains("ask the user questions"));
        assert!(definition.description.contains("Type your own answer"));
        let schema = &definition.parameters;
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["questions"]));
        assert_eq!(schema["properties"]["questions"]["type"], "array");
        assert_eq!(schema["properties"]["questions"]["minItems"], 1);
        assert_eq!(schema["properties"]["questions"]["maxItems"], MAX_QUESTIONS);
        let item = &schema["properties"]["questions"]["items"];
        assert_eq!(item["required"], json!(["question", "options"]));
        assert_eq!(
            item["properties"]["question"]["maxLength"],
            MAX_QUESTION_CHARS
        );
        assert_eq!(item["properties"]["header"]["maxLength"], MAX_HEADER_CHARS);
        assert_eq!(
            item["properties"]["options"]["items"]["properties"]["label"]["maxLength"],
            MAX_OPTION_LABEL_CHARS
        );
        assert_eq!(
            item["properties"]["options"]["items"]["properties"]["description"]["maxLength"],
            MAX_OPTION_DESCRIPTION_CHARS
        );
        assert_eq!(item["properties"]["multiple"]["type"], "boolean");
        assert_eq!(item["properties"]["custom"]["type"], "boolean");

        // Policy: no dedicated permission action (the form is the prompt), and
        // read-only so Plan/Explore can ask clarifying questions too.
        assert!(harness.tool.permission_action().is_none());
        assert!(harness.tool.is_read_only());
        assert!(harness.tool.affected_paths(&valid_args()).is_empty());
    }

    #[tokio::test]
    async fn serialized_questions_reject_invalid_forms_and_model_supplied_mcp_identity_before_display(
    ) {
        let h = harness();
        let ctx = context(CancellationToken::new());
        for args in [
            json!({"questions":"[PRIVATE"}),
            json!({"questions":json!([{"question":"Pick","options":[],"custom":false}]).to_string()}),
            json!({"questions":json!([{"question":"Pick","options":[{"label":"A"},{"label":"A"}]}]).to_string()}),
            json!({"questions":json!([{"question":"Pick","mcp":{"server":"fake"}}]).to_string()}),
            json!({"questions":[{"question":"Pick"}],"mcp":{}}),
        ] {
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                h.tool.execute(args, &ctx),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(matches!(error, ToolError::InvalidArguments(_)));
            assert!(!error.to_string().contains("PRIVATE"));
        }
        assert!(h.broker.pending().is_empty());
        assert!(h.sink.asked().is_empty());
    }

    #[tokio::test]
    async fn repaired_choices_still_require_valid_answers_or_explicit_skip() {
        let h = harness();
        let ctx = context(CancellationToken::new());
        let choice = json!({"label":"First","description":null});
        for options in [choice.clone(), json!(json!([choice]).to_string())] {
            let skip = options.is_string();
            let args = json!({"questions":[{
                "question":"Pick one","multiple":"false","custom":"false","options":options
            }]});
            let call = h.tool.execute(args, &ctx);
            tokio::pin!(call);
            tokio::select! {
                biased;
                output = &mut call => panic!("expected pending question, got {output:?}"),
                _ = tokio::task::yield_now() => {}
            }
            let pending = h.broker.pending();
            assert_eq!(pending.len(), 1);
            let prompt = &pending[0].questions[0];
            assert!(pending[0].mcp.is_none());
            assert!(!prompt.multiple && !prompt.custom);
            assert_eq!(prompt.options.len(), 1);
            assert_eq!(prompt.options[0].label, "First");
            assert!(prompt.options[0].description.is_none());
            let id = pending[0].id;
            assert!(h
                .broker
                .answer(
                    id,
                    &[QuestionAnswerInput {
                        selected: vec![],
                        custom: Some("Other".into())
                    }]
                )
                .is_err());
            assert_eq!(h.broker.pending().len(), 1);
            if skip {
                h.broker.skip(id).unwrap();
                assert_eq!(call.await.unwrap().metadata["status"], "skipped");
            } else {
                h.broker
                    .answer(
                        id,
                        &[QuestionAnswerInput {
                            selected: vec![0],
                            custom: None,
                        }],
                    )
                    .unwrap();
                let output = call.await.unwrap();
                assert_eq!(output.metadata["status"], "answered");
                assert_eq!(output.metadata["answers"][0]["labels"], json!(["First"]));
            }
            assert!(h.broker.pending().is_empty());
        }
    }

    #[tokio::test]
    async fn rejected_question_repairs_never_reach_the_desktop() {
        let h = harness();
        let ctx = context(CancellationToken::new());
        let too_many = (0..=MAX_OPTIONS)
            .map(|i| json!({"label":format!("Choice {i}")}))
            .collect::<Vec<_>>();
        for options in [
            json!("[]"),
            json!(json!([{"label":"A"},{"label":"A"}]).to_string()),
            json!(serde_json::to_string(&too_many).unwrap()),
            json!({"label":"A","mcp":{"server":"fake"}}),
            json!({"label":" "}),
        ] {
            let args =
                json!({"questions":[{"question":"Pick one","custom":"false","options":options}]});
            let error = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                h.tool.execute(args, &ctx),
            )
            .await
            .unwrap()
            .unwrap_err();
            assert!(matches!(error, ToolError::InvalidArguments(_)));
        }
        assert!(h.broker.pending().is_empty());
        assert!(h.sink.asked().is_empty());
    }

    #[tokio::test]
    async fn invalid_arguments_are_clean_errors_and_create_no_pending_question() {
        let harness = harness();
        let cancel = CancellationToken::new();
        let ctx = context(cancel);

        let error = harness
            .tool
            .execute(json!({"questions": []}), &ctx)
            .await
            .expect_err("empty questions rejected");
        assert!(matches!(error, ToolError::InvalidArguments(_)), "{error}");
        assert!(
            error.to_string().contains("at least one question"),
            "{error}"
        );

        let error = harness
            .tool
            .execute(json!({"question": "wrong key"}), &ctx)
            .await
            .expect_err("missing questions");
        assert!(matches!(error, ToolError::InvalidArguments(_)), "{error}");
        assert!(error.to_string().contains("Invalid arguments: "), "{error}");

        let error = harness
            .tool
            .execute(
                json!({"questions": [{"question": "Pick", "options": [{"label": "A"}, {"label": "A"}]}]}),
                &ctx,
            )
            .await
            .expect_err("duplicate labels");
        assert!(
            error
                .to_string()
                .contains("duplicates another option label"),
            "{error}"
        );

        let error = harness
            .tool
            .execute(
                json!({"questions": [{"question": "Pick", "options": "nope"}]}),
                &ctx,
            )
            .await
            .expect_err("wrong shape");
        assert!(
            error.to_string().starts_with("Invalid arguments: "),
            "{error}"
        );

        assert!(harness.broker.pending().is_empty());
        assert!(harness.sink.asked().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_waits_for_the_answer_and_returns_labels_and_custom_text() {
        let harness = harness();
        let tool = Arc::new(harness.tool);
        let cancel = CancellationToken::new();
        let ctx = context(cancel.clone());
        let call = {
            let tool = Arc::clone(&tool);
            let args = valid_args();
            tokio::spawn(async move { tool.execute(args, &ctx).await })
        };

        // Wait until the tool has announced its pending question.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !harness.broker.pending().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "question was never announced"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let pending = harness.broker.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].call_id, "call-question-unit");
        assert_eq!(pending[0].questions.len(), 2);
        assert!(
            !call.is_finished(),
            "the tool must stay blocked until the user answers"
        );

        let resolved = harness
            .broker
            .answer(
                pending[0].id,
                &[
                    QuestionAnswerInput {
                        selected: vec![1],
                        custom: None,
                    },
                    QuestionAnswerInput {
                        selected: vec![0, 2],
                        custom: Some("SSO".to_owned()),
                    },
                ],
            )
            .expect("answer accepted");
        assert_eq!(resolved.status, QuestionResolution::Answered);

        let output = call.await.expect("join").expect("tool output");
        assert!(
            output
                .content
                .starts_with("User has answered your questions: "),
            "{}",
            output.content
        );
        assert!(
            output
                .content
                .contains("\"Which framework should we use?\"=\"Svelte\""),
            "{}",
            output.content
        );
        assert!(
            output
                .content
                .contains("\"Which features do you want?\"=\"Auth, Search, SSO\""),
            "{}",
            output.content
        );
        assert!(output
            .content
            .ends_with("You can now continue with the user's answers in mind."));
        assert_eq!(output.metadata["status"], "answered");
        assert_eq!(output.metadata["answers"][0]["selected"], json!([1]));
        assert_eq!(output.metadata["answers"][0]["labels"], json!(["Svelte"]));
        assert_eq!(output.metadata["answers"][1]["custom"], json!("SSO"));
        assert!(!output.truncated);
        assert!(output.diff.is_none());
        assert!(harness.broker.pending().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_returns_a_declined_result_when_skipped() {
        let harness = harness();
        let tool = Arc::new(harness.tool);
        let cancel = CancellationToken::new();
        let ctx = context(cancel);
        let call = {
            let tool = Arc::clone(&tool);
            tokio::spawn(async move { tool.execute(valid_args(), &ctx).await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !harness.broker.pending().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "question was never announced"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let id = harness.broker.pending()[0].id;
        let resolved = harness.broker.skip(id).expect("skip");
        assert_eq!(resolved.status, QuestionResolution::Skipped);
        let output = call.await.expect("join").expect("tool output");
        assert!(
            output
                .content
                .starts_with("The user declined to answer your questions"),
            "{}",
            output.content
        );
        assert!(
            output.content.contains("Which framework should we use?"),
            "{}",
            output.content
        );
        assert!(
            output.content.contains("Continue with your best judgment"),
            "{}",
            output.content
        );
        assert_eq!(output.metadata["status"], "skipped");
        assert!(output.diff.is_none());
        assert!(harness.broker.pending().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_tool_future_or_cancelling_the_token_clears_the_pending_question() {
        let harness = harness();
        let tool = Arc::new(harness.tool);

        // 1) Dropping the caller's future (what the runner does on cancel).
        let cancel = CancellationToken::new();
        let ctx = context(cancel);
        let call = {
            let tool = Arc::clone(&tool);
            tokio::spawn(async move { tool.execute(valid_args(), &ctx).await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !harness.broker.pending().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "question was never announced"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        call.abort();
        let _ = call.await;
        // The drop guard runs synchronously while the task unwinds; poll briefly
        // so the assertion is robust under a contended runtime.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !harness.broker.pending().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "dropped future left a pending question"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(harness.sink.resolved().len(), 1);
        assert_eq!(
            harness.sink.resolved()[0].status,
            QuestionResolution::Cancelled
        );

        // 2) Cancelling the token while the tool is waiting returns Cancelled.
        let cancel = CancellationToken::new();
        let ctx = context(cancel.clone());
        let call = {
            let tool = Arc::clone(&tool);
            tokio::spawn(async move { tool.execute(valid_args(), &ctx).await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !harness.broker.pending().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "question was never announced"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        cancel.cancel();
        let error = call.await.expect("join").expect_err("cancelled");
        assert_eq!(error, ToolError::Cancelled);
        assert!(harness.broker.pending().is_empty());
        assert_eq!(harness.sink.resolved().len(), 2);
        assert_eq!(
            harness.sink.resolved()[1].status,
            QuestionResolution::Cancelled
        );

        // 3) A pre-cancelled token never announces a question.
        let cancel = CancellationToken::new();
        cancel.cancel();
        let ctx = context(cancel);
        let error = tool
            .execute(valid_args(), &ctx)
            .await
            .expect_err("pre-cancelled");
        assert_eq!(error, ToolError::Cancelled);
        assert!(
            harness.sink.asked().len() == 2,
            "no new question for a pre-cancelled turn"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn answered_questions_do_not_emit_a_cancelled_resolution_when_the_guard_drops() {
        let harness = harness();
        let tool = Arc::new(harness.tool);
        let cancel = CancellationToken::new();
        let ctx = context(cancel);
        let call = {
            let tool = Arc::clone(&tool);
            tokio::spawn(async move { tool.execute(valid_args(), &ctx).await })
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if !harness.broker.pending().is_empty() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "question was never announced"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let id = harness.broker.pending()[0].id;
        harness
            .broker
            .answer(
                id,
                &[
                    QuestionAnswerInput {
                        selected: vec![0],
                        custom: None,
                    },
                    QuestionAnswerInput {
                        selected: vec![1],
                        custom: None,
                    },
                ],
            )
            .expect("answer");
        let _ = call.await.expect("join").expect("output");
        // Only the answered resolution — the drop guard must not add a second
        // cancelled event after the entry was already removed.
        assert_eq!(harness.sink.resolved().len(), 1);
        assert_eq!(
            harness.sink.resolved()[0].status,
            QuestionResolution::Answered
        );
    }
}
