//! Transport abstraction shared by the stdio and Streamable HTTP MCP transports.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use super::protocol::McpNotification;
use super::McpError;

/// Callback invoked for every server-initiated JSON-RPC notification a transport receives.
///
/// Transports call it inline from their read loop, so handlers must be cheap and non-blocking
/// (the manager forwards each notification into a per-server worker channel). Installing no
/// handler simply drops notifications.
pub(crate) type NotificationHandler = Arc<dyn Fn(McpNotification) + Send + Sync>;

/// A JSON-RPC 2.0 message exchange with one MCP server.
///
/// Implementations own the framing details (newline-delimited stdio, HTTP JSON/SSE) and map
/// JSON-RPC error objects onto [`McpError::Rpc`].
#[async_trait]
pub(crate) trait RpcTransport: Send + Sync {
    /// Changes whenever a stateful HTTP session is replaced, even if the
    /// peer reuses its session ID. Stdio gets a new transport on restart.
    fn session_generation(&self) -> u64 {
        0
    }

    /// Send a request and await the matching response result.
    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        schema: Option<&Value>,
    ) -> Result<Value, McpError>;

    /// Send a notification (no `id`, no response expected).
    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError>;

    /// Install (or replace) the handler called for server notifications; `None` clears it.
    fn set_notification_handler(&self, handler: Option<NotificationHandler>);

    /// Tear the transport down: kill/reap a stdio child or terminate an HTTP session.
    async fn close(&self);

    /// Best-effort synchronous teardown for `Drop` paths.
    fn close_sync(&self);
}
