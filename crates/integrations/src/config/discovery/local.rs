//! Require an explicit OpenAI chat base ending in /v1 and resolve only
//! the selected inventory endpoint on the same local server.

use super::{loopback, parse_gateway_base, DiscoveredModel, DiscoveryError};
use reqwest::Url;
use serde_json::Value;

pub(super) enum Api {
    LmStudio,
    OllamaTags,
    OllamaShow,
}

pub(super) fn endpoint(raw: &str, api: Api) -> Result<Url, DiscoveryError> {
    use DiscoveryError::LocalEndpoint;

    let mut url = parse_gateway_base(raw).map_err(|_| LocalEndpoint)?;
    if !loopback(&url) || raw != raw.trim() {
        return Err(LocalEndpoint);
    }
    // Inspect the original spelling too. URL parsers can reinterpret
    // integer, shortened and octal IPv4 hostnames as loopback addresses.
    let (authority, path) = raw
        .split_once("://")
        .and_then(|(_, tail)| tail.split_once('/'))
        .ok_or(LocalEndpoint)?;
    let authority = authority.to_ascii_lowercase();
    let suffix = authority
        .strip_prefix(url.host_str().ok_or(LocalEndpoint)?)
        .ok_or(LocalEndpoint)?;
    if !suffix.is_empty() {
        let port = suffix.strip_prefix(':').ok_or(LocalEndpoint)?;
        if port.is_empty() || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(LocalEndpoint);
        }
    }
    // Never guess from a bare origin, a native API, or a completion URL.
    // Keep any explicit reverse-proxy prefix and never replace the authority.
    let path = path.strip_suffix('/').unwrap_or(path);
    let prefix =
        if path == "v1" {
            ""
        } else {
            let prefix = path.strip_suffix("/v1").ok_or(LocalEndpoint)?;
            if prefix.split('/').any(|segment| {
                segment.is_empty()
                    || !segment.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'~' | b'.')
                    })
            }) || prefix.rsplit('/').next().is_some_and(|last| {
                last.eq_ignore_ascii_case("api") || last.eq_ignore_ascii_case("v1")
            }) {
                return Err(LocalEndpoint);
            }
            prefix
        };
    let route = match api {
        Api::LmStudio => "/api/v1/models",
        Api::OllamaTags => "/api/tags",
        Api::OllamaShow => "/api/show",
    };
    if prefix.is_empty() {
        url.set_path(route);
    } else {
        url.set_path(&format!("/{prefix}{route}"));
    }
    Ok(url)
}

fn context(row: &Value) -> Option<u32> {
    let maximum = super::models::count(&row["max_context_length"]);
    let instances = row["loaded_instances"].as_array()?;
    if instances.is_empty() {
        return maximum;
    }
    // An unreadable loaded limit must never send the review back to
    // the larger theoretical maximum.
    instances
        .iter()
        .try_fold(maximum.unwrap_or(u32::MAX), |limit, loaded| {
            Some(limit.min(super::models::count(&loaded["config"]["context_length"])?))
        })
}

/// Project only the documented chat fields. Decision models, embeddings,
/// filenames, display names, route hints and provider settings stay out.
pub(super) fn lmstudio_model(id: &str, row: &Value) -> Option<DiscoveredModel> {
    (row["type"] == "llm").then(|| DiscoveredModel {
        id: id.to_owned(),
        upstream: None,
        context_window: context(row),
        max_input: None,
        max_output: None,
        tools: row["capabilities"]["trained_for_tool_use"].as_bool(),
        vision: row["capabilities"]["vision"].as_bool(),
        pdf: None,
        reasoning: None,
        efforts: None,
        input_cost_per_mtok: None,
        output_cost_per_mtok: None,
    })
}
