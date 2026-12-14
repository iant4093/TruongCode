<div align="center">

<img src="public/app-icon.png" width="96" alt="TruongCode app icon">

# TruongCode

A lean native Rust rewrite of OpenCode for macOS and Windows — combining an SSH-friendly terminal UI, local AI coding tools, and a Tauri 2 desktop app planned for Phase 3.

[Releases](https://github.com/iant4093/TruongCode/releases) · [Build status](https://github.com/iant4093/TruongCode/actions) · [Report an issue](https://github.com/iant4093/TruongCode/issues) · [TruongTemplate](https://github.com/iant4093/TruongTemplate)

![Rust](https://img.shields.io/badge/Rust-1.94%2B-000000?logo=rust&logoColor=white)
![Tauri](https://img.shields.io/badge/Tauri-2_(Phase_3)-24C8DB?logo=tauri&logoColor=white)
![Status](https://img.shields.io/badge/status-Phase_0_complete-555555)
![Platforms](https://img.shields.io/badge/platforms-macOS_%7C_Windows-555555)
[![CI](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml/badge.svg)](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml)

</div>

---

TruongCode (binary `opencode-rs`) is a lean, native Rust rewrite of OpenCode: a local AI coding agent with streaming providers, built-in file/search/shell tools, SQLite persistence, hidden-Git snapshots, and an SSH-friendly terminal UI — without a TypeScript runtime, cloud services, or a local HTTP sidecar. It targets macOS and Windows, with a Tauri 2 desktop app planned for Phase 3.

The workspace is a six-crate Rust monorepo with frozen `opencode-core` contracts, a data-driven model catalog, and deterministic cassette-based provider tests. Phase 0 is complete: the contracts are frozen and the seven Phase 1 Wave 1 tracks — Anthropic and OpenAI-compatible providers, file/search/bash tools, SQLite storage, permissions and snapshots — are ready to dispatch.

## Status

| Phase | Scope | Status |
| :--- | :--- | :--- |
| Phase 0 | Workspace, frozen contracts, schema, model catalog, CI | Complete |
| Phase 1 | Providers, tools, storage, agent loop, headless E2E | Wave 1 task cards ready to dispatch |
| Phase 2 | TUI/CLI, LSP, MCP, config/skills | Planned |
| Phase 3 | Tauri 2 desktop app with an original TruongCode interface | Planned |

## Screenshots

The Phase 1 terminal UI and Phase 3 desktop app have not been built yet, so there are no real screenshots to show. The screenshot table will be added with the TUI (Phase 2); desktop views will be designed alongside our own Phase 3 interface.

## Features

**Architecture already in place (Phase 0)**

- Frozen core contracts for messages, streaming chunks, tools, events, permissions, snapshots, and modes
- Six-crate workspace with exact-pinned dependencies and a `lto = "thin"` release profile
- SQLite schema for sessions, messages/parts, permission approvals, and snapshots
- Data-driven `config/models.toml` catalog and runtime-loaded default system prompt
- Template-conformant CI on macOS + Windows, with Actions pinned to commit SHAs and weekly Dependabot updates

**Planned product capability**

- Anthropic native and OpenAI-compatible streaming providers with prompt caching, thinking signatures, and retries
- Built-in tools: read, write, edit (three-tier fallback), apply_patch, bash (PTY + process-group cleanup), glob, grep, list, webfetch, todowrite, subagent
- Agent loop with parallel read-only tools, per-path locked edits, cancellation-safe history, modes (build/plan/explore), auto-compaction, and async session titling
- SQLite persistence and hidden-directory Git snapshots for instant multi-step undo
- Ratatui TUI + Clap CLI (`opencode-rs run --json`, `--yes`, exit codes), LSP diagnostics, MCP tools, two-layer config
- Tauri 2 desktop app with an original in-house interface and a direct in-process `opencode-core` bridge (Phase 3)

## Install

No release installers exist yet — the `opencode-rs` binary is a Phase 0 stub. Build from source:

```sh
cargo build --workspace --locked
cargo run -p opencode-tui --bin opencode-rs
```

Requires Rust 1.94 or newer (CI pins 1.94.0). Signed macOS `.dmg` and Windows installers with in-app updates arrive with the Phase 3 desktop app.

## Tech stack

| Area | Technologies |
| :--- | :--- |
| Core | Rust 1.94 workspace, Tokio, serde, thiserror, async-trait |
| Providers | Anthropic Messages API + OpenAI-compatible Chat Completions over SSE (`reqwest` rustls, `eventsource-stream`) |
| Tools | `ignore`, `grep-searcher`, `grep-regex`, `globset`, `similar`, `blake3`, `portable-pty`, `htmd` |
| Storage | SQLite via `rusqlite` (bundled), hidden-dir Git snapshots |
| Terminal UI | `ratatui`, `crossterm`, `clap`, `syntect` |
| Desktop (Phase 3) | Tauri 2 + lightweight SolidJS or Svelte frontend with TruongCode's own interface design |
| Delivery | GitHub Actions (macOS + Windows), signed GitHub Releases updater (Phase 3) |

## Build locally

Requirements: **Rust 1.94 or newer** with Cargo, Git, and a C toolchain (for bundled SQLite). No Node.js is required yet.

```sh
git clone https://github.com/iant4093/TruongCode.git
cd TruongCode

cargo build --workspace --locked
cargo run -p opencode-tui --bin opencode-rs
```

The repository follows [TruongTemplate](https://github.com/iant4093/TruongTemplate) for repo hygiene, README layout, the shared app-icon palette, and the CI security baseline. The product UI is intentionally not templated — TruongCode gets its own original interface and visual language. `AGENTS.md` carries the repository rules.

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Rustdoc warnings are treated as errors with `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps`.

## CI and releases

Pull requests and pushes to `main` run [CI](.github/workflows/ci.yml) on macOS and Windows: rustfmt, strict Clippy lints across all workspace targets, and the workspace unit/integration tests. Actions are pinned to commit SHAs and Dependabot checks them weekly.

There is no release pipeline yet. Phase 3 will add signed `.dmg` / Windows installer releases, updater artifacts, `latest.json`, and `SHA256SUMS`, following the template's CI security conventions with a release flow tailored to our own UI stack. Pull requests and ordinary pushes never publish.

## Repository layout

```text
.
├── crates/
│   ├── core/            Frozen contracts + agent runtime
│   ├── providers/       Anthropic + OpenAI-compatible streaming adapters
│   ├── tools/           Built-in tools
│   ├── storage/         SQLite schema/repository + Git snapshots
│   ├── integrations/    LSP, MCP, config/skills (Phase 2)
│   └── tui/             Clap CLI + Ratatui TUI binary `opencode-rs`
├── config/              models.toml + system_prompt.md
├── branding/            App icon source + 1024px PNG (TruongTemplate palette)
├── public/              README/in-app app icon
├── tests/cassettes/     Shared SSE JSONL fixture format
├── .github/             CI workflow + Dependabot
├── AGENTS.md            Agent/repo rules
├── LICENSE              MIT
└── README.md
```

TruongCode is licensed under the MIT License.
