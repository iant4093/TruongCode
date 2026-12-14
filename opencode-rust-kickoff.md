# OpenCode Rust Rewrite — Complete Multi-Agent Blueprint & Execution Playbook

## 1. Mission, Scope & Reference Policy

Build `opencode-rs`, a lean, native Rust rewrite of OpenCode delivering **full local AI coding capability and developer UX parity** without TypeScript runtime overhead, cloud/enterprise infrastructure, or peripheral platform bloat.

* **Primary Interface (Phase 1–2):** Fast, SSH-friendly Terminal UI (`ratatui`) + CLI (`clap`).
* **Desktop Interface (Phase 3):** Native desktop app (`Tauri v2` + lightweight SolidJS or Svelte frontend) calling `opencode-core` directly in-process—no local HTTP sidecar required.
* **Read-Only Reference Clone:** During Phase 0, the Orchestrator runs a shallow clone of `https://github.com/anomalyco/opencode.git` into `../opencode-ref` (outside this repository). Agents may inspect specific files in `../opencode-ref` strictly for **behavioral reference** (system prompts, tool JSON schemas, `edit` fallback rules, SSE streaming quirks). Never edit `../opencode-ref`, never commit it into this repo, and never translate TypeScript or `Effect` patterns literally into Rust.

## 2. Multi-Agent Workflow & Execution Runbook

This project uses a **Hub-and-Spoke** multi-agent workflow: one **Orchestrator / Planning Agent** coordinates parallel **Implementation Agents** across isolated crates and Git worktrees.

### Agent Roles & Boundaries

| Role | Responsibilities | Hard Restrictions |
| :--- | :--- | :--- |
| **Orchestrator / Planner** | Clones `../opencode-ref`, bootstraps Phase 0 workspace & frozen `crates/core` contracts, maintains `TASKS.md`, spawns/dispatches workers, resolves contract change requests, merges branches in dependency order, and runs full workspace verification. | Does not write bulk feature modules once Phase 0 contracts freeze; never merges a task that fails `clippy`, tests, or Non-Goal audits. |
| **Implementation Agents** | Claim one Task Card at a time in an isolated Git worktree, modify only their `Allowed Files`, write unit + integration tests, run crate-scoped `fmt`/`clippy`/`test`, and return a structured completion report. | Cannot edit `crates/core` shared traits directly (must escalate to Orchestrator); cannot add unapproved dependencies, suppress warnings with `#[allow(...)]`, or add Non-Goal features. |
| **Verifier (or Orchestrator Pass)** | Audits diffs against Non-Goals, verifies zero `.unwrap()`/`.expect()` in library crates, checks error propagation and cancellation safety, and executes Phase-gate E2E smoke tests. | Blocks phase advancement until all phase acceptance gates pass. |

### Escalation, Contract-Change & Stuck-Worker Protocols

* **Contract-Change Protocol:** If a worker discovers a missing field, variant, or trait method in `crates/core`, it must **stop** before editing `crates/core`, report the exact gap and proposed minimal Rust signature to the Orchestrator, and wait for the Orchestrator to update `crates/core` once on `main` and trigger a rebase.
* **Stuck-Worker Rule:** If a worker fails compilation, `clippy`, or tests **3 consecutive times** on the same issue, it must stop thrashing and return a concise diagnostic (exact error + root cause hypothesis) to the Orchestrator. Never weaken assertions or delete failing tests to pass.

### Worker Completion Report Format

Every Implementation Agent must end its turn with this exact report:

```markdown
### Completion Report — Task [ID]
- **Branch / Worktree:** `feat/<slug>`
- **Changed Files:** [exact paths]
- **Tests Added:** [test names & what they cover]
- **Checks Run:** `cargo fmt --check`, `cargo clippy -p <crate> -- -D warnings`, `cargo test -p <crate>` (pass/fail)
- **Contract Gaps / Risks:** None (or exact details)
- **Non-Goal Self-Check:** Confirmed zero out-of-scope features or `.unwrap()` in library code.
```

