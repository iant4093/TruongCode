//! MCP client and tool bridge (owned by T2.F2).
//!
//! The shared [`McpServerConfig`] / [`McpTransport`] types below are the configuration contract
//! consumed by the config loader (T2.G1) and the MCP client implementation (T2.F2). T2.F2 may add
//! client/manager types and methods but must keep these shapes compatible.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Transport for one MCP server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    /// Child process speaking JSON-RPC over stdin/stdout.
    Stdio,
    /// MCP Streamable HTTP endpoint.
    #[serde(rename = "streamable_http", alias = "http")]
    StreamableHttp,
}

fn default_true() -> bool {
    true
}

/// One `[mcp.servers.<name>]` entry in `config.toml` / `opencode.toml`.
///
/// `name` is the map key from config (the loader fills it in). Stdio servers use
/// `command`/`args`/`env`/`cwd`; Streamable HTTP servers use `url`/`headers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerConfig {
    /// Sanitized/unprefixed server name; loader fills this from the config map key.
    #[serde(default)]
    pub name: String,
    pub transport: McpTransport,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}
