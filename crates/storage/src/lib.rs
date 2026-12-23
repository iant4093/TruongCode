//! Persistence for `opencode-rs`.
//!
//! * `migrations` — frozen Phase 0 schema definitions (T0.3)
//! * `repository` — SQLite repository (T1.C1)
//! * `snapshots` — hidden-directory Git snapshot manager (T1.C2)
//! * `snapshot_history` — bounded per-session undo/redo over snapshots (T58)
//! * `review` — bounded read-only session review (T30)
//! * `git_review` — read-only Git uncommitted/branch review sources (T68)
//! * `history` — message-boundary fork prefix + rewind planning (T36)
//! * `session_agents` — per-chat custom primary-agent selection sidecar (T65)

mod archive;
mod auxiliary;
mod child_threads;
pub mod closed_windows;
pub mod fork_origin;
pub mod git_review;
pub mod guarded_file;
pub mod history;
pub mod migrations;
mod native_compaction;
mod output_cache;
pub mod recall;
pub mod repository;
pub mod review;
pub mod session_agents;
mod session_effort;
pub mod session_media;
pub mod snapshot_history;
pub mod snapshots;
pub mod stats;
mod worker_edits;
mod working_directory;

#[cfg(test)]
mod session_move_tests;