### Git Worktree & Merge Order

Run each parallel track in its own worktree (e.g., `git worktree add ../wt-providers -b feat/providers`) to eliminate file lock and branch collisions:

1. **Phase 0** (Orchestrator) → `main`
2. **Phase 1 Wave 1 (Parallel):** Track A (`providers`), Track B (`tools`), Track C (`storage` + `permissions`) → merge to `main` in any order
3. **Phase 1 Wave 2:** Track D (`core` agent loop, subagents, compaction) → merge to `main` (Phase 1 Gate)
4. **Phase 2 Wave (Parallel):** Track E (`tui`), Track F (`lsp` + `mcp`), Track G (`config` + `skills`) → merge to `main` (Phase 2 Gate)
5. **Phase 3:** `apps/desktop` (`Tauri v2`) → merge to `main` (Phase 3 Gate)

## 3. Workspace Architecture & Crate Stack

```text
../opencode-ref/                # Read-only shallow clone of anomalyco/opencode (outside workspace)

opencode-rs/
├── Cargo.toml                  # Workspace manifest, pinned deps, release profile
├── AGENTS.md                   # Repo-level rules, conventions, and Strict Non-Goals
├── TASKS.md                    # Live Orchestrator task board & dependency DAG
├── config/
│   ├── models.toml             # Data-driven model catalog (limits, pricing, capabilities)
│   └── system_prompt.md        # Runtime-loaded default system prompt
├── tests/
│   └── cassettes/              # Shared recorded SSE JSONL fixtures for deterministic provider & E2E tests
├── crates/
│   ├── core/                   # Frozen traits, AgentRunner loop, event bus, permissions, compaction, modes
│   ├── providers/              # Anthropic native + OpenAI-compatible SSE streaming adapters
│   ├── tools/                  # Built-in tools (read, write, edit, patch, bash, glob, grep, list, webfetch, todowrite, subagent)
│   ├── storage/                # SQLite persistence + hidden-dir Git snapshot undo manager
│   ├── integrations/           # LSP diagnostics client, MCP client, 2-layer config, AGENTS.md & skills loader
│   └── tui/                    # Ratatui TUI + Clap CLI binary
└── apps/
    └── desktop/                # Phase 3: Tauri v2 desktop app linking core directly in-process
```

### Approved Crate Stack

| Concern | Approved Crates | Purpose |
| :--- | :--- | :--- |
| Async & Cancellation | `tokio`, `tokio::sync::broadcast`, `tokio-util` (`CancellationToken`), `futures` | Reactive event bus, parallel tool execution, and clean `Ctrl+C` / `Esc` abort. |
| HTTP & SSE Streaming | `reqwest` (rustls), `eventsource-stream` | Zero-OpenSSL-hassle HTTPS and incremental SSE event parsing. |
| Serialization & Config | `serde`, `serde_json`, `toml`, `directories` | Typed schemas, tool JSON schemas, and cross-platform XDG/AppData paths. |
| Native Code Search | `ignore`, `grep-searcher`, `grep-regex`, `globset` | In-process `ripgrep` engine for `.gitignore`-aware `glob`, `grep`, and `list`. |
| Diffing & File Integrity | `similar`, `blake3` | Unified diffs, multi-layer fuzzy edit matching, and stale-file hash checks. |
| Shell & Interactive PTY | `portable-pty`, `tokio::process`, `strip-ansi-escapes` | In-process PTY for colored/interactive commands + clean text stripping for LLM context. |
| Storage | `rusqlite` (bundled) | Single-file SQLite database with zero external system dependencies. |
| LSP & MCP | `lsp-types`, `rmcp` (or thin JSON-RPC stdio/HTTP client) | Post-edit compiler diagnostics and external MCP tool discovery. |
| Web Fetch | `reqwest`, `htmd` | Built-in `webfetch` converting docs HTML into compact Markdown. |
| CLI & TUI | `clap`, `ratatui`, `crossterm`, `syntect` | CLI subcommands, terminal UI, and syntax highlighting. |
| Auth & Logging | `keyring` (optional), `thiserror`, `anyhow`, `tracing`, `tracing-subscriber` | Secure API key lookup, typed library errors, and file-only debug logs. |

