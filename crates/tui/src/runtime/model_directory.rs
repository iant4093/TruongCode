//! Read-only lookup for primary chat and decision models. Expose a
//! projection of the catalog, never a provider configuration or secret.
use super::{child_models::CatalogModels, decisions};
use async_trait::async_trait;
use opencode_core::{
    agent::MAX_TOOL_OUTPUT_BYTES, ModelSpec, PermissionAction, Tool, ToolContext, ToolDefinition,
    ToolError, ToolOutput,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) const NAME: &str = "models";

pub(super) fn tool(routes: Arc<CatalogModels>, classify: bool) -> Arc<dyn Tool> {
    Arc::new(Directory { routes, classify })
}
struct Directory {
    routes: Arc<CatalogModels>,
    classify: bool,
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
    // Local catalog entries are independently selectable. No family or
    // version dates are inferred from the spelling of a model ID.
    #[serde(rename = "all")]
    _all: bool,
    offset: usize,
    limit: Option<usize>,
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
                    || p.len() > 256
                    || !p
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_.-~:+".contains(&b))
            })
        {
            return Err(ToolError::InvalidArguments(
                "Invalid arguments: use a short single-line query, an exact provider ID and limit 1–100.".into()));
        }
        Ok(input)
    }

    fn page(
        &self,
        routes: Vec<(String, &ModelSpec)>,
        classify: bool,
    ) -> Result<ToolOutput, ToolError> {
        let terms = self.query.to_ascii_lowercase();
        let terms = terms.split_whitespace().collect::<Vec<_>>();
        let matches = routes
            .into_iter()
            .filter(|(_, model)| {
                if self.kind == Kind::Decision
                    && (!classify
                        || model.provider != decisions::PROVIDER
                        || model.id != decisions::DECISION_MODEL)
                {
                    return false;
                }
                if self
                    .provider
                    .as_ref()
                    .is_some_and(|p| !model.provider.eq_ignore_ascii_case(p))
                {
                    return false;
                }
                let qualified = format!("{}/{}", model.provider, model.id).to_ascii_lowercase();
                terms.iter().all(|t| qualified.contains(t))
            })
            .collect::<Vec<_>>();
        let total = matches.len();
        let offset = self.offset.min(total);
        let mut count = self.limit.unwrap_or(20).min(total - offset);
        loop {
            let mut providers: Vec<Value> = Vec::new();
            for (reference, model) in &matches[offset..offset + count] {
                let entry = match self.kind {
                    Kind::Chat => chat(reference, model),
                    // Decision fees and capabilities are not chat pricing.
                    Kind::Decision => {
                        json!({"id":reference,"name":model.id,"variants":[],"cost":null})
                    }
                };
                if let Some(Value::Array(existing)) = providers
                    .iter_mut()
                    .find(|group| group["id"] == model.provider)
                    .and_then(|p| p.get_mut("models"))
                {
                    existing.push(entry);
                } else {
                    providers.push(json!({"id":model.provider,"models":[entry]}));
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

fn chat(reference: &str, model: &ModelSpec) -> Value {
    let price = |cost: f64| (cost.is_finite() && cost > 0.0).then_some(cost);
    let variants = model
        .reasoning_efforts()
        .into_iter()
        .map(|e| e.as_str())
        .collect::<Vec<_>>();
    json!({
        "id":reference,"name":model.id,"variants":variants,
        "context_window":model.context_window,"max_output":model.max_output,
        "input_media":model.input_media,
        "cost":{"input":price(model.input_cost_per_mtok),"output":price(model.output_cost_per_mtok)}
    })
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
                "query":{"type":"string","maxLength":256,"description":"Space-separated terms matching the provider and model ID, in any order."},
                "provider":{"type":"string","maxLength":256,"description":"Exact provider ID."},
                "type":{"type":"string","enum":["chat","decision"],"default":"chat"},
                "all":{"type":"boolean","description":"Include all versions. Local catalogs list each configured version."},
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
        ctx.check_permission(PermissionAction::Subagent, "models")
            .await?;
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        search.page(self.routes.chat_routes(), self.classify)
    }
}

#[cfg(test)]
mod tests;
