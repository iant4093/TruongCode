//! Model routing supplied by a host that owns catalog and credential resolution.
use crate::{ModelSpec, Provider, ReasoningEffort, ToolError};
use std::sync::Arc;

/// A concrete, configured model for this delegation only.
pub struct ChildModel {
    pub provider: Arc<dyn Provider>,
    pub model: ModelSpec,
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Resolves explicit subagent overrides. Arbitrary provider URLs or credentials
/// are never accepted as tool parameters.
pub trait ChildModelResolver: Send + Sync {
    fn models(&self) -> Vec<String>;
    /// Optional compact capabilities for an already authorized catalog entry.
    fn describe(&self, _id: &str) -> Option<String> {
        None
    }
    fn resolve(&self, id: &str) -> Result<ChildModel, ToolError>;
    fn system_prompt(&self, _agent: &str, _model: &ModelSpec) -> Option<String> {
        None
    }
}

/// Only catalog spellings can reach an approval dialog.
pub(super) fn check_id(id: &str) -> Result<(), ToolError> {
    if id.is_empty()
        || id.len() > 530
        || id.contains("://")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-~:+#".contains(&b))
    {
        return Err(ToolError::InvalidArguments(
            "Expected a catalog model ID with an optional #variant.".into(),
        ));
    }
    Ok(())
}

pub(super) fn page(
    resolver: &dyn ChildModelResolver,
    query: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<crate::ToolOutput, ToolError> {
    let offset = offset.unwrap_or(1);
    let limit = limit.unwrap_or(20);
    let query = query.unwrap_or_default().trim();
    if offset == 0
        || !(1..=50).contains(&limit)
        || query.len() > 160
        || query.contains(char::is_control)
    {
        return Err(ToolError::InvalidArguments(
            "Use positive offset, limit 1–50 and a short single-line model query.".into(),
        ));
    }
    let query = query.to_ascii_lowercase();
    let mut matching = resolver
        .models()
        .into_iter()
        .filter(|id| id.to_ascii_lowercase().contains(&query))
        .skip(offset - 1);
    let mut lines = Vec::new();
    for id in matching.by_ref().take(limit) {
        lines.push(match resolver.describe(&id) {
            Some(details) => format!("{id} · {details}"),
            None => id,
        });
    }
    if lines.is_empty() {
        return Ok(crate::ToolOutput::text(
            "No configured child models match this page.",
        ));
    }
    if matching.next().is_some() {
        lines.push(format!(
            "[Continue action=models with offset={} and the same query]",
            offset.saturating_add(limit)
        ));
    }
    Ok(crate::ToolOutput::text(lines.join("\n")))
}
