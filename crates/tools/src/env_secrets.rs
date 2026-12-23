//! T107: env-secret plumbing shared by the shell tools.
//!
//! The store itself lives in `opencode_integrations::env_secrets`; this crate
//! is deliberately independent of `opencode-integrations` and only needs a
//! small resolver abstraction so every runtime (TUI, CLI, desktop) can inject
//! and redact the secrets for its own workspace:
//!
//! * [`EnvSecretProvider`] — resolves the effective `NAME → value` map for a
//!   workspace. Implementations re-read the store on every call, so a secret
//!   added/rotated in Settings → Secrets takes effect on the next shell spawn
//!   without rebuilding the runtime.
//! * [`StaticEnvSecrets`] — an in-memory provider for tests and embedders.
//! * [`RedactingTool`] — a transparent [`Tool`] decorator that scrubs
//!   configured values from every tool result (content, metadata, diff and
//!   error text), so secrets read back by `read`/`grep`/MCP/browser tools are
//!   not handed to the model either.
//!
//! Injection and redaction are best-effort and scoped to the workspace:
//! global secrets apply everywhere, project secrets only to their canonical
//! workspace. Secrets are injected into foreground/background `bash` only — not
//! into MCP servers, LSP, browser tools or other child processes — while
//! redaction covers every tool result once [`RedactingTool`] is applied.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use opencode_core::permission::PermissionAction;
use opencode_core::secret_redaction::Redactor;
use opencode_core::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use serde_json::Value;

/// Resolver for the effective env-secret map of one workspace.
///
/// `resolve` is called at every shell spawn (and every redacted tool call), so
/// implementations should re-read the backing store instead of caching a
/// snapshot from runtime construction. The error string must be a clean,
/// secret-free message (for example "env secret store … is corrupt").
pub trait EnvSecretProvider: Send + Sync + fmt::Debug {
    /// Effective secrets for the provider's workspace: global first, project
    /// overriding the same name. Never log or return this map anywhere else.
    fn resolve(&self) -> Result<BTreeMap<String, String>, String>;

    /// Values that must be redacted from model-facing output for this
    /// workspace. Defaults to the resolved map's values; stores may include
    /// values that are overridden by a project secret (they were configured
    /// for this workspace and can still appear in logs or files).
    fn redaction_values(&self) -> Result<Vec<String>, String> {
        Ok(self.resolve()?.into_values().collect())
    }

    /// Build a matcher including values captured before a rotation. Runtime
    /// providers can add protected credentials without exposing them through
    /// the shell environment or the list of environment secrets.
    fn output_redactor(&self, additional: &[String]) -> Result<Redactor, String> {
        let mut values = self.redaction_values()?;
        values.extend_from_slice(additional);
        self.credential_redactor(&values)
    }

    /// Include saved provider credentials without reading the environment
    /// secret store. This lets a short, ordinary file read still mask provider
    /// keys while a damaged environment secret store is being repaired.
    fn credential_redactor(&self, values: &[String]) -> Result<Redactor, String> {
        Ok(Redactor::new(values))
    }
}

/// Fixed in-memory provider used by tests and embedders.
#[derive(Debug, Clone, Default)]
pub struct StaticEnvSecrets {
    values: BTreeMap<String, String>,
}

impl StaticEnvSecrets {
    /// Build a provider from an explicit `NAME → value` map.
    pub fn new(values: BTreeMap<String, String>) -> Self {
        Self { values }
    }

    /// Convenience constructor from `(name, value)` pairs.
    pub fn from_pairs<I, N, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (N, V)>,
        N: Into<String>,
        V: Into<String>,
    {
        Self {
            values: pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        }
    }
}

impl EnvSecretProvider for StaticEnvSecrets {
    fn resolve(&self) -> Result<BTreeMap<String, String>, String> {
        Ok(self.values.clone())
    }
}

/// A failing provider used by tests: resolution always returns `message`.
#[derive(Debug, Clone)]
pub struct FailingEnvSecrets {
    message: String,
}

impl FailingEnvSecrets {
    /// Create a provider whose resolution always fails with `message`.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl EnvSecretProvider for FailingEnvSecrets {
    fn resolve(&self) -> Result<BTreeMap<String, String>, String> {
        Err(self.message.clone())
    }
}

/// Build a redactor over the values of an already-resolved secret map.
pub fn redactor_for(values: &BTreeMap<String, String>) -> Redactor {
    redactor_for_values(values.values())
}

/// Build a redactor over an explicit list of secret values.
pub fn redactor_for_values<'a, I>(values: I) -> Redactor
where
    I: IntoIterator<Item = &'a String>,
{
    Redactor::new(values)
}

