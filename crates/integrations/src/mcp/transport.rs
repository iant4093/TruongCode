//! Transport abstraction shared by the stdio and Streamable HTTP MCP transports.

use async_trait::async_trait;
use serde_json::Value;

use super::McpError;

/// A JSON-RPC 2.0 message exchange with one MCP server.
///
/// Implementations own the framing details (newline-delimited stdio, HTTP JSON/SSE) and map
/// JSON-RPC error objects onto [`McpError::Rpc`].
#[async_trait]
pub(crate) trait RpcTransport: Send + Sync {
    /// Send a request and await the matching response result.
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value, McpError>;

    /// Send a notification (no `id`, no response expected).
    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError>;

    /// Tear the transport down: kill/reap a stdio child or terminate an HTTP session.
    async fn close(&self);

    /// Best-effort synchronous teardown for `Drop` paths.
    fn close_sync(&self);
}