## 4. Canonical Data, Storage & Config Schemas (Phase 0 Freeze)

### Canonical Message & Part Model (`crates/core/src/message.rs`)

* **`Role`:** `System`, `User`, `Assistant`, `Tool`.
* **`Message`:** `{ id: Uuid, session_id: Uuid, role: Role, parts: Vec<MessagePart>, created_at: i64 }`.
* **`MessagePart` (tagged enum):**
  * `Text { text: String }`
  * `Reasoning { text: String, signature: Option<String> }` *(must preserve `signature` verbatim for Anthropic extended thinking replay)*
  * `ToolCall { call_id: String, name: String, arguments: serde_json::Value }`
  * `ToolResult { call_id: String, name: String, output: String, is_error: bool, truncated: bool }`
  * `Compaction { summary: String, compacted_up_to_message_id: Uuid }`
  * `StepMeta { model_id: String, input_tokens: u32, output_tokens: u32, cache_read_tokens: u32, cache_write_tokens: u32, cost_usd: f64 }`

### Provider & Event Bus Contracts (`crates/core/src/`)

* **`CompletionRequest`:** `{ model_id, system_prompt, messages, tools, max_tokens, temperature, reasoning_effort, prompt_cache_breakpoints }`.
* **`StreamChunk`:** `TextDelta(String)`, `ReasoningDelta(String)`, `ReasoningSignature(String)`, `ToolCallStart { call_id, name }`, `ToolCallArgsDelta { call_id, delta }`, `Usage(TokenUsage)`, `Done { stop_reason: String }`.
* **`ToolContext`:** `{ session_id, workspace_root, working_dir, agent_mode, cancel: CancellationToken, file_tracker, snapshots, lsp_client, permission_requester }`.
* **`ToolOutput`:** `{ content: String, diff: Option<String>, metadata: serde_json::Value, truncated: bool }`.
* **`AgentEvent` (`tokio::sync::broadcast`):** `SessionCreated`, `SessionUpdated`, `TextDelta`, `ReasoningDelta`, `ToolCallStarted`, `ToolCallProgress`, `ToolCallCompleted`, `PermissionRequested`, `PermissionResolved`, `DiagnosticsUpdated`, `ContextCompacted`, `TodoListUpdated`, `StepFinished`, `TurnFinished`, `Error`.

### SQLite Schema (`crates/storage/migrations/001_init.sql`)

| Table | Key Columns | Purpose |
| :--- | :--- | :--- |
| `sessions` | `id TEXT PK`, `parent_id TEXT NULL`, `title TEXT`, `workspace_path TEXT`, `mode TEXT`, `model_id TEXT`, `created_at INT`, `updated_at INT` | Top-level and child subagent sessions (`parent_id` links `explore` subagents). |
| `messages` | `id TEXT PK`, `session_id TEXT FK`, `seq INT`, `role TEXT`, `created_at INT` | Ordered conversation turns per session. |
| `message_parts` | `id TEXT PK`, `message_id TEXT FK`, `seq INT`, `kind TEXT`, `payload_json TEXT` | Strongly typed serialized `MessagePart` entries. |
| `permission_approvals` | `id TEXT PK`, `workspace_path TEXT`, `action TEXT`, `pattern TEXT`, `effect TEXT`, `created_at INT` | Persisted "Allow Always" project rules. |
| `snapshots` | `id TEXT PK`, `session_id TEXT FK`, `message_id TEXT`, `git_tree_oid TEXT`, `files_json TEXT`, `created_at INT` | Pre-edit Git tree OIDs enabling instant multi-step undo. |

### Reference Config Layouts (`models.toml` & `opencode.toml`)

Keep all model metadata and user preferences strictly data-driven:

