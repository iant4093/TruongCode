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
    /// The host verifies the selection, adds the public destination origin
    /// and checks the complete permission preview against trusted secrets.
    fn review_description(
        &self,
        _route: &super::ChildRoute,
        _details: &str,
        _prompt: &str,
    ) -> Option<String> {
        None
    }
    /// Trusted host route for the actual model, including implicit defaults.
    /// Used only for comparing completed workers, never sent to a provider.
    fn endpoint(&self, _provider: &str) -> Option<(crate::ProviderKind, &str)> {
        None
    }
    /// Serving provider for a listed route. The model's own namespace may
    /// name a different vendor, or the only unambiguous route may be bare.
    fn provider_id(&self, _id: &str) -> Option<&str> {
        None
    }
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
    provider: Option<&str>,
    offset: Option<usize>,
    limit: Option<usize>,
) -> Result<crate::ToolOutput, ToolError> {
    let offset = offset.unwrap_or(1);
    let limit = limit.unwrap_or(20);
    let query = query.unwrap_or_default();
    if provider.is_some_and(|id| {
        id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-~:+".contains(&b))
    }) {
        return Err(ToolError::InvalidArguments(
            "Use an exact serving provider ID for the model filter.".into(),
        ));
    }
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
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut matching = resolver
        .models()
        .into_iter()
        .filter(|id| {
            let route = resolver.provider_id(id);
            if provider
                .is_some_and(|filter| !route.is_some_and(|name| name.eq_ignore_ascii_case(filter)))
            {
                return false;
            }
            if terms.is_empty() {
                return true;
            }
            let qualified = match route {
                Some(name)
                    if !id
                        .strip_prefix(name)
                        .is_some_and(|suffix| suffix.starts_with('/')) =>
                {
                    format!("{name}/{id}")
                }
                _ => id.clone(),
            }
            .to_ascii_lowercase();
            terms.iter().all(|term| qualified.contains(term))
        })
        .skip(offset - 1);
    let mut lines = Vec::new();
    for id in matching.by_ref().take(limit) {
        let mut line = id.clone();
        if let Some(name) = resolver.provider_id(&id) {
            if !id
                .strip_prefix(name)
                .is_some_and(|suffix| suffix.starts_with('/'))
            {
                line.push_str(" · served by ");
                line.push_str(name);
            }
        }
        if let Some(details) = resolver.describe(&id) {
            line.push_str(" · ");
            line.push_str(&details);
        }
        lines.push(line);
    }
    if lines.is_empty() {
        return Ok(crate::ToolOutput::text(
            "No configured child models match this page.",
        ));
    }
    if matching.next().is_some() {
        lines.push(format!(
            "[Continue action=models with offset={} and the same query and provider filters]",
            offset.saturating_add(limit)
        ));
    }
    Ok(crate::ToolOutput::text(lines.join("\n")))
}
