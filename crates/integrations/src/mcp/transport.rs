//! Transport abstraction shared by the stdio and Streamable HTTP MCP transports.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;

use super::protocol::McpNotification;
use super::McpError;

/// Callback invoked for every server-initiated JSON-RPC notification a transport receives.
///
/// Transports call it inline from their read loop, so handlers must be cheap and non-blocking
/// (the manager coalesces pending changes in a per-connection queue). Each transport
/// receives its handler at construction, before the first read.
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

    /// Only stateful HTTP can replace a session on the same transport.
    /// Require its replacement to advertise resources in its own handshake.
    fn renewed_app_resources(&self) -> Option<u64> {
        None
    }

    /// Send a request and await the matching response result.
    async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        schema: Option<&Value>,
    ) -> Result<Value, McpError>;

    /// Send a reviewed URI only on its original session. Stdio has no
    /// transparent renewal. Stateful HTTP additionally guards the dispatch.
    async fn read_resource_once(&self, params: Value, generation: u64) -> Result<Value, McpError> {
        if self.session_generation() != generation {
            return Err(McpError::Protocol("MCP resource session changed".into()));
        }
        self.request("resources/read", Some(params), None).await
    }

    /// Send a notification (no `id`, no response expected).
    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError>;

    /// Tear the transport down: kill/reap a stdio child or terminate an HTTP session.
    async fn close(&self);

    /// Best-effort synchronous teardown for `Drop` paths.
    fn close_sync(&self);
}
