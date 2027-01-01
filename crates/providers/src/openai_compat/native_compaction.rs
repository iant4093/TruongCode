//! Opt-in, standalone Responses compaction. The entire returned window is
//! private input for this route. Retained items must not be pruned, translated
//! into tools or forwarded to an alternate summary model.
//! <https://developers.openai.com/api/docs/guides/compaction>
//! <https://docs.grok.com/developers/advanced-api-usage/context-compaction>

use super::{
    responses_stream, CompletionRequest, Message, MessagePart, OpenAiCompatProvider, Protocol,
    ProviderError, Role, Scope,
};
use async_trait::async_trait;
use opencode_core::agent::{
    AuxiliaryMeter, NativeBoundary, NativeCheckpoint, NativeCompactor, MAX_CHECKPOINT_BYTES,
};
use opencode_core::{ProviderKind, ProviderReplay, ProviderSpec};
use serde_json::{json, Value};

const ROUTE: &str = "https://api.openai.com/v1/responses";
const XAI: &str = "https://api.x.ai/v1/responses";
const GROK: &str = "https://api.grok.com/v1/responses";
const GROK_MODEL: &str = "grok-4.7";
const RECORD: &str = "openai_responses_compaction";
const MAX_ITEMS: usize = 8192;

/// Match the exact credential host. Never send a request to the other
/// origin, even if both are operated by the same model provider.
fn route(provider: &str, base: &str, model: &str) -> Option<&'static str> {
    let base = base.strip_suffix('/').unwrap_or(base);
    if provider == "xai" && model == GROK_MODEL {
        return match base {
            "https://api.x.ai/v1" | XAI => Some(XAI),
            "https://api.grok.com/v1" | GROK => Some(GROK),
            _ => None,
        };
    }
    (provider == "openai"
        && base == ROUTE
        && matches!(
            model,
            "gpt-6.3-astra"
                | "gpt-6.2-astra"
                | "gpt-6-astra"
                | "gpt-6.2-sol"
                | "gpt-6.1-sol"
                | "gpt-6.1-terra"
                | "gpt-6-sol"
                | "gpt-6-luna"
                | "gpt-5.6-sol"
                | "gpt-5.6-terra"
                | "gpt-5.6-luna"
                | "gpt-5.5"
                | "gpt-5.5-pro"
                | "gpt-5.4"
                | "gpt-5.4-mini"
                | "gpt-5.2"
                | "gpt-5.2-pro"
        ))
    .then_some(ROUTE)
}

/// Catalog eligibility only. The provider verifies the active credential
/// and exact route again before issuing a request or restoring a window.
pub fn supports_native_compaction(provider: &ProviderSpec, model: &str) -> bool {
    provider.api.is_none()
        && provider.kind == ProviderKind::OpenAiCompat
        && !provider.model_aliases.contains_key(model)
        && route(&provider.id, &provider.base_url, model).is_some()
}

fn invalid() -> ProviderError {
    ProviderError::Other("The provider did not return a usable private context window. The saved conversation is unchanged.".into())
}

fn check_window(output: &Value) -> bool {
    let Some(items) = output.as_array() else {
        return false;
    };
    let mut compacted = false;
    if items.len() > MAX_ITEMS {
        return false;
    }
    for item in items {
        match item.get("type").and_then(Value::as_str) {
            Some("compaction") => {
                if item["encrypted_content"]
                    .as_str()
                    .is_none_or(|data| data.trim().is_empty())
                {
                    return false;
                }
                compacted = true;
            }
            None if item.get("type").is_none()
                && matches!(
                    item["role"].as_str(),
                    Some("user" | "assistant" | "system" | "developer")
                )
                && (item["content"].is_string() || item["content"].is_array()) => {}
            Some("configuration_update" | "") | None => return false,
            _ => {}
        }
    }
    compacted
}

