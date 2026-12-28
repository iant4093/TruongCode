//! Read-only lookup for primary chat and decision models. Expose a
//! projection of the catalog, never a provider configuration or secret.
use super::{child_models::CatalogModels, decisions};
use async_trait::async_trait;
use opencode_core::model::{ModelCatalog, ModelRelease};
use opencode_core::{
    agent::MAX_TOOL_OUTPUT_BYTES, ModelSpec, PermissionAction, Tool, ToolContext, ToolDefinition,
    ToolError, ToolOutput,
};
use opencode_integrations::config::model_pricing_known;
use opencode_tools::classify::{ClassifyTool, GeminiDecision};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};

pub(super) const NAME: &str = "models";

pub(super) fn tool(
    routes: Arc<CatalogModels>,
    classify: Option<Arc<ClassifyTool>>,
) -> Arc<dyn Tool> {
    Arc::new(Directory { routes, classify })
}
struct Directory {
    routes: Arc<CatalogModels>,
    classify: Option<Arc<ClassifyTool>>,
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    #[default]
    Chat,
    Decision,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Search {
    query: String,
    provider: Option<String>,
    #[serde(rename = "type")]
    kind: Kind,
    all: bool,
    offset: usize,
    limit: Option<usize>,
}

/// Published USD per million tokens. A fixed two-digit precision would
/// round some ordinary rates down to zero. Keep the shortest round-trip
/// decimal, padded to cents for conventional rates. Exponents bound the
/// output even for an extremely small or large custom rate.
pub(crate) fn catalog_rate(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "unknown".to_owned();
    }
    if value == 0.0 {
        return "0.00".to_owned();
    }
    if !(1e-8..1e16).contains(&value) {
        return format!("{value:e}");
    }
    let mut text = value.to_string();
    match text.split_once('.').map(|(_, fraction)| fraction.len()) {
        None => text.push_str(".00"),
        Some(1) => text.push('0'),
        _ => {}
    }
    text
}

// Match the bundled provider labels used by desktop onboarding and the
// picker. Custom catalog keys remain literal, including punctuation.
pub(crate) fn provider_name(provider: &str) -> &str {
    match provider {
        "anthropic" => "Anthropic",
        "openai" => "OpenAI",
        "meta" => "Meta",
        "google" => "Google",
        "deepseek" => "DeepSeek",
        "mistral" => "Mistral",
        "xai" => "xAI",
        "openrouter" => "OpenRouter",
        "opencode" => "OpenCode",
        "groq" => "Groq",
        "togetherai" => "Together AI",
        "fireworks" => "Fireworks AI",
        "cerebras" => "Cerebras",
        "vercel" => "Vercel AI Gateway",
        _ => provider,
    }
}

struct Entry<'a> {
    reference: String,
    model: &'a ModelSpec,
    release: Option<&'a ModelRelease>,
}

impl Entry<'_> {
    fn day(&self) -> Option<&str> {
        self.release.map(|release| release.released.as_str())
    }
}

impl Search {
    fn parse(args: Value) -> Result<Self, ToolError> {
        // Never reflect malformed keys or selectors back into history.
        let input: Self=serde_json::from_value(args).map_err(|_|ToolError::InvalidArguments(
            "Invalid arguments: use optional query, provider, type (chat or decision), all, offset and limit.".into()))?;
        if input.query.len() > 256
            || input.query.contains(char::is_control)
            || input.limit.is_some_and(|n| !(1..=100).contains(&n))
            || input.provider.as_ref().is_some_and(|p| {
                p.is_empty()
                    || p.trim() != p
                    || p.len() > 256
                    || !p
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-~:+ ".contains(&b))
            })
        {
            return Err(ToolError::InvalidArguments(
                "Invalid arguments: use a short single-line query, an exact provider ID or name and limit 1–100.".into()));
        }
        Ok(input)
    }

