//! Dispatch only to the exact tool on the original live connection.
use super::{McpClient, McpManager};
use crate::mcp::{app_views::Stored, McpAppDocument, McpAppLink, McpError};
use std::sync::Arc;
use uuid::Uuid;

struct Source {
    receipt: Arc<Stored>,
    client: Arc<McpClient>,
    uri: String,
}

fn unavailable() -> McpError {
    // Raw server, document and SDK errors may contain private values.
    McpError::Protocol(
        "The MCP App view is unavailable. Check the connection and run the tool again.".into(),
    )
}

impl McpManager {
    /// Return recent view references for this session without any MCP traffic.
    pub fn app_views(&self, session: Uuid) -> Vec<McpAppLink> {
        self.inner
            .app_views
            .as_ref()
            .map_or_else(Vec::new, |store| store.links(session))
            .into_iter()
            .filter(|link| self.app_source(link).is_some())
            .collect()
    }

    fn app_source(&self, link: &McpAppLink) -> Option<Source> {
        let state = self.lock_state();
        let receipt = self.inner.app_views.as_ref()?.find(link)?;
        for entry in &state.entries {
            if let Some(tool) = entry
                .tools
                .iter()
                .find(|tool| tool.binding == receipt.binding)
            {
                if receipt.generation != entry.client.session_generation()
                    || !entry.client.supports_app_view(receipt.generation)
                {
                    return None;
                }
                return Some(Source {
                    receipt,
                    client: entry.client.clone(),
                    uri: tool.app_uri.clone()?,
                });
            }
        }
        None
    }

    /// A rewritten, redacted, expanded or truncated transcript cannot be
    /// used to display a different call's private input or output.
    pub fn app_view_matches(
        &self,
        link: &McpAppLink,
        arguments: &serde_json::Value,
        output: &str,
    ) -> bool {
        self.app_source(link)
            .is_some_and(|source| source.receipt.matches(arguments, output))
    }

    /// Native-only target for applying the ordinary MCP resource permission
    /// rules before the user opens a view. Never display the raw URI.
    pub fn app_view_target(&self, link: &McpAppLink) -> Option<String> {
        self.app_source(link)
            .map(|source| format!("mcp resource: {}:{}", link.server, source.uri))
    }

    /// Read a user-selected view. The caller verifies session ownership and
    /// permissions. No arbitrary URL or server-provided redirect is accepted.
    pub async fn read_app_view(&self, link: &McpAppLink) -> Result<McpAppDocument, McpError> {
        let source = self.app_source(link).ok_or_else(unavailable)?;
        let result = tokio::time::timeout(
            self.execution_timeout(&source.client),
            source.client.app_resource(&source.uri),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(unavailable)?;
        let document = source
            .receipt
            .document(&source.uri, &result)
            .ok_or_else(unavailable)?;
        if !self.app_source(link).is_some_and(|current| {
            Arc::ptr_eq(&current.receipt, &source.receipt)
                && Arc::ptr_eq(&current.client, &source.client)
                && current.uri == source.uri
        }) {
            return Err(unavailable());
        }
        Ok(document)
    }
}
