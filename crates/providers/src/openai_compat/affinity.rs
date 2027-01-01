//! Opaque, per-workspace cache routing. Never forward session UUIDs,
//! workspace paths or retention controls to a compatible endpoint.

use super::{openrouter, responses_socket, CompletionRequest, OpenAiCompatProvider};
use std::path::{Component, Path};
use std::sync::Arc;
use uuid::Uuid;

pub(super) type Lookup = Arc<dyn Fn(Uuid) -> Option<Uuid> + Send + Sync>;

const CHAT: &str = "https://api.openai.com/v1/chat/completions";

pub(super) fn workspace(base: &str, root: &Path) -> Option<blake3::Hash> {
    // Validate the configured path before request construction strips
    // trailing separators. One optional slash is the only normalization.
    let base = base.strip_suffix('/').unwrap_or(base);
    if !matches!(
        base,
        "https://openrouter.ai/api/v1"
            | openrouter::ENDPOINT
            | "https://api.openai.com/v1"
            | CHAT
            | responses_socket::ENDPOINT
    ) || !root.is_absolute()
        || root.components().any(|c| c == Component::ParentDir)
    {
        return None;
    }
    // Preserve distinct native paths, including non-UTF-8 workspace names.
    Some(blake3::hash(root.as_os_str().as_encoded_bytes()))
}

// GPT-5.6 and newer route automatically. Limit hints to fixed names on
// earlier supported routes. Never opt into a retention period or a paid TTL.
// <https://developers.openai.com/api/docs/guides/prompt-caching>
fn needs_hint(model: &str) -> bool {
    matches!(
        model,
        "gpt-4o"
            | "gpt-4o-mini"
            | "gpt-4.1"
            | "gpt-4.1-mini"
            | "gpt-4.1-nano"
            | "o1"
            | "o3"
            | "o3-mini"
            | "o4-mini"
            | "gpt-5"
            | "gpt-5-mini"
            | "gpt-5-nano"
            | "gpt-5-codex"
            | "gpt-5.1"
            | "gpt-5.1-codex"
            | "gpt-5.2"
            | "gpt-5.2-pro"
            | "gpt-5.2-codex"
            | "gpt-5.3-codex"
            | "gpt-5.4"
            | "gpt-5.4-mini"
            | "gpt-5.4-nano"
            | "gpt-5.4-pro"
            | "gpt-5.5"
            | "gpt-5.5-pro"
    )
}

impl OpenAiCompatProvider {
    /// Group related prompts using a trusted, workspace-local lookup.
    /// Return None to withhold a hint. No other request metadata, replay,
    /// socket ownership or accounting uses this grouping.
    pub fn with_cache_group(
        mut self,
        lookup: impl Fn(Uuid) -> Option<Uuid> + Send + Sync + 'static,
    ) -> Self {
        self.cache_lookup = Some(Arc::new(lookup));
        self
    }

    pub(super) fn cache_group(&self, session: Uuid) -> Option<Uuid> {
        if session.is_nil() {
            return None;
        }
        match &self.cache_lookup {
            None => Some(session),
            Some(lookup) => lookup(session).filter(|id| !id.is_nil()),
        }
    }

    pub(super) fn direct_cache_key(
        &self,
        request: &CompletionRequest,
        endpoint: &str,
    ) -> Option<String> {
        let workspace = self.cache_workspace.as_ref()?;
        let credential = &self.config.api_key;
        let model = &request.model_id;
        if self.provider_id != "openai"
            || self.api.is_some()
            || !matches!(endpoint, CHAT | responses_socket::ENDPOINT)
            || self.model_aliases.contains_key(model)
            || !needs_hint(model)
            || credential.trim().is_empty()
            || credential.trim().eq_ignore_ascii_case("public")
            || credential.trim().eq_ignore_ascii_case("local-no-key")
        {
            return None;
        }
        let session = request.messages.first()?.session_id;
        if session.is_nil() || request.messages.iter().any(|m| m.session_id != session) {
            return None;
        }
        let key = zeroize::Zeroizing::new(crate::replay_key(
            "TruongCode OpenAI prompt affinity v1",
            "openai",
            endpoint,
            model,
            credential,
        ));
        let mut hash = blake3::Hasher::new_keyed(&key);
        hash.update(workspace.as_bytes());
        hash.update(self.cache_group(session)?.as_bytes());
        Some(hash.finalize().to_hex().to_string())
    }
}