    fn page<'a>(
        &self,
        routes: Vec<(String, &'a ModelSpec)>,
        classify: bool,
        catalog: &'a ModelCatalog,
        own: &str,
    ) -> Result<ToolOutput, ToolError> {
        let terms = self.query.to_lowercase();
        let terms = terms.split_whitespace().collect::<Vec<_>>();
        if self.kind == Kind::Decision && own == decisions::GOOGLE {
            return self.google_decisions(
                classify && routes.iter().any(|(_, m)| m.provider == own),
                &terms,
            );
        }
        // Only exact local provider + ID pairs carry metadata. Do not
        // borrow the upstream model's label for an alias or a gateway.
        let releases: HashMap<_, _> = catalog
            .models
            .iter()
            .filter_map(|m| Some(((m.provider.as_str(), m.id.as_str()), m.release.as_ref()?)))
            .collect();
        let mut matches = routes
            .into_iter()
            .filter(|(_, model)| {
                if self.kind == Kind::Decision
                    && (!classify
                        || own != decisions::PROVIDER
                        || model.provider != decisions::PROVIDER
                        || model.id != decisions::DECISION_MODEL)
                {
                    return false;
                }
                if self.provider.as_ref().is_some_and(|p| {
                    !model.provider.eq_ignore_ascii_case(p)
                        && !provider_name(&model.provider).eq_ignore_ascii_case(p)
                }) {
                    return false;
                }
                true
            })
            .filter_map(|(reference, model)| {
                let release = releases
                    .get(&(model.provider.as_str(), model.id.as_str()))
                    .copied();
                if !terms.is_empty() {
                    let text = format!(
                        "{}/{} {} {} {}",
                        model.provider,
                        model.id,
                        provider_name(&model.provider),
                        release.map_or("", |r| r.name.as_str()),
                        release
                            .and_then(|r| r.family.as_deref())
                            .unwrap_or_default()
                    )
                    .to_lowercase();
                    if !terms.iter().all(|t| text.contains(t)) {
                        return None;
                    }
                }
                Some(Entry {
                    reference,
                    model,
                    release,
                })
            })
            .collect::<Vec<_>>();
        // The stable tie break is catalog order, including for undated
        // entries. Apply family filtering before pagination and totals.
        matches.sort_by(|a, b| {
            (a.model.provider != own)
                .cmp(&(b.model.provider != own))
                .then_with(|| a.model.provider.cmp(&b.model.provider))
                .then_with(|| b.day().cmp(&a.day()))
        });
        if !self.all && terms.is_empty() && self.kind == Kind::Chat {
            let mut newest = HashMap::new();
            matches.retain(|entry| {
                let Some(release) = entry.release else {
                    return true;
                };
                let Some(family) = release.family.as_deref() else {
                    return true;
                };
                let day = release.released.as_str();
                *newest
                    .entry((entry.model.provider.as_str(), family))
                    .or_insert(day)
                    == day
            });
        }
        self.encode(&matches, |item| {
            let model = item.model;
            let entry = match self.kind {
                Kind::Chat => chat(item, catalog),
                // Decision fees and capabilities are not chat pricing.
                Kind::Decision => {
                    json!({"id":item.reference,"name":model.id,"variants":[],"cost":null})
                }
            };
            (model.provider.as_str(), entry)
        })
    }

    // These classifiers are not chat models. In particular never expose
    // them to the chat picker, saved defaults or worker routing.
    fn google_decisions(&self, available: bool, terms: &[&str]) -> Result<ToolOutput, ToolError> {
        let mut matches = Vec::new();
        if available
            && self
                .provider
                .as_ref()
                .is_none_or(|p| p.eq_ignore_ascii_case(decisions::GOOGLE))
        {
            for version in GeminiDecision::ALL {
                let (name, day) = match version {
                    GeminiDecision::Two => ("Gemini Decision 2", "2026-12-15"),
                    GeminiDecision::One => ("Gemini Decision 1", "2026-11-11"),
                };
                let label = format!("{} {}", version.reference(), name).to_lowercase();
                if !terms.iter().all(|term| label.contains(term)) {
                    continue;
                }
                matches.push((version, name, day));
                if terms.is_empty() && !self.all {
                    break;
                }
            }
        }
        self.encode(&matches,|(version,name,released)|{
            // Standard text price: https://aistudio.google.com/docs/pricing#gemini-decision-2
            (decisions::GOOGLE,json!({
                "id":version.reference(),"name":name,"variants":[],"released":released,"family":"gemini-decision",
                "context_window":262144,"cost":{"input":0.1,"output":0.0}
            }))
        })
    }

