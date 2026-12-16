//! Integrations for `opencode-rs` (Phase 2).
//!
//! * `config` — two-layer config merger, API-key resolver, AGENTS.md / `.opencode/` commands,
//!   skills & custom agents loader (T2.G1, T52)
//! * `lsp` — lazy LSP diagnostics client over stdio (T2.F1)
//! * `mcp` — MCP stdio + Streamable HTTP client and tool bridge (T2.F2)

pub mod config;
pub mod lsp;
pub mod mcp;
