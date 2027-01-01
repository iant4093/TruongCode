//! Terminal UI and command-line interface for `opencode-rs` (Phase 2).
//!
//! The crate is split into three layers:
//!
//! * [`cli`] — the Clap surface of the `opencode-rs` binary (`tui`, `run`,
//!   `sessions`, `undo`/`redo`, `export`/`import`, `review`, `mcp list`,
//!   `agents list`, `commands list`, `doctor`, `models`, `auth set`), headless
//!   NDJSON event output and exit-code handling (T2.E1, T84);
//! * [`model_prompt`] — pure model-aware system prompt optimization mirroring
//!   OpenCode's prompt plug-in (Muse Ember and Meta addenda composed from the
//!   tracked `config/model_prompts/` assets);
//! * [`questions`] — T101: the interactive-TUI `question` tool, its
//!   validation/broker protocol and the model-facing answer/skip output
//!   (attached only by the interactive TUI host, never by headless `run`);
//! * [`secrets`] — T111: the interactive-TUI `request_secret` tool, its masked
//!   write-only prompt broker and the T107 store answer path (attached only by
//!   the interactive TUI host, never by headless `run`);
//! * [`runtime`] — the shared runtime builder wiring config, providers,
//!   built-in/MCP tools, the permission engine, SQLite persistence, hidden-dir
//!   snapshots, LSP and the `AgentRunner`; also pure exit-code mapping,
//!   cancellation wiring and undo (T2.E1);
//! * [`tui`] — the minimal entry seam for the interactive Ratatui screens that
//!   T2.E2 adds on top of the runtime.
//!
//! The `opencode-rs` binary in `src/main.rs` is a thin wrapper around
//! [`cli::run`].

pub mod cli;
mod context_usage;
pub mod gateway_models;
pub mod local_context;
pub mod model_prompt;
pub mod questions;
pub mod reference;
pub mod runtime;
pub mod secrets;
pub mod skills;
pub mod tui;
pub mod worktrees;