    fn encode<T>(
        &self,
        matches: &[T],
        entry_for: impl Fn(&T) -> (&str, Value),
    ) -> Result<ToolOutput, ToolError> {
        let total = matches.len();
        let offset = self.offset.min(total);
        let mut count = self.limit.unwrap_or(20).min(total - offset);
        loop {
            let mut providers: Vec<Value> = Vec::new();
            for item in &matches[offset..offset + count] {
                let (provider, entry) = entry_for(item);
                if let Some(Value::Array(existing)) = providers
                    .iter_mut()
                    .find(|group| group["id"] == provider)
                    .and_then(|p| p.get_mut("models"))
                {
                    existing.push(entry);
                } else {
                    providers.push(
                        json!({"id":provider,"name":provider_name(provider),"models":[entry]}),
                    );
                }
            }
            let next = (offset + count < total).then_some(offset + count);
            let body = json!({"total":total,"next":next,"providers":providers}).to_string();
            // Preserve a complete JSON page and a usable continuation even
            // with long catalog IDs. Never let the output guard cut a row.
            if body.len() <= MAX_TOOL_OUTPUT_BYTES {
                let mut output = ToolOutput::text(body);
                output.metadata = json!({"total":total,"next":next});
                return Ok(output);
            }
            if count <= 1 {
                return Err(ToolError::InvalidInput(
                    "The model entry exceeds the output limit.".into(),
                ));
            }
            count /= 2;
        }
    }
}

fn chat(item: &Entry<'_>, catalog: &ModelCatalog) -> Value {
    let model = item.model;
    let known = model_pricing_known(catalog, model);
    let price = |cost: f64| known.then_some(cost);
    let variants = model
        .reasoning_efforts()
        .into_iter()
        .map(|e| e.as_str())
        .collect::<Vec<_>>();
    let mut row = json!({
        "id":item.reference,"name":item.release.map_or(&model.id,|r| &r.name),"variants":variants,
        "supports_tools":model.supports_tools,
        "context_window":model.context_window,"max_output":model.max_output,
        "input_media":model.input_media,
        "cost":{"input":price(model.input_cost_per_mtok),"output":price(model.output_cost_per_mtok)}
    });
    if model.max_input.is_some() {
        row["max_input"] = json!(model.input_window());
    }
    if let Some(release) = item.release {
        row["released"] = json!(release.released);
        if let Some(family) = &release.family {
            row["family"] = json!(family);
        }
    }
    row
}

#[async_trait]
impl Tool for Directory {
    fn name(&self) -> &str {
        NAME
    }
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(NAME,
            "Look up configured chat or decision IDs for a user-requested model. Own provider first. Use returned IDs exactly. Chat variants are #suffixes. Cost is USD per million tokens, null means unknown. Page using next as offset. No model request is made.",
            json!({"type":"object","additionalProperties":false,"properties":{
                "query":{"type":"string","maxLength":256,"description":"Space-separated terms matching provider, model ID, display name or family. Searches include older versions."},
                "provider":{"type":"string","maxLength":256,"description":"Exact provider ID or display name."},
                "type":{"type":"string","enum":["chat","decision"],"default":"chat"},
                "all":{"type":"boolean","description":"Include older releases. Browsing keeps the newest day per provider and family, including same-day siblings and all unversioned models."},
                "offset":{"type":"integer","minimum":0,"default":0},
                "limit":{"type":"integer","minimum":1,"maximum":100,"default":20}
            }}))
    }
    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Subagent)
    }
    fn is_read_only(&self) -> bool {
        true
    }
    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let search = Search::parse(args)?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        ctx.check_permission(PermissionAction::Subagent, "models")
            .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let (catalog, own) = self.routes.directory_catalog();
        let classify = match (&self.classify, search.kind) {
            (Some(tool), Kind::Decision) => tool.available().await,
            _ => false,
        };
        let page = search.page(self.routes.chat_routes(), classify, catalog, own)?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod rates {
    use super::catalog_rate;

    #[test]
    fn catalog_rates_keep_precision_and_bound_extreme_custom_values() {
        for (rate, expected) in [
            (0.0, "0.00"),
            (-0.0, "0.00"),
            (10.0, "10.00"),
            (1.5, "1.50"),
            (0.024, "0.024"),
            (0.144, "0.144"),
            (0.001, "0.001"),
            (0.00000001, "0.00000001"),
            (1e-20, "1e-20"),
        ] {
            assert_eq!(catalog_rate(rate), expected);
        }
        for rate in [
            f64::from_bits(1),
            f64::MIN_POSITIVE,
            1.2345678912345678e-8,
            1e16,
            f64::MAX,
        ] {
            let formatted = catalog_rate(rate);
            assert!(formatted.len() <= 26, "{formatted}");
            assert_eq!(formatted.parse::<f64>().unwrap(), rate);
        }
        for rate in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0001] {
            assert_eq!(catalog_rate(rate), "unknown");
        }
    }
}
