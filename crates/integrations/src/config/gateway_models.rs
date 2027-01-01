//! Public gateway model reviews. Only an exact catalog route may use its
//! anonymous listing. A choice carries the projected fields the user saw,
//! never a provider URL, key, prompt, or editable deployment description.

use super::{
    catalog_from_source,
    discovery::{self, DiscoveredModel, DiscoveryError, Format, Preview, Source},
    ConfigPaths,
};
use opencode_core::{
    ImageInput, InputMedia, ModelCatalog, ModelSpec, PdfInput, ProviderKind, ProviderSpec,
    ReasoningEffort,
};
use serde::Serialize;
use std::{collections::HashSet, num::NonZeroU32, path::Path};
use toml_edit::{DocumentMut, InlineTable, Item, TableLike};

#[cfg(test)]
mod tests;

/// These public endpoints are independent of any saved URL or profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gateway {
    OpenRouter,
    Vercel,
}

impl Gateway {
    fn binding(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::OpenRouter => (
                "openrouter",
                "https://openrouter.ai/api/v1",
                "OPENROUTER_API_KEY",
            ),
            Self::Vercel => (
                "vercel",
                "https://ai-gateway.vercel.sh/v1",
                "AI_GATEWAY_API_KEY",
            ),
        }
    }

    pub fn provider(self) -> &'static str {
        self.binding().0
    }

    pub fn from_catalog(catalog: &ModelCatalog, provider: &str) -> Option<Self> {
        let mut routes = catalog
            .providers
            .iter()
            .filter(|p| p.id.eq_ignore_ascii_case(provider));
        let route = routes.next()?;
        if routes.next().is_some()
            || route.api.is_some()
            || route.id != provider
            || route.kind != ProviderKind::OpenAiCompat
        {
            return None;
        }
        let base = route.base_url.strip_suffix('/').unwrap_or(&route.base_url);
        [Self::OpenRouter, Self::Vercel]
            .into_iter()
            .find(|gateway| gateway.binding() == (provider, base, route.api_key_env.as_str()))
    }

    pub async fn fetch(self, workspace: &Path) -> Result<Preview, DiscoveryError> {
        discovery::discover_in_workspace(self.binding().1, Format::OpenAi, None, Some(workspace))
            .await
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    #[serde(skip)]
    gateway: Gateway,
    local_id: String,
    #[serde(flatten)]
    model: DiscoveredModel,
}

pub struct Choices {
    pub models: Vec<Candidate>,
    pub omitted: usize,
}

/// Reserve literal IDs, including historical entries, and every selector
/// that could have been saved as provider/model. A wire ID can appear on
/// multiple providers. The new selection must still have a unique owner.
struct Reserved<'a> {
    keys: HashSet<String>,
    wires: HashSet<&'a str>,
}

fn rolling_route(gateway: Gateway, vendor: &str, leaf: &str) -> bool {
    let Some(vendor) = vendor.strip_prefix('~') else {
        return false;
    };
    let name = match leaf.split_once(':') {
        Some((name, "tee" | "free")) => name,
        None => leaf,
        _ => return false,
    };
    let starts_alphanumeric = |s: &str| s.starts_with(|c: char| c.is_ascii_alphanumeric());
    let component = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    gateway == Gateway::OpenRouter
        && starts_alphanumeric(vendor)
        && vendor.bytes().all(component)
        && starts_alphanumeric(name)
        && name.ends_with("-latest")
        && name.bytes().all(|b| component(b) || b == b'+')
}

impl<'a> Reserved<'a> {
    fn new(catalog: &'a ModelCatalog, provider: &'a ProviderSpec) -> Self {
        let mut keys = HashSet::new();
        let mut wires = HashSet::new();
        for row in &catalog.models {
            keys.insert(row.id.clone());
            keys.insert(format!("{}/{}", row.provider, row.id));
            if row.provider == provider.id {
                wires.insert(
                    provider
                        .model_aliases
                        .get(&row.id)
                        .unwrap_or(&row.id)
                        .as_str(),
                );
            }
        }
        Self { keys, wires }
    }

