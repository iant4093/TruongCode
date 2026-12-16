//! Desktop MCP OAuth sign-in events (T67).
//!
//! `start_mcp_oauth` / `retry_mcp_auth` run the interactive authorization-code
//! flow in a background task and return `pending` immediately. When the flow
//! finishes (success, error or timeout) the host emits **one**
//! `mcp-auth-changed` event to the `main` webview (never to the in-app browser
//! child page) with the server name, the new auth state and a clean message —
//! never a token, authorization code or client secret. The settings UI listens
//! for it, refreshes the overview and updates the row.
//!
//! Tests inject `RecordingMcpAuthSink` instead of a Tauri handle.

use opencode_integrations::mcp::McpAuthState;
use serde::{Deserialize, Serialize};

/// Tauri event carrying an MCP auth state change (T67).
pub const MCP_AUTH_CHANGED_EVENT: &str = "mcp-auth-changed";
/// Tauri event carrying a live MCP catalog change (T87).
pub const MCP_CATALOG_CHANGED_EVENT: &str = "mcp-catalog-changed";

/// Kind of live MCP catalog change carried by [`McpCatalogChangedEvent`] (T87).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpCatalogEventKind {
    /// `notifications/tools/list_changed` was applied: the tool list was replaced.
    Tools,
    /// `notifications/prompts/list_changed` was applied: the prompt cache was replaced.
    Prompts,
    /// `notifications/resources/list_changed` was applied: resources/templates were replaced.
    Resources,
    /// `notifications/resources/updated` arrived for one resource URI.
    ResourceUpdated,
    /// The resource subscription set changed (subscribe/unsubscribe).
    Subscriptions,
}

/// Payload of the `mcp-catalog-changed` event (T87, secret-free: server name, change kind,
/// monotonic generation and optionally the resource URI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCatalogChangedEvent {
    /// Configured MCP server name.
    pub server: String,
    /// What changed on that server.
    pub change: McpCatalogEventKind,
    /// Manager-wide monotonic generation after the change was applied.
    pub generation: u64,
    /// Resource URI for `resource_updated` / subscription changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

/// Payload of the `mcp-auth-changed` event (secret-free).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpAuthChangedEvent {
    /// Configured MCP server name.
    pub server: String,
    /// New auth state (`pending`, `authorized`, `needs_auth`, `error`, `none`).
    pub auth: McpAuthState,
    /// Clean user-facing detail, if any.
    pub auth_message: Option<String>,
}

/// Destination for MCP auth-change events. Production wires
/// [`TauriMcpAuthSink`]; tests record events in memory.
pub trait McpAuthEventSink: Send + Sync {
    fn changed(&self, event: &McpAuthChangedEvent);

    /// T87: forward one applied live MCP catalog change. Sinks that only care about auth state
    /// keep the default no-op.
    fn catalog_changed(&self, _event: &McpCatalogChangedEvent) {}
}

/// Emits `mcp-auth-changed` only to the `main` webview (`AppHandle::emit`
/// would also broadcast to the in-app browser child page, which must never
/// receive app events).
pub struct TauriMcpAuthSink<R: tauri::Runtime = tauri::Wry> {
    app: tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> TauriMcpAuthSink<R> {
    pub fn new(app: tauri::AppHandle<R>) -> Self {
        Self { app }
    }
}

impl<R: tauri::Runtime> McpAuthEventSink for TauriMcpAuthSink<R> {
    fn changed(&self, event: &McpAuthChangedEvent) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit_to(
            tauri::EventTarget::webview("main"),
            MCP_AUTH_CHANGED_EVENT,
            event,
        ) {
            tracing::warn!(%error, "failed to emit mcp-auth-changed to the desktop frontend");
        }
    }

    fn catalog_changed(&self, event: &McpCatalogChangedEvent) {
        use tauri::Emitter;
        if let Err(error) = self.app.emit_to(
            tauri::EventTarget::webview("main"),
            MCP_CATALOG_CHANGED_EVENT,
            event,
        ) {
            tracing::warn!(%error, "failed to emit mcp-catalog-changed to the desktop frontend");
        }
    }
}

/// Fallback sink used when an [`AppRuntime`](crate::AppRuntime) is started
/// without a Tauri app handle (tests, embedders). State still changes and the
/// overview reflects it; only the event notification is debug-logged.
pub struct NullMcpAuthSink;

impl McpAuthEventSink for NullMcpAuthSink {
    fn changed(&self, event: &McpAuthChangedEvent) {
        tracing::debug!(
            server = %event.server,
            auth = ?event.auth,
            "MCP auth state changed (no event sink attached)"
        );
    }
}
