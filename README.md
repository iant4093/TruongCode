<div align="center">

<img src="public/app-icon.png" width="96" alt="TruongCode app icon">

# TruongCode

A lean native Rust rewrite of OpenCode for macOS and Windows — combining an SSH-friendly Ratatui terminal workbench, local AI coding tools, and an original Tauri 2 desktop app with a direct in-process core runtime.

[Releases](https://github.com/iant4093/TruongCode/releases) · [Build status](https://github.com/iant4093/TruongCode/actions) · [Report an issue](https://github.com/iant4093/TruongCode/issues) · [TruongTemplate](https://github.com/iant4093/TruongTemplate)

![Rust](https://img.shields.io/badge/Rust-1.94%2B-000000?logo=rust&logoColor=white)
![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![Svelte](https://img.shields.io/badge/Svelte-5-FF3E00?logo=svelte&logoColor=white)
![Status](https://img.shields.io/badge/status-v0.1.0_complete-555555)
![Platforms](https://img.shields.io/badge/platforms-macOS_%7C_Windows-555555)
[![CI](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml/badge.svg)](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml)

</div>

---

TruongCode (binary `opencode-rs`) is a local AI coding agent with two original interfaces: a fast terminal workbench built on Ratatui and a native desktop workbench built on Tauri 2 + Svelte 5. Both drive the same in-process Rust runtime — streaming model providers, built-in file/search/shell tools, permission rules, SQLite persistence, hidden-Git snapshot undo, LSP diagnostics, MCP tools and layered config — with no local HTTP sidecar, no cloud dependency and no JavaScript plugin runtime.

The workspace is a six-crate Rust monorepo plus the Tauri desktop app. It speaks the Anthropic Messages API and OpenAI-compatible Chat Completions over SSE, and all provider tests replay deterministic JSONL cassettes against a loopback mock server: zero network and zero API keys in CI.

## Screenshots

The desktop workbench in its **Copper Tide** theme — ink canvas, copper signature accent and tide-mint secondary. Shots are captured from the real Svelte UI in a deterministic QA harness with mock host data.

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/screenshots/workbench-ledger.webp" width="100%" alt="TruongCode desktop workbench showing a completed run ledger with a tool timeline, syntax-highlighted code and a side-by-side diff inspector">
      <p align="center"><sub><b>Run Ledger</b> · tool timeline, streaming Markdown and side-by-side diffs</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/screenshots/permission-modal.webp" width="100%" alt="TruongCode permission modal asking to allow an edit with allow once, always allow and deny choices">
      <p align="center"><sub><b>Permission Gate</b> · allow once, always allow or deny with the keyboard</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/screenshots/start-a-thread.webp" width="100%" alt="TruongCode empty workbench with a Start a thread prompt, suggestion chips and the session rail">
      <p align="center"><sub><b>Start a Thread</b> · a three-zone ledger waiting for the next change</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/screenshots/setup-required.webp" width="100%" alt="TruongCode setup screen with an actionable runtime error, workspace path field and retry button">
      <p align="center"><sub><b>Actionable Setup</b> · clear missing-key guidance, workspace picker and retry</sub></p>
    </td>
  </tr>
</table>

## Features

**Terminal workbench — Ratatui + Clap**

- Copper Tide TUI: status rail with model, BUILD/PLAN mode, token count and session cost; scrollable Markdown transcript with syntect-highlighted fenced code and colored unified diffs; collapsible tool cards; reasoning, compaction, todo and diagnostic indicators
- Multi-line composer with `@file` fuzzy completion, `/` slash-command palette, prompt history, follow-latest scrolling and a help overlay
- Built-in commands: `/plan`, `/build`, `/compact`, `/undo`, `/clear`, `/model`, `/sessions` — plus custom `.opencode/commands/*.md` and skills
- Keybindings: `Tab` BUILD↔PLAN · `Enter` send · `Shift+Enter`/`Alt+Enter` newline · `Esc`/`Ctrl+C` cancel, double-tap to quit · `Ctrl+N` new session · `Ctrl+L`/`Ctrl+R` sessions · `Ctrl+U` undo · `Ctrl+O`/`t` tool cards · `PgUp`/`PgDn` scroll · `?`/`F1` help
- Permission modal wired to the real engine: `y` allow once, `a` allow always, `n`/`Esc` deny
- Panic hook and RAII guard always restore raw mode, the alternate screen, mouse capture and cursor

**Headless CLI**

- `opencode-rs [tui]`, `run "<prompt>"`, `sessions`, `undo [--session <uuid>]`, `models`, `auth set <provider>`
- `run --model <id> --mode <build|plan> --yes --json`; `--json` emits one pure `AgentEvent` per stdout line
- Exit codes: `0` success · `1` runtime/provider/config error · `2` permission denied · `130` cancelled (SIGINT)
- Without `--yes`, `Ask` rules fail cleanly instead of hanging stdin; explicit `Deny` rules are never bypassed
- API keys resolve `env` → `auth.toml` (0600 on Unix) → optional keychain, with an actionable missing-key message

**Providers and agent loop**

- Anthropic native Messages API: SSE streaming, prompt-cache breakpoints (`ephemeral`), extended-thinking signature replay, thinking budget mapping, retries on 429/500/502/503/529 with backoff/jitter and `Retry-After`
- OpenAI-compatible Chat Completions: fragmented `delta.tool_calls` accumulated by index, `reasoning_content` capture/replay, `stream_options.include_usage`, resource-safe mid-stream errors
- AgentRunner: step budget (default 50), parallel read-only tools, per-path mutation locks, invalid-tool-JSON self-healing, cancellation-safe history with synthetic tool results, output spillover (200 lines / 32 KiB head+tail)
- Modes: Build, Plan (read-only), Explore (read-only subagent); runtime mode switching
- Built-in read-only `subagent` tool running a cheap Explore child session with inherited cancellation and summary-only return
- Auto-compaction at 0.80 context usage and explicit `compact_now`; todo list survives compaction
- Non-blocking async session titling using the cheap explore model, with a 60-character prompt fallback

**Built-in tools (11)**

`read` (1-indexed lines, binary rejection, BLAKE3 tracker) · `write` (snapshot first, stale check) · `edit` (exact → line-trimmed → block-anchor fuzzy, ambiguity rejection, CRLF preservation) · `apply_patch` (atomic multi-file unified diff) · `bash` (portable-pty, process-group/Job Object cleanup, ANSI stripping, timeouts) · `glob` (mtime order) · `grep` (`file:line: content`, limits) · `list` · `webfetch` (5 MB cap, HTML→Markdown) · `todowrite` · `subagent`

**Storage, config and integrations**

- SQLite repository for sessions, messages/parts, permission approvals and snapshots
- Hidden-directory Git snapshots for multi-step undo in non-Git workspaces; never touches the user's `.git`
- PermissionEngine: globset rules with global-deny precedence, single FIFO prompt queue, auto-approve/non-interactive modes, persisted `AllowAlways`
- Lazy LSP diagnostics over stdio (`.rs`/`.ts`/`.py`), 500 ms post-change wait, silent when the server binary is absent
- MCP client: stdio + Streamable HTTP, 10 s startup timeout, parallel connections, `<server>_<tool>` namespacing exposed as normal tools
- Two-layer config (`~/.config/opencode-rs/config.toml` + `./opencode.toml`), model catalog, AGENTS.md/commands/skills/system-prompt loaders

**Desktop workbench — Tauri 2 + Svelte 5**

- Original Copper Tide three-zone ledger: session rail, run ledger, inspector — responsive down to the 960×640 minimum window
- Streaming Markdown via `marked` + DOMPurify allowlist, Shiki syntax highlighting (lazy language chunks), disclosure reasoning and compaction notices
- Tool timeline with status/duration and expandable outputs; inspector side-by-side diffs parsed from unified strings, tool arguments/output, todos and diagnostics
- Permission modal (allow once / always allow / deny, focus-trapped, keyboard shortcuts), session switching, new session, Build/Plan toggle, model menu, undo, workspace path picker and actionable setup/retry screen
- Thin invoke commands (`send_prompt`, `cancel_turn`, `reply_permission`, `switch_mode`, `list_sessions`, `undo_snapshot` and bootstrap/session/model/workspace helpers) with all business logic in the in-process Rust `AppRuntime`; AgentEvents forwarded on the `agent-event` channel — zero sidecar

## Install

No prebuilt installers are published yet. Build from source.

Requirements: **Rust 1.94 or newer** (CI pins 1.94.0), Git, a C toolchain (bundled SQLite), and **Node 22+** for the desktop app.

**CLI + terminal UI**

```sh
cargo install --path crates/tui --locked

opencode-rs auth set anthropic      # or export ANTHROPIC_API_KEY
opencode-rs                         # interactive terminal workbench
opencode-rs run "fix the failing test" --yes
opencode-rs sessions
opencode-rs undo
```

**Desktop workbench**

```sh
cd apps/desktop
npm ci
npm run tauri dev      # hot-reload development window
npm run tauri build    # release bundle (not code-signed)
```

## Tech stack

| Area | Technologies |
| :--- | :--- |
| Core | Rust 1.94 workspace, Tokio, serde, thiserror, async-trait |
| Providers | Anthropic Messages API + OpenAI-compatible Chat Completions over SSE (`reqwest` rustls, `eventsource-stream`) |
| Tools | `ignore`, `grep-searcher`, `grep-regex`, `globset`, `similar`, `blake3`, `portable-pty`, `strip-ansi-escapes`, `htmd` |
| Storage | SQLite via `rusqlite` (bundled), hidden-directory Git snapshots |
| Terminal UI | `ratatui`, `crossterm`, `clap`, `syntect` |
| Integrations | `lsp-types` JSON-RPC over stdio, MCP stdio + Streamable HTTP client, `toml`, `directories` |
| Desktop | Tauri 2, Svelte 5, TypeScript, Vite, Shiki, marked, DOMPurify, Vitest |
| Delivery | GitHub Actions on macOS + Windows (Node 22 + Rust 1.94), Dependabot, SHA-pinned Actions |

## Build locally

```sh
git clone https://github.com/iant4093/TruongCode.git
cd TruongCode

# The desktop crate is a workspace member and embeds its built frontend.
npm ci --prefix apps/desktop
npm run build --prefix apps/desktop

cargo build --workspace --locked
cargo run -p opencode-tui --bin opencode-rs -- --help
```

The desktop dev/build commands are under **Install**. The repository follows [TruongTemplate](https://github.com/iant4093/TruongTemplate) for repo hygiene, README layout, the shared app-icon palette and the CI security baseline. The product UI is intentionally not templated — **Copper Tide** is TruongCode's own interface. `AGENTS.md` carries the repository rules.

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked                     # 512 tests
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked

cd apps/desktop
npm test                                            # 116 Vitest tests
npm run check                                       # svelte-check
npm run build
```

Provider cassette tests, the headless read→edit→bash→undo→compact gate, tool/storage/permission/snapshot suites, the full CLI and TUI state/render suites, and the Tauri runtime/IPC tests are all deterministic and offline.

## CI and releases

Pull requests and pushes to `main` run [CI](.github/workflows/ci.yml) on macOS and Windows: Node 22 builds the desktop frontend, then rustfmt, strict Clippy lints across all workspace targets, and the workspace unit/integration tests. Actions are pinned to commit SHAs and Dependabot checks them weekly.

There is no signed release pipeline yet; `npm run tauri build` builds local beta bundles. The template's release conventions (signed installers, updater manifest, checksums) remain the path for published releases.

## Repository layout

```text
.
├── crates/
│   ├── core/            Frozen contracts + AgentRunner runtime
│   ├── providers/       Anthropic + OpenAI-compatible streaming adapters
│   ├── tools/           11 built-in tools
│   ├── storage/         SQLite repository + hidden Git snapshots
│   ├── integrations/    LSP, MCP, layered config/auth/instructions
│   └── tui/             Clap CLI + Ratatui terminal workbench
├── apps/desktop/        Tauri 2 desktop host + Svelte 5 Copper Tide UI
├── config/              models.toml + system_prompt.md
├── branding/            App icon source + 1024px PNG
├── public/              README/in-app app icon
├── docs/screenshots/    Desktop workbench screenshots
├── tests/cassettes/     Shared SSE JSONL provider fixtures
├── .github/             CI workflow + Dependabot
├── AGENTS.md            Agent/repo rules
├── LICENSE              MIT
└── README.md
```

TruongCode is licensed under the MIT License.