    fn candidate(&self, gateway: Gateway, mut model: DiscoveredModel) -> Option<Candidate> {
        let id = model.id.as_str();
        let (vendor, leaf) = id.split_once('/')?;
        // OpenRouter uses ~vendor/model-latest for a moving alias.
        // Its wire ID is literal. Never make it an unqualified selector
        // that a shell could expand as someone's home directory.
        let rolling = vendor.starts_with('~');
        if rolling && !rolling_route(gateway, vendor, leaf) {
            return None;
        }
        if id.len() > 200
            || vendor.is_empty()
            || leaf.is_empty()
            || id.contains("..")
            || id.contains("//")
            || id.ends_with('/')
            || (!rolling && !id.starts_with(|ch: char| ch.is_ascii_alphanumeric()))
            || id.trim_start_matches('~').split('/').any(|part| {
                ["sk-", "sk_", "ghp_", "github_pat_", "xoxb-", "AIza"]
                    .iter()
                    .any(|prefix| part.starts_with(prefix))
            })
            || !id
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || b"._-:/+@~".contains(&ch))
            || self.wires.contains(id)
            || model.upstream.is_some()
            || model.tools != Some(true)
            || !(1024..=10_000_000).contains(&model.context_window?)
            || !(1..=model.context_window?).contains(&model.max_output?)
            || model.max_input.is_some_and(|n| n == 0 || n > 10_000_000)
        {
            return None;
        }
        if let Some(levels) = model.efforts.as_deref() {
            if levels.len() > 6
                || levels.contains(&ReasoningEffort::Persistent)
                || (model.reasoning == Some(false) && !levels.is_empty())
                || levels
                    .iter()
                    .enumerate()
                    .any(|(i, item)| levels[..i].contains(item))
            {
                return None;
            }
        }
        let qualified = format!("{}/{id}", gateway.provider());
        if self.keys.contains(&qualified) {
            return None;
        }
        let local_id = if rolling || self.keys.contains(id) {
            if qualified.len() > 200 {
                return None;
            }
            qualified
        } else {
            id.to_owned()
        };
        // An unknown side of a price must not look free in cost estimates.
        if !matches!((model.input_cost_per_mtok, model.output_cost_per_mtok),
            (Some(i), Some(o)) if i.is_finite() && o.is_finite() && i >= 0.0 && o >= 0.0 && (i > 0.0 || o > 0.0))
        {
            model.input_cost_per_mtok = None;
            model.output_cost_per_mtok = None;
        }
        Some(Candidate {
            gateway,
            local_id,
            model,
        })
    }
}

/// The generic discovery parser already merges duplicate deployments. Also
/// decline ambiguous input from any other caller of this projection.
pub fn choices(catalog: &ModelCatalog, gateway: Gateway, preview: Preview) -> Choices {
    let total = preview.omitted.saturating_add(preview.models.len());
    let none = Choices {
        models: Vec::new(),
        omitted: total,
    };
    if preview.source != Source::Models
        || total > 4096
        || Gateway::from_catalog(catalog, gateway.provider()) != Some(gateway)
    {
        return none;
    }
    let Some(provider) = catalog.provider(gateway.provider()) else {
        return none;
    };
    let reserved = Reserved::new(catalog, provider);
    let mut seen = HashSet::new();
    let mut repeated = HashSet::new();
    for row in &preview.models {
        if !seen.insert(row.id.as_str()) {
            repeated.insert(row.id.clone());
        }
    }
    let mut models: Vec<_> = preview
        .models
        .into_iter()
        .filter(|row| !repeated.contains(&row.id))
        .filter_map(|model| reserved.candidate(gateway, model))
        .collect();
    // A qualified alias and another literal wire can otherwise share
    // one local ID in the same review. Neither route can be chosen safely.
    let mut ids = HashSet::new();
    let mut shared = HashSet::new();
    for candidate in &models {
        if !ids.insert(candidate.local_id()) {
            shared.insert(candidate.local_id.clone());
        }
    }
    models.retain(|candidate| !shared.contains(candidate.local_id()));
    Choices {
        omitted: total - models.len(),
        models,
    }
}

const STALE: &str = "The model list changed. Find models again.";
const EDIT: &str = "Could not preserve your model catalog. No model was added.";