```toml
# config/models.toml
[[providers]]
id = "anthropic"
kind = "anthropic"
base_url = "https://api.anthropic.com"
api_key_env = "ANTHROPIC_API_KEY"

[[providers]]
id = "openai"
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
api_key_env = "OPENAI_API_KEY"

[[models]]
id = "claude-sonnet-4-5"
provider = "anthropic"
context_window = 200000
max_output = 16384
supports_thinking = true
supports_caching = true
input_cost_per_mtok = 3.0
output_cost_per_mtok = 15.0
```

```toml
# ~/.config/opencode-rs/config.toml (merged with ./opencode.toml)
default_model = "claude-sonnet-4-5"
compaction_threshold = 0.80
max_steps_per_turn = 50

[agents.build]
model = "claude-sonnet-4-5"

[agents.plan]
model = "claude-sonnet-4-5"

[agents.explore]
model = "claude-haiku-4-5"

[permissions]
edit = "ask"
bash = { "git status*" = "allow", "git diff*" = "allow", "cargo test*" = "allow", "git push*" = "ask", "*" = "ask" }
read = { "**/.env*" = "ask", "**/.ssh/*" = "deny", "*" = "allow" }

[mcp.servers.example]
transport = "stdio"
command = "npx"
args = ["-y", "@modelcontextprotocol/server-filesystem", "."]
```

* **2-Layer Precedence:** Global (`~/.config/opencode-rs/config.toml`) merged with project (`./opencode.toml`). Project config overrides global defaults **except** it can never weaken an explicit global `deny` rule.
* **API Key Resolution & First-Run Onboarding:** Resolve in order: process env var → `~/.local/share/opencode-rs/auth.toml` (`0600` permissions) or OS keychain. If no key is found for the selected provider on launch, trigger a clean 1-step interactive prompt (or `opencode-rs auth set <provider>`) to save the key to `auth.toml` with `0600` permissions—never crash with a raw HTTP `401` stack trace.

## 5. Built-in Tool Contract Matrix (11 Tools)

All built-in tools live in `crates/tools` (except `subagent`, wired in `crates/core`) and share identical JSON error handling:

| Tool | Required / Optional Params | Permission Action | Key Behavioral & Edge-Case Rules |
| :--- | :--- | :--- | :--- |
| `read` | `path`, `offset?`, `limit?` | `read` | Prefix output with 1-indexed line numbers (`1: ...`). Reject binary files cleanly. Record `(path, blake3_hash)` in `FileTracker`. Default limit 2000 lines. |
| `write` | `path`, `content` | `edit` | Snapshot existing file first; verify `FileTracker` hash if file existed; create parent dirs; return unified diff + trigger LSP diagnostics. |
| `edit` | `path`, `old_string`, `new_string`, `replace_all?` | `edit` | Require prior `read` & fresh `FileTracker` hash. Run 3-layer fallback via `similar`: (1) exact, (2) line-trimmed, (3) block-anchor fuzzy. Reject ambiguous multi-matches unless `replace_all: true`. Snapshot first; return diff + LSP diagnostics. |
| `apply_patch` | `patch` (unified diff) | `edit` | Parse multi-file unified diff; check permissions for every touched path; snapshot all target files; apply atomically (rollback all on any hunk failure); trigger LSP diagnostics. |
| `glob` | `pattern`, `path?` | `glob` | Use `ignore` + `globset`; respect `.gitignore`; sort by mtime descending; cap at 200 results with truncation notice. |
| `grep` | `pattern`, `path?`, `include?` | `grep` | Use `ignore` + `grep-searcher` + `grep-regex`; return `file:line: content`; cap at 100 matches and truncate long minified lines (>500 chars). |
| `list` | `path?`, `depth?` | `read` | `.gitignore`-aware directory tree capped at 200 entries. |
| `bash` | `command`, `timeout_ms?`, `workdir?` | `shell` | Execute via in-process `portable-pty` in its own process group (PGID/Job Object). Default timeout 120s; kill entire process group on timeout or `CancellationToken`. Strip ANSI before returning to LLM; include exit code. |
| `webfetch` | `url`, `timeout_ms?` | `webfetch` | Fetch via `reqwest` with 30s timeout and 5 MB body cap; convert HTML to Markdown via `htmd`; truncate to 32 KB. |
| `todowrite` | `todos: [{ id, content, status }]` | `allow` (internal) | Status enum: `pending`, `in_progress`, `completed`, `cancelled`. Emits `TodoListUpdated` and persists across compaction. |
| `subagent` | `prompt`, `agent?` (`explore`) | `subagent` | Spawns child `Session` (`parent_id`), runs `AgentRunner` with `AgentMode::Explore` (read-only) and configured cheap model, inherits `cancel.child_token()`, returns only final summary text. |

