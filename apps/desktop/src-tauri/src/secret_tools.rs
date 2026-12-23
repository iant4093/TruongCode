//! T111 — the `request_secret` agent tool (desktop-only).
//!
//! The model calls `request_secret { name, reason?, scope? }` when it needs a
//! secret value (an API key, token, password, …) that is not available to it.
//! The tool:
//!
//! 1. validates the arguments with [`crate::secret_requests::validate_secret_request`]
//!    (T107's uppercase POSIX name rules + reserved list, one-line reason
//!    ≤ 240 chars, scope `project` default or `global`);
//! 2. checks whether the secret is **already available** to the workspace
//!    (a project secret or a global fallback — project overrides global). If
//!    so it returns `{status:"already_set", name, scope}` with the scope where
//!    the effective value lives and **never prompts**;
//! 3. otherwise announces a pending request on the shared
//!    [`SecretRequestBroker`] (`secret-requested` event) and **waits** for the
//!    user to type the value into the masked modal. The value goes straight
//!    from the modal into T107's `0600` secret store through
//!    [`crate::AppRuntime::answer_secret_request`] — the tool never receives it;
//! 4. returns only `{status:"set", name, scope}` (metadata + confirmation),
//!    a normal declined result when the user skips, or
//!    [`ToolError::Cancelled`] when the turn is cancelled.
//!
//! There is no timeout and no re-prompt loop inside one call. The waiting
//! future holds the broker's drop guard, so a dropped runner future (turn
//! cancellation) removes the pending entry and emits `secret-resolved(cancelled)`.
//!
//! Permissions: like T43/T101's `question` tool, there is no frozen contract
//! permission action for asking the user for a secret — the masked prompt *is*
//! the user interaction, so `permission_action()` is `None` and no
//! `check_permission` call is made. The tool is read-only
//! (`is_read_only() == true`): asking has no workspace side effect, so it is
//! offered in Build, Plan and Explore, custom agents keep it unless their tool
//! policy removes it, and it never takes a mutation lock while it waits. The
//! store write happens in the host's answer command, not in the tool.
//!
//! Registration is desktop-only: `build_runtime` appends this tool whenever a
//! secret-request broker is attached (always true for [`crate::AppRuntime`]);
//! the CLI/TUI `Runtime::build` never registers it and headless `run` has no
//! UI to answer it.

use std::sync::Arc;

use async_trait::async_trait;
use opencode_core::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use opencode_integrations::env_secrets::{EnvSecretScope, EnvSecretStore, MAX_ENV_SECRET_NAME_LEN};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::secret_requests::{
    validate_secret_request, SecretRequestBroker, SecretRequestOutcome, ValidatedSecretRequest,
    MAX_SECRET_REASON_CHARS,
};

/// Stable tool name used in tool-call JSON and model instructions.
pub const REQUEST_SECRET_TOOL_NAME: &str = "request_secret";

/// Model-facing tool description (OpenCode `request_secret` spirit, adapted to
/// the TruongCode write-only store).
pub const REQUEST_SECRET_TOOL_DESCRIPTION: &str = r#"Request a secret (for example an API key, token or password) from the user when you need it to complete the task.

The user types the value into a masked, write-only prompt. It is saved directly into the local secret store and injected into shell commands as the environment variable `$NAME`; the value is never shown to you and is never written to the conversation.

Usage notes:
- `name` must be an uppercase environment variable name: 1-64 characters matching [A-Z][A-Z0-9_]* (for example DEPLOY_TOKEN or STRIPE_API_KEY). Reserved names such as PATH, HOME, LD_*, XDG_*, OPENCODE_* and TRUONGCODE_* are refused; never request a reserved name.
- `reason` is an optional one-line explanation shown to the user (max 240 characters). Explain briefly what the secret is for.
- `scope` is "project" (default: this workspace only, overrides a global secret with the same name) or "global" (every workspace). The user can change the scope in the prompt, so always report the scope returned by this tool.
- Before prompting, the tool checks whether the secret is already available to this workspace (project or global). If it is, the result is {"status":"already_set","name":...,"scope":...} and no prompt is shown - never ask the user for a secret that is already set.
- If the user saves the secret, the result is {"status":"set","name":...,"scope":...}. The value is never returned. If the user declines, you get a normal declined result: continue without the secret and do not ask for the same secret again.
- Do not use this tool to read, confirm or validate a secret's value; it is write-only."#;

