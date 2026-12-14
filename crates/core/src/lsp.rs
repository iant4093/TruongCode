//! Post-edit diagnostics contract.

use std::path::Path;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// LSP diagnostic severity, normalized for UI display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Information,
    Hint,
}

/// One diagnostic converted from LSP's 0-based coordinates to user-facing
/// **1-based** line/column values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnostic {
    pub path: std::path::PathBuf,
    pub line: u32,
    pub column: u32,
    pub severity: DiagnosticSeverity,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

/// Diagnostics client backed by a lazily started language server (T2.F1).
///
/// Implementations start the matching server on the first `.rs` / `.ts` / `.py`
/// read or edit, notify `didOpen` / `didChange`, wait at most **500 ms** for
/// diagnostics, and return an empty vector when the server binary is absent.
#[async_trait]
pub trait LspClient: Send + Sync {
    async fn diagnostics(&self, path: &Path) -> Vec<LspDiagnostic>;
}