fn seal(
    scope: &Scope,
    boundary: NativeBoundary,
    rows: &[&Message],
    output: Value,
) -> Option<ProviderReplay> {
    if !check_window(&output) {
        return None;
    }
    let tag = scope
        .checkpoint_tag(&("input", boundary, &output))?
        .to_hex()
        .to_string();
    let source = scope
        .checkpoint_tag(&("history", &tag, rows))?
        .to_hex()
        .to_string();
    Some(ProviderReplay {
        provider: RECORD.to_owned(),
        data: json!({"boundary":boundary,"output":output,"tag":tag,"source":source}),
    })
}

fn verified<'a>(
    scope: &Scope,
    state: &'a ProviderReplay,
    boundary: NativeBoundary,
) -> Option<&'a [Value]> {
    if state.provider != RECORD
        || state.data.as_object()?.len() != 4
        || serde_json::from_value::<NativeBoundary>(state.data["boundary"].clone()).ok()?
            != boundary
    {
        return None;
    }
    let output = &state.data["output"];
    let tag = blake3::Hash::from_hex(state.data["tag"].as_str()?).ok()?;
    (scope.checkpoint_tag(&("input", boundary, output))? == tag && check_window(output))
        .then_some(output.as_array()?.as_slice())
}

/// A private replacement can only occupy the first position, wrapped by
/// the runner after checking its source history. Re-verify at serialization.
pub(super) fn restore_input(
    messages: &[Message],
    scope: &Scope,
) -> Result<(Vec<Value>, usize), ProviderError> {
    let mut records = messages.iter().enumerate().flat_map(|(index, row)| {
        row.parts.iter().filter_map(move |part| match part {
            MessagePart::ProviderReplay(state) if state.provider == RECORD => Some((index, state)),
            _ => None,
        })
    });
    let Some((index, state)) = records.next() else {
        return Ok((Vec::new(), 0));
    };
    let row = &messages[index];
    let [MessagePart::Compaction {
        summary,
        compacted_up_to_message_id,
    }, MessagePart::ProviderReplay(_)] = row.parts.as_slice()
    else {
        return Err(invalid());
    };
    if index != 0
        || records.next().is_some()
        || row.role != Role::User
        || messages
            .iter()
            .any(|item| item.session_id != row.session_id)
    {
        return Err(invalid());
    }
    let boundary: NativeBoundary =
        serde_json::from_value(state.data["boundary"].clone()).map_err(|_| invalid())?;
    if boundary.id != row.id
        || boundary.session_id != row.session_id
        || boundary.created_at != row.created_at
        || boundary.cutoff != *compacted_up_to_message_id
    {
        return Err(invalid());
    }
    let mut input = verified(scope, state, boundary)
        .ok_or_else(invalid)?
        .to_vec();
    // A live task reminder is independent of the opaque input prefix.
    if !summary.is_empty() {
        input.push(json!({"role":"user","content":summary}));
    }
    Ok((input, 1))
}

fn native_input_limit(status: u16, body: &str) -> Option<ProviderError> {
    // The standalone endpoint returns JSON errors. Outside of an empty
    // payload rejection, reject incomplete, ambiguous or billed responses.
    if !body.trim().is_empty() {
        let detail = serde_json::from_str::<Value>(body).ok()?;
        let error = detail.get("error")?.as_object()?;
        if ["usage", "output", "cost", "response"]
            .iter()
            .any(|key| !detail[*key].is_null() || error.get(*key).is_some_and(|v| !v.is_null()))
        {
            return None;
        }
    }
    let limit = crate::response_error::input_limit(status, body)?;
    Some(ProviderError::Http {
        status,
        message: limit.diagnostic().to_owned(),
        retry_after: None,
    })
}