/// Raw tool arguments. `name` is required; the rest is validated manually so
/// invalid scopes get a clean message instead of a serde enum error.
#[derive(Debug, Deserialize)]
struct RequestSecretToolInput {
    name: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    scope: Option<String>,
}

/// The desktop-only `request_secret` tool bound to the shared broker and the
/// T107 write-only store.
pub struct RequestSecretTool {
    broker: Arc<SecretRequestBroker>,
    store: EnvSecretStore,
}

impl RequestSecretTool {
    /// Bind the tool to the shared broker and the runtime's secret store.
    pub fn new(broker: Arc<SecretRequestBroker>, store: EnvSecretStore) -> Self {
        Self { broker, store }
    }

    /// JSON schema advertised to providers. Mirrors the validation in
    /// [`crate::secret_requests::validate_secret_request`] and T107's store.
    pub fn parameters() -> Value {
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["name"],
            "properties": {
                "name": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": MAX_ENV_SECRET_NAME_LEN,
                    "pattern": "^[A-Z][A-Z0-9_]{0,63}$",
                    "description": "Environment variable name for the secret: uppercase letters, digits and underscores, starting with a letter (1-64 chars, e.g. DEPLOY_TOKEN). Reserved shell/runtime names are refused."
                },
                "reason": {
                    "type": "string",
                    "maxLength": MAX_SECRET_REASON_CHARS,
                    "description": "Optional one-line reason shown to the user explaining what the secret is for (max 240 characters)."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "global"],
                    "default": "project",
                    "description": "Where to store the secret: \"project\" (default; this workspace only) or \"global\" (every workspace). The user can change it before saving."
                }
            }
        })
    }

    /// The effective scope of `name` for `workspace`: project if a project
    /// secret shadows it, otherwise global; `None` when it is not set.
    ///
    /// Only metadata is read ([`EnvSecretStore::list`]) — no value ever enters
    /// the tool output path.
    fn effective_scope(
        &self,
        workspace: &std::path::Path,
        name: &str,
    ) -> Result<Option<EnvSecretScope>, String> {
        let rows = self
            .store
            .list(workspace)
            .map_err(|error| format!("could not read the env secret store: {error}"))?;
        let project = rows
            .iter()
            .find(|row| row.name == name && row.scope == EnvSecretScope::Project);
        if project.is_some() {
            return Ok(Some(EnvSecretScope::Project));
        }
        let global = rows
            .iter()
            .find(|row| row.name == name && row.scope == EnvSecretScope::Global);
        Ok(global.map(|_| EnvSecretScope::Global))
    }
}

fn scope_label(scope: EnvSecretScope) -> &'static str {
    match scope {
        EnvSecretScope::Project => "project",
        EnvSecretScope::Global => "global",
    }
}

