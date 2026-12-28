//! A local Ollama server can forward cloud-tagged show requests. Only
//! request details for unambiguous installed names from its local tag list.
use super::{
    local, models::count, DiscoveredModel, DiscoveryError, Preview, Request, Source, MAX_ENTRIES,
};
use reqwest::{header, Url};
use serde_json::{json, Value};
use std::collections::BTreeMap;

const MAX_DETAILS: usize = 32;
const DEFAULT_CONTEXT: u32 = 4096;

fn component(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 80
        && part.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && !["sk-", "sk_", "ghp_", "github_pat_", "xoxb-", "aiza"]
            .iter()
            .any(|prefix| part.starts_with(prefix))
}

// Keep the exact wire spelling for the POST. Group aliases so an ambiguous
// name cannot gain access by appearing twice with different metadata.
fn identity(id: &str) -> Option<String> {
    if id.len() > 200 || id.contains("..") {
        return None;
    }
    let lower = id.to_ascii_lowercase();
    if lower.contains("cloud") || lower.ends_with(":local") {
        return None;
    }
    let model = if let Some((ns, rest)) = lower.split_once('/') {
        if !component(ns) || ns.contains('.') {
            return None;
        }
        rest
    } else {
        lower.as_str()
    };
    if !model.splitn(2, ':').all(component) {
        return None;
    }
    let key = lower.strip_prefix("library/").unwrap_or(&lower);
    Some(key.strip_suffix(":latest").unwrap_or(key).to_owned())
}

fn local_metadata(row: &Value) -> bool {
    let Some(fields) = row.as_object() else {
        return false;
    };
    fields.keys().all(|key| {
        let key = key.to_ascii_lowercase();
        !key.contains("remote") && !key.contains("cloud")
    }) && fields.get("error").is_none()
        && fields.get("source").is_none_or(|source| source == "local")
        && fields.get("parent_model").is_none_or(|parent| {
            parent
                .as_str()
                .is_some_and(|name| !name.to_ascii_lowercase().contains("cloud"))
        })
}

fn local_row(row: &Value) -> bool {
    local_metadata(row) && row.get("details").is_none_or(local_metadata)
}

fn installed(rows: &[Value]) -> impl Iterator<Item = &str> {
    let mut tags = BTreeMap::new();
    for row in rows {
        let name = row["name"].as_str();
        let model = row["model"].as_str();
        if name != model {
            for key in [name, model].into_iter().flatten().filter_map(identity) {
                tags.insert(key, None);
            }
            continue;
        }
        let Some(id) = name else { continue };
        let Some(key) = identity(id) else { continue };
        let item = row["digest"]
            .as_str()
            .filter(|digest| {
                !digest.is_empty()
                    && digest.len() <= 128
                    && digest.bytes().all(|b| b.is_ascii_graphic())
                    && row["size"].as_u64().is_some_and(|size| size > 0)
                    && local_row(row)
            })
            .map(|digest| (id, digest));
        tags.entry(key)
            .and_modify(|seen| {
                if *seen != item {
                    *seen = None;
                }
            })
            .or_insert(item);
    }
    tags.into_values().flatten().map(|(id, _)| id)
}

fn context(data: &Value) -> u32 {
    // The architecture's context_length is a ceiling. It need not equal
    // the actual allocation, which depends on the host and model settings.
    let ceiling = data["model_info"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, _)| key.ends_with(".context_length"))
        .filter_map(|(_, value)| count(value))
        .min()
        .unwrap_or(u32::MAX);
    let configured = data["parameters"]
        .as_str()
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| {
            let mut tokens = line.split_ascii_whitespace();
            if tokens.next()? != "num_ctx" {
                return None;
            }
            let value = tokens.next()?.parse::<u32>().ok()?;
            (value > 0 && tokens.next().is_none()).then_some(value)
        });
    configured
        .chain(count(&data["serving_context_length"]))
        .min()
        .unwrap_or(DEFAULT_CONTEXT)
        .min(ceiling)
}

fn project(id: &str, data: &Value) -> Option<DiscoveredModel> {
    if !local_row(data)
        || ["name", "model"]
            .iter()
            .any(|key| data.get(*key).is_some_and(|name| name != id))
    {
        return None;
    }
    let caps = data["capabilities"].as_array()?;
    if caps.len() > 32
        || !caps.iter().any(|value| value == "completion")
        || caps.iter().any(|value| !value.is_string())
    {
        return None;
    }
    Some(DiscoveredModel {
        id: id.to_owned(),
        upstream: None,
        context_window: Some(context(data)),
        max_input: None,
        max_output: None,
        tools: Some(caps.iter().any(|value| value == "tools")),
        vision: Some(caps.iter().any(|value| value == "vision")),
        pdf: None,
        reasoning: None,
        efforts: None,
        input_cost_per_mtok: None,
        output_cost_per_mtok: None,
    })
}

pub(super) async fn list(request: &mut Request<'_>, url: Url) -> Result<Preview, DiscoveryError> {
    let show = local::endpoint(request.base, local::Api::OllamaShow)?;
    let page = request.page(url).await?;
    let rows = page["models"]
        .as_array()
        .ok_or(DiscoveryError::InvalidList)?;
    if rows.len() > MAX_ENTRIES {
        return Err(DiscoveryError::TooLarge);
    }
    if !local_metadata(&page)
        || page["has_more"] == true
        || page.get("next_page_token").is_some()
        || (!rows.is_empty()
            && !rows
                .iter()
                .any(|row| row["model"].is_string() || row["name"].is_string()))
    {
        return Err(DiscoveryError::InvalidList);
    }
    let mut models = Vec::new();
    for id in installed(rows).take(MAX_DETAILS) {
        let post = request
            .client
            .post(show.clone())
            .header(header::ACCEPT, "application/json")
            .json(&json!({"model":id}));
        let details = match request.read(post).await {
            // A model may have been removed between the list and the read.
            Err(DiscoveryError::Status(404)) => continue,
            result => result?,
        };
        if let Some(model) = project(id, &details) {
            models.push(model);
        }
    }
    Ok(Preview {
        source: Source::Ollama,
        omitted: rows.len() - models.len(),
        models,
    })
}