## 6. Deep Behavioral, Provider & Runtime Specifications

### Agent Loop State Machine & Turn Safety

* **Step Budget:** Enforce `max_steps_per_turn` (default `50`) to prevent runaway loops; emit a clean summary and yield to the user if reached.
* **Self-Healing Invalid Tool JSON:** Never abort a turn on malformed LLM tool arguments—return `ToolResult { is_error: true, output: "Invalid arguments: <serde_error>" }` so the model corrects itself on the next step.
* **Interruption & Coherent History:** When the user cancels mid-stream (`Ctrl+C`/`Esc`), persist any partial assistant text and completed tool results cleanly; never leave an orphaned `ToolCall` without a matching `ToolResult` (insert a synthetic `"Cancelled by user"` `ToolResult` so the next turn remains valid for strict APIs like Anthropic).
* **Async Session Titling:** After Turn 1 completes, spawn a detached background task using the cheap `explore` model (falling back to the first 60 chars of the user prompt) to set `sessions.title` without blocking the UI.

### Provider Wire-Protocol & Retry Rules

* **Retry Policy:** Retry HTTP `429`, `500`, `502`, `503`, and `529` up to **3 times** with exponential backoff + jitter, honoring `Retry-After`. Never retry `400`/`401`/`403`. Never silently retry after partial text has already streamed to the UI—emit `Error` cleanly.
* **Anthropic Adapter:** Send `anthropic-version` and required beta headers; automatically attach `cache_control: { type: "ephemeral" }` to the system prompt, last tool definition, and the 2 most recent conversation turns when `supports_caching = true`; merge adjacent same-role messages; preserve `ReasoningPart.signature` verbatim.
* **OpenAI-Compatible Adapter:** Accumulate fragmented `delta.tool_calls` by `index`; pass `stream_options: { include_usage: true }`; capture `reasoning_content` if present; omit `temperature` when `supports_thinking = true` and the model rejects it.
* **Forward Compatibility:** Ignore unknown SSE event types and extra JSON keys rather than failing deserialization.

### Concurrency, Safety & Truncation Rules

* **Parallel Tools & Per-Path Locks:** Execute read-only tools concurrently via `join_all`; serialize mutating edits to the same path on a per-path mutex; serialize all `Ask` permission prompts through a single FIFO queue so UI modals never collide.
* **Hidden Git Snapshots:** Run `git write-tree` using `GIT_DIR=${XDG_STATE_HOME:-~/.local/state}/opencode-rs/snapshots/<workspace-hash>` and `GIT_WORK_TREE=<workspace-root>`. Never touch the user's `.git` folder; works even in non-Git directories.
* **Tool Output Spillover:** Cap LLM-bound tool output at **200 lines or 32 KB** (head + tail). Write full output to `${TMPDIR}/opencode-rs/outputs/<call_id>.txt` and include the file path in the truncated result.
* **LSP & MCP Bounds:** Spawn LSP servers lazily on first `.rs`/`.ts`/`.py` read/edit, wait at most **500ms** after `didChange` for diagnostics, and silently skip if the binary is absent. Enforce a **10s** per-server startup timeout for MCP servers and namespace tools as `<sanitized_server>_<tool>`.

## 7. CLI, TUI, Desktop & Testing Harness Specs

