//! Explicit, read-only model discovery for a user-selected gateway.
//! Never invoked by catalog loading or project configuration. Nothing from
//! the response controls another request's origin, path or authorization.

use opencode_core::ReasoningEffort;
use reqwest::{header, redirect, Client, Url};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, net::IpAddr, time::Duration};
use thiserror::Error;

mod local;
mod models;
mod ollama;
mod routers;

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 16;
const MAX_ENTRIES: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(15);

/// The expected schema, chosen by the user rather than inferred from a URL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[serde(rename = "openai")]
    OpenAi,
    #[serde(rename = "litellm")]
    LiteLlm,
    #[serde(rename = "lmstudio")]
    LmStudio,
    Ollama,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Models,
    ModelInfo,
    Fallback,
    #[serde(rename = "lmstudio")]
    LmStudio,
    Ollama,
}

/// Strictly projected fields. In particular never forward arbitrary provider
/// names, URLs, custom headers, deployment configs or API key values.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredModel {
    pub id: String,
    pub upstream: Option<String>,
    pub context_window: Option<u32>,
    /// Explicit prompt limit, independent of total context and completion limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_input: Option<u32>,
    pub max_output: Option<u32>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub pdf: Option<bool>,
    pub reasoning: Option<bool>,
    pub efforts: Option<Vec<ReasoningEffort>>,
    pub input_cost_per_mtok: Option<f64>,
    pub output_cost_per_mtok: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub source: Source,
    pub models: Vec<DiscoveredModel>,
    /// Non-chat, invalid and duplicate deployments are not separate choices.
    pub omitted: usize,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DiscoveryError {
    #[error("Use a provider API base URL with HTTPS, or HTTP on localhost. Leave out credentials, query parameters and fragments.")]
    Endpoint,
    #[error(
        "Local model discovery requires a loopback HTTP or HTTPS chat base URL ending in /v1."
    )]
    LocalEndpoint,
    #[error("Ollama discovery requires an anonymous request. Leave out the API key.")]
    AnonymousOnly,
    #[error("The API key is not a valid request header.")]
    Credential,
    #[error("Could not reach the model list. Check the base URL and the provider connection.")]
    Transport,
    #[error("Model discovery timed out.")]
    Timeout,
    #[error("The gateway redirected model discovery. Enter its final API base URL directly.")]
    Redirect,
    #[error("The gateway refused model discovery (HTTP {0}). Check the key and its access to the model list.")]
    Denied(u16),
    #[error("The gateway could not list its models (HTTP {0}).")]
    Status(u16),
    #[error("The gateway returned an invalid model list. Check the API base URL and format.")]
    InvalidList,
    #[error("The gateway model list exceeds the discovery limit. Enter model IDs manually.")]
    TooLarge,
}