type OutputHandler = dyn Fn(&ToolContext, &mut ToolOutput) + Send + Sync;

/// Transparent [`Tool`] decorator that scrubs configured env-secret values from
/// everything the wrapped tool returns to the model.
///
/// The decorator resolves the provider on every call (so rotations apply to the
/// next call) and is a pass-through when the provider resolves to no eligible
/// values. Standalone tools may use best-effort redaction without an output
/// handler. With a handler, incomplete redaction precludes caching. A failed
/// credential lookup always withholds the result from the runtime.
#[derive(Clone)]
pub struct RedactingTool {
    inner: Arc<dyn Tool>,
    provider: Arc<dyn EnvSecretProvider>,
    output_handler: Option<Arc<OutputHandler>>,
}

impl fmt::Debug for RedactingTool {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RedactingTool")
            .field("tool", &self.inner.name())
            .finish()
    }
}

impl RedactingTool {
    /// Wrap `inner` so its model-facing output is redacted with the values
    /// resolved by `provider`.
    pub fn new(inner: Arc<dyn Tool>, provider: Arc<dyn EnvSecretProvider>) -> Self {
        Self {
            inner,
            provider,
            output_handler: None,
        }
    }

    /// Process successful results only after secret resolution and redaction.
    pub fn with_output_handler(mut self, handler: Arc<OutputHandler>) -> Self {
        self.output_handler = Some(handler);
        self
    }

    /// The wrapped tool.
    pub fn inner(&self) -> &Arc<dyn Tool> {
        &self.inner
    }
}

#[async_trait]
impl Tool for RedactingTool {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn definition(&self) -> ToolDefinition {
        self.inner.definition()
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        self.inner.permission_action()
    }

    fn is_read_only(&self) -> bool {
        self.inner.is_read_only()
    }

    fn affected_paths(&self, args: &Value) -> Vec<PathBuf> {
        self.inner.affected_paths(args)
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        self.run_redacted(args, ctx, Default::default()).await
    }

    async fn execute_with_native_documents(
        &self,
        args: Value,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        self.run_redacted(
            args,
            ctx,
            opencode_core::ToolMediaSupport {
                documents: true,
                ..Default::default()
            },
        )
        .await
    }

    async fn execute_with_native_media(
        &self,
        args: Value,
        ctx: &ToolContext,
        support: opencode_core::ToolMediaSupport,
    ) -> Result<ToolOutput, ToolError> {
        self.run_redacted(args, ctx, support).await
    }
}

impl RedactingTool {
    async fn run_redacted(
        &self,
        args: Value,
        ctx: &ToolContext,
        support: opencode_core::ToolMediaSupport,
    ) -> Result<ToolOutput, ToolError> {
        let plain_file = self.name() == "read"
            && args
                .get("path")
                .and_then(Value::as_str)
                .is_some_and(|path| !path.contains("://"));
        let result = if support != opencode_core::ToolMediaSupport::default() {
            self.inner
                .execute_with_native_media(args, ctx, support)
                .await
        } else {
            self.inner.execute(args, ctx).await
        };
        let Ok(redactor) = self.provider.output_redactor(&[]) else {
            if self.output_handler.is_none() {
                return result;
            }
            if self.name() == "bash"
                && matches!(&result, Err(ToolError::Other(message)) if message.starts_with("could not load env secrets for shell injection:"))
            {
                return Err(ToolError::Other("could not load env secrets for shell injection: store unreadable or corrupt. Command not run.".into()));
            }
            // Preserve the plain-file recovery path. No log, cache, history,
            // tool failure, or large body may take this fallback.
            let short_file = plain_file
                && result.as_ref().is_ok_and(|output| {
                    output.content.len() <= crate::truncate::MAX_TOOL_OUTPUT_BYTES
                        && output.content.lines().count() <= crate::truncate::MAX_TOOL_OUTPUT_LINES
                });
            if short_file {
                if let (Ok(output), Ok(credentials)) =
                    (result, self.provider.credential_redactor(&[]))
                {
                    return Ok(redact_tool_output(output, &credentials));
                }
            }
            return Err(ToolError::Other(
                "Tool result withheld because credentials could not be safely redacted.".into(),
            ));
        };
        let mut output = match result {
            Ok(output) => redact_tool_output(output, &redactor),
            Err(error) => return Err(redact_tool_error(error, &redactor)),
        };
        if let Some(handler) = &self.output_handler {
            handler(ctx, &mut output);
        }
        Ok(output)
    }
}

/// Scrub a tool result's model-facing text (content, diff and metadata).
pub fn redact_tool_output(mut output: ToolOutput, redactor: &Redactor) -> ToolOutput {
    if !redactor.is_active() {
        return output;
    }
    output.content = redactor.redact(&output.content);
    output.diff = output.diff.map(|diff| redactor.redact(&diff));
    output.metadata = redact_json(output.metadata, redactor);
    output
}

