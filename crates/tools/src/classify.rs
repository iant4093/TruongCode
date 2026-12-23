//! One explicitly approved classification on a direct provider route. Evidence is supplied
//! by the caller. No transcript, files, tools or URLs are resolved here.
//! See the [Decisions guide](https://developers.openai.com/api/docs/guides/decisions)
//! and [request schema](https://developers.openai.com/api/reference/resources/decisions/methods/create).

mod google;
/// Versions supported by the direct Google Decisions route, newest first.
pub use google::Model as GeminiDecision;
mod input;
mod output;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use opencode_core::{PermissionAction, Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
use reqwest::header::{HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;
use std::{fmt, sync::Arc, time::Duration};

const MODEL: &str = "gpt-6-luna";
const REFERENCE: &str = "openai/gpt-6-luna";
const TARGET: &str = "classify:openai/gpt-6-luna";
const ENDPOINT: &str = "https://api.openai.com/v1/decisions";
const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_RESPONSE: usize = 1024 * 1024;

/// Opt-in, separately billed text and JSON classification. The host supplies
/// a direct provider credential only after resolving its trusted global setting.
pub struct ClassifyTool {
    google: bool,
    key: String,
    available: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    #[cfg(test)]
    test_address: Option<std::net::SocketAddr>,
    #[cfg(test)]
    test_timeout: Option<Duration>,
}

impl fmt::Debug for ClassifyTool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClassifyTool")
            .field("provider", &self.provider())
            .finish_non_exhaustive()
    }
}

impl ClassifyTool {
    pub fn new(key: String) -> Self {
        Self {
            google: false,
            key,
            available: None,
            #[cfg(test)]
            test_address: None,
            #[cfg(test)]
            test_timeout: None,
        }
    }

    /// Use a direct Google credential only with the fixed Gemini Decisions endpoint.
    pub fn google(key: String) -> Self {
        Self {
            google: true,
            ..Self::new(key)
        }
    }

    /// Install the host's check for a changed provider, credential, or paid
    /// classification setting. It may perform blocking local file reads.
    pub fn with_availability_check(
        mut self,
        check: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        self.available = Some(Arc::new(check));
        self
    }

    /// Used for live model discovery and immediately before dispatch.
    pub async fn available(&self) -> bool {
        if self.authorization().is_err() {
            return false;
        }
        let Some(check) = self.available.clone() else {
            return true;
        };
        tokio::task::spawn_blocking(move || check())
            .await
            .unwrap_or(false)
    }

    async fn ensure_available(&self) -> Result<(), ToolError> {
        if self.available().await {
            Ok(())
        } else {
            Err(ToolError::Unsupported(
                "Classification settings or credentials changed. Reopen the chat.".into(),
            ))
        }
    }

