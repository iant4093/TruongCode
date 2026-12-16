//! `McpManager`: connect configured servers, keep namespaces unique, and expose their tools.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex as StdMutex, PoisonError};
use std::time::Duration;

use opencode_core::tool::Tool;

use super::client::McpClient;
use super::http::HttpTransport;
use super::stdio::StdioTransport;
use super::tool::McpTool;
use super::transport::RpcTransport;
use super::{
    sanitize_server_name, sanitize_tool_name, McpError, McpServerConfig, McpTransport,
    DEFAULT_STARTUP_TIMEOUT,
};

/// Summary of one connected MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerInfo {
    /// Configured server name (or `server` when the name was empty).
    pub name: String,
    /// Unique tool namespace assigned to this connection (`<sanitized name>`, with `_2`, `_3`, ...
    /// appended when another connection already owns the sanitized namespace).
    pub namespace: String,
    /// Transport used for this connection.
    pub transport: McpTransport,
    /// Number of tools registered from this server.
    pub tool_count: usize,
}

/// Outcome of one server entry attempted by [`McpManager::connect_all`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerOutcome {
    /// The server completed `initialize` + `tools/list` and its tools were registered.
    Connected(McpServerInfo),
    /// The config had `enabled = false`; nothing was spawned or contacted.
    Disabled {
        /// Configured server name.
        name: String,
    },
    /// The server failed to start or missed the startup timeout and was skipped.
    Failed {
        /// Configured server name.
        name: String,
        /// Human-readable failure diagnostic (the [`McpError`] display text).
        error: String,
    },
}

impl McpServerOutcome {
    /// Configured server name this outcome refers to.
    pub fn name(&self) -> &str {
        match self {
            McpServerOutcome::Connected(info) => &info.name,
            McpServerOutcome::Disabled { name } | McpServerOutcome::Failed { name, .. } => name,
        }
    }

    /// True when the server connected and its tools were registered.
    pub fn is_connected(&self) -> bool {
        matches!(self, McpServerOutcome::Connected(_))
    }
}

struct ServerEntry {
    info: McpServerInfo,
    client: Arc<McpClient>,
    tools: Vec<Arc<dyn Tool>>,
}

#[derive(Default)]
struct ManagerState {
    entries: Vec<ServerEntry>,
    reserved: BTreeSet<String>,
}

/// Owns zero or more MCP server connections and the tools discovered from them.
///
/// A manager is usually built once at startup:
///
/// 1. [`McpManager::new`] (10 s per-server startup timeout) or [`McpManager::with_timeout`];
/// 2. [`McpManager::connect_all`] with the enabled servers from config (or [`McpManager::connect`]
///    for one server);
/// 3. merge [`McpManager::tools`] into the tool list given to the `AgentRunner`;
/// 4. [`McpManager::shutdown`] at exit (also performed on drop for stdio children).
///
/// A slow or broken server is skipped with a warning and never blocks the others; `connect_all`
/// attempts every server concurrently, so total wait is bounded by the startup timeout.
pub struct McpManager {
    startup_timeout: Duration,
    state: StdMutex<ManagerState>,
}

