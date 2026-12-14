# opencode-rs — Agent Operating Rules

This repository is a lean, native Rust rewrite of OpenCode. Its objective is full local AI
coding capability and developer UX parity without a TypeScript runtime, cloud/enterprise
infrastructure, or peripheral platform bloat.

Read `TASKS.md` and your assigned **Task Card** before touching any file. The kickoff blueprint
is `opencode-rust-kickoff.md`; the frozen API documentation is the rustdoc in `crates/core`.

## Workspace map

| Path | Responsibility |
| :--- | :--- |
| `crates/core` | Frozen contracts + agent runtime (AgentRunner lands in T1.D1/T1.D2) |
| `crates/providers` | Anthropic native + OpenAI-compatible SSE adapters |
| `crates/tools` | Built-in tools (read, write, edit, apply_patch, bash, glob, grep, list, webfetch, todowrite) |
| `crates/storage` | SQLite persistence + hidden-dir Git snapshot undo manager |
| `crates/integrations` | LSP diagnostics, MCP client, 2-layer config, AGENTS.md & skills loader |
| `crates/tui` | Ratatui TUI + Clap CLI binary `opencode-rs` |
| `config/models.toml` | Data-driven model catalog (limits, pricing, capabilities) |
| `config/system_prompt.md` | Runtime-loaded default system prompt |
| `tests/cassettes/` | Shared recorded SSE JSONL fixtures for provider/E2E replay tests |

`../opencode-ref/` is a **read-only** shallow clone of `anomalyco/opencode` used strictly for
behavioral reference. Never edit it, never commit it, and never translate TypeScript/Effect
patterns literally into Rust.

## Strict Non-Goals (do not build)

* `packages/console/*`, `packages/web/`, `packages/function/`, and hosted session-sharing links.
* Enterprise MDM policies (macOS plists, Windows Registry, `.well-known/opencode`, Console policies).
* `packages/plugin/` in-process JS/TS plugin runtime.
* `packages/process-daemon/` separate PTY daemon (`libghostty-vt` over Unix sockets).
* `packages/codemode/` experimental `psychoscript` sandbox.
* `packages/slack/`, `sdks/vscode/`, `packages/extensions/zed/` (ACP server), and `packages/sdk/js/`.
* A local HTTP/OpenAPI sidecar server (frontends link `opencode-core` in-process).
* 75 bespoke provider adapters & direct subscription OAuth.
* Unattended background scheduler, `generate_image`, and 15+ bundled themes.

## Non-negotiable engineering rules

1. Edit **only** the files listed under `Allowed Files` in your assigned Task Card, inside your
   assigned Git worktree. Work on one Task Card at a time.
2. Never edit frozen shared contracts in `crates/core` directly. If you hit a gap, stop and use
   the Contract-Change Protocol below.
3. Never use `.unwrap()` or `.expect()` outside `#[cfg(test)]` in `crates/*` (and `apps/*`).
   Propagate typed errors (`thiserror`). Never add `#[allow(...)]` to silence clippy or rustc.
4. Never add a dependency that is not pinned in the root `Cargo.toml` `[workspace.dependencies]`.
   Add approved dependencies with `workspace = true`; never add a new unapproved crate.
5. Never add anything from the Strict Non-Goals list or unrelated scope.
6. Never weaken assertions, delete failing tests, or edit fixtures to hide a bug.
7. Follow the Stuck-Worker Rule: after 3 consecutive failures on the same issue, stop and report.
8. Do not commit, push, merge, or rebase unless your Task Card or the Orchestrator asks you to.
   Leave the branch/worktree ready for Orchestrator review.
9. Finish your turn with the exact **Completion Report** format below.

## Frozen Phase 0 contracts (`crates/core`)

These files are owned by the Orchestrator and are frozen after Phase 0. Task cards may **add**
implementation files that are explicitly pre-declared in `lib.rs` (for example
`crates/core/src/permission/engine.rs` for T1.C2, or `crates/core/src/agent.rs` for T1.D1/D2),
but must not change the shared type definitions.

| File | Frozen contents |
| :--- | :--- |
| `crates/core/src/message.rs` | `Role`, `Message`, `MessagePart`, `TokenUsage` |
| `crates/core/src/provider.rs` | `CompletionRequest`, `StreamChunk`, `Provider`, `ProviderError`, `ReasoningEffort`, `PromptCacheBreakpoint`, `ProviderStream` |
| `crates/core/src/tool.rs` | `Tool`, `ToolContext`, `ToolOutput`, `ToolDefinition`, `ToolError` |
| `crates/core/src/event.rs` | `AgentEvent`, `EventBus`, `TurnStopReason` |
| `crates/core/src/permission.rs` | `PermissionAction`, `PermissionEffect`, `PermissionRule`, `PermissionScope`, `PermissionRequest`, `PermissionDecision`, `PermissionRequester`, `PermissionError` |
| `crates/core/src/mode.rs` | `AgentMode` (`build`, `plan`, `explore`) |
| `crates/core/src/snapshot.rs` | `SnapshotManager`, `SnapshotRecord`, `SnapshotError` |
| `crates/core/src/file_tracker.rs` | `FileTracker`, `FileRecord` |
| `crates/core/src/lsp.rs` | `LspClient`, `LspDiagnostic`, `DiagnosticSeverity` |
| `crates/core/src/todo.rs` | `TodoItem`, `TodoStatus` |
| `crates/core/src/model.rs` | `ModelCatalog`, `ModelSpec`, `ProviderKind`, `ProviderSpec` |
| `crates/core/src/path_util.rs`, `lib.rs` | Path helpers, re-exports, `now_millis`, `CONTRACT_VERSION` |