impl OpenAiCompatProvider {
    fn compaction_route(&self, model: &str) -> Option<&'static str> {
        if self.api.is_some()
            || self.model_aliases.contains_key(model)
            || matches!(self.config.api_key.trim(), "" | "public")
        {
            return None;
        }
        route(&self.provider_id, &self.config.base_url, model)
    }

    pub(super) fn compaction_available(&self, model: &str) -> bool {
        self.compaction_route(model).is_some()
    }

    /// Ordinary Grok requests keep the user's selected protocol. A runner
    /// explicitly using a native window needs Responses for this request.
    /// Restore_input verifies its position, route and signature before POST.
    pub(super) fn checkpoint_endpoint(
        &self,
        request: &CompletionRequest,
    ) -> Result<Option<&'static str>, ProviderError> {
        let has_window = request.messages.iter().flat_map(|m| &m.parts).any(
            |part| matches!(part,MessagePart::ProviderReplay(state) if state.provider==RECORD),
        );
        if has_window {
            return self
                .compaction_route(&request.model_id)
                .map(Some)
                .ok_or_else(invalid);
        }
        Ok(None)
    }

    fn compact_request(
        &self,
        request: &CompletionRequest,
        boundary: NativeBoundary,
    ) -> Result<(Scope, Value), ProviderError> {
        let Some(endpoint) = self.compaction_route(&request.model_id) else {
            return Err(ProviderError::Unsupported {
                message:
                    "Native compaction requires a supported direct OpenAI or xAI Responses model."
                        .into(),
            });
        };
        if request.messages.is_empty()
            || request.messages.iter().any(|row| {
                row.session_id != boundary.session_id
                    || row.parts.iter().any(|part| match part {
                        MessagePart::Image { .. }
                        | MessagePart::Document { .. }
                        | MessagePart::Recording { .. } => true,
                        MessagePart::ToolResult {
                            images,
                            documents,
                            recordings,
                            ..
                        } => !images.is_empty() || !documents.is_empty() || !recordings.is_empty(),
                        _ => false,
                    })
            })
        {
            return Err(invalid());
        }
        let (url, Protocol::Responses { scope, .. }, mut body) =
            self.prepare_at(request, false, endpoint.to_owned())?
        else {
            return Err(invalid());
        };
        if url != endpoint
            || !body["input"].as_array().is_some_and(|items| {
                !items.is_empty()
                    && !items
                        .iter()
                        .any(|item| item["type"] == "configuration_update")
            })
        {
            return Err(invalid());
        }
        // The xAI standalone endpoint accepts only model and input.
        // Generation, storage and priority controls belong to neither.
        body.as_object_mut().ok_or_else(invalid)?.retain(|key, _| {
            matches!(key.as_str(), "model" | "input")
                || (endpoint == ROUTE && matches!(key.as_str(), "instructions" | "tools"))
        });
        Ok((scope, body))
    }

    async fn send_compact(&self, url: &str, body: &Value) -> Result<Value, ProviderError> {
        let client = self.client.as_ref().map_err(Clone::clone)?;
        crate::timeout::api_key_header(&self.config.api_key)?;
        let send = client
            .post(url)
            .bearer_auth(&self.config.api_key)
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body)
            .send();
        let mut response = self
            .timeouts
            .wait_for_headers(send)
            .await?
            .map_err(|error| {
                crate::timeout::send_error(error, |_| {
                    "Could not reach the compaction endpoint. No retry was attempted.".into()
                })
            })?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            // Keep the provider's text private, including reflected input.
            // A generic HTTP 413 would trigger recovery even when the provider
            // explicitly vetoed a retry, so expose only confirmed input limits.
            let headers = response.headers();
            if matches!(status, 400 | 413 | 422)
                && !crate::timeout::retry_veto(headers)
                && !headers.contains_key(reqwest::header::RETRY_AFTER)
                && !headers.contains_key("retry-after-ms")
            {
                let body = self
                    .timeouts
                    .read_error(Self::read_error_body(response))
                    .await;
                if let Some(error) = native_input_limit(status, &body) {
                    return Err(error);
                }
            }
            return Err(ProviderError::Other(
                "The provider declined native compaction. The saved conversation is unchanged."
                    .into(),
            ));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_CHECKPOINT_BYTES as u64)
        {
            return Err(invalid());
        }
        tokio::time::timeout(self.timeouts.stream_idle, async move {
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| invalid())? {
                if chunk.len() > MAX_CHECKPOINT_BYTES.saturating_sub(data.len()) {
                    return Err(invalid());
                }
                data.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&data).map_err(|_| invalid())
        })
        .await
        .map_err(|_| ProviderError::Transport {
            message: "Timed out receiving the compacted context. No retry was attempted.".into(),
        })?
    }
}