impl McpManager {
    /// Create a manager with the default per-server startup timeout of 10 seconds.
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_STARTUP_TIMEOUT)
    }

    /// Create a manager with a custom per-server startup timeout.
    ///
    /// The timeout bounds the `initialize` + `notifications/initialized` + `tools/list` handshake
    /// for each server. A server that misses it is torn down and skipped.
    pub fn with_timeout(startup_timeout: Duration) -> Self {
        Self {
            startup_timeout,
            state: StdMutex::new(ManagerState::default()),
        }
    }

    /// The per-server startup timeout used by [`McpManager::connect`] / [`McpManager::connect_all`].
    pub fn startup_timeout(&self) -> Duration {
        self.startup_timeout
    }

    /// Connect one server, discover its tools, and register them.
    ///
    /// Disabled configs return [`McpError::Disabled`] without spawning or contacting anything.
    /// Startup is bounded by [`McpManager::startup_timeout`]. On any failure the partial
    /// connection is torn down and no tools are registered.
    pub async fn connect(&self, config: &McpServerConfig) -> Result<McpServerInfo, McpError> {
        let name = server_label(config);
        if !config.enabled {
            return Err(McpError::Disabled { server: name });
        }
        // Reserve the namespace before the first await so concurrent connects started in config
        // order (as in `connect_all`) get deterministic namespaces.
        let namespace = self.reserve_namespace(&sanitize_server_name(&name));
        match self.connect_reserved(config, &name, &namespace).await {
            Ok(info) => Ok(info),
            Err(error) => {
                self.release_namespace(&namespace);
                Err(error)
            }
        }
    }

    /// Connect every enabled server concurrently and return one outcome per config, in order.
    ///
    /// A server that is slow, missing its command, crashes, or returns an error is skipped with a
    /// `tracing::warn!` and reported as [`McpServerOutcome::Failed`]; the remaining servers are
    /// unaffected. Disabled entries are reported as [`McpServerOutcome::Disabled`] and never
    /// spawned. The total wait is bounded by the startup timeout (plus teardown of timed-out
    /// servers), not by the number of servers.
    pub async fn connect_all(&self, configs: &[McpServerConfig]) -> Vec<McpServerOutcome> {
        let futures = configs.iter().map(|config| async move {
            let name = server_label(config);
            if !config.enabled {
                return McpServerOutcome::Disabled { name };
            }
            match self.connect(config).await {
                Ok(info) => McpServerOutcome::Connected(info),
                Err(error) => {
                    tracing::warn!(
                        target: "opencode_integrations::mcp",
                        server = %name,
                        error = %error,
                        "skipping MCP server; its tools are unavailable"
                    );
                    McpServerOutcome::Failed {
                        name,
                        error: error.to_string(),
                    }
                }
            }
        });
        futures::future::join_all(futures).await
    }

    /// All registered tools, in server connect order and `tools/list` order.
    ///
    /// Merge the result into the tool list passed to the `AgentRunner`. After
    /// [`McpManager::shutdown`] this returns an empty list.
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let state = self.lock_state();
        state
            .entries
            .iter()
            .flat_map(|entry| entry.tools.iter().cloned())
            .collect()
    }

    /// Summaries of currently connected servers, in connect order.
    pub fn servers(&self) -> Vec<McpServerInfo> {
        let state = self.lock_state();
        state
            .entries
            .iter()
            .map(|entry| entry.info.clone())
            .collect()
    }

    /// Close every connection and remove all registered tools.
    ///
    /// Stdio children are killed and reaped; Streamable HTTP sessions receive a best-effort
    /// `DELETE` (bounded to one second). The call is idempotent, and the manager may be used again
    /// afterwards (namespaces restart from the base names).
    pub async fn shutdown(&self) {
        let entries = {
            let mut state = self.lock_state();
            state.reserved.clear();
            std::mem::take(&mut state.entries)
        };
        let closes = entries.iter().map(|entry| entry.client.close());
        futures::future::join_all(closes).await;
    }

    async fn connect_reserved(
        &self,
        config: &McpServerConfig,
        name: &str,
        namespace: &str,
    ) -> Result<McpServerInfo, McpError> {
        let transport = self.create_transport(config, name)?;
        let client = Arc::new(McpClient::new(name.to_owned(), transport.clone()));
        let startup = async {
            client.initialize().await?;
            client.list_tools().await
        };
        let descriptors = match tokio::time::timeout(self.startup_timeout, startup).await {
            Ok(Ok(descriptors)) => descriptors,
            Ok(Err(error)) => {
                transport.close().await;
                return Err(error);
            }
            Err(_) => {
                transport.close().await;
                return Err(McpError::StartupTimeout {
                    server: name.to_owned(),
                    timeout: self.startup_timeout,
                });
            }
        };

        let mut seen_names = BTreeSet::new();
        let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
        for descriptor in &descriptors {
            // Distinct raw names can normalize to the same provider-facing name (for example
            // `Dup.Tool` and `Dup/Tool`). Keep every discovered tool: the first keeps the base
            // name and later collisions get `_2`, `_3`, ... appended, mirroring how colliding
            // server namespaces are resolved above.
            let base = format!("{namespace}_{}", sanitize_tool_name(&descriptor.name));
            let mut tool_name = base.clone();
            let mut suffix = 2u64;
            while !seen_names.insert(tool_name.clone()) {
                tool_name = format!("{base}_{suffix}");
                suffix += 1;
            }
            let tool = McpTool::from_descriptor(client.clone(), name, &tool_name, descriptor);
            tools.push(Arc::new(tool));
        }

        let info = McpServerInfo {
            name: name.to_owned(),
            namespace: namespace.to_owned(),
            transport: config.transport,
            tool_count: tools.len(),
        };
        let mut state = self.lock_state();
        state.reserved.remove(namespace);
        state.entries.push(ServerEntry {
            info: info.clone(),
            client,
            tools,
        });
        Ok(info)
    }

    fn create_transport(
        &self,
        config: &McpServerConfig,
        name: &str,
    ) -> Result<Arc<dyn RpcTransport>, McpError> {
        match config.transport {
            McpTransport::Stdio => {
                let transport: Arc<dyn RpcTransport> =
                    Arc::new(StdioTransport::spawn(name, config)?);
                Ok(transport)
            }
            McpTransport::StreamableHttp => {
                let transport: Arc<dyn RpcTransport> = Arc::new(HttpTransport::new(name, config)?);
                Ok(transport)
            }
        }
    }

    fn reserve_namespace(&self, base: &str) -> String {
        let mut state = self.lock_state();
        let mut candidate = base.to_owned();
        let mut suffix = 2u64;
        loop {
            let taken = state.reserved.contains(&candidate)
                || state
                    .entries
                    .iter()
                    .any(|entry| entry.info.namespace == candidate);
            if !taken {
                state.reserved.insert(candidate.clone());
                return candidate;
            }
            candidate = format!("{base}_{suffix}");
            suffix += 1;
        }
    }

    fn release_namespace(&self, namespace: &str) {
        self.lock_state().reserved.remove(namespace);
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, ManagerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Default for McpManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for McpManager {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        let entries = std::mem::take(&mut state.entries);
        for entry in &entries {
            entry.client.close_sync();
        }
    }
}

fn server_label(config: &McpServerConfig) -> String {
    let name = config.name.trim();
    if name.is_empty() {
        "server".to_owned()
    } else {
        name.to_owned()
    }
}