### Headless CLI Contract (`opencode-rs run`)

* **Subcommands:** `tui` (default), `run "<prompt>"`, `sessions`, `undo`, `models`, `auth set <provider>`.
* **Headless Flags:** `--model <id>`, `--mode <build|plan>`, `--yes` (auto-approve `Ask` rules; never bypass `Deny`), `--json` (emit newline-delimited `AgentEvent` JSON to stdout for scripting/CI). Without `--yes` in non-interactive `run`, `Ask` rules fail cleanly rather than hanging stdin.
* **Exit Codes:** `0` success, `1` runtime/provider error, `2` permission denied, `130` cancelled (`SIGINT`).

### Terminal UI (`crates/tui` — Phase 2)

* **Layout:** Top status bar (model, `BUILD`/`PLAN` badge, token count & session cost), scrollable Markdown transcript with syntax-highlighted code blocks and colored unified diffs, collapsible tool cards, bottom multi-line composer with `@file` fuzzy autocomplete and `/` slash command palette.
* **Keybindings:** `Tab` (toggle `BUILD`/`PLAN`), `Enter` (send), `Shift+Enter`/`Alt+Enter` (newline), `Esc`/`Ctrl+C` (cancel active stream; double-tap quit), `Ctrl+N` (new session), `Ctrl+L` (session switcher), `Ctrl+U` (undo last snapshot).
* **Slash Commands:** `/plan`, `/build`, `/compact`, `/undo`, `/clear`, `/model`, `/sessions`, plus user/project `.opencode/commands/*.md`.
* **Panic Hook:** Always install a custom panic hook that calls `disable_raw_mode()` and `LeaveAlternateScreen`.

### Desktop App (`apps/desktop` — Phase 3)

* **In-Process Bridge:** Store `Arc<AppRuntime>` in Tauri v2 managed state; forward `AgentEvent` to `app.emit("agent-event", event)`; expose thin `invoke` commands (`send_prompt`, `cancel_turn`, `reply_permission`, `switch_mode`, `list_sessions`, `undo_snapshot`). Zero business logic in JS/TS.

### Shared SSE Cassette Format (`tests/cassettes/*.jsonl`)

All provider unit tests (`T1.A1`, `T1.A2`) and E2E tests (`T1.D3`) replay a single unified fixture format over a local `tokio::net::TcpListener` mock HTTP server:

* Each line in a `.jsonl` cassette represents one HTTP turn: `{ "status": 200, "headers": {}, "sse_frames": ["event: ...\ndata: ...\n\n", ...] }`.
* Replaying cassettes requires zero network access and zero API keys in CI.

### Cross-Platform & Build Hygiene

* Normalize paths to `/` inside permission globs and tool outputs on Windows.
* Configure `[profile.release]` in workspace `Cargo.toml` with `lto = "thin"`, `codegen-units = 1`, and `strip = true` for fast, compact binaries.

## 8. Strict Non-Goals (Do Not Build)

Reject or defer all of the following upstream `anomalyco/opencode` subsystems:

* `packages/console/*`, `packages/web/`, `packages/function/`, and hosted session-sharing links.
* Enterprise MDM policies (macOS plists, Windows Registry, `.well-known/opencode`, Console policies).
* `packages/plugin/` in-process JS/TS plugin runtime.
* `packages/process-daemon/` separate PTY daemon (`libghostty-vt` over Unix sockets).
* `packages/codemode/` experimental `psychoscript` sandbox.
* `packages/slack/`, `sdks/vscode/`, `packages/extensions/zed/` (ACP server), and `packages/sdk/js/`.
* Local HTTP/OpenAPI sidecar server (frontends link `opencode-core` in-process).
* 75 bespoke provider adapters & direct subscription OAuth (defer OAuth unless requested later).
* Unattended background scheduler, `generate_image`, and 15+ bundled themes.

## 9. Pre-Numbered Master Task DAG (Ready for `TASKS.md`)

