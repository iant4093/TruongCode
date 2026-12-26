//! Built-in tools for `opencode-rs`.
//!
//! Every tool implements [`opencode_core::tool::Tool`]. Module ownership is
//! recorded in `TASKS.md` (Phase 1 Wave 1: T1.B1, T1.B2, T1.B3).

pub mod apply_patch;
pub mod artifact;
pub mod background;
pub mod bash;
pub mod classify;
pub mod edit;
pub mod env_secrets;
mod file_io;
pub mod file_tracker;
pub mod formatter;
pub mod glob;
pub mod grep;
pub mod handoff;
pub mod list;
pub mod path_guard;
mod proposal;
pub mod read;
mod search;
pub mod skill;
pub mod terminal;
pub mod todowrite;
pub mod truncate;
pub mod webfetch;
pub mod websearch;
pub mod write;