fn loopback(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

/// Validate the common base URL syntax without performing a network
/// request. Users may manually configure a private network endpoint.
/// Discovery additionally enforces HTTPS outside loopback.
pub fn parse_gateway_base(raw: &str) -> Result<Url, DiscoveryError> {
    let invalid = DiscoveryError::Endpoint;
    let raw = raw.trim();
    if raw.len() > 2048
        || raw.contains(['\\', '?', '#', '@', '%'])
        || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || raw.split('/').any(|s| matches!(s, "." | ".."))
    {
        return Err(invalid);
    }
    let Some((scheme, host_path)) = raw.split_once("://") else {
        return Err(invalid);
    };
    if !matches!(scheme, "https" | "http")
        || host_path.is_empty()
        || host_path.starts_with('/')
        || host_path
            .split('/')
            .next()
            .is_some_and(|host| host.ends_with(':'))
        || host_path.contains("://")
    {
        return Err(invalid);
    }
    let url = Url::parse(raw).map_err(|_| DiscoveryError::Endpoint)?;
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
    {
        return Err(invalid);
    }
    Ok(url)
}

/// Use the same transport policy for new credentials and model discovery.
/// A manually configured server can also be used without a credential.
pub fn accepts_new_credentials(url: &Url) -> bool {
    url.scheme() == "https" || (url.scheme() == "http" && loopback(url))
}

fn endpoint(raw: &str, source: Source) -> Result<Url, DiscoveryError> {
    if source == Source::LmStudio {
        return local::endpoint(raw, local::Api::LmStudio);
    }
    if source == Source::Ollama {
        return local::endpoint(raw, local::Api::OllamaTags);
    }
    let mut url = parse_gateway_base(raw)?;
    if !accepts_new_credentials(&url) {
        return Err(DiscoveryError::Endpoint);
    }
    let path = url.path().trim_end_matches('/');
    let path = path
        .strip_suffix("/responses")
        .or_else(|| path.strip_suffix("/chat/completions"))
        .unwrap_or(path);
    let path = if source == Source::ModelInfo {
        format!("{}/v1/model/info", path.strip_suffix("/v1").unwrap_or(path))
    } else {
        format!("{path}/models")
    };
    url.set_path(&path);
    Ok(url)
}

fn network(error: reqwest::Error) -> DiscoveryError {
    if error.is_timeout() {
        DiscoveryError::Timeout
    } else {
        DiscoveryError::Transport
    }
}

struct Request<'a> {
    client: Client,
    base: &'a str,
    auth: Option<header::HeaderValue>,
    remaining: usize,
}

impl Request<'_> {
    async fn page(&mut self, url: Url) -> Result<serde_json::Value, DiscoveryError> {
        let mut request = self
            .client
            .get(url)
            .header(header::ACCEPT, "application/json");
        if let Some(auth) = &self.auth {
            request = request.header(header::AUTHORIZATION, auth);
        }
        self.read(request).await
    }

    async fn read(
        &mut self,
        request: reqwest::RequestBuilder,
    ) -> Result<serde_json::Value, DiscoveryError> {
        if self.remaining == 0 {
            return Err(DiscoveryError::TooLarge);
        }
        let mut response = request.send().await.map_err(network)?;
        let status = response.status();
        if !status.is_success() {
            return Err(match status.as_u16() {
                300..=399 => DiscoveryError::Redirect,
                n @ (401 | 403) => DiscoveryError::Denied(n),
                n => DiscoveryError::Status(n),
            });
        }
        if response
            .content_length()
            .is_some_and(|n| n > self.remaining as u64)
        {
            return Err(DiscoveryError::TooLarge);
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            self.remaining = self
                .remaining
                .checked_sub(chunk.len())
                .ok_or(DiscoveryError::TooLarge)?;
            data.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&data).map_err(|_| DiscoveryError::InvalidList)
    }

    async fn list(&mut self, source: Source, key: &str) -> Result<Preview, DiscoveryError> {
        let mut catalog = models::Collector::for_base(self.base);
        let mut schema = source;
        let mut seen = HashSet::new();
        let mut next: Option<(&str, String)> = None;
        for _ in 0..MAX_PAGES {
            let mut url = endpoint(self.base, source)?;
            if let Some((field, value)) = &next {
                url.query_pairs_mut().append_pair(field, value);
            }
            let mut page = self.page(url).await?;
            let data = page
                .get_mut(if source == Source::LmStudio {
                    "models"
                } else {
                    "data"
                })
                .and_then(|v| v.as_array_mut())
                .ok_or(DiscoveryError::InvalidList)?;
            if data.len() > MAX_ENTRIES - catalog.count {
                return Err(DiscoveryError::TooLarge);
            }
            if source == Source::ModelInfo
                && !data.is_empty()
                && !data.iter().any(|r| r.get("model_name").is_some())
            {
                // Some proxies answer every route with their plain models list.
                if (catalog.count > 0 && schema == Source::ModelInfo)
                    || !data.iter().all(|r| r.get("id").is_some())
                {
                    return Err(DiscoveryError::InvalidList);
                }
                schema = Source::Fallback;
            }
            let last = data
                .last()
                .and_then(|v| v.get("id")?.as_str())
                .map(str::to_owned);
            for item in data.drain(..) {
                catalog.add(item, schema, key);
            }
            let (field, cursor) = if page["has_more"].as_bool() == Some(true) {
                (
                    "after",
                    page["last_id"]
                        .as_str()
                        .or(last.as_deref())
                        .ok_or(DiscoveryError::InvalidList)?,
                )
            } else if let Some(token) = page["next_page_token"].as_str().filter(|s| !s.is_empty()) {
                ("page_token", token)
            } else {
                return catalog.finish(schema);
            };
            // The native LM Studio list is a single GET without parameters.
            if source == Source::LmStudio
                || cursor.is_empty()
                || cursor.len() > 512
                || cursor.contains(char::is_control)
                || (!key.is_empty() && cursor.contains(key))
                || !seen.insert(cursor.to_owned())
            {
                return Err(DiscoveryError::InvalidList);
            }
            next = Some((field, cursor.to_owned()));
        }
        Err(DiscoveryError::TooLarge)
    }
}