fn finish(
    endpoint: &str,
    scope: &Scope,
    boundary: NativeBoundary,
    canonical: &[&Message],
    mut response: Value,
    meter: &mut AuxiliaryMeter<'_>,
) -> Result<ProviderReplay, ProviderError> {
    if let Some(usage) = responses_stream::response_usage(&response) {
        meter.observe(usage);
    }
    if response["object"] != "response.compaction" || !response["error"].is_null() {
        return Err(invalid());
    }
    if endpoint != ROUTE {
        // xAI returns one opaque item and no other retained rows. Keep it
        // verbatim. Do not accept hosted tools or a different model's input.
        if response["model"] != GROK_MODEL
            || !matches!(response["output"].as_array().map(Vec::as_slice),
            Some([item]) if item["type"]=="compaction" && item["id"].as_str().is_some_and(|id|!id.trim().is_empty()))
        {
            return Err(invalid());
        }
    }
    seal(scope, boundary, canonical, response["output"].take()).ok_or_else(invalid)
}

#[async_trait]
impl NativeCompactor for OpenAiCompatProvider {
    async fn compact_window(
        &self,
        request: CompletionRequest,
        boundary: NativeBoundary,
        canonical: &[&Message],
        meter: &mut AuxiliaryMeter<'_>,
    ) -> Result<ProviderReplay, ProviderError> {
        let (scope, body) = self.compact_request(&request, boundary)?;
        let endpoint = self
            .compaction_route(&request.model_id)
            .ok_or_else(invalid)?;
        let response = self
            .send_compact(&format!("{endpoint}/compact"), &body)
            .await?;
        finish(endpoint, &scope, boundary, canonical, response, meter)
    }

    fn accepts_checkpoint(
        &self,
        model: &str,
        checkpoint: &NativeCheckpoint,
        canonical: &[&Message],
    ) -> bool {
        let Some(endpoint) = self.compaction_route(model) else {
            return false;
        };
        let scope = Scope::new(&self.provider_id, endpoint, model, &self.config.api_key);
        let state = &checkpoint.state;
        if verified(&scope, state, checkpoint.boundary).is_none() {
            return false;
        }
        let (Some(tag), Some(source)) = (state.data["tag"].as_str(), state.data["source"].as_str())
        else {
            return false;
        };
        scope
            .checkpoint_tag(&("history", tag, canonical))
            .is_some_and(|actual| blake3::Hash::from_hex(source).ok() == Some(actual))
    }
}

#[cfg(test)]
#[tokio::test]
async fn malformed_compaction_setup_fails_locally_without_reported_transport_or_charge() {
    use super::OpenAiCompatConfig;
    use futures::FutureExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}/compact", listener.local_addr().unwrap());
    for (url, key, auth) in [
        (local.as_str(), "private-key\r\nInjected: hidden", true),
        (
            "http://127.0.0.1:bad/private-endpoint",
            "private-key",
            false,
        ),
    ] {
        let provider = OpenAiCompatProvider::new(OpenAiCompatConfig {
            base_url: ROUTE.into(),
            api_key: key.into(),
        })
        .with_provider_id("openai");
        let error = provider
            .send_compact(url, &json!({"input":"private-input"}))
            .now_or_never()
            .unwrap()
            .unwrap_err();
        if auth {
            assert!(matches!(error, ProviderError::Auth { .. }));
        } else {
            assert!(matches!(error, ProviderError::Other(_)));
        }
        let diagnostic = format!("{error:?}");
        for value in ["private", "127.0.0.1", "hidden", "billed"] {
            assert!(!diagnostic.contains(value));
        }
        assert!(!error.is_retryable());
        assert!(listener.accept().now_or_never().is_none());
    }
}

#[cfg(test)]
mod tests;
