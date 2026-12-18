//! Integrations for `opencode-rs` (Phase 2).
//!
//! * `config` — two-layer config merger, API-key resolver, AGENTS.md / `.opencode/` commands,
//!   skills & custom agents loader (T2.G1, T52)
//! * `env_secrets` — write-only project/global env-secret store injected into
//!   shell commands and redacted from model-facing output (T107)
//! * `lsp` — lazy LSP diagnostics client over stdio (T2.F1)
//! * `mcp` — MCP stdio + Streamable HTTP client and tool bridge (T2.F2)

mod child_command;
pub mod config;
pub mod env_secrets;
pub mod lsp;
pub mod mcp;

pub use env_secrets::{
    is_reserved_env_secret_name, validate_env_secret_name, validate_env_secret_value,
    EnvSecretError, EnvSecretMeta, EnvSecretScope, EnvSecretStore, ENV_SECRETS_VERSION,
    MAX_ENV_SECRETS_PER_SCOPE, MAX_ENV_SECRET_NAME_LEN, MAX_ENV_SECRET_VALUE_BYTES,
    RESERVED_ENV_SECRET_NAMES, RESERVED_ENV_SECRET_PREFIXES, SECRETS_FILE_NAME,
};