/// Load only the chosen model list. A LiteLLM key without access to deployment
/// info may still have permission to list aliases on the same gateway.
pub async fn discover(
    base: &str,
    format: Format,
    api_key: Option<&str>,
) -> Result<Preview, DiscoveryError> {
    discover_in_workspace(base, format, api_key, None).await
}

/// Also exclude any launch-time trust file inside the active project.
/// The workspace is a native path supplied by the host, never a gateway.
pub async fn discover_in_workspace(
    base: &str,
    format: Format,
    api_key: Option<&str>,
    workspace: Option<&std::path::Path>,
) -> Result<Preview, DiscoveryError> {
    let source = match format {
        Format::OpenAi => Source::Models,
        Format::LiteLlm => Source::ModelInfo,
        Format::LmStudio => Source::LmStudio,
        Format::Ollama => Source::Ollama,
    };
    let url = endpoint(base, source)?;
    let key = match (source, api_key.unwrap_or("").trim()) {
        (Source::LmStudio | Source::Ollama, "local-no-key") => "",
        (Source::Ollama, key) if !key.is_empty() => return Err(DiscoveryError::AnonymousOnly),
        (_, key) => key,
    };
    let auth = if key.is_empty() {
        None
    } else {
        if key.len() > 8192 || key.contains(char::is_control) {
            return Err(DiscoveryError::Credential);
        }
        let mut value = header::HeaderValue::from_str(&format!("Bearer {key}"))
            .map_err(|_| DiscoveryError::Credential)?;
        value.set_sensitive(true);
        Some(value)
    };
    let client = || {
        let mut builder = Client::builder()
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(6))
            .timeout(TIMEOUT);
        if loopback(&url) {
            builder = builder.no_proxy();
        }
        if matches!(source, Source::LmStudio | Source::Ollama) {
            // Count each metadata operation once, including protocol errors.
            // Keep the original authority while constraining both localhost
            // address families independently of system name resolution.
            builder = builder.retry(reqwest::retry::never()).resolve_to_addrs(
                "localhost",
                &[
                    (std::net::Ipv6Addr::LOCALHOST, 0).into(),
                    (std::net::Ipv4Addr::LOCALHOST, 0).into(),
                ],
            );
        }
        builder
    };
    let roots = super::provider_roots::for_provider(base, workspace);
    let client = if roots.is_empty() {
        client().build()
    } else {
        client()
            .tls_certs_merge(roots)
            .build()
            .or_else(|_| client().build())
    }
    .map_err(network)?;
    let mut request = Request {
        client,
        base,
        auth,
        remaining: MAX_BYTES,
    };
    tokio::time::timeout(TIMEOUT, async {
        if source == Source::Ollama {
            return ollama::list(&mut request, url).await;
        }
        match request.list(source, key).await {
            Err(DiscoveryError::Denied(_) | DiscoveryError::Status(404 | 405))
                if source == Source::ModelInfo =>
            {
                request.list(Source::Fallback, key).await
            }
            result => result,
        }
    })
    .await
    .map_err(|_| DiscoveryError::Timeout)?
}