| Task ID | Wave | Crate | Summary | Dependencies |
| :--- | :--- | :--- | :--- | :--- |
| `T0.1` | Phase 0 | root | Shallow-clone `../opencode-ref` & init Cargo workspace + release profile | None |
| `T0.2` | Phase 0 | `crates/core` | Freeze `Message`, `MessagePart`, `Provider`, `Tool`, `AgentEvent`, `Permission` types | `T0.1` |
| `T0.3` | Phase 0 | `crates/storage` | Add `001_init.sql` schema & migration stub | `T0.1` |
| `T0.4` | Phase 0 | `config/` | Author `models.toml`, `system_prompt.md`, `AGENTS.md`, and `TASKS.md` | `T0.1`, `T0.2` |
| `T1.A1` | P1 Wave 1 | `crates/providers` | `AnthropicProvider` (SSE, caching, thinking signatures, retries) + cassette tests | Phase 0 |
| `T1.A2` | P1 Wave 1 | `crates/providers` | `OpenAiCompatProvider` (SSE, fragmented tool calls, `reasoning_content`) + cassette tests | Phase 0 |
| `T1.B1` | P1 Wave 1 | `crates/tools` | `FileTracker`, `read`, `write`, `edit` (3-layer fallback), `apply_patch` + unit tests | Phase 0 |
| `T1.B2` | P1 Wave 1 | `crates/tools` | `glob`, `grep`, `list` (`ignore`/`grep-*`), `webfetch`, `todowrite`, spillover truncation | Phase 0 |
| `T1.B3` | P1 Wave 1 | `crates/tools` | `bash` via `portable-pty` with PGID/Job Object cleanup & ANSI stripping | Phase 0 |
| `T1.C1` | P1 Wave 1 | `crates/storage` | SQLite repository (`sessions`, `messages`, `parts`, `approvals`, `snapshots`) | Phase 0 |
| `T1.C2` | P1 Wave 1 | `crates/core` + `storage` | `PermissionEngine` (`globset` + FIFO queue) & hidden-dir `GitSnapshotManager` | Phase 0 |
| `T1.D1` | P1 Wave 2 | `crates/core` | `AgentRunner` loop, parallel read / locked edit dispatch, cancellation & synthetic tool results | `T1.A*`, `T1.B*`, `T1.C*` |
| `T1.D2` | P1 Wave 2 | `crates/core` | `build`/`plan` modes, `subagent` (`explore`) tool, auto-compaction, async session titling | `T1.D1` |
| `T1.D3` | P1 Gate | workspace | Headless E2E integration test with mock SSE cassette server (`read` → `edit` → `bash` → `undo` → `compact`) | `T1.D2` |
| `T2.E1` | P2 Wave | `crates/tui` | `clap` CLI (`run`, `tui`, `sessions`, `undo`, `models`, `auth`), `--json`/`--yes`, exit codes | Phase 1 Gate |
| `T2.E2` | P2 Wave | `crates/tui` | `ratatui` UI (transcript, diffs, permission modal, `@file`/`/` popups, panic hook) | `T2.E1` |
| `T2.F1` | P2 Wave | `crates/integrations` | Lazy LSP diagnostics client (`lsp-types` over stdio, 500ms wait) | Phase 1 Gate |
| `T2.F2` | P2 Wave | `crates/integrations` | MCP client (Stdio + Streamable HTTP, 10s timeout, `<server>_<tool>` namespacing) | Phase 1 Gate |
| `T2.G1` | P2 Wave | `crates/integrations` | 2-layer `config.toml` merger, API key resolver & onboarding, `AGENTS.md` & `.opencode/` loader | Phase 1 Gate |
| `T3.1` | Phase 3 | `apps/desktop` | Tauri v2 scaffold + in-process `AppRuntime` state & `AgentEvent` bridge | Phase 2 Gate |
| `T3.2` | Phase 3 | `apps/desktop` | SolidJS/Svelte frontend (streaming Markdown, Shiki, side-by-side diffs, modals) | `T3.1` |

