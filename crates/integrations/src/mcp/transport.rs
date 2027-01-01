//! Transport abstraction shared by the stdio and Streamable HTTP MCP transports.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use serde_json::Value;

use super::client::{InitializeOutcome, McpClient};
use super::protocol::McpNotification;
use super::McpError;

/// Callback invoked for every server-initiated JSON-RPC notification a transport receives.
///
/// Transports call it inline from their read loop, so handlers must be cheap and non-blocking
/// (the manager coalesces pending changes in a per-connection queue). Each transport
/// receives its handler at construction, before the first read.
pub(crate) type NotificationHandler = Arc<dyn Fn(McpNotification) + Send + Sync>;

/// Every route must start on its original connection. A reviewed
/// destination can never resume. Only the first tools/list during startup
/// can restart without an installed catalog to compare against.
#[derive(Clone, Copy)]
pub(crate) enum SessionBinding {
    Reviewed(u64),
    Catalog(u64),
    Discovery(u64),
}

impl SessionBinding {
    pub(super) fn check(self, generation: u64) -> Result<(), McpError> {
        let (Self::Reviewed(expected) | Self::Catalog(expected) | Self::Discovery(expected)) = self;
        if generation != expected {
            return Err(McpError::Protocol(
                "MCP session changed before dispatch".into(),
            ));
        }
        Ok(())
    }
}

/// A JSON-RPC 2.0 message exchange with one MCP server.
///
/// Implementations own the framing details (newline-delimited stdio, HTTP JSON/SSE) and map
/// JSON-RPC error objects onto [`McpError::Rpc`].
#[async_trait]
pub(crate) trait RpcTransport: Send + Sync {
    /// May auto negotiation abandon this probe and start a different handshake?
    /// An HTTP server can require a wait or bar further attempts altogether.
    fn permits_handshake_fallback(&self) -> bool {
        true
    }

    /// Associate legacy session recovery with the same owner, without
    /// keeping an idle manager or connection alive through its transport.
    fn register(&self, _client: Weak<McpClient>, _initialized: InitializeOutcome) {}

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

    /// Dispatch a request that captured its owner before permission or validation.
    async fn request_bound(
        &self,
        method: &str,
        params: Value,
        schema: Option<&Value>,
        binding: SessionBinding,
    ) -> Result<Value, McpError> {
        binding.check(self.session_generation())?;
        self.request(method, Some(params), schema).await
    }

    /// Send a notification (no `id`, no response expected).
    async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError>;

    /// Tear the transport down: kill/reap a stdio child or terminate an HTTP session.
    async fn close(&self);

    /// Best-effort synchronous teardown for `Drop` paths.
    fn close_sync(&self);
}