/// Model-facing result when the secret already resolves for this workspace.
/// Metadata only: name + the scope where the effective value lives.
fn already_set_output(name: &str, scope: EnvSecretScope) -> ToolOutput {
    ToolOutput {
        content: format!(
            "The secret `{name}` is already set for this workspace in the {} scope. Its value is never shown to you; shell commands receive it as `${name}`. Continue without asking the user for this secret.",
            scope_label(scope)
        ),
        diff: None,
        metadata: json!({
            "status": "already_set",
            "name": name,
            "scope": scope.as_str(),
        }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

/// Model-facing confirmation after the user saved the secret. The value is
/// deliberately absent (the host wrote it straight into the store).
fn set_output(name: &str, scope: EnvSecretScope) -> ToolOutput {
    ToolOutput {
        content: format!(
            "The user saved the secret `{name}` in the {} secret scope. Its value is never shown to you; shell commands receive it as `${name}`. Continue without asking the user for its value.",
            scope_label(scope)
        ),
        diff: None,
        metadata: json!({
            "status": "set",
            "name": name,
            "scope": scope.as_str(),
        }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

/// Model-facing non-error result when the user declines the prompt.
fn skipped_output(name: &str) -> ToolOutput {
    ToolOutput {
        content: format!(
            "User declined to provide the secret `{name}`. Continue without it; do not ask for the same secret again unless it is truly necessary."
        ),
        diff: None,
        metadata: json!({
            "status": "skipped",
            "name": name,
        }),
        truncated: false,
        documents: Vec::new(),
        recordings: Vec::new(),
        images: Vec::new(),
    }
}

#[async_trait]
impl Tool for RequestSecretTool {
    fn name(&self) -> &str {
        REQUEST_SECRET_TOOL_NAME
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            REQUEST_SECRET_TOOL_NAME,
            REQUEST_SECRET_TOOL_DESCRIPTION,
            Self::parameters(),
        )
    }

    /// No dedicated contract permission action: the masked prompt itself is
    /// the user interaction (same policy as the T43/T101 `question` tool).
    fn permission_action(&self) -> Option<opencode_core::PermissionAction> {
        None
    }

    /// Asking the user has no workspace side effect (the host writes the
    /// store), so the tool is offered in Build, Plan and Explore and never
    /// blocks other read-only tools on a mutation lock.
    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let input: RequestSecretToolInput = serde_json::from_value(args)
            .map_err(|error| ToolError::InvalidArguments(format!("Invalid arguments: {error}")))?;
        let request: ValidatedSecretRequest =
            validate_secret_request(&input.name, input.reason.as_deref(), input.scope.as_deref())
                .map_err(ToolError::InvalidArguments)?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        // Already available to this workspace? Do not prompt; report where the
        // effective value lives (project shadows global).
        if let Some(found_scope) = self
            .effective_scope(&ctx.workspace_root, &request.name)
            .map_err(ToolError::Other)?
        {
            return Ok(already_set_output(&request.name, found_scope));
        }
        let wait = self
            .broker
            .ask(
                ctx.session_id,
                ctx.call_id.clone(),
                ctx.workspace_root.clone(),
                request.clone(),
            )
            .map_err(|error| ToolError::Other(error.to_string()))?;
        // Keep the guard alive for the whole wait: if the runner drops this
        // future because the turn was cancelled, `Drop` removes the pending
        // entry and emits `secret-resolved(cancelled)`.
        let id = wait.id();
        let guard = self.broker.guard(id);
        let (_, mut receiver) = wait.into_receiver();
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => SecretRequestOutcome::Cancelled,
            received = &mut receiver => match received {
                Ok(outcome) => outcome,
                Err(_) => SecretRequestOutcome::Cancelled,
            },
        };
        drop(guard);
        match outcome {
            SecretRequestOutcome::Set { scope } => Ok(set_output(&request.name, scope)),
            SecretRequestOutcome::Skipped => Ok(skipped_output(&request.name)),
            SecretRequestOutcome::Cancelled => Err(ToolError::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex as StdMutex;
    use std::time::Duration;

    use opencode_core::agent::{DenyAllPermissionRequester, NoopFileTracker, NoopSnapshotManager};
    use opencode_core::event::EventBus;
    use opencode_core::mode::AgentMode;
    use opencode_core::tool::Tool;
    use serde_json::json;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    use super::*;
    use crate::secret_requests::{
        PendingSecretRequest, SecretRequestEventSink, SecretRequestResolution,
        SecretRequestResolved,
    };

    #[derive(Default)]
    struct RecordingSink {
        requested: StdMutex<Vec<PendingSecretRequest>>,
        resolved: StdMutex<Vec<SecretRequestResolved>>,
    }

    impl SecretRequestEventSink for RecordingSink {
        fn requested(&self, pending: &PendingSecretRequest) {
            if let Ok(mut guard) = self.requested.lock() {
                guard.push(pending.clone());
            }
        }

        fn resolved(&self, resolved: &SecretRequestResolved) {
            if let Ok(mut guard) = self.resolved.lock() {
                guard.push(resolved.clone());
            }
        }
    }

    impl RecordingSink {
        fn requested(&self) -> Vec<PendingSecretRequest> {
            match self.requested.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }

        fn resolved(&self) -> Vec<SecretRequestResolved> {
            match self.resolved.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => poisoned.into_inner().clone(),
            }
        }
    }

    struct Harness {
        _temp: TempDir,
        workspace: PathBuf,
        store: EnvSecretStore,
        broker: Arc<SecretRequestBroker>,
        sink: Arc<RecordingSink>,
        tool: Arc<RequestSecretTool>,
    }

    fn harness() -> Harness {
        let temp = TempDir::new().expect("temp dir");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");
        let store = EnvSecretStore::for_data_dir(&temp.path().join("data"));
        let sink = Arc::new(RecordingSink::default());
        let broker = Arc::new(SecretRequestBroker::new(sink.clone()));
        let tool = Arc::new(RequestSecretTool::new(Arc::clone(&broker), store.clone()));
        Harness {
            _temp: temp,
            workspace,
            store,
            broker,
            sink,
            tool,
        }
    }

    fn context(workspace: &std::path::Path, cancel: CancellationToken) -> ToolContext {
        ToolContext {
            session_id: Uuid::new_v4(),
            message_id: Uuid::new_v4(),
            call_id: "call-secret-unit".to_owned(),
            workspace_root: workspace.to_path_buf(),
            working_dir: workspace.to_path_buf(),
            agent_mode: AgentMode::Build,
            cancel,
            file_tracker: Arc::new(NoopFileTracker),
            snapshots: Arc::new(NoopSnapshotManager),
            lsp_client: None,
            permission_requester: Arc::new(DenyAllPermissionRequester),
            events: EventBus::new(8),
        }
    }

    async fn wait_for_pending(
        harness: &Harness,
        count: usize,
        timeout: Duration,
    ) -> Vec<PendingSecretRequest> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let pending = harness.broker.pending();
            if pending.len() >= count {
                return pending;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {count} pending secret request(s); have {}",
                pending.len()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[test]
    fn definition_schema_and_policy_are_stable() {
        let harness = harness();
        assert_eq!(harness.tool.name(), "request_secret");
        let definition = harness.tool.definition();
        assert_eq!(definition.name, "request_secret");
        assert_eq!(definition.name, harness.tool.name());
        assert!(definition.description.contains("masked, write-only prompt"));
        assert!(definition.description.contains("already_set"));
        assert!(definition.description.contains("never shown to you"));
        let schema = &definition.parameters;
        assert_eq!(schema["type"], "object");
        assert_eq!(schema["required"], json!(["name"]));
        assert_eq!(schema["properties"]["name"]["type"], "string");
        assert_eq!(schema["properties"]["name"]["maxLength"], 64);
        assert_eq!(schema["properties"]["reason"]["maxLength"], 240);
        assert_eq!(
            schema["properties"]["scope"]["enum"],
            json!(["project", "global"])
        );
        assert_eq!(schema["properties"]["scope"]["default"], "project");

        // Policy: the prompt is the interaction; read-only so Plan/Explore and
        // read-only custom agents can ask for a missing secret too.
        assert!(harness.tool.permission_action().is_none());
        assert!(harness.tool.is_read_only());
        assert!(harness
            .tool
            .affected_paths(&json!({"name": "DEPLOY_TOKEN"}))
            .is_empty());
    }

    #[tokio::test]
    async fn invalid_arguments_are_clean_errors_and_create_no_pending_request() {
        let harness = harness();
        let ctx = context(&harness.workspace, CancellationToken::new());

        for (args, expected) in [
            (json!({}), "Invalid arguments: "),
            (json!({"name": "lowercase"}), "invalid secret name"),
            (json!({"name": "PATH"}), "reserved"),
            (json!({"name": "LD_PRELOAD"}), "reserved"),
            (
                json!({"name": "DEPLOY_TOKEN", "scope": "workspace"}),
                "scope must be \"project\" or \"global\"",
            ),
            (
                json!({"name": "DEPLOY_TOKEN", "reason": "two\nlines"}),
                "control characters",
            ),
            (
                json!({"name": "DEPLOY_TOKEN", "reason": "x".repeat(241)}),
                "at most 240 characters",
            ),
            (json!({"name": 42}), "Invalid arguments: "),
        ] {
            let error = harness
                .tool
                .execute(args, &ctx)
                .await
                .expect_err("invalid arguments must fail");
            assert!(
                matches!(error, ToolError::InvalidArguments(_)),
                "{error:?} for expected {expected}"
            );
            assert!(
                error.to_string().contains(expected),
                "error {error} should contain {expected}"
            );
        }
        assert!(harness.broker.pending().is_empty());
        assert!(harness.sink.requested().is_empty());

        // A corrupt store is a clean non-prompting error that never leaks bytes.
        let temp = TempDir::new().expect("temp");
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&workspace).expect("ws");
        let data = temp.path().join("data");
        std::fs::create_dir_all(&data).expect("data");
        let value_marker = "corrupt-must-not-leak-9341";
        std::fs::write(
            data.join("secrets.json"),
            format!("{{\"version\":1,\"global\":{{\"BAD\":{{\"value\":\"{value_marker}\",\"updated_at\":1}}}}"),
        )
        .expect("write corrupt");
        let store = EnvSecretStore::for_data_dir(&data);
        let sink = Arc::new(RecordingSink::default());
        let broker = Arc::new(SecretRequestBroker::new(sink));
        let tool = RequestSecretTool::new(Arc::clone(&broker), store);
        let error = tool
            .execute(json!({"name": "DEPLOY_TOKEN"}), &ctx)
            .await
            .expect_err("corrupt store");
        assert!(matches!(error, ToolError::Other(_)), "{error:?}");
        assert!(error.to_string().contains("env secret store"), "{error}");
        assert!(!error.to_string().contains(value_marker));
        assert!(broker.pending().is_empty());
    }

    #[tokio::test]
    async fn already_set_in_effective_scope_never_prompts_and_reports_where_it_lives() {
        let harness = harness();
        let value = "already-set-unique-value-7788";
        let ctx = context(&harness.workspace, CancellationToken::new());

        // Global-only secret: a project request sees the effective global value.
        harness
            .store
            .set(
                &harness.workspace,
                "GLOBAL_ONLY_TOKEN",
                value,
                EnvSecretScope::Global,
            )
            .expect("seed global");
        for (requested_scope, expected_scope) in [
            (Some("project"), EnvSecretScope::Global),
            (Some("global"), EnvSecretScope::Global),
            (None, EnvSecretScope::Global),
        ] {
            let mut args = json!({"name": "GLOBAL_ONLY_TOKEN"});
            if let Some(scope) = requested_scope {
                args["scope"] = json!(scope);
            }
            let output = harness
                .tool
                .execute(args, &ctx)
                .await
                .expect("already set output");
            assert_eq!(output.metadata["status"], "already_set");
            assert_eq!(output.metadata["name"], "GLOBAL_ONLY_TOKEN");
            assert_eq!(output.metadata["scope"], expected_scope.as_str());
            assert!(output.content.contains("already set"), "{}", output.content);
            assert!(output.content.contains("GLOBAL_ONLY_TOKEN"));
            assert!(!output.content.contains(value));
            assert!(!output.metadata.to_string().contains(value));
            assert!(output.diff.is_none());
        }

        // Project override wins over the global secret for the effective scope.
        harness
            .store
            .set(
                &harness.workspace,
                "SHARED_TOKEN",
                "global-shared-value-1111",
                EnvSecretScope::Global,
            )
            .expect("seed shared global");
        harness
            .store
            .set(
                &harness.workspace,
                "SHARED_TOKEN",
                "project-shared-value-2222",
                EnvSecretScope::Project,
            )
            .expect("seed shared project");
        for requested_scope in [Some("project"), Some("global"), None] {
            let mut args = json!({"name": "SHARED_TOKEN"});
            if let Some(scope) = requested_scope {
                args["scope"] = json!(scope);
            }
            let output = harness
                .tool
                .execute(args, &ctx)
                .await
                .expect("already set output");
            assert_eq!(output.metadata["status"], "already_set");
            assert_eq!(output.metadata["scope"], "project");
            assert!(!output.content.contains("global-shared-value-1111"));
            assert!(!output.content.contains("project-shared-value-2222"));
        }

        // Project secret not visible in another workspace.
        let other = harness._temp.path().join("other-workspace");
        std::fs::create_dir_all(&other).expect("other workspace");
        let other_ctx = context(&other, CancellationToken::new());
        let output = harness
            .tool
            .execute(
                json!({"name": "SHARED_TOKEN", "scope": "project"}),
                &other_ctx,
            )
            .await
            .expect("in another workspace the global secret is effective");
        assert_eq!(output.metadata["status"], "already_set");
        assert_eq!(output.metadata["scope"], "global");

        assert!(
            harness.sink.requested().is_empty(),
            "no prompt for set secrets"
        );
        assert!(harness.broker.pending().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_waits_for_the_save_and_returns_only_set_metadata() {
        let harness = harness();
        let value = "prompt-path-unique-secret-4455";
        let cancel = CancellationToken::new();
        let ctx = context(&harness.workspace, cancel);
        let call = {
            let tool = Arc::clone(&harness.tool);
            let args = json!({
                "name": "DEPLOY_TOKEN",
                "reason": "  needed for the deploy script  ",
                "scope": "global"
            });
            tokio::spawn(async move { tool.execute(args, &ctx).await })
        };

        let pending = wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].call_id, "call-secret-unit");
        assert_eq!(pending[0].name, "DEPLOY_TOKEN");
        assert_eq!(
            pending[0].reason.as_deref(),
            Some("needed for the deploy script")
        );
        assert_eq!(pending[0].scope, EnvSecretScope::Global);
        assert_eq!(harness.sink.requested().len(), 1);
        assert!(
            !call.is_finished(),
            "the tool must stay blocked until the user saves"
        );

        // What the host does: write the value straight into the store, then
        // wake the tool with only the scope.
        let target = harness.broker.target(pending[0].id).expect("target");
        assert_eq!(target.workspace_root, harness.workspace);
        harness
            .store
            .set(
                &target.workspace_root,
                &target.pending.name,
                value,
                EnvSecretScope::Global,
            )
            .expect("host save");
        let resolved = harness
            .broker
            .complete_set(pending[0].id, EnvSecretScope::Global)
            .expect("complete set");
        assert_eq!(resolved.status, SecretRequestResolution::Set);

        let output = call.await.expect("join").expect("tool output");
        assert_eq!(output.metadata["status"], "set");
        assert_eq!(output.metadata["name"], "DEPLOY_TOKEN");
        assert_eq!(output.metadata["scope"], "global");
        assert!(output.content.contains("The user saved the secret"));
        assert!(output.content.contains("never shown to you"));
        assert!(!output.content.contains(value));
        assert!(!output.metadata.to_string().contains(value));
        assert!(!output.content.contains("prompt-path-unique-secret"));
        assert!(output.diff.is_none());
        assert!(harness.broker.pending().is_empty());
        assert_eq!(
            harness
                .store
                .resolve(&harness.workspace)
                .expect("resolve")
                .get("DEPLOY_TOKEN")
                .map(String::as_str),
            Some(value)
        );
        assert_eq!(harness.sink.resolved().len(), 1);
        assert_eq!(
            harness.sink.resolved()[0].status,
            SecretRequestResolution::Set
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn execute_returns_a_declined_result_when_skipped() {
        let harness = harness();
        let cancel = CancellationToken::new();
        let ctx = context(&harness.workspace, cancel);
        let call = {
            let tool = Arc::clone(&harness.tool);
            tokio::spawn(async move { tool.execute(json!({"name": "SKIP_TOKEN"}), &ctx).await })
        };
        let pending = wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        let id = pending[0].id;
        let resolved = harness.broker.skip(id).expect("skip");
        assert_eq!(resolved.status, SecretRequestResolution::Skipped);
        let output = call.await.expect("join").expect("tool output");
        assert!(
            output
                .content
                .starts_with("User declined to provide the secret"),
            "{}",
            output.content
        );
        assert!(output.content.contains("SKIP_TOKEN"));
        assert_eq!(output.metadata["status"], "skipped");
        assert_eq!(output.metadata["name"], "SKIP_TOKEN");
        assert!(output.diff.is_none());
        assert!(harness.broker.pending().is_empty());
        // Nothing was written to the store by a skip.
        assert!(!harness
            .store
            .resolve(&harness.workspace)
            .expect("resolve")
            .contains_key("SKIP_TOKEN"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_tool_future_or_cancelling_the_token_clears_the_pending_request() {
        let harness = harness();

        // 1) Dropping the caller's future (what the runner does on cancel).
        let call = {
            let tool = Arc::clone(&harness.tool);
            let ctx = context(&harness.workspace, CancellationToken::new());
            tokio::spawn(async move { tool.execute(json!({"name": "DROP_TOKEN"}), &ctx).await })
        };
        wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        call.abort();
        let _ = call.await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !harness.broker.pending().is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "dropped future left a pending secret request"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(harness.sink.resolved().len(), 1);
        assert_eq!(
            harness.sink.resolved()[0].status,
            SecretRequestResolution::Cancelled
        );

        // 2) Cancelling the token while the tool is waiting returns Cancelled.
        let cancel = CancellationToken::new();
        let ctx = context(&harness.workspace, cancel.clone());
        let call = {
            let tool = Arc::clone(&harness.tool);
            tokio::spawn(async move { tool.execute(json!({"name": "CANCEL_TOKEN"}), &ctx).await })
        };
        wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        cancel.cancel();
        let error = call.await.expect("join").expect_err("cancelled");
        assert_eq!(error, ToolError::Cancelled);
        assert!(harness.broker.pending().is_empty());
        assert_eq!(harness.sink.resolved().len(), 2);
        assert_eq!(
            harness.sink.resolved()[1].status,
            SecretRequestResolution::Cancelled
        );

        // 3) A pre-cancelled token never announces a prompt.
        let cancel = CancellationToken::new();
        cancel.cancel();
        let ctx = context(&harness.workspace, cancel);
        let error = harness
            .tool
            .execute(json!({"name": "PRECANCELLED_TOKEN"}), &ctx)
            .await
            .expect_err("pre-cancelled");
        assert_eq!(error, ToolError::Cancelled);
        assert_eq!(harness.sink.requested().len(), 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_answered_request_does_not_emit_a_cancelled_resolution_when_the_guard_drops() {
        let harness = harness();
        let ctx = context(&harness.workspace, CancellationToken::new());
        let call = {
            let tool = Arc::clone(&harness.tool);
            tokio::spawn(async move { tool.execute(json!({"name": "GUARD_TOKEN"}), &ctx).await })
        };
        let pending = wait_for_pending(&harness, 1, Duration::from_secs(5)).await;
        harness
            .broker
            .complete_set(pending[0].id, EnvSecretScope::Project)
            .expect("complete set");
        let output = call.await.expect("join").expect("output");
        assert_eq!(output.metadata["status"], "set");
        assert_eq!(harness.sink.resolved().len(), 1);
        assert_eq!(
            harness.sink.resolved()[0].status,
            SecretRequestResolution::Set
        );
    }
}