/// Scrub every string (and object key) inside a JSON value.
pub fn redact_json(value: Value, redactor: &Redactor) -> Value {
    if !redactor.is_active() {
        return value;
    }
    match value {
        Value::String(text) => Value::String(redactor.redact(&text)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_json(item, redactor))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, item)| (redactor.redact(&key), redact_json(item, redactor)))
                .collect(),
        ),
        other => other,
    }
}

/// Scrub a [`ToolError`] while preserving its variant/shape, so callers that
/// match on error kinds (for example timeout tests) keep working.
pub fn redact_tool_error(error: ToolError, redactor: &Redactor) -> ToolError {
    if !redactor.is_active() {
        return error;
    }
    let scrub = |text: String| redactor.redact(&text);
    match error {
        ToolError::InvalidArguments(text) => ToolError::InvalidArguments(scrub(text)),
        ToolError::InvalidInput(text) => ToolError::InvalidInput(scrub(text)),
        ToolError::PermissionDenied { action, target } => ToolError::PermissionDenied {
            action,
            target: scrub(target),
        },
        ToolError::ReadRequired(text) => ToolError::ReadRequired(scrub(text)),
        ToolError::StaleFile(text) => ToolError::StaleFile(scrub(text)),
        ToolError::NotFound(text) => ToolError::NotFound(scrub(text)),
        ToolError::Io(text) => ToolError::Io(scrub(text)),
        ToolError::Cancelled => ToolError::Cancelled,
        ToolError::Timeout(text) => ToolError::Timeout(scrub(text)),
        ToolError::Snapshot(text) => ToolError::Snapshot(scrub(text)),
        ToolError::Unsupported(text) => ToolError::Unsupported(scrub(text)),
        ToolError::Other(text) => ToolError::Other(scrub(text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn static_provider_returns_the_map_and_failing_provider_errors() {
        let provider = StaticEnvSecrets::from_pairs([("TOKEN", "secret-value-1")]);
        assert_eq!(
            provider
                .resolve()
                .expect("resolve")
                .get("TOKEN")
                .map(String::as_str),
            Some("secret-value-1")
        );
        let failing = FailingEnvSecrets::new("store is corrupt");
        assert_eq!(failing.resolve().expect_err("fails"), "store is corrupt");
    }

    #[test]
    fn tool_error_redaction_preserves_the_variant() {
        let redactor = Redactor::new(["super-secret-value"]);
        let error = redact_tool_error(
            ToolError::Timeout("partial output super-secret-value".to_owned()),
            &redactor,
        );
        assert!(matches!(error, ToolError::Timeout(_)));
        assert_eq!(error.to_string(), "timed out: partial output ***");
        let denied = redact_tool_error(
            ToolError::PermissionDenied {
                action: PermissionAction::Shell,
                target: "echo super-secret-value".to_owned(),
            },
            &redactor,
        );
        assert!(matches!(denied, ToolError::PermissionDenied { .. }));
        assert_eq!(
            denied.to_string(),
            "permission denied for shell on echo ***"
        );
        assert!(matches!(
            redact_tool_error(ToolError::Cancelled, &redactor),
            ToolError::Cancelled
        ));
    }

    #[test]
    fn redact_json_scrubs_strings_keys_and_nested_values() {
        let redactor = Redactor::new(["super-secret-value"]);
        let value = json!({
            "stdout": "x super-secret-value y",
            "nested": ["ok", "super-secret-value"],
            "count": 3,
            "super-secret-value-key": true
        });
        let scrubbed = redact_json(value, &redactor);
        assert_eq!(scrubbed["stdout"], "x *** y");
        assert_eq!(scrubbed["nested"][1], "***");
        assert_eq!(scrubbed["count"], 3);
        assert!(scrubbed.get("***-key").is_some());
    }

    #[test]
    fn redact_tool_output_scrubs_content_diff_and_metadata() {
        let redactor = Redactor::new(["super-secret-value"]);
        let output = ToolOutput {
            content: "line super-secret-value".to_owned(),
            diff: Some("+super-secret-value".to_owned()),
            metadata: json!({"out": "super-secret-value"}),
            truncated: false,
            documents: Vec::new(),
            recordings: Vec::new(),
            images: Vec::new(),
        };
        let scrubbed = redact_tool_output(output, &redactor);
        assert_eq!(scrubbed.content, "line ***");
        assert_eq!(scrubbed.diff.as_deref(), Some("+***"));
        assert_eq!(scrubbed.metadata["out"], "***");
    }
}
