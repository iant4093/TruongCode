# TASKS — opencode-rs Orchestration Board

**Board status:** Phase 0 complete — Phase 1 Wave 1 cards ready to dispatch.
**Last updated:** 2026-12-14 (America/Los_Angeles)
**Contract version:** `opencode_core::CONTRACT_VERSION` = 1
**Read-only behavioral reference:** `../opencode-ref` at `1ec2fce746a71b13702e9d688e1c3ceda9e25be1`
(shallow clone of `https://github.com/anomalyco/opencode.git`)

This is the live Orchestrator board. Status meanings:

| Status | Meaning |
| :--- | :--- |
| `DONE` | Merged to `main` and verified against the Phase gate |
| `READY` | Phase 0 contracts frozen; worktree may be created and a worker dispatched |
| `BLOCKED` | Waiting on a dependency or a contract decision; do not dispatch yet |

Read `AGENTS.md` first. Every implementation worker gets exactly one card below via the dispatch
prompt in [Worker dispatch prompt](#worker-dispatch-prompt), works in the listed Git worktree, and
ends with the exact Completion Report.

---

## Dependency DAG

```text
T0.1 ──┬──► T0.2 ──► T0.4
       └──► T0.3
                │
        Phase 0 GATE ✅
                │
   ┌────────────┼────────────┬────────────┬────────────┬────────────┬────────────┐
   ▼            ▼            ▼            ▼            ▼            ▼            ▼
 T1.A1        T1.A2        T1.B1        T1.B2        T1.B3        T1.C1        T1.C2
 (anthropic)  (openai)     (file tools) (search/web) (bash)       (sqlite repo) (perm+snap)
   └────────────┴────────────┴────────────┴────────────┴────────────┴────────────┘
                │  Phase 1 Wave 1 merge gate
                ▼
              T1.D1 ──► T1.D2 ──► T1.D3 (Phase 1 GATE)
                                      │
              ┌───────────────────────┼───────────────────────┐
              ▼                       ▼                       ▼
            T2.E1 ──► T2.E2        T2.F1 / T2.F2             T2.G1
              └───────────────────────┴───────────────────────┘
                                      │ Phase 2 GATE
                                      ▼
                                  T3.1 ──► T3.2 (Phase 3 GATE)
```

All seven Wave 1 tracks are independent of each other and may run in parallel. After they land,
the Orchestrator runs the full workspace gate before dispatching Wave 2.

---

## Master task board

| Task ID | Wave | Crate | Summary | Dependencies | Branch | Status |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `T0.1` | Phase 0 | root | Shallow-clone `../opencode-ref` & init Cargo workspace + release profile | None | `main` | `DONE` |
| `T0.2` | Phase 0 | `crates/core` | Freeze `Message`, `MessagePart`, `Provider`, `Tool`, `AgentEvent`, `Permission` types | `T0.1` | `main` | `DONE` |
| `T0.3` | Phase 0 | `crates/storage` | Add `001_init.sql` schema & migration registry | `T0.1` | `main` | `DONE` |
| `T0.4` | Phase 0 | `config/` | Author `models.toml`, `system_prompt.md`, `AGENTS.md`, `TASKS.md` | `T0.1`, `T0.2` | `main` | `DONE` |
| `T1.A1` | P1 Wave 1 | `crates/providers` | `AnthropicProvider` (SSE, caching, thinking signatures, retries) + cassette tests | Phase 0 | `feat/providers-anthropic` | `READY` |
| `T1.A2` | P1 Wave 1 | `crates/providers` | `OpenAiCompatProvider` (SSE, fragmented tool calls, `reasoning_content`) + cassette tests | Phase 0 | `feat/providers-openai-compat` | `READY` |
| `T1.B1` | P1 Wave 1 | `crates/tools` | `FileTracker`, `read`, `write`, `edit` (3-layer fallback), `apply_patch` + tests | Phase 0 | `feat/tools-file-edit` | `READY` |
| `T1.B2` | P1 Wave 1 | `crates/tools` | `glob`, `grep`, `list`, `webfetch`, `todowrite`, spillover truncation | Phase 0 | `feat/tools-search-web` | `READY` |
| `T1.B3` | P1 Wave 1 | `crates/tools` | `bash` via `portable-pty` with process-group cleanup & ANSI stripping | Phase 0 | `feat/tools-bash` | `READY` |
| `T1.C1` | P1 Wave 1 | `crates/storage` | SQLite repository (`sessions`, `messages`, `parts`, `approvals`, `snapshots`) | Phase 0 | `feat/storage-repository` | `READY` |
| `T1.C2` | P1 Wave 1 | `crates/core` + `crates/storage` | `PermissionEngine` (globset + FIFO queue) & hidden-dir `GitSnapshotManager` | Phase 0 | `feat/permissions-snapshots` | `READY` |
| `T1.D1` | P1 Wave 2 | `crates/core` | `AgentRunner` loop, parallel read / per-path-locked edits, cancellation, synthetic tool results | `T1.A*`, `T1.B*`, `T1.C*` | `feat/agent-runner` | `BLOCKED` |
| `T1.D2` | P1 Wave 2 | `crates/core` | `build`/`plan` modes, `subagent` (`explore`), auto-compaction, async titling | `T1.D1` | `feat/agent-modes-compaction` | `BLOCKED` |
| `T1.D3` | P1 Gate | workspace | Headless E2E: `read` → `edit` → `bash` → `undo` → `compact` over a mock SSE cassette server | `T1.D2` | `feat/e2e-headless` | `BLOCKED` |
| `T2.E1` | P2 Wave | `crates/tui` | `clap` CLI (`tui`, `run`, `sessions`, `undo`, `models`, `auth`), `--json`/`--yes`, exit codes | Phase 1 Gate | `feat/tui-cli` | `BLOCKED` |
| `T2.E2` | P2 Wave | `crates/tui` | `ratatui` UI (transcript, diffs, permission modal, `@file`/`/` popups, panic hook) | `T2.E1` | `feat/tui-interface` | `BLOCKED` |
| `T2.F1` | P2 Wave | `crates/integrations` | Lazy LSP diagnostics client (stdio, 500 ms wait) | Phase 1 Gate | `feat/integration-lsp` | `BLOCKED` |
| `T2.F2` | P2 Wave | `crates/integrations` | MCP client (Stdio + Streamable HTTP, 10 s timeout, `<server>_<tool>` namespacing) | Phase 1 Gate | `feat/integration-mcp` | `BLOCKED` |
| `T2.G1` | P2 Wave | `crates/integrations` | 2-layer config merger, API key resolver & onboarding, `AGENTS.md`/`.opencode` loader | Phase 1 Gate | `feat/integration-config` | `BLOCKED` |
| `T3.1` | Phase 3 | `apps/desktop` | Tauri v2 scaffold + in-process `AppRuntime` state & `AgentEvent` bridge | Phase 2 Gate | `feat/desktop-runtime-bridge` | `BLOCKED` |
| `T3.2` | Phase 3 | `apps/desktop` | SolidJS/Svelte frontend (streaming Markdown, Shiki, side-by-side diffs, modals) | `T3.1` | `feat/desktop-frontend` | `BLOCKED` |

Wave 2+ cards are intentionally not expanded yet. The Orchestrator expands them (and creates their
worktrees) as each dependency gate closes, using the same card format.

---

## Worker dispatch prompt

Paste this verbatim, replacing the final placeholder with the entire Task Card for the assignment:

```text
You are an Implementation Agent working on `opencode-rs`.
Read `AGENTS.md` and your assigned Task Card below before editing any file.

Rules:
1. Edit ONLY the files listed under `Allowed Files` in your Task Card inside your assigned Git worktree.
2. Never edit frozen traits/types in `crates/core` directly—if you hit a contract gap, STOP and report the minimal signature change needed to the Orchestrator.
3. Never use `.unwrap()` or `.expect()` outside `#[cfg(test)]`, never add `#[allow(...)]` to silence clippy, and never add features listed in Strict Non-Goals.
4. If you fail compilation, clippy, or tests 3 times in a row on the same error, STOP and escalate a concise diagnostic instead of weakening tests.
5. Run `cargo fmt --all -- --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, and `cargo test -p <crate>` before finishing, then output the exact Completion Report format from `opencode-rust-kickoff.md`.

[PASTE TASK CARD FROM TASKS.md HERE]
```

#### Worktree setup (Orchestrator, once per card)

```sh
git worktree add ../wt-providers-anthropic -b feat/providers-anthropic main
git worktree add ../wt-providers-openai-compat -b feat/providers-openai-compat main
git worktree add ../wt-tools-file-edit -b feat/tools-file-edit main
git worktree add ../wt-tools-search-web -b feat/tools-search-web main
git worktree add ../wt-tools-bash -b feat/tools-bash main
git worktree add ../wt-storage-repository -b feat/storage-repository main
git worktree add ../wt-permissions-snapshots -b feat/permissions-snapshots main
```

Each worker commits locally and reports the commit hash. The Orchestrator reviews the diff against
the card's `Allowed Files`, runs the full workspace gate after each merge, and only then flips the
card to `DONE`.

---

## Phase 0 — Completed (T0.1–T0.4)

| Task | Deliverable | Evidence |
| :--- | :--- | :--- |
| `T0.1` | `../opencode-ref` shallow clone; Cargo workspace with 6 crate stubs; exact-pinned `[workspace.dependencies]` (all compile-verified on rustc 1.94.0); `[profile.release]` `lto = "thin"`, `codegen-units = 1`, `strip = true`; all approved stack deps pre-wired per crate; `.gitignore` | `git -C ../opencode-ref log -1` = `1ec2fce…`; `cargo check --workspace --all-targets` passes |
| `T0.2` | Frozen `crates/core` contracts: `Message`/`MessagePart`/`TokenUsage`, `CompletionRequest`/`StreamChunk`/`Provider`/`ProviderError`, `Tool`/`ToolContext`/`ToolOutput`/`ToolError`, `AgentEvent`/`EventBus`, permission types + `PermissionRequester`, `AgentMode`, snapshot, file-tracker, LSP, todo, model catalog, path helpers | `crates/core/tests/contracts.rs` (13 tests) round-trip every wire shape and exercise permission/mode helpers |
| `T0.3` | `crates/storage/migrations/001_init.sql` (5 tables + indexes + FK cascade), `crates/storage/src/migrations.rs` registry (`MIGRATIONS`, `LATEST_SCHEMA_VERSION = 1`) | `crates/storage/tests/migrations.rs` (3 tests) verify tables, idempotence/user_version, cascade delete |
| `T0.4` | `config/models.toml`, `config/system_prompt.md`, `AGENTS.md`, `TASKS.md`, `README.md`, `tests/cassettes/README.md` | `crates/core/tests/model_catalog.rs` parses the shipped catalog through `ModelCatalog` |

**Phase 0 gate commands (all pass on `main`):**

```text
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

**Phase 0 design decisions the workers must know:**

1. Timestamps are Unix **milliseconds** (`opencode_core::now_millis()`); IDs are UUIDs.
2. `MessagePart` JSON is internally tagged `"type"`; `AgentEvent` is internally tagged `"type"`;
   `StreamChunk` is adjacently tagged `"type"` + `"data"`.
3. `ToolContext` carries the playbook fields plus `message_id`, `call_id`, and `events` so tools
   can publish `TodoListUpdated` / `ToolCallProgress` / `DiagnosticsUpdated` and pass the right
   `message_id` to snapshots.
4. `Tool::permission_action()` returns `Option<PermissionAction>`: `None` is the internal
   always-allowed action for `todowrite`. Tools self-check with
   `ctx.check_permission(action, target).await?` and mutating tools call `ctx.ensure_writable()?`
   (Plan/Explore are read-only).
5. `Tool::affected_paths(args)` lets the runner serialize mutating calls per path.
6. `PermissionDecision::{Allow, AllowAlways, Deny}`; `AllowAlways` must become a project-scoped
   allow rule + persisted approval.
7. `crates/providers/src/lib.rs`, `crates/tools/src/lib.rs`, `crates/storage/src/lib.rs` already
   declare every Wave 1 module. Workers fill the pre-declared file and do not touch `lib.rs`.
8. The full approved dependency stack is pinned in root `Cargo.toml` and already listed in each
   crate's `Cargo.toml` with `workspace = true`. Add a dependency only if missing, and only from
   that pin list.

---

## Phase 1 Wave 1 — Full Task Cards (READY TO DISPATCH)

### T1.A1 — AnthropicProvider

| | |
| :--- | :--- |
| **Status** | `READY` |
| **Wave / crate** | Phase 1 Wave 1 · `crates/providers` |
| **Branch** | `feat/providers-anthropic` |
| **Worktree** | `../wt-providers-anthropic` |
| **Depends on** | Phase 0 complete |
| **Dispatch** | Paste this whole `T1.A1` section into the Worker dispatch prompt |

#### Objective

Implement `AnthropicProvider`: a lean native Rust client for the Anthropic Messages API that
streams SSE into `opencode_core::StreamChunk`s with prompt caching, extended-thinking signature
replay, and the frozen retry policy.

#### Allowed Files (exact)

- `crates/providers/src/anthropic.rs` — production implementation (all production code lives in
  this pre-declared module; inline `#[cfg(test)]` modules are allowed).
- `crates/providers/tests/anthropic_cassette.rs` — cassette replay tests, including a self-contained
  `tokio::net::TcpListener` mock HTTP server and JSONL cassette reader.
- `tests/cassettes/anthropic/*.jsonl` — new fixtures in the shared cassette format.
- `crates/providers/Cargo.toml` — only if a workspace-pinned dependency/feature is missing.

**Do not touch:** `crates/providers/src/lib.rs` (already declares `pub mod anthropic;`),
`crates/providers/src/openai_compat.rs`, `crates/core/**`, any other crate.

#### Public surface (expected by T1.D1)

`opencode_providers::anthropic::{AnthropicProvider, AnthropicConfig}`:

- `pub struct AnthropicConfig { pub base_url: String, pub api_key: String }` (extra optional fields
  such as a default version are fine).
- `AnthropicProvider::new(config: AnthropicConfig) -> Self`
- `impl opencode_core::provider::Provider for AnthropicProvider`, with `name() == "anthropic"`.
- Make retry backoff configurable for tests (builder/constructor, e.g. `RetryPolicy` with base
  delay + max retries), with production defaults matching the policy below. Tests must not sleep
  for seconds.

#### Required behavior

**Wire request**

- `POST {base_url}/v1/messages` (trim a trailing `/` from `base_url`; tests point it at
  `http://127.0.0.1:<port>`).
- Headers: `x-api-key`, `anthropic-version: 2023-06-01`, `content-type: application/json`,
  `accept: text/event-stream`, and the `anthropic-beta` value(s) required for enabled features
  (consult the reference; extended thinking requires its beta header where applicable).
- Body fields: `model`, `max_tokens`, `system`, `messages`, `tools`, optional `temperature`
  (only when `Some`), optional thinking config derived from `reasoning_effort`.
- Convert `CompletionRequest.messages` parts:
  - `Text` → text content blocks.
  - `Reasoning` → thinking blocks. When replaying an assistant message, `signature` MUST be emitted
    **verbatim**; never normalize, trim, or drop it. Reasoning ordering rules (thinking blocks go
    before text/tool_use) must be respected.
  - `ToolCall` → `tool_use` blocks (`id`, `name`, `input`).
  - `ToolResult` → `tool_result` blocks inside a `user` message (`tool_use_id`, `content`,
    `is_error`), paired to the original `call_id`.
  - `Compaction` → render its `summary` as plain text so the model sees the compacted context.
  - `StepMeta` → orchestration metadata only; omit from provider payloads.
- Merge adjacent same-role messages after conversion (Anthropic requires alternating roles).
- Map `tools` to `{ "name", "description", "input_schema": ToolDefinition.parameters }`.
- `reasoning_effort`: when `Some`, send an Anthropic `thinking` object with a valid
  `budget_tokens` strictly below `max_tokens` (choose and document a deterministic mapping; never
  emit an invalid budget).

**Prompt caching**

- Apply exactly the markers in `CompletionRequest.prompt_cache_breakpoints` using
  `"cache_control": { "type": "ephemeral" }`:
  - `SystemPrompt` → on the system prompt's last content block (top-level `system` array form).
  - `Tool { index }` → on that tool definition (the orchestrator will supply the last tool index
    when the model supports caching).
  - `Message { message_id, part_index }` → on the corresponding converted content block of that
    message (match by original message id).
- Do not invent breakpoints when the list is empty. Invalid indices should be ignored (or return a
  typed error) — never panic. Keep total breakpoints bounded by the caller's list.

**SSE stream → `StreamChunk`**

- Parse `event:` + `data:` frames incrementally with `eventsource-stream`; handle frames split
  across network chunks. Ignore unknown event types and extra JSON keys (forward compatibility).
- Emit: `text_delta` → `TextDelta`; `thinking_delta` → `ReasoningDelta`; `signature_delta` →
  `ReasoningSignature`; `content_block_start` for `tool_use` → `ToolCallStart { call_id, name }`;
  `input_json_delta` → `ToolCallArgsDelta { call_id, delta }` (use the active block's tool_use id);
  aggregate `message_start` + `message_delta` usage into a final `Usage(TokenUsage)` before
  `Done { stop_reason }` (include input/output/cache-read/cache-write tokens when present).
- Take `stop_reason` from `message_delta.delta.stop_reason`; emit exactly one final `Done` at
  `message_stop`. Handle `ping`; map SSE `error` events (e.g. overloaded) to
  `ProviderError::Stream` (or a typed retryable error only before any output).
- If the connection ends before `message_stop`, surface `ProviderError::Stream` — never fake `Done`.
- Dropping the returned stream must cancel the in-flight request (do not detach a reader task that
  keeps consuming).

**Retries & errors**

- Retry HTTP `429`, `500`, `502`, `503`, `529` up to **3 retries** (4 attempts total) with
  exponential backoff + jitter; honor `Retry-After` (numeric seconds at minimum) when present.
- Never retry `400`, `401`, `403`. Map `401`/`403` → `ProviderError::Auth`, `429` →
  `ProviderError::RateLimited`, other non-2xx → `ProviderError::Http { status, message, retry_after }`.
  Include a bounded response-body excerpt in the message; never include the API key.
- **Never silently retry after any chunk has been yielded to the caller.** Mid-stream failures are
  emitted as an `Err(ProviderError::Stream/...)` item and end the stream. The retry decision
  happens before the first chunk is produced.
- Map transport failures to `ProviderError::Transport`, malformed provider JSON to `Decode`,
  and cancellation to `Cancelled` where applicable.

#### Cassette tests required (`crates/providers/tests/anthropic_cassette.rs`)

Build a local `TcpListener` mock server that serves the JSONL cassette turns in order. Each line is
`{ "status": 200, "headers": {}, "sse_frames": ["event: ...\ndata: ...\n\n", ...] }`.
No real network, no API keys. Record the incoming request(s) so tests can assert the wire body.

1. **Text streaming**: basic `message_start` → content block deltas → `message_delta` →
   `message_stop`; assert `TextDelta`s reconstruct the text, final chunk is `Done`, usage parsed
   (input/output/cache tokens), request path/headers/model/max_tokens are correct.
2. **Tool use streaming**: `tool_use` block start + fragmented `input_json_delta`; assert one
   `ToolCallStart` with correct id/name and `ToolCallArgsDelta`s that concatenate to valid JSON.
3. **Extended thinking + signature replay**: thinking deltas and `signature_delta` produce
   `ReasoningDelta`/`ReasoningSignature`; a second request carrying a `Reasoning` part emits the
   exact same `signature` string in the wire body.
4. **Prompt cache breakpoints**: system prompt, last tool, and two recent turns receive
   `cache_control: {"type":"ephemeral"}` exactly where requested; no markers when the list is
   empty (orchestrator supplies breakpoints only for caching models).
5. **Adjacent same-role merge**: consecutive user messages become one wire message.
6. **Retry**: cassette with 429 (with `retry-after: 0`) then 200 succeeds with 2 attempts; 400 is
   not retried; a mid-stream error after a `TextDelta` is surfaced without a second HTTP request.
7. **Forward compatibility**: an unknown SSE event type / extra JSON keys are ignored and the
   stream still completes with `Done`.

Keep every retry delay overridden to milliseconds in tests.

#### Behavioral reference (read-only, `../opencode-ref/`)

- `packages/ai/src/protocols/anthropic-messages.ts` — message/content block shapes, cache_control,
  thinking/signature handling, streaming event field names.
- `packages/ai/src/providers/anthropic.ts` — provider options, headers/beta flags.
- `packages/ai/src/protocols/utils/tool-stream.ts` — tool argument assembly from fragments.
- `packages/core/src/session/runner/retry.ts` — retry/backoff intent.

Use them for behavior only; do not translate TypeScript or Effect patterns literally.

#### Acceptance checklist

- [ ] `AnthropicProvider` implements `Provider` and is reachable at `opencode_providers::anthropic::AnthropicProvider`.
- [ ] All 7 cassette scenarios pass with zero network/API-key use.
- [ ] No `.unwrap()` / `.expect()` outside tests; no `#[allow(...)]`.
- [ ] `cargo fmt --all -- --check`, `cargo clippy -p opencode-providers --all-targets -- -D warnings`, `cargo test -p opencode-providers` pass; full workspace gate passes.
- [ ] Non-Goal self-check (no sidecar, no OAuth, no extra providers) and Completion Report included.

---

### T1.A2 — OpenAiCompatProvider

| | |
| :--- | :--- |
| **Status** | `READY` |
| **Wave / crate** | Phase 1 Wave 1 · `crates/providers` |
| **Branch** | `feat/providers-openai-compat` |
| **Worktree** | `../wt-providers-openai-compat` |
| **Depends on** | Phase 0 complete |
| **Dispatch** | Paste this whole `T1.A2` section into the Worker dispatch prompt |

#### Objective

Implement `OpenAiCompatProvider`: a streaming client for OpenAI-compatible Chat Completions
(OpenAI, OpenRouter, local servers…) that accumulates fragmented `delta.tool_calls` by `index`,
captures `reasoning_content`, always requests usage, and follows the frozen retry policy.

#### Allowed Files (exact)

- `crates/providers/src/openai_compat.rs` — production implementation.
- `crates/providers/tests/openai_compat_cassette.rs` — cassette replay tests + local mock server.
- `tests/cassettes/openai_compat/*.jsonl` — new fixtures in the shared cassette format.
- `crates/providers/Cargo.toml` — only if a workspace-pinned dependency/feature is missing.

**Do not touch:** `crates/providers/src/lib.rs` (already declares `pub mod openai_compat;`),
`crates/providers/src/anthropic.rs`, `crates/core/**`, any other crate.

#### Public surface (expected by T1.D1)

`opencode_providers::openai_compat::{OpenAiCompatProvider, OpenAiCompatConfig}`:

- `pub struct OpenAiCompatConfig { pub base_url: String, pub api_key: String }`
- `OpenAiCompatProvider::new(config: OpenAiCompatConfig) -> Self`
- `impl opencode_core::provider::Provider for OpenAiCompatProvider`, `name() == "openai_compat"`.
- Configurable retry backoff for tests, production defaults as below.

#### Required behavior

**Wire request**

- `POST {base_url}/chat/completions` (trim a trailing `/`; `base_url` already includes `/v1` for
  OpenAI). Header `Authorization: Bearer <api_key>`, `content-type: application/json`,
  `accept: text/event-stream`.
- Body: `model`, `messages`, `tools`, `max_tokens`, `stream: true`,
  `stream_options: { "include_usage": true }` (always). Include `temperature` only when
  `CompletionRequest.temperature` is `Some` — the orchestrator leaves it `None` for thinking
  models that reject it; never fabricate a value. Include `reasoning_effort` when `Some`
  (serialize `minimal|low|medium|high`).
- Message conversion:
  - `system_prompt` → leading `{ "role": "system", "content": system_prompt }`.
  - `Text` parts merge into assistant/user content strings (split multiple text parts with
    newlines); `Reasoning` text replays as `reasoning_content` on an assistant message when present.
  - `ToolCall` → assistant `tool_calls: [{ "id": call_id, "type": "function", "function": { "name", "arguments": <JSON string> } }]`.
  - `ToolResult` → `{ "role": "tool", "tool_call_id": call_id, "content": output }`.
  - `Compaction` summary → plain text content; `StepMeta` → omitted.
  - Preserve message ordering; do not emit empty assistant messages unless they carry tool calls.
  - `tools` → `[{ "type": "function", "function": { "name", "description", "parameters" } }]`.
  - `prompt_cache_breakpoints` are Anthropic-specific; the OpenAI-compatible adapter ignores them.

**SSE stream → `StreamChunk`**

- Parse `data: {...}` lines until `data: [DONE]`; buffer partial frames across network chunks;
  ignore unknown fields and unknown chunk shapes (forward compatibility). Empty keep-alive lines
  are fine.
- `choices[0].delta.content` (string or null) → `TextDelta`.
- `choices[0].delta.reasoning_content` → `ReasoningDelta` (capture it if present).
- **Fragmented tool calls**: accumulate per `tool_call.index`. Track `id`, `function.name`, and
  argument fragments separately. Emit exactly one `ToolCallStart { call_id, name }` per index, as
  soon as id + name are known, then `ToolCallArgsDelta { call_id, delta }` for each argument
  fragment. Do not emit args before the corresponding start; buffer if necessary. Interleaved
  indices must stay independent. Concatenated args must be valid JSON.
- `choices[0].finish_reason` → the `Done.stop_reason` (keep the provider's string, e.g. `stop`,
  `tool_calls`, `length`). `usage` may arrive in a separate chunk with an empty `choices` array:
  map `prompt_tokens` / `completion_tokens` / cache details into `TokenUsage`; emit `Usage` before
  `Done`. Emit exactly one final `Done`, after `[DONE]` (or end of stream if the provider closes
  cleanly after finish_reason).
- Provider error objects / mid-stream failures → `ProviderError::Stream`; malformed JSON →
  `ProviderError::Decode`. Never fake `Done` on a truncated stream.
- Dropping the stream cancels the HTTP request.

**Retries & errors**

- Same as A1: retry HTTP 429/500/502/503/529 up to 3 times with exponential backoff + jitter,
  honor `Retry-After`; never retry 400/401/403; never retry once any chunk was yielded. Use
  `ProviderError::{Auth, RateLimited, Http, Transport, Decode, Stream, Cancelled}` as
  appropriate. No API key in error messages.

#### Cassette tests required (`crates/providers/tests/openai_compat_cassette.rs`)

Local `tokio::net::TcpListener` mock serving `tests/cassettes/openai_compat/*.jsonl` turns
(same unified format as A1). Assert request JSON to prove conversion.

1. **Basic text + usage**: text deltas, separate final usage chunk, `Done` last; request contains
   `stream: true`, `stream_options: {include_usage: true}`, no `temperature` when `None`, and the
   correct tools schema.
2. **Fragmented tool calls**: cassette splits one tool call's id/name/arguments across chunks, plus
   two interleaved `index` values; assert exactly one `ToolCallStart` per call, correct `call_id`
   mapping, and concatenated args parse as JSON.
3. **Reasoning content**: `reasoning_content` deltas map to `ReasoningDelta`; a second request built
   from the persisted `Reasoning` part includes `reasoning_content`.
4. **Message conversion**: text/tool_call/tool_result ordering, `system_prompt` first, Compaction
   summary included, StepMeta omitted.
5. **Retry**: 429 then 200 succeeds with 2 attempts; 400 is not retried; a mid-stream error after
   partial text is surfaced with no second HTTP request.
6. **Forward compatibility**: unknown extra JSON keys / unknown chunk shapes are ignored.

Fast deterministic tests via reduced retry delays; zero real network or API keys.
Drop the stream / cancel should end the request.

#### Behavioral reference (read-only, `../opencode-ref/`)

- `packages/ai/src/protocols/openai-chat.ts` — message/tool shapes, `reasoning_content`,
  `stream_options`, fragmented tool-call assembly, finish_reason handling.
- `packages/ai/src/providers/openai-compatible.ts` — compatible-provider options.
- `packages/ai/src/providers/openai-options.ts` — effort/temperature options.
- `packages/ai/src/protocols/utils/tool-stream.ts` — tool-stream accumulation quirks.

#### Acceptance checklist

- [ ] `OpenAiCompatProvider` implements `Provider`, reachable at `opencode_providers::openai_compat::OpenAiCompatProvider`.
- [ ] All 6 cassette scenarios pass with zero network/API-key use.
- [ ] No `.unwrap()` / `.expect()` outside tests; no `#[allow(...)]`.
- [ ] `cargo fmt --all -- --check`, `cargo clippy -p opencode-providers --all-targets -- -D warnings`, `cargo test -p opencode-providers` pass; full workspace gate passes.
- [ ] Non-Goal self-check and Completion Report included.

---

### T1.B1 — FileTracker, read, write, edit, apply_patch

| | |
| :--- | :--- |
| **Status** | `READY` |
| **Wave / crate** | Phase 1 Wave 1 · `crates/tools` |
| **Branch** | `feat/tools-file-edit` |
| **Worktree** | `../wt-tools-file-edit` |
| **Depends on** | Phase 0 complete |
| **Dispatch** | Paste this whole `T1.B1` section into the Worker dispatch prompt |

#### Objective

Implement the file-integrity layer and the four file-mutating/reading tools: `InMemoryFileTracker`,
`ReadTool`, `WriteTool`, `EditTool` (exact → line-trimmed → block-anchor fuzzy), and
`ApplyPatchTool` (atomic multi-file unified diff). All implement `opencode_core::tool::Tool`.

#### Allowed Files (exact)

- `crates/tools/src/file_tracker.rs`
- `crates/tools/src/read.rs`
- `crates/tools/src/write.rs`
- `crates/tools/src/edit.rs`
- `crates/tools/src/apply_patch.rs`
- `crates/tools/tests/file_tools.rs`
- `crates/tools/Cargo.toml` — only if a workspace-pinned dependency/feature is missing

**Do not touch:** `crates/tools/src/lib.rs` (modules pre-declared), other `crates/tools/src/*` files,
`crates/core/**`, other crates. Helpers can be nested inside the allowed files.

#### Public types expected

- `opencode_tools::file_tracker::InMemoryFileTracker` — `Default` + `new()`, implements
  `opencode_core::file_tracker::FileTracker` (interior mutability; `Send + Sync`; normalized
  absolute keys).
- `opencode_tools::read::ReadTool` (`new()`), `opencode_tools::write::WriteTool`,
  `opencode_tools::edit::EditTool`, `opencode_tools::apply_patch::ApplyPatchTool` — all `new()`
  and `impl Tool`.

#### Tool contracts

All tools: use snake_case argument names exactly as below; produce a JSON Schema in
`definition()`; `definition().name == name()`; validate via `serde_json::from_value` and return
`ToolError::InvalidArguments(error.to_string())` on malformed/missing args. Resolve relative
paths with `ctx.resolve_path(path)` (normalized absolute path). Permission targets use
`opencode_core::normalize_path(&resolved)`. Mutating tools call `ctx.ensure_writable()?` and
`ctx.check_permission(PermissionAction::Edit, target).await?` before side effects. Read tools ask
`PermissionAction::Read`.

##### `read` — `ReadTool`

- Args: `path: string` (required), `offset: number?` (1-based starting line, default 1),
  `limit: number?` (max lines, default **2000**).
- Permission: `Read`. `is_read_only() == true`. `permission_action() == Some(Read)`.
- Reject binary files cleanly (`ToolError::InvalidInput`, no panic): NUL bytes or invalid UTF-8.
- Output lines prefixed with their **1-indexed actual line number**: `"{line_no}: {line}"`.
  Respect offset/limit; invalid offset/limit (0) is an invalid-input error.
- On successful read: compute BLAKE3 (hex) of raw bytes and call `ctx.file_tracker.record(&resolved, &hash)`.
- If `ctx.lsp_client` is `Some`, call `diagnostics(&resolved)` after a successful read and publish
  `AgentEvent::DiagnosticsUpdated { session_id, path: normalize_path(&resolved), diagnostics }`
  via `ctx.events` (empty diagnostics are fine).
- Not-found / IO failures → `ToolError::NotFound` / `ToolError::Io`.

##### `write` — `WriteTool`

- Args: `path: string`, `content: string`.
- Permission: `Edit`. `permission_action() == Some(Edit)`. `is_read_only() == false`.
  `affected_paths(args)` → the resolved target path.
- Mutating flow: `ctx.ensure_writable()?` → permission check → snapshot **before any mutation**
  via `ctx.snapshots.snapshot(ctx.session_id, ctx.message_id, &[resolved.clone()]).await`
  (also for a brand-new file; snapshot errors abort the write) → if the file exists and the
  tracker has a record, re-hash and reject `ToolError::StaleFile` when it differs (no tracker
  record for an existing file: proceed after snapshot; follow the playbook) → create parent
  directories → write file.
- Return a unified diff in `ToolOutput.diff` (use `similar`; new files diff against empty),
  short success content, `truncated: false`. Record the new hash in the tracker. Trigger LSP
  diagnostics + `DiagnosticsUpdated` when an LSP client exists.

##### `edit` — `EditTool`

- Args: `path: string`, `old_string: string`, `new_string: string`, `replace_all: bool?` (default
  false).
- Permission & affected paths: same permission action & `affected_paths` as write.
- **Require prior read**: missing tracker record → `ToolError::ReadRequired`.
  Wrong type/hash mismatch with current bytes → `ToolError::StaleFile`.
- Reject `old_string == new_string` or empty `old_string` with a clear typed error.
- **Three-tier match fallback** (use `similar` for diffing/similarity):
  1. exact occurrence;
  2. line-trimmed (compare lines ignoring leading/trailing whitespace, and normalize typographic
     quote/dash/space variants if you follow the reference);
  3. block-anchor fuzzy (anchor on first/last non-empty lines and accept only a sufficiently
     similar, unambiguous block; document your threshold in rustdoc).
  Stop at the first tier that finds candidates. If a tier finds more than one and
  `replace_all == false`, return an ambiguity error — do **not** fall through to a lower tier.
  With `replace_all == true`, replace every occurrence found in the winning tier.
- Preserve the file's existing line endings (LF/CRLF). Snapshot before writing; return a unified
  diff in `ToolOutput.diff`; record the new hash; trigger LSP diagnostics + `DiagnosticsUpdated`.

##### `apply_patch` — `ApplyPatchTool`

- Args: `patch: string` containing a standard **unified diff** (multiple files; `---`/`+++`
  headers, `@@ -l,s +l,s @@` hunks; support file modification, creation via `--- /dev/null`, and
  deletion via `+++ /dev/null`; strip optional `a/`/`b/` prefixes). Reject malformed patches as
  `ToolError::InvalidArguments` (or `InvalidInput`).
- Permission: `Edit`. Before touching anything, call
  `ctx.check_permission(PermissionAction::Edit, target)` for **every** touched path; any denial
  aborts with no changes. `affected_paths(args)` must return all resolved touched paths.
- Snapshot all targets in **one** `ctx.snapshots.snapshot(..., &paths)` call before applying.
- **Atomic**: validate all hunks and compute every file's new content in memory first; if any hunk
  fails, return an error and change nothing. If a write fails midway, restore the originals (from
  memory / snapshot) before returning the error. Partial patches are never left on disk.
- After success: update hashes for all touched paths, return a unified diff covering all changes
  (in `ToolOutput.diff`), trigger LSP diagnostics for each changed path and publish
  `DiagnosticsUpdated`.
- Respect `ctx.ensure_writable()?`.

#### Tests required (`crates/tools/tests/file_tools.rs`)

Use `tempfile::TempDir` and test-local mock `ToolContext` collaborators (permission requester
allowing/denying, recording snapshot manager, fake/in-memory tracker, optional fake LSP). No real
network.

1. `FileTracker`: record/get/invalidate/clear, normalized path keys, thread-safe concurrent use.
2. `read`: 1-indexed numbering, offset/limit, default 2000 limit, binary rejection, tracker hash
   recorded, permission check performed.
3. `write`: creates parents/new file, snapshot called first, unified diff returned, tracker updated,
   stale-file rejection when tracker hash mismatches, denied permission writes nothing.
4. `edit`: exact replacement, line-trimmed fallback, block-anchor fuzzy fallback, ambiguous match
   error, `replace_all`, read-required error, stale error, no-op rejection, CRLF preserved, diff
   returned, diagnostics event.
5. `apply_patch`: multi-file modify + create + delete success; one bad hunk leaves every file
   byte-identical (atomic); permission checked for every path; one snapshot covering all paths;
   tracker updated; diagnostics events.

#### Behavioral reference (read-only, `../opencode-ref/`)

- `packages/core/src/tool/plugin/read.ts` — line numbering, offset/limit, binary handling.
- `packages/core/src/tool/plugin/write.ts` — write semantics.
- `packages/core/src/tool/plugin/edit.ts` — `normalizeForMatch`, `findLineOccurrences`,
  `matchView`/CRLF handling, ambiguity and miss hints.
- `packages/core/src/tool/plugin/patch.ts`, `packages/core/src/tool/patch-grammar.txt` — patch
  parsing and failure behavior.
- `packages/core/src/tool/plugin/file-diff.ts` — diff helpers.

#### Acceptance checklist

- [ ] All four tools + `InMemoryFileTracker` exist at the expected public paths and implement the core traits.
- [ ] `write`/`edit`/`apply_patch` snapshot before mutation and never leave stale tracker state.
- [ ] All listed scenarios covered by tests; zero `.unwrap()`/`.expect()` outside tests; no `#[allow(...)]`.
- [ ] `cargo fmt --all -- --check`, `cargo clippy -p opencode-tools --all-targets -- -D warnings`, `cargo test -p opencode-tools` pass; workspace gate passes.
- [ ] Non-Goal self-check and Completion Report included.

---

### T1.B2 — glob, grep, list, webfetch, todowrite, spillover truncation

| | |
| :--- | :--- |
| **Status** | `READY` |
| **Wave / crate** | Phase 1 Wave 1 · `crates/tools` |
| **Branch** | `feat/tools-search-web` |
| **Worktree** | `../wt-tools-search-web` |
| **Depends on** | Phase 0 complete |
| **Dispatch** | Paste this whole `T1.B2` section into the Worker dispatch prompt |

#### Objective

Implement the read-only discovery/network tools (`glob`, `grep`, `list`, `webfetch`), the internal
`todowrite` tool, and the shared LLM-bound tool-output spillover helper.

#### Allowed Files (exact)

- `crates/tools/src/glob.rs`
- `crates/tools/src/grep.rs`
- `crates/tools/src/list.rs`
- `crates/tools/src/webfetch.rs`
- `crates/tools/src/todowrite.rs`
- `crates/tools/src/truncate.rs`
- `crates/tools/tests/search_tools.rs`
- `crates/tools/tests/webfetch_todo_truncate.rs`
- `crates/tools/Cargo.toml` — only if a workspace-pinned dependency/feature is missing

**Do not touch:** `crates/tools/src/lib.rs`, `read.rs`/`write.rs`/`edit.rs`/`apply_patch.rs`/
`bash.rs`/`file_tracker.rs`, `crates/core/**`, other crates.

#### Public types expected

- `opencode_tools::glob::GlobTool`, `grep::GrepTool`, `list::ListTool`, `webfetch::WebfetchTool`,
  `todowrite::TodoWriteTool` — all `new()` + `impl Tool`.
- `opencode_tools::truncate::{TruncatedOutput, truncate_tool_output, MAX_TOOL_OUTPUT_LINES,
  MAX_TOOL_OUTPUT_BYTES}`:
  - `pub const MAX_TOOL_OUTPUT_LINES: usize = 200;`
  - `pub const MAX_TOOL_OUTPUT_BYTES: usize = 32 * 1024;`
  - `pub struct TruncatedOutput { pub content: String, pub truncated: bool, pub full_output_path: Option<PathBuf> }`
  - `pub fn truncate_tool_output(output: &str, call_id: &str) -> std::io::Result<TruncatedOutput>`
    (calls a testable `truncate_tool_output_to(output, call_id, output_dir)` if you add one).
  - Path: `${TMPDIR}/opencode-rs/outputs/<call_id>.txt` via `std::env::temp_dir()`; sanitize
    `call_id` (use only safe filename characters) and create parent dirs. Write the **full**
    output there only when truncating, and include the saved path in the returned `content`.
  - When output exceeds **200 lines or 32 KiB**, keep head + tail so both the line and byte caps
    are satisfied, insert a clear truncation marker, set `truncated = true`. If within both caps,
    return the original text unchanged with `truncated = false`, `full_output_path = None`.
  - T1.D1 applies this helper centrally to LLM-bound tool results using `ctx.call_id`.

#### Tool contracts

All tools validate args via serde (`ToolError::InvalidArguments` with the serde message). Paths:
resolve with `ctx.resolve_path`; output paths normalized to `/` (relative to `working_dir` when
inside it, otherwise absolute). Permission check targets the normalized search root path for
glob/grep/list, the URL for webfetch. All listed tools except `todowrite` are read-only
(`is_read_only() == true`).

##### `glob` — `GlobTool`

- Args: `pattern: string` (required), `path: string?` (default `"."`).
- Permission: `Glob`. Use `ignore` traversal + `globset` matching; respect `.gitignore`; return
  matching **files** sorted by mtime descending; cap at **200** results and append a truncation
  notice (set `truncated: true` when capped).
- Print one normalized path per line; no matches → clear empty-result message; invalid glob →
  typed error.

##### `grep` — `GrepTool`

- Args: `pattern: string` (required, regex), `path: string?` (default `"."`), `include: string?`
  (optional file glob filter, e.g. `*.rs`).
- Permission: `Grep`. Use `ignore` + `grep-searcher` + `grep-regex` (not a shell `rg` subprocess).
  Respect `.gitignore`; skip binary files.
- Output `"file:line: content"` per match (actual 1-based line numbers), cap at **100** matches
  with truncation notice; truncate any matched line longer than **500 chars** (safe char boundary,
  add an ellipsis/marker). Invalid regex → `ToolError::InvalidInput`/`InvalidArguments`.

##### `list` — `ListTool`

- Args: `path: string?` (default `"."`), `depth: number?` (directory levels to show, default 2;
  `1` = direct children).
- Permission: `Read`. `.gitignore`-aware directory tree via `ignore`, directories suffixed `/`,
  deterministic ordering, cap at **200** entries with truncation notice; validate depth ≥ 1.

##### `webfetch` — `WebfetchTool`

- Args: `url: string` (required), `timeout_ms: number?` (default **30000**).
- Permission: `Webfetch` (target = exact URL). Only `http`/`https` allowed.
- Use `reqwest` with the timeout, enforce a **5 MB** response-body cap, convert HTML to compact
  Markdown with `htmd`, truncate to **32 KB** (char-boundary safe) and set `truncated: true` when
  cut. Non-HTML text passes through. Non-2xx / network / timeout → typed `ToolError`s with a
  readable message.
- Tests must use a local `tokio::net::TcpListener` HTTP fixture server (no real network).

##### `todowrite` — `TodoWriteTool`

- Args: `todos: [{ id: string, content: string, status: "pending" | "in_progress" | "completed" | "cancelled" }]`
  (the `opencode_core::todo::TodoItem` / `TodoStatus` types deserialize this exactly). Reject
  malformed shape and duplicate ids with `InvalidArguments`/`InvalidInput`.
- `permission_action() == None` (internal, always allowed), `is_read_only() == true`, **never**
  calls `check_permission`.
- Publish `AgentEvent::TodoListUpdated { session_id: ctx.session_id, todos: todos.clone() }` on
  `ctx.events`; return `ToolOutput.metadata = { "todos": [...] }` (so the runner can persist the
  latest list across compaction), content a short confirmation, `truncated: false`.

#### Tests required

`crates/tools/tests/search_tools.rs`:

1. `glob`: respects `.gitignore`, sorts by mtime desc, caps at 200 with notice, bad glob error.
2. `grep`: regex matches with `file:line: content`, include filter, cap 100, >500-char line
   truncation, respects `.gitignore`, skips binary; invalid regex error.
3. `list`: depth limiting, `.gitignore` awareness, 200-entry cap, deterministic tree output.
4. Permission calls: each tool checks its action/root; denied → no filesystem side effects.

`crates/tools/tests/webfetch_todo_truncate.rs`:

1. `webfetch`: local HTML server → Markdown heading/link converted, truncates >32 KB, body limit
   enforced, timeout/error mapping, http/https validation.
2. `todowrite`: publishes `TodoListUpdated`, metadata carries the list, accepts all 4 statuses,
   rejects invalid status.
3. `truncate`: small output untouched/no file; >200 lines and >32 KiB cases keep head+tail within
   both caps, write full content to the expected file path, include the path in content, sanitize
   call_id.

#### Behavioral reference (read-only, `../opencode-ref/`)

- `packages/core/src/tool/plugin/glob.ts` — glob behavior and ordering.
- `packages/core/src/tool/plugin/grep.ts` — search output, limits.
- `packages/core/src/tool/plugin/webfetch.ts`, `packages/core/src/tool/html-markdown.ts` — fetch
  limits and HTML→Markdown.
- `packages/core/src/tool/plugin/todo.ts`, `packages/core/src/tool/todowrite.txt` — todo rules.
- `packages/core/src/tool/search.ts` — shared search semantics (no upstream `list` tool; follow the
  same ignore-aware walker conventions).

#### Acceptance checklist

- [ ] All five tools reachable at the expected paths; `truncate` API exactly as specified.
- [ ] Every listed scenario covered; no real network (local mock only); deterministic tempdir tests.
- [ ] Zero `.unwrap()`/`.expect()` outside tests; no `#[allow(...)]`.
- [ ] `cargo fmt --all -- --check`, `cargo clippy -p opencode-tools --all-targets -- -D warnings`, `cargo test -p opencode-tools` pass; workspace gate passes.
- [ ] Non-Goal self-check and Completion Report included.

---

### T1.B3 — bash (portable-pty, process-group cleanup, ANSI stripping)

| | |
| :--- | :--- |
| **Status** | `READY` |
| **Wave / crate** | Phase 1 Wave 1 · `crates/tools` |
| **Branch** | `feat/tools-bash` |
| **Worktree** | `../wt-tools-bash` |
| **Depends on** | Phase 0 complete |
| **Dispatch** | Paste this whole `T1.B3` section into the Worker dispatch prompt |

#### Objective

Implement `BashTool` on top of an in-process PTY: run a shell command in its own process
group/session, stream/capture output, strip ANSI, include the exit code, and kill the **entire**
process tree on timeout or cancellation.

#### Allowed Files (exact)

- `crates/tools/src/bash.rs`
- `crates/tools/tests/bash.rs`
- `crates/tools/Cargo.toml` — only if a workspace-pinned dependency/feature is missing

**Do not touch:** `crates/tools/src/lib.rs`, other tools, `crates/core/**`, other crates.
(`portable-pty`, `strip-ansi-escapes`, `tokio`, `libc` on Unix, and `windows-sys` on Windows are
already dependencies of `opencode-tools`.)

#### Public surface

`opencode_tools::bash::BashTool` with `new()` + `impl Tool`.

#### Tool contract

- Args: `command: string` (required), `timeout_ms: number?` (default **120000** ms), `workdir:
  string?` (default `ctx.working_dir`; resolve relative workdir against `ctx.working_dir`).
- Permission: `check_permission(PermissionAction::Shell, command).await?` (target is the exact
  command string; config key `bash` maps to `Shell`). `permission_action() == Some(Shell)`.
- `is_read_only() == false`, `affected_paths` empty (the runner serializes it with the global
  mutation lock).
- Call `ctx.ensure_writable()?` first (Plan/Explore reject commands).
- Spawn via `portable_pty` with a real PTY, in its own process group/session (Unix) and a Job
  Object (Windows, `#[cfg(windows)]`; must compile on Unix even if the Windows path is untested).
  Use the platform shell to execute the command string (e.g. `/bin/sh -c` on Unix, `cmd /C` or
  PowerShell on Windows). Set the working directory, inherit environment.
- Read output concurrently with waiting so the PTY buffer can never deadlock; merge stdout and
  stderr (a PTY does this), normalize CR/CRLF, strip ANSI escapes with `strip-ansi-escapes` before
  returning.
- Append exactly one exit-code line to the content, e.g. `Exit code: 0` (use the actual exit
  status; non-zero is still a successful tool call whose output says it failed). Include
  `metadata.exit_code` (number) when convenient. Set `truncated: false`; T1.D1 applies spillover
  truncation.
- **Timeout**: on elapsed timeout, kill the entire process group/session and reap the child; return
  `ToolError::Timeout("...")` (include partial output if useful). No leaks.
- **Cancellation**: select on `ctx.cancel.cancelled()`; kill the entire process group, reap, return
  `ToolError::Cancelled`.
- Spawn failures → typed `ToolError::Io`/`Other`. Never leave an orphaned child or blocked reader
  on any path.

#### Tests required (`crates/tools/tests/bash.rs`)

Use local commands only, fast timeouts, `tokio::test`:

1. `echo hello` → content contains `hello` and `Exit code: 0`; metadata exit code 0.
2. Non-zero exit (`exit 7` or shell equivalent) → output says `Exit code: 7` (tool returns
   `Ok(ToolOutput)`, not a ToolError).
3. ANSI colors (e.g. `printf '\033[31mred\033[0m\n'`) are stripped from returned content.
4. `workdir` honored (run `pwd`).
5. Timeout kills the command (and a spawned child); call returns promptly with
   `ToolError::Timeout`; verify no lingering process (`kill -0` fails / equivalent).
6. Cancellation via `CancellationToken` returns `ToolError::Cancelled` and kills the tree.
7. Permission denied → command never runs (e.g. command creates a sentinel file; assert absent).
8. `Plan` mode is rejected before spawn (`ensure_writable`).

Unix-specific process assertions may be `#[cfg(unix)]`; tests must pass on the macOS runner.

#### Behavioral reference (read-only, `../opencode-ref/`)

- `packages/core/src/tool/plugin/shell.ts` — shell tool semantics, timeout/cancel handling.
- `packages/core/src/pty/pty.ts`, `packages/core/src/pty/pty.node.ts` — PTY capture patterns.
- `packages/core/src/shell/result.ts` — result formatting/exit codes.

#### Acceptance checklist

- [ ] `BashTool` implements `Tool`, checks permission, enforces timeout/cancel with whole-tree kill.
- [ ] Output is ANSI-free and includes the exit code.
- [ ] All listed tests pass; zero `.unwrap()`/`.expect()` outside tests; no `#[allow(...)]`.
- [ ] `cargo fmt --all -- --check`, `cargo clippy -p opencode-tools --all-targets -- -D warnings`, `cargo test -p opencode-tools` pass; workspace gate passes.
- [ ] Non-Goal self-check and Completion Report included.

---

### T1.C1 — SQLite repository

| | |
| :--- | :--- |
| **Status** | `READY` |
| **Wave / crate** | Phase 1 Wave 1 · `crates/storage` |
| **Branch** | `feat/storage-repository` |
| **Worktree** | `../wt-storage-repository` |
| **Depends on** | Phase 0 complete |
| **Dispatch** | Paste this whole `T1.C1` section into the Worker dispatch prompt |

#### Objective

Implement the SQLite repository for sessions, messages/parts, permission approvals and snapshots
on top of the frozen `001_init.sql` schema and migration registry.

#### Allowed Files (exact)

- `crates/storage/src/repository.rs`
- `crates/storage/tests/repository.rs`
- `crates/storage/Cargo.toml` — only if a workspace-pinned dependency/feature is missing

**Do not touch:** `crates/storage/src/lib.rs` (already `pub mod repository;`),
`crates/storage/src/migrations.rs`, `crates/storage/migrations/001_init.sql`, `snapshots.rs`,
`crates/core/**`, other crates.

#### Public surface expected (`opencode_storage::repository`)

Design the exact signatures yourself but include at least these names/operations (Wave 2 reads
them; keep them idiomatic and documented):

- `pub struct SqliteRepository` (or `SqliteStore`) — `Clone + Send + Sync` via `Arc<Mutex<Connection>>`
  or equivalent; opens a file path (create parent dirs) or `open_in_memory()`;
  applies migrations from `opencode_storage::migrations::MIGRATIONS` using `PRAGMA user_version`
  (transactional; sets `PRAGMA foreign_keys = ON`, busy timeout). `user_version` must equal
  `LATEST_SCHEMA_VERSION` after open.
- `pub enum StorageError` — `thiserror` typed (SQLite, JSON/serde, migration, not found, i/o).
- `pub struct SessionRecord { id: Uuid, parent_id: Option<Uuid>, title: String, workspace_path:
  String, mode: AgentMode, model_id: String, created_at: i64, updated_at: i64 }`
  and a `NewSession` input struct. Timestamps ms via `now_millis`.
- Session ops: `create_session`, `get_session`, `list_sessions` (most recently updated first),
  `update_session_title` (bumps `updated_at`), optionally update mode/model; `delete_session`.
- Message ops: `append_message(&Message) -> Result<i64/()>` assigning dense 0-based `seq` per
  session; `save_message`/`upsert_message` for rewriting an assistant message's parts;
  `load_messages(session_id) -> Vec<Message>` in `seq` order; serialize each part with serde into
  `message_parts.payload_json`, `kind = MessagePart::kind()`, new UUID per part, `seq` dense per
  message. Handle all `MessagePart` variants without losing data or order. Role stored as
  `Role::as_str()`.
- Permission approvals: `permission_approvals` CRUD — `upsert_approval(workspace_path, action,
  pattern, effect)`, `list_approvals(workspace_path)`, optional delete; returns records with
  `effect: PermissionEffect`/`action: PermissionAction`. Unique `(workspace_path, action, pattern)`.
- Snapshot ops: `insert_snapshot(&SnapshotRecord)`, `get_snapshot`, `latest_snapshot(session_id)`,
  `list_snapshots(session_id)` (newest first), `delete_snapshot`; `files_json` is JSON of
  `Vec<String>`. (**T1.C2 may write snapshots through its own connection; this public CRUD is
  still required and tested here.**)
- Use transactions for multi-row writes; map lock-poison / serialization errors without panics.
- Migrations: do not edit `migrations.rs`; consume it. A fresh DB must apply `001_init.sql`
  exactly once; reopening an already migrated DB must not fail or re-run it. (The SQL sets
  `user_version = 1`.)

#### Tests required (`crates/storage/tests/repository.rs`)

Use `tempfile::TempDir` + in-memory DB:

1. Fresh open applies migrations; reopen works; `user_version == 1`; expected tables exist.
2. Session CRUD/list ordering/title bump; UUID/timestamps round-trip.
3. Message + every `MessagePart` variant round-trip in order; seq assignment is dense and
   isolated per session; upsert rewrite preserves order; cascade delete removes messages/parts.
4. Approvals upsert/list per workspace; unique constraint updates effect rather than duplicating.
5. Snapshot insert/get/list/latest/delete round-trip with files JSON.
6. Error paths are typed (`StorageError`), no `.unwrap()` outside tests.

#### Behavioral reference (read-only, `../opencode-ref/`)

- `packages/core/src/session/message.ts`, `packages/core/src/session/info.ts` — message/session
  persistence intent.
- `packages/core/src/permission/sql.ts`, `packages/core/src/permission/saved.ts` — persisted
  approval shape.
- `packages/core/src/snapshot.ts` — snapshot/restore intent.
- `packages/core/src/database/` — migration patterns (behavioral reference only; do not copy
  Effect/Drizzle structure).

#### Acceptance checklist

- [ ] Repository covers all five tables with typed errors and transactional writes.
- [ ] Migration application is idempotent on reopen; existing `001_init.sql` untouched.
- [ ] All listed tests pass; zero `.unwrap()`/`.expect()` outside tests; no `#[allow(...)]`.
- [ ] `cargo fmt --all -- --check`, `cargo clippy -p opencode-storage --all-targets -- -D warnings`, `cargo test -p opencode-storage` pass; workspace gate passes.
- [ ] Non-Goal self-check and Completion Report included.

---

### T1.C2 — PermissionEngine + hidden-dir GitSnapshotManager

| | |
| :--- | :--- |
| **Status** | `READY` |
| **Wave / crate** | Phase 1 Wave 1 · `crates/core` + `crates/storage` |
| **Branch** | `feat/permissions-snapshots` |
| **Worktree** | `../wt-permissions-snapshots` |
| **Depends on** | Phase 0 complete |
| **Dispatch** | Paste this whole `T1.C2` section into the Worker dispatch prompt |

#### Objective

Implement (a) `PermissionEngine` in `crates/core/src/permission/engine.rs`: globset rule
evaluation, global-deny precedence, single FIFO `Ask` prompt queue, events, `--yes`/non-interactive
modes, cancellation and `AllowAlways` persistence; and (b) `GitSnapshotManager` in
`crates/storage/src/snapshots.rs`: hidden-directory Git tree snapshots with SQLite tracking and
restore/undo.

#### Allowed Files (exact)

- `crates/core/src/permission/engine.rs` (new implementation; pre-declared via `pub mod engine;`)
- `crates/storage/src/snapshots.rs` (new implementation; pre-declared)
- `crates/core/tests/permission_engine.rs` (new)
- `crates/storage/tests/snapshots.rs` (new)
- `crates/core/Cargo.toml`, `crates/storage/Cargo.toml` — only if a workspace-pinned dependency is missing

**Do not touch:** any frozen file in `crates/core` (including `permission.rs` — it already declares
the module), `crates/storage/src/lib.rs`, `migrations.rs`, `001_init.sql`, `repository.rs`,
`crates/core/src/agent.rs`, other crates.

> Note: T1.C1 is implementing `repository.rs` in parallel. Your `snapshots.rs` must compile against
> `main` before C1 merges: use `rusqlite` directly in `snapshots.rs` (the crate already depends on
> it and `migrations.rs` is frozen). Do not import `repository` from `snapshots` until the
> Orchestrator integrates after both merge.

#### Part A — PermissionEngine public surface (`opencode_core::permission::engine::PermissionEngine`)

- Implements `opencode_core::permission::PermissionRequester` (`async fn request(...) ->
  Result<PermissionDecision, PermissionError>`), `Send + Sync`, usable as
  `Arc<dyn PermissionRequester>`.
- Rule evaluation API, e.g. `pub fn evaluate(&self, action: PermissionAction, target: &str) ->
  PermissionEffect`. Decisions:
  1. **Any matching global (`PermissionScope::Global`) rule with `Deny` wins unconditionally** —
     a project Allow/Ask can never weaken it.
  2. Otherwise the last/most recent matching rule wins (rules are ordered; project rules are
     appended after global ones by the caller/config loader), so project rules override global
     defaults except (1).
  3. No matching rule → `Ask`.
- Rules: compile patterns with `globset` (`globset` is already a `opencode-core` dependency).
  Match against the `/`-normalized target (shell command string, normalized path, URL, etc.).
  Invalid pattern → surface as `PermissionError::Other` (or validate at construction) — no panic.
- `request` flow per decision: `Allow` → `PermissionDecision::Allow` immediately; `Deny` →
  `PermissionDecision::Deny` immediately (tools turn this into `PermissionDenied`);
  `Ask` → queue & prompt.
- **Single FIFO queue for Ask**: concurrent `request` calls with `Ask` must be presented strictly
  one at a time in arrival order. Publish `AgentEvent::PermissionRequested { request }` on the
  `EventBus` given at construction, then wait for a decision delivered by a responder method
  (e.g. `pub async fn respond(&self, request_id: Uuid, decision: PermissionDecision) -> bool`, or
  oneshot registration — document it). Then publish `PermissionResolved { request_id, decision }`.
  No second modal may be requested before the first is resolved.
- Modes: support auto-approve (`--yes`: `Ask` resolves `Allow` without waiting), non-interactive
  (`Ask` resolves `Deny` or `PermissionError::Unavailable` immediately — never hang), and
  interactive awaiting a UI response. Make the mode a constructor parameter/enum.
- Cancellation/drop safety: if a queued request future is dropped (e.g. `ctx.cancel` fires), the
  queue must not deadlock; release the slot / remove the pending request. Optionally accept a
  `CancellationToken`.
- `AllowAlways`: record a project-scoped `Allow` rule for the approved target so subsequent
  evaluations allow it in memory. Provide an optional persistence hook (small trait/closure you
  define in `engine.rs`; core must not depend on storage) so the app can write the approval into
  `permission_approvals`; invoke it best-effort and document failure behavior. Tests cover that
  in-memory AllowAlways changes later evaluations.
- Keep `PermissionRule` ordering semantics documented in rustdoc.

#### Part B — GitSnapshotManager (`opencode_storage::snapshots::GitSnapshotManager`)

- Implements `opencode_core::snapshot::SnapshotManager` (`snapshot`, `restore`, `latest`).
- Constructor must allow explicit injection for tests, e.g.
  `GitSnapshotManager::new(workspace_root: PathBuf, state_root: PathBuf, db_path: PathBuf)` where
  the hidden git dir is `state_root/opencode-rs/snapshots/<workspace-hash>` (workspace-hash =
  deterministic hash of the canonical workspace path, e.g. BLAKE3 hex). Do not hard-code `$HOME`
  inside tests. Provide a default-state-dir convenience if you wish
  (`${XDG_STATE_HOME:-~/.local/state}`).
- Snapshot: initialize hidden git dir if needed (`git init --bare`-style or `git init` with
  `GIT_DIR`), set `GIT_DIR=<hidden dir>` and `GIT_WORK_TREE=<workspace-root>` for every git
  command, stage the workspace and write a tree (`git add -A` + `git write-tree` or equivalent
  documented approach). Store `SnapshotRecord { id: new UUID, session_id, message_id,
  git_tree_oid, files: normalized workspace-relative touched paths, created_at: now_millis() }`
  in the SQLite `snapshots` table at `db_path` via rusqlite (apply/verify migration state if the
  DB is fresh; sessions FK requires the session row to exist — create one in tests). `files` must
  be relative normalized strings; reject paths outside the workspace with a typed error.
- Restore: load the snapshot row; for each path in `files`, restore its bytes from
  `git_tree_oid` (leave untouched files alone); paths absent from that tree are removed.
  `restore` must be idempotent. Use the hidden git dir, never the user's `.git`.
- `latest(session_id)`: newest record for that session (`created_at DESC, rowid DESC`) or `None`.
- **Never create/modify/read-require the workspace's own `.git`**. Must work in a plain
  non-Git temp directory. Serialize git invocations internally (mutex) so concurrent snapshots do
  not corrupt the hidden index. Async methods should not block the runtime for long (spawn_blocking
  recommended). All failures typed (`SnapshotError`), no panics.

#### Tests required

`crates/core/tests/permission_engine.rs`:

1. Rule precedence: global deny beats project allow/ask; project allow overrides global allow/ask;
   last match wins; no match → Ask; `bash` alias config parsing already handled by core enum.
2. Allow/Deny resolve immediately without events; Ask publishes `PermissionRequested` and waits.
3. **FIFO**: three concurrent Ask requests are presented strictly in order; no second
   `PermissionRequested` until the first `PermissionResolved`; respond() unknown id false.
4. Auto-approve mode (`--yes`) and non-interactive mode never hang.
5. `AllowAlways` updates subsequent evaluation; persistence hook invoked (mock).
6. Cancellation/dropped future does not deadlock the queue.

`crates/storage/tests/snapshots.rs`:

1. Snapshot + modify + restore round-trip in a plain non-Git temp workspace; file bytes restored;
   new files removed; untouched files unchanged.
2. Hidden git dir lives under the injected state root, never creates `<workspace>/.git`; works
   when workspace has no `.git`; leaves an existing `.git` untouched.
3. Multi-file snapshot, `files` normalized relative; `latest` ordering; SQLite row persisted with
   the tree OID; restore of not-found id → `SnapshotError::NotFound`.
4. Snapshot then edit then snapshot then restore older/newer states (multi-step undo).
5. Errors typed; no `.unwrap()`/`.expect()` outside tests.

#### Behavioral reference (read-only, `../opencode-ref/`)

- `packages/core/src/permission.ts`, `packages/core/src/permission/policy.ts`,
  `packages/core/src/permission/saved.ts`, `packages/core/src/permission/sql.ts` — permission
  matching, saved approvals, precedence intent.
- `packages/core/src/shell/permissions.ts`, `packages/core/src/shell/parse.ts` — command-level
  permission targets (do not add shell parsing to this task).
- `packages/core/src/snapshot.ts` — capture/diff/restore intent.
- `packages/core/src/tool/plugin/edit.ts` / `write.ts` / `patch.ts` — how tools call snapshots.

#### Acceptance checklist

- [ ] `PermissionEngine` at `opencode_core::permission::engine::PermissionEngine`, implements `PermissionRequester`, with documented evaluation + responder API.
- [ ] Global-deny precedence, FIFO prompts, auto-approve/non-interactive modes, AllowAlways all tested.
- [ ] `GitSnapshotManager` implements `SnapshotManager`, works in non-Git workspaces, never touches user `.git`.
- [ ] Zero `.unwrap()`/`.expect()` outside tests; no `#[allow(...)]`.
- [ ] `cargo fmt --all -- --check`, `cargo clippy -p opencode-core -p opencode-storage --all-targets -- -D warnings`, `cargo test -p opencode-core -p opencode-storage` pass; workspace gate passes.
- [ ] Non-Goal self-check and Completion Report included.

---

## Orchestrator merge / audit checklist (after each Wave 1 merge)

1. Confirm every changed path is inside that card's `Allowed Files`; no frozen contract edits.
2. Confirm zero `.unwrap()` / `.expect()` / `#[allow(` in non-test production code; confirm no
   new dependencies outside root `[workspace.dependencies]`.
3. Re-run the full gate on `main`:
   ```text
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
4. Non-Goal audit: no sidecar HTTP server, no web console, no JS plugin runtime, no process
   daemon, no codemode, no extra provider adapters, no OAuth, no image generation, no scheduler.
5. On C1+C2 merge, reconcile snapshot initialization (both touch the same SQLite file) and add the
   T1.C2 integration glue if needed; keep frozen files untouched.
6. Flip the card status to `DONE`, record the merge commit + evidence in the status log below, then
   expand the next blocked card from the blueprint and create its worktree.

## Status log

| Date | Event |
| :--- | :--- |
| 2026-12-14 | T0.1–T0.4 completed on `main`; `CONTRACT_VERSION = 1`; Phase 0 gate green (fmt, clippy `-D warnings`, workspace tests). |
| 2026-12-14 | Wave 1 cards T1.A1, T1.A2, T1.B1, T1.B2, T1.B3, T1.C1, T1.C2 expanded and marked `READY`. |