    fn provider(&self) -> &'static str {
        if self.google {
            "Google"
        } else {
            "OpenAI"
        }
    }

    fn destination(&self) -> (String, bool, Duration) {
        #[cfg(test)]
        if let Some(address) = self.test_address {
            assert!(address.ip().is_loopback());
            return (
                format!(
                    "http://{address}/{}/decisions",
                    if self.google { "v1beta" } else { "v1" }
                ),
                false,
                self.test_timeout.unwrap_or(TIMEOUT),
            );
        }
        (
            if self.google {
                google::ENDPOINT
            } else {
                ENDPOINT
            }
            .to_owned(),
            true,
            TIMEOUT,
        )
    }

    fn authorization(&self) -> Result<HeaderValue, ToolError> {
        let missing = || {
            ToolError::Unsupported(format!(
                "Classification needs a valid {} key.",
                self.provider()
            ))
        };
        if self.key.trim().is_empty()
            || self.key.eq_ignore_ascii_case("public")
            || !self.key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(missing());
        }
        let mut header = if self.google {
            HeaderValue::from_str(&self.key)
        } else {
            HeaderValue::from_str(&format!("Bearer {}", self.key))
        }
        .map_err(|_| missing())?;
        header.set_sensitive(true);
        Ok(header)
    }

    async fn submit(
        &self,
        authorization: HeaderValue,
        request: input::Request,
    ) -> Result<ToolOutput, ToolError> {
        if self.google != request.google.is_some() {
            return Err(ToolError::Unsupported(
                "Classification route changed.".into(),
            ));
        }
        let (url, secure, timeout) = self.destination();
        let provider = self.provider();
        let key_header = if self.google {
            "x-goog-api-key"
        } else {
            AUTHORIZATION.as_str()
        };
        let builder = reqwest::Client::builder()
            .https_only(secure)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(timeout)
            .connect_timeout(Duration::from_secs(10));
        #[cfg(test)]
        let builder = if secure { builder } else { builder.no_proxy() };
        let client = builder.build().map_err(|_| {
            ToolError::Other(format!(
                "Could not initialize the {provider} Decisions client."
            ))
        })?;
        let mut response = client
            .post(url)
            .header(key_header, authorization)
            .header(CONTENT_TYPE, "application/json")
            .body(request.body)
            .send()
            .await
            .map_err(|error| network_failure(provider, error))?;
        if !response.status().is_success() {
            return Err(http_failure(provider, response.status().as_u16()));
        }
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
        {
            return Err(oversize(provider));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| network_failure(provider, error))?
        {
            if chunk.len() > MAX_RESPONSE.saturating_sub(bytes.len()) {
                return Err(oversize(provider));
            }
            bytes.extend_from_slice(&chunk);
        }
        let result = match request.google {
            Some(model) => google::read(&bytes, &request.questions, model)?,
            None => output::read(&bytes, &request.questions)?,
        };
        if result.content.contains(&self.key) {
            return Err(ToolError::Other(
                "Unsafe classification result withheld.".into(),
            ));
        }
        Ok(result)
    }
}

fn network_failure(provider: &str, error: reqwest::Error) -> ToolError {
    if error.is_timeout() {
        ToolError::Timeout(format!(
            "{provider} Decisions did not finish in time. Check usage before retrying."
        ))
    } else {
        ToolError::Other(format!(
            "{provider} Decisions connection failed. Check usage before retrying."
        ))
    }
}

fn http_failure(provider: &str, status: u16) -> ToolError {
    let reason = match status {
        300..=399 => "Redirect refused.",
        400 | 422 => "Check the evidence and questions.",
        401 | 403 => "Check the provider key and model access.",
        402 => "Check the provider billing account.",
        413 => "Reduce the evidence or number of questions.",
        429 => "Rate or quota limit reached.",
        _ => "No automatic retry. Check usage before trying again.",
    };
    ToolError::Other(format!(
        "{provider} Decisions returned HTTP {status}. {reason}"
    ))
}

fn oversize(provider: &str) -> ToolError {
    ToolError::Other(format!("The {provider} Decisions response exceeded 1 MiB."))
}

#[async_trait]
impl Tool for ClassifyTool {
    fn name(&self) -> &str {
        "classify"
    }

    fn definition(&self) -> ToolDefinition {
        if self.google {
            return ToolDefinition::new(self.name(), google::DESCRIPTION, google::schema());
        }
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
        let request = if self.google {
            google::prepare(args)?
        } else {
            input::prepare(args)?
        };
        let target = request.google.map_or(TARGET, google::Model::target);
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
                self.ensure_available().await?;
                if ctx.cancel.is_cancelled() {return Err(ToolError::Cancelled);}
                ctx.check_permission(PermissionAction::Subagent, target).await.map_err(|error| match error {
                    ToolError::PermissionDenied { .. } | ToolError::Cancelled => error,
                    _ => ToolError::Other("Could not verify classification permission.".into()),
                })?;
                if ctx.cancel.is_cancelled() {
                    return Err(ToolError::Cancelled);
                }
                self.ensure_available().await?;
                if ctx.cancel.is_cancelled() {return Err(ToolError::Cancelled);}
                self.submit(authorization, request).await
            } => result,
        }
    }
}