`crates/storage/migrations/001_init.sql` and `crates/storage/src/migrations.rs` are also frozen.

### Contract conventions frozen in Phase 0

* **Time:** every `created_at` / `updated_at` / `created_at`-style field is Unix epoch **milliseconds**
  (`i64`, UTC). Use `opencode_core::now_millis()`.
* **IDs:** `Uuid` in Rust; hyphenated UUID strings in SQLite `TEXT` columns.
* **Paths:** permission globs and LLM-bound output use `/` separators on every OS
  (`opencode_core::normalize_path`). Tools resolve relative paths against
  `ToolContext::working_dir` via `ToolContext::resolve_path`; `FileTracker` keys are normalized
  absolute paths.
* **Serialization:** enums are `snake_case`; `MessagePart` is internally tagged `"type"`;
  `AgentEvent` is internally tagged `"type"`; `StreamChunk` is adjacently tagged `"type"`+`"data"`.
* **Permissions:** canonical action keys are `read`, `edit`, `glob`, `grep`, `shell`, `webfetch`,
  `subagent`; `bash` is accepted as an alias for `shell`. Tools call
  `ctx.check_permission(action, target)` before side effects. `todowrite` is internal
  (`permission_action() == None`, always allowed).
* **Tool trait:** `definition().name == name()`. Mutating tools return `is_read_only() == false`
  and implement `affected_paths(args)` (resolved paths) so the runner can serialize edits per path.
  Invalid JSON argument shapes return `ToolError::InvalidArguments(format!("Invalid arguments: {serde_error}"))`.
  Every mutating tool calls `ctx.ensure_writable()?` first so `Plan`/`Explore` reject mutations.
* **ToolContext extras:** in addition to the playbook fields, Phase 0 added `message_id`
  (assistant message owning the call), `call_id` (current tool-call id) and `events: EventBus`
  (tools publish `TodoListUpdated`, `ToolCallProgress`, `DiagnosticsUpdated`).
* **Modes:** `Build`, `Plan`, `Explore`; `Plan` and `Explore` are read-only (`is_read_only()`).
* **Events:** the only cross-crate event channel is `opencode_core::EventBus`
  (`tokio::sync::broadcast`). Do not add a second bus or an HTTP sidecar.
* **File-only logging:** `tracing` logs go to
  `${XDG_STATE_HOME:-~/.local/state}/opencode-rs/debug.log`; never print logs to stdout in the
  TUI or in `run --json` mode.
* **Snapshots:** hidden Git directory is
  `${XDG_STATE_HOME:-~/.local/state}/opencode-rs/snapshots/<workspace-hash>` with
  `GIT_WORK_TREE=<workspace-root>`. Never touch the user's `.git`; must work in non-Git dirs.
* **Cassette format:** each line of `tests/cassettes/**/*.jsonl` is one HTTP turn:
  `{ "status": 200, "headers": {}, "sse_frames": ["event: ...\ndata: ...\n\n", ...] }`.
  Provider and E2E tests replay over a local `tokio::net::TcpListener` with zero network/API keys.

## Contract-Change Protocol

If you discover a missing field, enum variant, trait method, or incompatible signature in
`crates/core`:

1. **STOP before editing `crates/core`.** Do not work around it with duplicate local types.
2. Report to the Orchestrator: the exact gap, the minimal proposed Rust signature, the failing
   compiler error/task requirement, and what is blocked.
3. Wait. The Orchestrator updates the contract once on `main`, then tells you to rebase.
4. Never edit frozen files in a worker branch, even if the fix looks obvious.

## Stuck-Worker Rule

If compilation, clippy, or tests fail **3 consecutive times on the same issue**, stop thrashing.
Send the Orchestrator a concise diagnostic: exact command, exact error excerpt, root-cause
hypothesis, what you already tried, and the suggested next step. Never weaken assertions, delete
failing tests, or silence warnings to get unstuck. Count attempts honestly; don't burn a fourth
cycle.

## Git worktree workflow

The Orchestrator creates each Wave 1 worktree from `main` (see the card for the exact branch and
worktree path). Work there, commit your changes locally, and report the commit hash. Do not run
`git worktree remove`, merge, or push. Orchestrator merges in dependency order and runs the full
workspace verification.

## Verification (every Task Card)

Run at least:

```text
cargo fmt --all -- --check
cargo clippy -p <crate> --all-targets -- -D warnings
cargo test -p <crate>
```

and, before reporting done, the workspace-wide gate (the Orchestrator also re-runs it after merge):

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Tests are deterministic: provider tests replay cassettes over a local mock server; tool/storage
tests use `tempfile::TempDir`; no real network or API keys.

## Definition of Done

1. Every acceptance criterion in the Task Card is met and covered by tests.
2. `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and
   `cargo test --workspace` pass with no `#[allow(...)]` suppression or ignored failing test.
3. Zero `.unwrap()` / `.expect()` in non-test library code.
4. Non-Goal self-check confirms no out-of-scope features and no edits outside `Allowed Files`.
5. The turn ends with this exact report:

```markdown
### Completion Report — Task [ID]
- **Branch / Worktree:** `feat/<slug>`
- **Changed Files:** [exact paths]
- **Tests Added:** [test names & what they cover]
- **Checks Run:** `cargo fmt --check`, `cargo clippy -p <crate> -- -D warnings`, `cargo test -p <crate>` (pass/fail)
- **Contract Gaps / Risks:** None (or exact details)
- **Non-Goal Self-Check:** Confirmed zero out-of-scope features or `.unwrap()` in library code.
```
