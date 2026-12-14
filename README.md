# opencode-rs

A lean, native Rust rewrite of OpenCode: local AI coding capability and developer UX parity
without a TypeScript runtime, cloud/enterprise infrastructure, or peripheral platform bloat.
The plan is [opencode-rust-kickoff.md](opencode-rust-kickoff.md); the live Orchestrator board is
[TASKS.md](TASKS.md).

## Status

**Phase 0 complete.** The contract surface is frozen at `CONTRACT_VERSION = 1`, the SQLite schema
is in place, and Phase 1 Wave 1 is expanded into seven ready-to-dispatch Task Cards
(`T1.A1`, `T1.A2`, `T1.B1`, `T1.B2`, `T1.B3`, `T1.C1`, `T1.C2`).

## Workspace layout

| Path | Purpose |
| :--- | :--- |
| `crates/core` | Frozen contracts (`message`, `provider`, `tool`, `event`, `permission`, `snapshot`, `file_tracker`, `lsp`, `todo`, `mode`, `model`) + agent runtime |
| `crates/providers` | `AnthropicProvider` (T1.A1) + `OpenAiCompatProvider` (T1.A2) — module stubs for now |
| `crates/tools` | Built-in tools — module stubs for now |
| `crates/storage` | `001_init.sql` + migration registry; repository and snapshots land in T1.C1/T1.C2 |
| `crates/integrations` | LSP, MCP, config/skills (Phase 2) |
| `crates/tui` | Clap CLI + Ratatui TUI, binary `opencode-rs` (Phase 2) |
| `config/models.toml` | Data-driven model catalog |
| `config/system_prompt.md` | Runtime-loaded default system prompt |
| `tests/cassettes/` | Shared SSE JSONL fixture format |
| `../opencode-ref` | Read-only upstream behavioral reference (never edited or committed) |

## Verify

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All workspace dependencies are exact-pinned in the root `Cargo.toml` and were compile-verified on
rustc 1.94.0 (the `grep-*` family is pinned one release behind its 1.96-MSRV versions).

Read [AGENTS.md](AGENTS.md) for the frozen contract rules, Contract-Change Protocol,
Stuck-Worker Rule, Strict Non-Goals, and the exact Completion Report format.