impl Candidate {
    pub fn local_id(&self) -> &str {
        &self.local_id
    }
    pub fn model(&self) -> &DiscoveredModel {
        &self.model
    }
    pub fn provider(&self) -> &'static str {
        self.gateway.provider()
    }

    fn spec(&self) -> Option<ModelSpec> {
        let m = &self.model;
        let thinking = m
            .reasoning
            .unwrap_or_else(|| m.efforts.as_ref().is_some_and(|levels| !levels.is_empty()));
        let media = InputMedia {
            images: Some(if m.vision == Some(true) {
                [
                    ImageInput::Png,
                    ImageInput::Jpeg,
                    ImageInput::Gif,
                    ImageInput::Webp,
                ]
                .into_iter()
                .collect()
            } else {
                Default::default()
            }),
            // A gateway may bill for a separate parser. Never infer native
            // PDF input or enable an unadvertised fallback on new routes.
            pdf: Some(if m.pdf == Some(true) {
                PdfInput::Gateway
            } else {
                PdfInput::Unsupported
            }),
            ..Default::default()
        };
        Some(ModelSpec {
            id: self.local_id.clone(),
            release: None,
            provider: self.provider().to_owned(),
            context_window: m.context_window?,
            max_input: m.max_input.and_then(NonZeroU32::new),
            max_output: m.max_output?,
            supports_thinking: thinking,
            reasoning_efforts: if thinking {
                Some(m.efforts.clone().unwrap_or_default())
            } else {
                m.efforts.clone()
            },
            retired_replacement: None,
            input_media: Some(media),
            supports_tools: Some(true),
            edit_tools: None,
            supports_caching: false,
            input_cost_per_mtok: m.input_cost_per_mtok.unwrap_or_default(),
            output_cost_per_mtok: m.output_cost_per_mtok.unwrap_or_default(),
        })
    }

    /// Plan exactly one append. Verify all remaining catalog data after
    /// parsing the resulting document with the normal runtime loader.
    pub fn edited_catalog(
        &self,
        paths: &ConfigPaths,
        previous: Option<&str>,
        current: &ModelCatalog,
    ) -> Result<String, &'static str> {
        if paths.model_catalog.is_some()
            || Gateway::from_catalog(current, self.provider()) != Some(self.gateway)
            || catalog_from_source(paths, previous).as_ref().ok() != Some(current)
        {
            return Err(STALE);
        }
        let provider = current.provider(self.provider()).ok_or(STALE)?;
        if Reserved::new(current, provider)
            .candidate(self.gateway, self.model.clone())
            .as_ref()
            != Some(self)
        {
            return Err(STALE);
        }
        let mut expected = current.clone();
        let mut doc = previous
            .unwrap_or_default()
            .parse::<DocumentMut>()
            .map_err(|_| EDIT)?;
        if self.local_id != self.model.id {
            let next = expected
                .providers
                .iter_mut()
                .find(|p| p.id == self.provider())
                .ok_or(STALE)?;
            if next
                .model_aliases
                .insert(self.local_id.clone(), self.model.id.clone())
                .is_some()
            {
                return Err(STALE);
            }
            add_alias(&mut doc, next, &self.local_id, &self.model.id).ok_or(EDIT)?;
        }
        let spec = self.spec().ok_or(STALE)?;
        append_row(&mut doc, "models", &spec).ok_or(EDIT)?;
        expected.models.push(spec);
        let edited = doc.to_string();
        if catalog_from_source(paths, Some(&edited)).as_ref().ok() != Some(&expected) {
            return Err(EDIT);
        }
        Ok(edited)
    }
}

fn add_alias(
    doc: &mut DocumentMut,
    provider: &ProviderSpec,
    local: &str,
    remote: &str,
) -> Option<()> {
    let Some(rows) = doc.get_mut("providers") else {
        return append_row(doc, "providers", provider);
    };
    let mut found = None;
    let tables: Vec<&mut dyn TableLike> = match rows {
        Item::ArrayOfTables(entries) => entries
            .iter_mut()
            .map(|row| row as &mut dyn TableLike)
            .collect(),
        Item::Value(toml_edit::Value::Array(entries)) => entries
            .iter_mut()
            .filter_map(|v| v.as_inline_table_mut().map(|t| t as &mut dyn TableLike))
            .collect(),
        _ => return None,
    };
    for item in tables {
        if item.get("id").and_then(Item::as_str) == Some(provider.id.as_str()) {
            if found.is_some() {
                return None;
            }
            found = Some(item);
        }
    }
    let Some(row) = found else {
        return append_row(doc, "providers", provider);
    };
    if !row.contains_key("model_aliases") {
        row.insert("model_aliases", toml_edit::value(InlineTable::new()));
    }
    row.get_mut("model_aliases")?
        .as_table_like_mut()?
        .insert(local, toml_edit::value(remote))
        .is_none()
        .then_some(())
}

fn append_row(doc: &mut DocumentMut, name: &str, row: &impl Serialize) -> Option<()> {
    let text = toml::to_string(row).ok()?;
    // Drop document-relative table positions on the newly serialized
    // row. A nested input_media / model_aliases table from position 1
    // would otherwise attach to a different existing entry.
    let table = text
        .parse::<DocumentMut>()
        .ok()?
        .into_table()
        .into_inline_table();
    if !doc.contains_key(name) {
        doc.insert(name, Item::ArrayOfTables(Default::default()));
    }
    let rows = doc.get_mut(name)?;
    if let Some(entries) = rows.as_array_of_tables_mut() {
        entries.push(table.into_table());
    } else {
        rows.as_array_mut()?.push(table);
    }
    Some(())
}
