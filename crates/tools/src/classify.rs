//! A single explicitly approved OpenAI Decisions call. Evidence is supplied
//! by the caller. No transcript, files, tools or URLs are resolved here.
//! See the [Decisions guide](https://developers.openai.com/api/docs/guides/decisions)
//! and [request schema](https://developers.openai.com/api/reference/resources/decisions/methods/create).

mod input;
mod output;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;
use std::{fmt, time::Duration};

const MODEL: &str = "gpt-6-luna";
const REFERENCE: &str = "openai/gpt-6-luna";
const TARGET: &str = "classify:openai/gpt-6-luna";
const ENDPOINT: &str = "https://api.openai.com/v1/decisions";
const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESPONSE: usize = 1024 * 1024;

/// Opt-in, separately billed text and JSON classification. The host supplies
/// a direct OpenAI credential only after resolving its trusted global setting.
pub struct ClassifyTool {
    key: String,
    #[cfg(test)]
    test_address: Option<std::net::SocketAddr>,
    #[cfg(test)]
    test_timeout: Option<Duration>,
}

impl fmt::Debug for ClassifyTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClassifyTool")
            .field("model", &REFERENCE)
            .finish_non_exhaustive()
    }
}

impl ClassifyTool {
    pub fn new(key: String) -> Self {
        Self {
            key,
            #[cfg(test)]
            test_address: None,
            #[cfg(test)]
            test_timeout: None,
        }
    }

    fn destination(&self) -> (String, bool, Duration) {
        #[cfg(test)]
        if let Some(address) = self.test_address {
            assert!(address.ip().is_loopback());
            return (
                format!("http://{address}/v1/decisions"),
                false,
                self.test_timeout.unwrap_or(TIMEOUT),
            );
        }
        (ENDPOINT.to_owned(), true, TIMEOUT)
    }

    fn authorization(&self) -> Result<HeaderValue, ToolError> {
        let missing = || ToolError::Unsupported("Classification needs a valid OpenAI key.".into());
        if self.key.trim().is_empty()
            || self.key.eq_ignore_ascii_case("public")
            || !self.key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(missing());
        }
        let mut header =
            HeaderValue::from_str(&format!("Bearer {}", self.key)).map_err(|_| missing())?;
        header.set_sensitive(true);
        Ok(header)
    }

    async fn submit(
        &self,
        authorization: HeaderValue,
        request: input::Request,
    ) -> Result<ToolOutput, ToolError> {
        let (url, secure, timeout) = self.destination();
        let builder = reqwest::Client::builder()
            .https_only(secure)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(10));
        #[cfg(test)]
        let builder = if secure { builder } else { builder.no_proxy() };
        let client = builder.build().map_err(|_| {
            ToolError::Other("Could not initialize the OpenAI Decisions client.".into())
        })?;
        let mut response = client
            .post(url)
            .header(AUTHORIZATION, authorization)
            .header(CONTENT_TYPE, "application/json")
            .body(request.body)
            .send()
            .await
            .map_err(network_failure)?;
        if !response.status().is_success() {
            return Err(http_failure(response.status().as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
        {
            return Err(oversize());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network_failure)? {
            if chunk.len() > MAX_RESPONSE.saturating_sub(bytes.len()) {
                return Err(oversize());
            }
            bytes.extend_from_slice(&chunk);
        }
        let result = output::read(&bytes, &request.questions)?;
        if result.content.contains(&self.key) {
            return Err(ToolError::Other(
                "Unsafe classification result withheld.".into(),
            ));
        }
        Ok(result)
    }
}

fn network_failure(error: reqwest::Error) -> ToolError {
    if error.is_timeout() {
        ToolError::Timeout(
            "OpenAI Decisions did not finish in time. Check usage before retrying.".into(),
        )
    } else {
        ToolError::Other("OpenAI Decisions connection failed. Check usage before retrying.".into())
    }
}

fn http_failure(status: u16) -> ToolError {
    let reason = match status {
        300..=399 => "Redirect refused.",
        400 | 422 => "Check the evidence and questions.",
        401 | 403 => "Check the OpenAI key and model access.",
        402 => "Check the OpenAI billing account.",
        413 => "Reduce the evidence or number of questions.",
        429 => "Rate or quota limit reached.",
        _ => "No automatic retry. Check usage before trying again.",
    };
    ToolError::Other(format!("OpenAI Decisions returned HTTP {status}. {reason}"))
}

fn oversize() -> ToolError {
    ToolError::Other("The OpenAI Decisions response exceeded 1 MiB.".into())
}

#[async_trait]
impl Tool for ClassifyTool {
    fn name(&self) -> &str {
        "classify"
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::new(
            self.name(),
            "Send only the supplied text or JSON and named questions to the paid OpenAI \
             gpt-6-luna Decisions API. Ask several questions about the same evidence in \
             one call. Use predicate for probability, choice for a fixed set, score for \
             ordered levels starting at zero. Never include credentials. Get authorization \
             for private material. Results are estimates. Check usage before retrying a failure.",
            input::schema(),
        )
    }

    fn permission_action(&self) -> Option<PermissionAction> {
        Some(PermissionAction::Subagent)
    }

    fn is_read_only(&self) -> bool {
        true
    }

    async fn execute(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        if ctx.cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let request = input::prepare(args)?;
        let authorization = self.authorization()?;
        if std::str::from_utf8(&request.body).is_ok_and(|data| data.contains(&self.key)) {
            return Err(ToolError::InvalidArguments(
                "Remove credentials from the classification request.".into(),
            ));
        }
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
            result = async {
                ctx.check_permission(PermissionAction::Subagent, TARGET).await.map_err(|error| match error {
                    ToolError::PermissionDenied { .. } | ToolError::Cancelled => error,
                    _ => ToolError::Other("Could not verify classification permission.".into()),
                })?;
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                self.submit(authorization, request).await
            } => result,
        }
    }
}
