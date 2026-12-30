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
    /// Resolve an agent's configured effort once for both worker approval
    /// and the actual request. An explicit per-call model uses `resolve`.
    fn configured_effort(
        &self,
        _agent: &str,
        inherited: Option<ReasoningEffort>,
    ) -> Result<Option<ReasoningEffort>, ToolError> {
        Ok(inherited)
    }
    fn resolve(&self, id: &str) -> Result<ChildModel, ToolError>;
    fn system_prompt(&self, _agent: &str, _model: &ModelSpec) -> Option<String> {
        None
    }
}

impl ChildModel {
    /// Literal model names and qualified catalog IDs from discovery. The
    /// host still resolves exact names and rejects unknown or ambiguous IDs.
    /// Keep variant selectors, endpoints, secrets and control characters
    /// out of model labels and permission previews.
    pub fn valid_route_id(id: &str) -> bool {
        !id.is_empty()
            && id.len() <= 513
            && !id.contains("..")
            && id.chars().all(|c| {
                (c.is_alphanumeric()
                    && !matches!(c, '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'))
                    || matches!(c, '_' | '.' | '/' | '-' | '~' | ':' | '+' | '@')
            })
            && id.split('/').all(|part| {
                !part.is_empty()
                    && part != "."
                    && !part.ends_with(':')
                    && ![
                        "file:",
                        "data:",
                        "http:",
                        "https:",
                        "mailto:",
                        "sk-",
                        "sk_",
                        "ghp_",
                        "github_pat_",
                        "xoxb-",
                        "AIza",
                    ]
                    .iter()
                    .any(|prefix| {
                        part.get(..prefix.len())
                            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
                    })
            })
    }
}

/// Only catalog spellings can reach an approval dialog.
pub(super) fn check_id(id: &str) -> Result<(), ToolError> {
    let (name, variant) = id
        .split_once('#')
        .map_or((id, None), |(name, variant)| (name, Some(variant)));
    if !ChildModel::valid_route_id(name)
        || variant.is_some_and(|value| {
            value.is_empty()
                || value.len() > 16
                || !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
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
    let query = query.to_lowercase();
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
            .to_lowercase();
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

#[cfg(test)]
mod route_tests {
    use super::*;

    #[test]
    fn overrides_accept_exact_discovered_model_spellings_and_one_variant() {
        for name in [
            "team/@org/模型-v3",
            "team/éclair@release",
            "@cf/name",
            "team/org/~alpha:free",
        ] {
            assert!(ChildModel::valid_route_id(name));
            assert!(check_id(&format!("{name}#high")).is_ok());
        }
        for bad in [
            "",
            "/model",
            "a//b",
            "name/../model",
            "name#high#low",
            "name#",
            "https://server",
            "team/file:/path",
            "team/DATA:text",
            "user name",
            "team/\\local",
            "model\u{202e}xyz",
            "model\u{3164}",
            "team/sk-internal",
            "model\nname",
            "id#user@name",
            "id#☁",
        ] {
            assert!(check_id(bad).is_err(), "{bad:?}");
        }
        assert!(check_id(&"a".repeat(514)).is_err());
    }
}