## 10. Engineering Standards & Definition of Done

* **No panics in library code:** Zero `.unwrap()` or `.expect()` in `crates/*` outside `#[cfg(test)]`; propagate errors via `thiserror`.
* **File-only logging:** Write `tracing` logs to `${XDG_STATE_HOME:-~/.local/state}/opencode-rs/debug.log` so TUI stdout is never corrupted.
* **Deterministic tests:** Provider tests replay `tests/cassettes/*.jsonl`; tool/storage tests run inside `tempfile::TempDir`.
* **Every Task Must Pass:**
  1. `cargo fmt --all -- --check`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo test --workspace`
  4. Orchestrator Non-Goal & diff audit.

## 11. Implementation Agent (Worker) Dispatch Prompt Template

The Orchestrator should use this prompt when spawning or assigning each parallel Implementation Agent:

```text
You are an Implementation Agent working on `opencode-rs`.
Read `AGENTS.md` and your assigned Task Card below before editing any file.

Rules:
1. Edit ONLY the files listed under `Allowed Files` in your Task Card inside your assigned Git worktree.
2. Never edit frozen traits/types in `crates/core` directly—if you hit a contract gap, STOP and report the minimal signature change needed to the Orchestrator.
3. Never use `.unwrap()` or `.expect()` outside `#[cfg(test)]`, never add `#[allow(...)]` to silence clippy, and never add features listed in Strict Non-Goals.
4. If you fail compilation, clippy, or tests 3 times in a row on the same error, STOP and escalate a concise diagnostic instead of weakening tests.
5. Run `cargo fmt --all -- --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, and `cargo test -p <crate>` before finishing, then output the exact Completion Report format from `opencode_rust_kickoff.md`.

[PASTE TASK CARD FROM TASKS.md HERE]
```

## 12. Kickoff Prompt for Your Orchestrator Agent

Copy and paste the block below to start your Orchestrator / Planning Agent:

```text
You are the Orchestrator and Planning Agent for `opencode-rs`, a lean native Rust rewrite of OpenCode.
Read `opencode_rust_kickoff.md` in full before taking any action.

Your immediate objective is **Phase 0 (`T0.1` through `T0.4`)**:
1. Clone the upstream OpenCode repository as a read-only reference outside this workspace if it does not already exist:
   `git clone --depth 1 https://github.com/anomalyco/opencode.git ../opencode-ref`
   Never edit `../opencode-ref` or commit it into this repo.
2. Initialize the Rust Cargo workspace (`Cargo.toml` with pinned workspace dependencies and release profile, plus crate stubs under `crates/core`, `crates/providers`, `crates/tools`, `crates/storage`, `crates/integrations`, `crates/tui`).
3. Implement all frozen Phase 0 contracts in `crates/core` (`Message`, `MessagePart`, `Provider`, `CompletionRequest`, `StreamChunk`, `Tool`, `ToolContext`, `ToolOutput`, `AgentEvent`, `PermissionEngine` types, `AgentMode`) and `crates/storage/migrations/001_init.sql`.
4. Create `config/models.toml`, `config/system_prompt.md` (consulting `../opencode-ref` for battle-tested prompt guidance), and `AGENTS.md` (embedding the Strict Non-Goals, Contract-Change Protocol, Stuck-Worker Rule, and Engineering Standards).
5. Verify `cargo check --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` pass cleanly.
6. Generate `TASKS.md` from Section 9's Master Task DAG, expanding Phase 1 Wave 1 (`T1.A1`, `T1.A2`, `T1.B1`, `T1.B2`, `T1.B3`, `T1.C1`, `T1.C2`) into full Task Cards with exact `Allowed Files`, worktree branch names, and `../opencode-ref` behavioral reference paths, ready to dispatch using the Worker Prompt Template in Section 11.

Do not implement full provider HTTP clients, tool bodies, or TUI screens yet—complete and verify Phase 0 first, then present the Phase 1 Wave 1 Task Cards ready for parallel worker dispatch.
```