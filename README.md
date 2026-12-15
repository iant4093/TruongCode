<div align="center">

<img src="public/app-icon.png" width="96" alt="TruongCode app icon">

# TruongCode

A lean native Rust rewrite of OpenCode for macOS and Windows — combining an SSH-friendly Ratatui terminal workbench, local AI coding tools, and a native Tauri 2 + React 19 desktop studio with a direct in-process core runtime.

[Releases](https://github.com/iant4093/TruongCode/releases) · [Build status](https://github.com/iant4093/TruongCode/actions) · [Report an issue](https://github.com/iant4093/TruongCode/issues) · [TruongTemplate](https://github.com/iant4093/TruongTemplate)

![Rust](https://img.shields.io/badge/Rust-1.94%2B-000000?logo=rust&logoColor=white)
![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![React](https://img.shields.io/badge/React-19-61DAFB?logo=react&logoColor=000000)
![Status](https://img.shields.io/badge/status-v0.1.0_complete-555555)
![Platforms](https://img.shields.io/badge/platforms-macOS_%7C_Windows-555555)
[![CI](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml/badge.svg)](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml)

</div>

---

TruongCode (binary `opencode-rs`) is a local AI coding agent with two interfaces: a fast **Copper Tide** terminal workbench built on Ratatui and a native desktop studio built on Tauri 2 + React 19 following the shared TruongTemplate **Codex Dark** design system. Both drive the same in-process Rust runtime — streaming Anthropic and OpenAI-compatible model providers (including Meta Muse), built-in file/search/shell tools, permission rules, SQLite persistence, hidden-Git snapshot undo, LSP diagnostics, MCP tools and layered config — with no local HTTP sidecar, no cloud dependency and no JavaScript plugin runtime.

The workspace is a six-crate Rust monorepo plus the Tauri desktop app. It speaks the Anthropic Messages API and OpenAI-compatible Chat Completions over SSE, and all provider tests replay deterministic JSONL cassettes against a loopback mock server: zero network and zero API keys in CI.

## Screenshots

The desktop studio in the shared **Codex Dark** theme — neutral-gray surfaces, monochrome primary actions and quiet semantic status accents, consistent with TruongSync, TruongStream, TruongPaper and TruongPhoto. Shots are captured from the real React UI in a deterministic QA harness with mock host data.

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/screenshots/workbench.webp" width="100%" alt="TruongCode clean OpenCode-like workbench: sidebar with Home, Search sessions and New session navigation, a top-bar TruongCode / Harden the AgentRunner step counter breadcrumb with compact 1.7k · $0.0048 usage and quiet Undo and Inspector icon buttons, a right-aligned user bubble and clean assistant answer, and a composer whose toolbar shows the + menu button, Build/Plan, the Meta / Muse Ember 1.1 model button and a separate Default reasoning-variant button">
      <p align="center"><sub><b>Workbench</b> · clean transcript, compact top bar and the composer's <code>+</code> menu, <code>Meta / Muse Ember 1.1</code> model label + <code>Default</code> reasoning variant; inspector closed by default</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/screenshots/permission-modal.webp" width="100%" alt="TruongCode permission alertdialog asking to allow an edit with allow once, always allow and deny choices, with the running workbench behind it">
      <p align="center"><sub><b>Permission Gate</b> · allow once, always allow or deny with the keyboard</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/project-menu.webp" width="100%" alt="TruongCode recent projects menu opened from the sidebar project switcher, listing TruongCode, aurora, tc-work and stat-lab with full paths, top-level session counts and last-used times, the current project marked, and an Open folder action">
      <p align="center"><sub><b>Project Switcher</b> · session-history projects with names, paths and session counts; current marked, plus <code>Open folder…</code></sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/composer-menu.webp" width="100%" alt="TruongCode clean workbench with the composer slash-command menu open above the input, listing /plan, /build, /compact, /undo, /new, /review, /init, /settings, /model, /rename, /export, /open, /fork and a custom /explain command; the composer toolbar holds the + menu, Build/Plan control, the Meta / Muse Ember 1.1 model button and a separate Default reasoning-variant button, and the footer shows only the TruongCode project button and workspace path">
      <p align="center"><sub><b>Composer</b> · opencode-style <code>/</code> commands (all thirteen built-ins including <code>/rename</code>, <code>/export</code>, <code>/open</code> and <code>/fork</code>, plus custom templates) and <code>@</code> workspace context; <code>+</code> + Build/Plan + <code>Meta / Muse Ember 1.1</code> + <code>Default</code> variant in the composer, project + path in its footer</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/composer-plus-menu.webp" width="100%" alt="TruongCode composer with the quiet + button open above it: a compact Add to prompt menu offering Commands with a / hint, Context with an @ hint, and Attach file…, above the Build/Plan, Meta / Muse Ember 1.1 and Default controls">
      <p align="center"><sub><b>Composer + menu</b> · Commands (<code>/</code>), Context (<code>@</code>) and Attach file… (native picker → workspace-relative <code>@path</code> mention); only real actions, no fake Images/Shell rows</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/command-palette.webp" width="100%" alt="TruongCode command palette: a centered 640px dialog over the dimmed workbench with the search query session, a Commands section listing New session, Home, Search sessions, Previous session, Next session, Rename session, Export session JSON, Fork session and Delete session… with platform shortcut hints at right, and a Recent sessions section listing Refactor the session store in aurora and TruongCode with relative times; the dimmed composer behind shows the + button, Meta / Muse Ember 1.1 model button and Default variant">
      <p align="center"><sub><b>Command palette</b> · <code>⌘K</code> / <code>⇧⌘P</code> searches 17 everyday commands (now including Fork session and Delete session…) + recent sessions across every project; arrows/Enter, Esc/click-away, context-aware disabled rows</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/session-actions.webp" width="100%" alt="TruongCode workbench with the active sidebar session row's ⋯ actions button open: a compact menu headed by the thread title with a Current badge, followed by Rename, Fork session and a red Delete session… item; the clean transcript and composer (+ Build/Plan, Meta / Muse Ember 1.1, Default) stay visible behind">
      <p align="center"><sub><b>Session actions</b> · hover/focus a session row → <code>⋯</code> menu with Rename, Fork session and Delete session… (Current marked; Delete opens a destructive confirmation)</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/home.webp" width="100%" alt="TruongCode Home view in the clean Codex Dark shell: sidebar with Home, Search sessions and New session navigation above the project switcher and session list; a Home heading with a New session button, a global Search sessions field, a Projects column listing TruongCode (current), aurora, tc-work and stat-lab with paths, session counts and last used times plus Open folder, and a Recent sessions column across projects grouped Today and Older">
      <p align="center"><sub><b>Home</b> · OpenCode-style Projects column + recent sessions across workspaces (Today / Older) with a global search field and <b>New session</b></sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/search-sessions.webp" width="100%" alt="TruongCode Search sessions view with a large autofocused search field containing readme, the summary 2 sessions matching readme, and two cross-project result rows with title, project name and relative time">
      <p align="center"><sub><b>Search sessions</b> · global title search across every project (mod+shift+f), result count, clear / no-results states and cross-workspace opening</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/start-a-thread.webp" width="100%" alt="TruongCode New thread screen with a centered What are we building? heading, four quiet one-line suggestion chips and the centered composer showing the + menu button, Build/Plan, the Meta / Muse Ember 1.1 model button and a Default reasoning-variant button, inside a clean sidebar with single-line session rows">
      <p align="center"><sub><b>Start a Thread</b> · airy centered OpenCode-style new-session screen with quiet suggestion chips and the composer's <code>Meta / Muse Ember 1.1</code> + <code>Default</code> variant</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/onboarding.webp" width="100%" alt="TruongCode guided onboarding Step 1 of 3: a searchable provider browser with Popular providers rows for Anthropic (Claude, Recommended), OpenAI (GPT), Google (Gemini), OpenRouter, Meta (Muse), DeepSeek, xAI (Grok) and Groq, each with icon, description and API-key hint; a Show all providers (13) button and a Custom OpenAI-compatible provider entry">
      <p align="center"><sub><b>Guided Onboarding · Providers</b> · searchable OpenCode-style provider browser: popular rows, Show all 13 providers, or a custom endpoint</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/onboarding-models.webp" width="100%" alt="TruongCode guided onboarding Step 2 of 3: Connect OpenRouter with an API key field, Get an API key link, a searchable model list showing 10 models with Claude Fable 5.2 selected and Recommended, Reasoning and context badges, plus Continue to workspace">
      <p align="center"><sub><b>Guided Onboarding · Models</b> · Step 2 key + searchable model picker (friendly label, raw ID, Recommended, Reasoning and context badges, model count)</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/onboarding-custom.webp" width="100%" alt="TruongCode custom OpenAI-compatible provider form: Provider ID ollama with slug helper, Base URL http://localhost:11434/v1, optional API key for local servers, Model IDs llama3.1:8b and qwen2.5-coder:32b, optional Context window 65536 and Continue to workspace">
      <p align="center"><sub><b>Guided Onboarding · Custom provider</b> · any OpenAI-compatible endpoint (Ollama, LM Studio, hosted gateway) saved to the user models.toml overlay</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/settings-updates.webp" width="100%" alt="TruongCode tabbed Settings view with General selected (tabs General, Permissions, MCP servers, Keyboard shortcuts), showing the Updates card with a signed GitHub Releases update available, plus the Workspace and Model & provider cards below">
      <p align="center"><sub><b>Settings · General</b> · tabbed Settings with signed GitHub Releases updates, workspace and provider/model cards</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/settings-permissions.webp" width="100%" alt="TruongCode Settings → Permissions tab: a legend for Allow — Runs silently, Ask — Prompts first and Deny — Blocks the action, a note that project opencode.toml can only narrow these rules and MCP is global-only, the global config path with Copy path, and seven permission rows (Read files, Edit files, Find files with a pattern-rule note, Search contents, Shell commands, Web fetch, Subagents) each with Allow / Ask / Deny radio buttons and the active choice highlighted">
      <p align="center"><sub><b>Settings · Permissions</b> · global Allow / Ask / Deny editor for the 7 canonical actions; changes save to the global config and apply to the running workspace immediately</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/settings-mcp.webp" width="100%" alt="TruongCode Settings → MCP servers tab: notes that project opencode.toml MCP entries are ignored and env/headers are never shown, the global config path with Copy path, and a read-only list with docs (HTTP, Enabled, URL) and linear (stdio, Disabled, command) rows">
      <p align="center"><sub><b>Settings · MCP servers</b> · read-only global server list (name, transport, enabled badge, command/URL) with config path copy; project MCP is ignored and secrets are never shown</sub></p>
    </td>
  </tr>
  <tr>
    <td colspan="2" valign="top">
      <img src="docs/screenshots/settings-shortcuts.webp" width="100%" alt="TruongCode Settings → Keyboard shortcuts tab: four grouped cards General, Sessions, Composer and Models with keycaps for the implemented shortcuts such as ⌘K palette, ⇧⌘F search, ⌘B Home, ⌘, Settings, ⌘T/⌘N new session, ⌥↑/⌥↓ sessions, ⌃R rename, Enter/Shift+Enter/⌘Enter, /model and a note that variants have no dedicated shortcut">
      <p align="center"><sub><b>Settings · Keyboard shortcuts</b> · read-only, platform-aware reference grouped General / Sessions / Composer / Models — only shortcuts this build implements</sub></p>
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
- Non-blocking async session titling using the cheap explore model, with a reasoning-model-safe 2048-token title budget, a 30-second detached timeout and a 60-character prompt fallback
- Model-aware system prompts mirroring OpenCode's optimizer: Muse Ember ids get the concise scope/final-answer addendum after the first line plus the Meta truthfulness/tool-use addendum, other Muse ids get the Meta addendum, non-Muse ids are unchanged, and AGENTS.md instructions always come last
- Workspace containment security layer: every file/search/write tool canonicalizes through `crates/tools/src/path_guard.rs`, rejects `../`, absolute and symlink escapes outside the workspace, snapshot restore never writes through symlinks, `webfetch` blocks automatic redirects, shell workdirs are workspace-contained, compound commands need explicit shell approval, bash output is capped at 2 MiB, and MCP/shell children get provider `*_API_KEY` env vars scrubbed
- Performance at scale: directory-diverse bounded `@` workspace index (plus a server-side `search_workspace_files` ranker), first-snapshot full seed followed by path-scoped incremental snapshots, single-JOIN message loading, SQL workspace-filtered session lists with an index, WAL + `synchronous=NORMAL`, and coalesced streaming deltas with plain-text streaming tails and memoized transcript components (8 KB stream main-thread cost ~1.3 s → ~0.27 s)

**Built-in tools (11)**

`read` (1-indexed lines, binary rejection, BLAKE3 tracker) · `write` (snapshot first, stale check) · `edit` (exact → line-trimmed → block-anchor fuzzy, ambiguity rejection, CRLF preservation) · `apply_patch` (atomic multi-file unified diff) · `bash` (portable-pty, process-group/Job Object cleanup, ANSI stripping, timeouts) · `glob` (mtime order) · `grep` (`file:line: content`, limits) · `list` · `webfetch` (5 MB cap, HTML→Markdown) · `todowrite` · `subagent`

**Storage, config and integrations**

- SQLite repository for sessions, messages/parts, permission approvals and snapshots
- Hidden-directory Git snapshots for multi-step undo in non-Git workspaces; never touches the user's `.git`
- PermissionEngine: globset rules with global-deny precedence and project rules that can only narrow (project-scope `Allow` is dropped; project `Ask`/`Deny` still apply), shell prefix allowlists do not cover compound commands, single FIFO prompt queue, auto-approve/non-interactive modes, persisted `AllowAlways`
- Lazy LSP diagnostics over stdio (`.rs`/`.ts`/`.py`), 500 ms post-change wait, silent when the server binary is absent
- MCP client: stdio + Streamable HTTP, 10 s startup timeout, parallel connections, `<server>_<tool>` namespacing exposed as normal tools; servers load only from the trusted global config (project `opencode.toml` MCP entries are ignored and cannot override global servers) and stdio children get provider `*_API_KEY` env vars scrubbed
- Two-layer config (`~/.config/opencode-rs/config.toml` + `./opencode.toml`), model catalog, AGENTS.md/commands/skills/system-prompt loaders: project permissions may narrow globals only, project MCP servers are ignored for workspace trust, and project model/mode defaults, `reasoning_effort` or `.opencode/system_prompt.md` overrides are still supported

**Desktop studio — Tauri 2 + React 19 + TruongTemplate Codex Dark**

- Shared Codex Dark studio shell from the TruongTemplate `theme.css`: 208px sidebar, 51px workspace header, neutral-gray surface ladder, monochrome primary actions and quiet semantic status pills; native macOS overlay titlebar with traffic lights and frameless Windows with 46×32 caption buttons; responsive down to the 960×640 minimum window (window minimum 940×620)
- Settings depth (T6.3): Settings is now a **tabbed** view — **General** (existing Updates, Workspace and Model & provider cards + current provider/model/workspace/variant summary; Change setup and Open workspace still open their existing dialogs and Cancel returns to Settings), **Permissions**, **MCP servers** and **Keyboard shortcuts** — in the same clean template card language, with roving-focus `role="tablist"`/`role="tab"`/`role="tabpanel"` keyboard support (ArrowLeft/Right, Home/End) and top-of-panel scroll reset on tab change. **Permissions** edits the seven canonical actions (`read` Read files, `edit` Edit files, `glob` Find files, `grep` Search contents, `shell` Shell commands, `webfetch` Web fetch, `subagent` Subagents) with a label, one-line description and an accessible Allow / Ask / Deny `role="radiogroup"` (semantic hints: Allow runs silently, Ask prompts first, Deny blocks the action). It shows the effective **global** setting, the global config path with **Copy path**, and a warning when an action uses pattern rules (`Replaces N pattern rules for this action with one rule`). Each click **auto-saves** via `set_permission(action, effect)` with pending/disabled states and a toast; while a turn is running the controls are disabled with a note and the host refuses cleanly (no cancellation); inline error + Retry for load/action failures. Backend `get_settings_overview` returns the global config path, the 7 permission rows (`action`, `effect`, `has_pattern_rules`, `pattern_count`) and the read-only global MCP list; missing global actions report `ask` (the engine fallback), a catch-all `*`/`**` pattern rule reports its effect, a uniform pattern table reports that effect, and a mixed table reports `ask` conservatively with `has_pattern_rules: true`. `set_permission` validates action/effect, writes only the global config (`[permissions] <action> = "allow|ask|deny"`), replacing that action's existing rules including the `bash` alias for `shell` and any pattern table for it while preserving other actions, other pattern tables, `default_model`, `reasoning_effort`, MCP servers and unknown keys; project `opencode.toml` is never touched (it can still only narrow; global Deny stays absolute). It then rebuilds/adopts the runtime for the same workspace/model/mode so the new permission engine is live immediately with session, transcript, model, mode and reasoning effort preserved (rollback + old runtime kept if the rebuild fails; choosing the already-effective simple rule is a no-op) and returns the refreshed overview. **MCP servers** is a read-only global list (name, normalized `stdio`/`http` transport, Enabled/Disabled badge, `command args…` or URL) with the config path + Copy path, honest empty state and guidance to edit the global config file — project `opencode.toml` MCP entries are ignored/never listed or auto-spawned, and `env`/`headers` values are never read into the overview or shown (no fake add/edit/toggle UI). **Keyboard shortcuts** is a read-only, platform-aware (macOS glyphs vs Ctrl/Alt) grouped reference — General, Sessions, Composer, Models — listing only implemented shortcuts (⌘K/⇧⌘P palette, ⇧⌘F search, ⌘B Home, ⌘, Settings, ⌘O/⇧⌘O project switcher, Esc close/stop, ⌘T/⌘N new, ⌥↑/⌥↓ sessions, ⌃R rename, Enter/Shift+Enter/⌘Enter, `/`, `@`, `/model`) with an explicit note that remapping is not available and reasoning variants have no dedicated shortcut. Settings remains reachable from the sidebar during loading/setup/ready; a runtime unavailable in loading/setup shows an honest "available once ready" state in Permissions/MCP.
- OpenCode-style onboarding & maximum model compatibility (T7): the bundled catalog now covers **13 API-key providers / 80 tool-capable chat models** — **Anthropic (Claude)** (Fable 5.2, Opus 5.5, Sonnet 5.5, Haiku 5.5, legacy Sonnet/Haiku 4.5), **OpenAI (GPT)** (GPT-6.3 Astra, 6.2 Sol, 6.1 Terra, 6 Luna/Sol, 5.6, legacy GPT-4.1), **Google (Gemini)** (Gemini 4 Neon/Hydrogen/Carbon/Argon, 3.8/3.5 Flash, 3.1 Flash-Lite), **OpenRouter** (10 popular models incl. `meta/muse-ember-1.1:free`, Claude, GPT, Gemini, DeepSeek, Qwen, Kimi, GLM, Grok, MiniMax), **Meta (Muse)**, **DeepSeek**, **xAI (Grok)**, **Groq**, **Mistral AI**, **Together AI**, **Fireworks AI**, **Cerebras** and **Vercel AI Gateway** — with model IDs, context/output limits, pricing and reasoning flags curated from the models.dev snapshot (existing `claude-sonnet-4-5`, `claude-haiku-4-5`, `gpt-4.1`, `muse-ember-1.1` kept). Onboarding is now a **three-step** flow in the same clean template language: **(1) Provider browser** with a `Search providers…` field (matches id, label and description, live count, clear button, honest no-match state + Clear search), a **Popular providers** 2-column grid of compact rows (icon, name, description, key hint + model count, **Recommended** on the first catalog provider only, **Key detected** badges, key-detected providers surfaced first), **Show all providers (13)** / Show fewer toggle, and a permanent **Custom OpenAI-compatible provider…** entry; **(2) Connect** keeps the password field with show/hide + **Get an API key** console link for all 12 hosted providers and the detected environment / saved-key row with **Change key** / **Use saved key** flows, and replaces the model dropdown with a **searchable model list** (search by label or raw id, `N of M models` count, friendly label + raw ID, Recommended, Reasoning and context badges, selected check, no-match + Clear search, recommended/configured-model default) — no long dropdown; **(3) Workspace** summarizes provider, chosen model (context + reasoning) and key readiness, keeps the editable folder input + native **Browse folder…** picker + validation, and **Start using TruongCode** completes setup without a restart; Back between steps preserves the key/model/draft, focus moves to each step heading, and reconfigure-from-Settings runs the same 3-step flow with **Cancel setup** back to Settings. The raw startup error stays in collapsed Technical details with a readable fallback card + Retry. **Custom providers**: the custom form collects Provider ID (normalized lowercase slug, e.g. `Ollama Local` → `ollama-local`; built-in IDs rejected; reusing a custom ID replaces it), Base URL (`http://`/`https://`, localhost allowed), optional API key, comma/newline-separated Model IDs (first becomes the default, deduplicated) and an optional Context window (default 128 000); client + host validate inline, and **Start** persists the provider/models into the user overlay `<config dir>/models.toml` (bundled providers are never copied, unrelated custom entries and overrides are preserved), writes `default_model` + safe read-only permission defaults to the global config, saves the key (or stores a local `local-no-key` placeholder so keyless Ollama/LM Studio endpoints work through the normal auth path) and opens the workspace on the first custom model. Custom providers then appear in setup/reconfigure and the composer model picker with a **Custom** badge and **Key optional** where relevant; a `models.toml` overlay is merged over the bundled catalog for onboarding, tool/model resolution and the runtime (providers overridden/appended by id, models merged by id; `OPENCODE_RS_MODELS` still replaces the whole catalog; malformed overlays are clean path-named errors). Env aliases `GOOGLE_API_KEY` (for Google) and `META_MODEL_API_KEY` (for Meta) are accepted alongside the canonical env vars, and the external-open allowlist now covers every provider console link. Reconfigure still returns to the workbench with **Setup saved — your new model is active.** and the setup info/catalog counts, tests and QA mocks were updated for all 13 providers.
- OpenCode-style shell & project switcher: the old bottom-left Workspace/Runtime/Mode/Model/Tokens resource card is gone — project, model and mode live with the composer and top-left, while status, token and cost badges stay top-right. A compact current-project button (folder icon + workspace basename + chevrons) sits under the brand and above New session, and the same button is repeated in the composer footer next to the full workspace path. Both (and the top-bar project crumb) open one fixed-portal recent-project menu listing workspaces discovered from top-level session history — current pinned first and marked, each row showing name, full path, top-level session count and last-used time, stale directories omitted, plus **Open folder…** which opens the existing workspace dialog with its native folder picker. Selecting a project runs the existing `open_workspace` flow and refreshes sessions, models, the composer `@`/slash menu and the recent-project list. The new `list_projects` command/`AppRuntime::list_projects()` groups `repository.list_sessions()` by workspace path into `{ path, name, session_count, updated_at }`, pins the current project, excludes missing directories (except current) and is covered by runtime grouping + IPC wire-shape tests.
- Clean, OpenCode-like workbench: the default session view is transcript-only — no avatar, assistant name, timestamp, streaming label, per-turn usage footer, normal "Turn complete" banner or duplicate large title/path header. The 51px top bar carries the `ProjectName / Session title` breadcrumb on the left (project crumb opens the project menu) and, on the right, only a subtle `Running` indicator while busy, one compact usage meta (`10.7k · $0.0506`, hidden at zero and detailed in its tooltip), diagnostics/warnings when non-zero, and quiet icon-only **Undo**/**Inspector** buttons (aria-label + tooltip; the Inspector icon shows a small dot when a diff is selected). Normal completion is silent; cancelled/max-steps/error turns keep their notices, and allowed-once/denied permission notices stay as quiet lines. Build/Plan, the **Provider / Friendly Model** button (`Meta / Muse Ember 1.1`) and — for reasoning models — a separate reasoning-variant button (`Default` / `Low` / `Medium` / `High` / `XHigh` / `Max`) live in the composer toolbar (Send/Stop alongside, disabled/busy states intact); `/model` opens and focuses the grouped model menu and `/plan`/`/build` update its segmented control. Dropdowns use a shared fixed-position helper that flips upward near the bottom of the window and stays in viewport, verified unclipped at 1440×920 and 940×640.
- OpenCode-style navigation: the sidebar's primary nav is **Home**, **Search sessions** and **New session** with lucide icons, quiet shortcut hints (`⌘B` / `⇧⌘F` / `⌘T`; `Ctrl+…` elsewhere) and active states, followed by the compact current-project switcher, the current workspace's scrollable **single-line** session list (icon + truncated title; mode/last-used meta in the row tooltip; subagent children stay nested) and a quiet Settings + version footer. The inline sidebar search field is gone — global search lives in the dedicated Search sessions view. Settings stays reachable while loading, in setup and when ready. Shortcuts: **mod+k** / **mod+shift+p** command palette, **mod+shift+f** Search sessions, **mod+b** Home toggle (from Settings/Search → Home; from Home → workbench), **mod+t** and **mod+n** new session, **mod+,** Settings, **mod+o** / **mod+shift+o** recent-project switcher, **alt+up / alt+down** previous/next top-level session in the current workspace (ignored inside text fields), **Ctrl+R** rename current session, **Esc** stops a running turn when no menu/dialog/palette is open.
- Command palette (T5.2): **mod+k** or **mod+shift+p** opens a centered ~640px modal dialog (`Command palette`; auto-focused combobox placeholder `Search commands and sessions…`). It searches everyday **Commands** by name, description and keywords and **Recent sessions** across every project by title or project name; each section renders only when it has matches, with a `No matching commands or sessions` empty state + clear action. Seventeen actions with subtle lucide icons and platform shortcut hints: **New session** (`⌘T`), **Home** (`⌘B`), **Search sessions** (`⇧⌘F`), **Previous session** (`⌥↑`), **Next session** (`⌥↓`), **Open project…** (`⌘O`), **Settings** (`⌘,`), **Rename session…** (`⌃R`), **Export session JSON**, **Fork session**, **Delete session…**, **Undo latest snapshot**, **Show/Hide inspector**, **Switch to Plan/Build mode**, **Compact context**, **Open model menu**, **Focus composer**. Context-dependent rows (no active session; fork/delete/rename/export/inspector with no session; undo/mode/compact during a busy turn; mode in read-only Explore) stay visible but `aria-disabled` with a reason and are skipped by keyboard navigation. Delete session… opens the same destructive confirmation dialog as the row menu (and the `/fork` slash command mirrors Fork session). `ArrowUp`/`ArrowDown` wrap, `Home`/`End` jump, `Enter` runs the active row, mouse hover/click works, `Esc`/click-away/backdrop dismisses and restores the previously focused element; running a command or opening a session hands focus to that action instead. Opening the palette refreshes the Home overview; recent sessions open cross-workspace via `open_session_anywhere` (or load in place when they are in the current workspace), land in the workbench and keep the inspector closed. A permission prompt arriving while the palette is open dismisses the palette and takes focus; the palette is guarded while setup, template dialogs or an update install are active. A footer shows ↑↓/↵/esc hints.
- Rename & export session (T5.2): **Ctrl+R** (Ctrl on every platform, like OpenCode; Cmd+R is swallowed so the window never reloads), the palette's Rename/Export commands and `/rename` / `/export` share two new host commands. `rename_session(title)` trims and validates non-empty ≤120-character titles on both sides, updates the active session through the repository title machinery (bumping `updated_at`) and returns a ready `WorkspaceSnapshot`, so sidebar, top-bar breadcrumb and Home update together while model/mode/messages stay intact. The template focus-trapped **Rename session** dialog is prefilled with the current title (focused + selected), Enter saves, Esc cancels, empty/over-long titles show inline errors without calling the host, Save disables while saving, server errors stay inline, and focus returns to the composer. Ctrl+R with no active session toasts; palette rows disable with `No active session`. `export_session_json()` returns pretty, deterministic JSON — session metadata, `workspace_path`, and every stored message with its parts (text, tool calls/results, step meta, compaction; no wall-clock `exported_at`, so unchanged sessions export byte-identically) — which the UI copies via `copyToClipboard` with a `Session JSON copied to clipboard` toast; failures toast cleanly. Export is clipboard-only (no file download).
- Home & global Search sessions: **Home** is a quiet two-column overview on one surface (no cards or dashboards) — a **Projects** list (icon, name, current marker, full path, top-level session count, last-used time; click switches project via `open_workspace` into the workbench) with an **Open folder…** row that opens the workspace dialog, and a **Recent sessions** column across every project grouped **Today / Older** (newest first, capped at 8 per group; title, project name, relative time; click opens that session in its workspace). A search field at the top submits into the **Search sessions** view (or press **mod+shift+f** from anywhere), which autofocuses a large input and filters all top-level sessions across projects by title (case-insensitive, result count, clear button, Escape clears, friendly no-results state, recent sessions when the query is empty). Opening a row calls the new `open_session_anywhere(session_id)` IPC command, which switches the runtime to the session's workspace when needed and returns a ready snapshot; `get_home_overview` returns the `list_projects` grouping plus newest-first top-level sessions across listed projects (host-capped at 200, stale workspaces excluded). Home/Search refresh on entry and after bootstrap, workspace/session switches, new sessions, turns and title updates; both have loading, inline error + Retry states, and the top bar stays breadcrumb-only (`Home` / `Search sessions`) with no workbench actions.
- OpenCode-style composer: the `Ask anything, / for commands, @ for context…` placeholder opens a compact Codex Dark popup directly above the input — `/` lists slash commands (filtered by name and description), `@` fuzzy-matches workspace files at the caret (case-insensitive substring first, then subsequence ranking). Arrow keys cycle, `Enter`/`Tab` select without sending, `Esc` or clicking away closes, mouse selection keeps focus, the popup renders up to 16 slash rows in a 440px-capped surface whose inline max-height is clamped to the space above the composer, so all thirteen built-in desktop commands plus custom rows stay visible on a bare `/` at 1440×920 and still fit (or scroll inside the popup) at 940×640 without clipping. Built-ins are `/plan`, `/build`, `/compact`, `/undo`, `/new`, `/review`, `/init`, `/settings`, `/model`, `/rename`, `/export`, `/open` and `/fork`, plus custom `.opencode/commands/*.md` templates: direct commands reuse the existing handlers, while `/review`, `/init` and custom templates only fill the editable draft. `/compact` calls `compact_now`, resyncs and surfaces the compaction notice; `/model` opens and focuses the composer model dropdown; `/rename` opens the rename dialog (clearing the slash draft), `/export` copies the session JSON to the clipboard and clears the draft, `/open` opens the command palette with its search focused, and `/fork` forks the active session (clearing the draft, toasting `Session forked.`). The new-session alias `/clear` and the TUI-only `/sessions` stay out of the desktop menu. The footer shows only the project switcher + workspace path, with no persistent shortcut hints (Enter / Shift+Enter / ⌘/Ctrl+Enter live in the textarea tooltip + aria) and only a subtle status while busy or syncing.
- Session row actions, fork/delete and the composer "+" menu (T6.2): every sidebar session row reveals a quiet **⋯** button on hover/focus; it opens a compact portal menu listing **Rename**, **Fork session** and **Delete session…** with the active thread marked **Current**, its title/meta header, arrow/Home/End/Enter/Esc/Tab keyboard handling, click-away/focus-out dismissal, aria menu semantics and focus restored to the ⋯ button on Esc. Opening the menu never selects the row. **Rename** reuses the existing modal (a non-active row is activated first so the modal edits that thread); **Fork session** calls `fork_session(session_id?)`; **Delete session…** opens a template `alertdialog` naming the thread, warning that its messages and snapshots cannot be recovered (unrecoverable copy differs for active vs non-active targets), with initial focus on **Cancel** so Enter never confirms — Delete requires the explicit danger button; errors stay inline, busy disables both buttons, and cancel/success return focus to the composer. Archive is intentionally not offered (there is no backend archive — nothing is faked). Backend **`fork_session(session_id?)`**: forks any session in the current workspace (or the active one), copies all messages in order with fresh message UUIDs and every part preserved (text, tool calls/results, step metadata, compaction), keeps tool-call ids within the fork and remaps compaction pointers to the copied message ids, inherits mode/model/workspace, titles `"{title} (fork)"` (truncated to 120 chars; untitled → `Untitled session (fork)`), makes the fork active and returns a ready snapshot; source untouched; snapshots are not copied (approvals are workspace-scoped); empty histories fork cleanly; unknown/malformed/cross-workspace ids are clean errors. Backend **`delete_session(session_id)`**: validates the target belongs to the active workspace (foreign-workspace sessions are never touched), cancels and awaits a busy turn when deleting the active session, deletes via the repository (`ON DELETE CASCADE` removes messages, parts, snapshots and subagent children), activates the newest remaining top-level thread and loads its transcript, or returns the clean new-thread state (`session: null`) when none remain; deleting a non-active session keeps the active thread intact and is refused with a clean error while a turn is running; deleting an active child's parent cascades and runs the same fallback. **Palette** now has 17 commands — Fork session and Delete session… (disabled without a session) — and `/fork` joins the desktop slash commands (13 built-ins). **Composer `+` menu**: a quiet `+` button sits left of Build/Plan/model and opens an upward portal menu with only real actions — **Commands** (`/`, inserts `/` and opens the slash popup), **Context** (`@`, inserts `@` and opens the file-mention popup) and **Attach file…** (native file picker through the existing `dialog:allow-open` capability, then `workspace_relative_path` canonicalizes + enforces containment and returns a `/`-separated relative path, inserting `@relative/path ` at the caret with a separating space when needed; cancel is a silent no-op, outside-workspace/missing/symlink-escape paths toast `Could not attach the file: …` and insert nothing; plain browser preview falls back to inserting `@` and opening the context picker; no fake Images/Shell rows and no Ctrl+U shortcut). `workspace_relative_path(path)` is read-only and rejects outside/missing/workspace-folder inputs. Fork/delete refresh projects + Home overview and toasts `Session forked.` / `Session deleted.`.
- Model labels, grouped picker and reasoning variants (T6.1): the composer's model button reads **`Provider / Friendly Model`** — `Meta / Muse Ember 1.1`, `Anthropic / Claude Sonnet 4.5`, `OpenAI / GPT-4.1` — with friendly provider labels, while the raw catalog id stays in the button tooltip (and option values). The model dropdown is **grouped under provider headings** (`Meta`, `Anthropic`, `OpenAI`), shows friendly row names, checks the current model, and keeps the existing keyboard/outside-click/portalled upward-flip behaviour; picking a model updates the active session and is remembered as global `default_model` (project default still wins). A model switch **resets the reasoning variant to that model's default** (Default) and updates the variant control's availability. Reasoning-capable models — Anthropic extended-thinking models (`supports_thinking = true`) and the `meta` provider (Muse Ember, even with `supports_thinking = false`) — expose a separate compact **variant** button next to the model (`Default`, `Low`, `Medium`, `High`, `XHigh`, `Max`) that opens the same compact upward menu with a check on the current variant; non-reasoning models such as GPT-4.1 hide it. Selecting a variant calls the new `set_reasoning_effort` IPC command, shows an `Applying…` pending trigger, toasts `Reasoning variant: High.` and updates from the returned snapshot; invalid/unsupported variants are rejected cleanly. Variants are catalog-driven: `ModelDto.reasoning_variants` lists `Default` first then Low–Max (only Default for non-reasoning models), and snapshots / `SessionDetail` carry `reasoning_effort` (`null` = Default) plus `reasoning_variants`. The choice is persisted globally as top-level `reasoning_effort = "low" | "medium" | "high" | "xhigh" | "max" | "default"` in `~/.config/opencode-rs/config.toml` (missing key = Default for backward compatibility, `default_model`/permissions/other keys preserved, bad values are clean config errors) and applied by `Runtime::build` only when the active model supports it — persisted values unsupported by the current model fall back to Default safely. Model switches reset to Default and persist that reset. `RuntimeOptions`/`Runtime` gained `reasoning_effort` + `with_reasoning_effort`, wired into `AgentRunnerConfig::with_reasoning_effort` (main + Explore subagent runners). `ReasoningEffort` gained `XHigh` (`xhigh`) and `Max` (`max`); Anthropic maps `XHigh → 12_000`, `Max → 16_000` thinking budget (clamped below `max_tokens`) and OpenAI-compatible Chat Completions forwards `reasoning_effort: "xhigh" | "max"`. No per-model variant memory: one global last-used variant applies to any model that supports it, and a model switch resets it.
- Clean workbench transcript: streaming text appears incrementally as plain text (coalesced ~20 updates/s) and renders through the sanitized Markdown pipeline once the block completes (marked + DOMPurify allowlist, lazy Shiki highlighting with copy buttons, no per-token re-parse); user messages sit in a right-aligned bubble while assistant prose starts flush on one centered reading column (~820px). Tool runs collapse by default into a bare, borderless OpenCode-style line — `Used 4 tools · Read ×2, Edit, Bash`, or `Using Bash…` with a spinner while running — with a chevron that reveals compact rows (status, name, summary, duration, expandable output preview); clicking a row opens it in the inspector, a quiet `View diff` link selects the newest diff and opens the inspector without expanding, `todowrite` rows are hidden (the working plan stays in the inspector), and a failed tool shows `N failed` and auto-expands its rows. A quiet icon-only **Copy** button (Copy/Check/X, aria-label + tooltips, ~1.6s Copied feedback, hidden-textarea fallback; always in the DOM and revealed on hover/focus) copies only assistant prose; reasoning and **Context compacted** disclosures stay collapsed and subtle.
- On-demand slide-over inspector drawer: closed by default at every width (and never auto-opened when a diff lands — the newest diff is selected in state instead). It opens from the top-bar Inspector icon, a tool row or `View diff`, keeps the selected call across close/reopen, auto-follows newer diffs only while open, and shows selected tool status/duration/target, arguments, output/error and unified diff with add/remove tints, plus working-plan progress, LSP diagnostics and workspace warnings. At narrow widths it takes the right 320px column so it never covers the composer or top-bar controls.
- Permission alertdialog (allow once / always allow / deny, focus-trapped, `y`/`a`/`n`/`Esc`), session switching, new session, composer Build/Plan segmented control and model dropdown, top-bar Undo/Inspector icons, and a workspace dialog with a native folder picker. A new thread opens on an airy OpenCode-style empty state (`What are we building?` with four one-line suggestion chips) with the composer centered beneath it; clicking a chip fills and focuses the composer without sending.
- Thin invoke commands (`send_prompt`, `cancel_turn`, `reply_permission`, `switch_mode`, `list_sessions`, `list_projects`, `get_home_overview`, `open_session_anywhere`, `rename_session`, `export_session_json`, `undo_snapshot`, `get_composer_menu`, `compact_now`, `get_setup_info`, `complete_setup` and bootstrap/session/model/workspace helpers) with all business logic in the in-process Rust `AppRuntime`; AgentEvents forwarded on the `agent-event` channel — zero sidecar
- In-app updates from signed GitHub Releases in Settings: update feed check, release notes, inline restart confirmation, throttled download progress, signature-verified install and Dock-safe relaunch; external links go through the shell plugin with `shell:allow-open` scoped to the Releases URL plus the Anthropic and OpenAI API-key consoles (never raw `updater`/`process` permissions), and native folder selection goes through `tauri-plugin-dialog` with only `dialog:allow-open` granted

## Install

Grab the latest installer from [GitHub Releases](https://github.com/iant4093/TruongCode/releases/latest):

- **macOS (Apple Silicon):** [TruongCode-macOS.dmg](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-macOS.dmg) — open the DMG and drag TruongCode into Applications.
- **Windows (x64):** [TruongCode-Windows-Setup.exe](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-Windows-Setup.exe) — run the NSIS installer.

The macOS app is ad-hoc signed, not Apple-notarized: on first launch, right-click TruongCode → **Open** (or allow it under **System Settings → Privacy & Security → Open Anyway**). The Windows installer is not Authenticode-signed, so SmartScreen may ask you to confirm via **More info → Run anyway**. Every release ships `SHA256SUMS`, and the desktop app can check the signed release feed and install later releases in place.

**Desktop first run.** Launching TruongCode opens a guided three-step setup inside the regular desktop shell: search the 13-provider catalog (Anthropic, OpenAI, Google Gemini, OpenRouter, Meta, DeepSeek, xAI, Groq, Mistral, Together AI, Fireworks AI, Cerebras, Vercel AI Gateway — 80 curated models) or pick **Custom OpenAI-compatible provider…**, paste an API key (or reuse one already present in the provider's env var such as `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`/`GOOGLE_API_KEY`, `OPENROUTER_API_KEY`, `GROQ_API_KEY`, etc., or saved in `~/.local/share/opencode-rs/auth.toml`), search/select a model, and pick a workspace folder with the native **Browse folder…** picker before pressing **Start using TruongCode**. Custom providers can be keyless local servers (a local placeholder key is stored so keyless Ollama/LM Studio/vLLM endpoints work) and are persisted to `<config dir>/models.toml` (the user catalog overlay merged over the bundled `config/models.toml`) so they survive restarts and show up in setup/reconfigure and the composer model picker. The app saves the key to the local auth store and writes `default_model` plus safe read-only permission defaults to `~/.config/opencode-rs/config.toml`, opens the workspace and drops you straight into the workbench — no config files to edit, no CLI commands, no restart. Existing config keys and permission rules are preserved; unusual startup failures stay in collapsed technical details, with a readable fallback card and Retry if the setup info itself cannot load. The CLI's `opencode-rs auth set` and manual config remain available for terminal users.

Requirements for building from source: **Rust 1.94 or newer** (CI pins 1.94.0), Git, a C toolchain (bundled SQLite), and **Node 22+** for the desktop app.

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

Install a release, or build from source with `npm run app:dev` / `npm run app:build` as described under **Build locally**.

## Tech stack

| Area | Technologies |
| :--- | :--- |
| Core | Rust 1.94 workspace, Tokio, serde, thiserror, async-trait |
| Providers | Anthropic Messages API + OpenAI-compatible Chat Completions over SSE (`reqwest` rustls, `eventsource-stream`) |
| Tools | `ignore`, `grep-searcher`, `grep-regex`, `globset`, `similar`, `blake3`, `portable-pty`, `strip-ansi-escapes`, `htmd` |
| Storage | SQLite via `rusqlite` (bundled), hidden-directory Git snapshots |
| Terminal UI | `ratatui`, `crossterm`, `clap`, `syntect` |
| Integrations | `lsp-types` JSON-RPC over stdio, MCP stdio + Streamable HTTP client, `toml`, `directories` |
| Desktop | Tauri 2 + signed updater + dialog plugin, React 19, TypeScript, Vite, lucide-react, shared TruongTemplate Codex Dark `theme.css`, Shiki, marked, DOMPurify, Vitest |
| Delivery | GitHub Actions on macOS + Windows (Node 22 + Rust 1.94), Dependabot, SHA-pinned Actions |

## Build locally

```sh
git clone https://github.com/iant4093/TruongCode.git
cd TruongCode

# Desktop studio (Tauri 2 + React 19; embeds the built frontend)
cd apps/desktop
npm ci
npm run app:dev        # hot-reload development window
npm run app:build      # signed local release: bundles + latest.json

# CLI + terminal UI
cd ../..
cargo build --workspace --locked
cargo run -p opencode-tui --bin opencode-rs -- --help
```

`npm run app:build` loads the updater signing key from `TAURI_SIGNING_PRIVATE_KEY` (or `TAURI_SIGNING_PRIVATE_KEY_PATH`), falling back to `~/.tauri/truongcode.key` (`npx tauri signer generate -w ~/.tauri/truongcode.key`); the key stays outside the repo. It builds with updater artifacts enabled, collects bundles from the workspace-root `target/release/bundle` (override the version with `-- --config '{"version":"0.1.99"}'`, add notes with `-- --notes "..."`) and writes a signed `latest.json`. Never commit the private key or `TAURI_SIGNING_PRIVATE_KEY`.

The repository follows [TruongTemplate](https://github.com/iant4093/TruongTemplate) for repo hygiene, README layout, the shared app-icon palette, the CI security baseline and the desktop studio design system: React 19 + Vite + lucide-react on the shared neutral-gray Codex Dark `theme.css` and the shell/window-chrome conventions used by TruongSync, TruongStream, TruongPaper and TruongPhoto. The terminal UI keeps its own original **Copper Tide** theme. `AGENTS.md` carries the repository rules.

## Tests

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked                     # 642 tests
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked

cd apps/desktop
npm test                                            # 378 Vitest tests
npm run check                                       # tsc --noEmit
npm run build
```

Provider cassette tests, the headless read→edit→bash→undo→compact gate, tool/storage/permission/snapshot suites, the full CLI and TUI state/render suites, and the Tauri runtime/IPC tests (including `list_projects`, `get_home_overview`, `open_session_anywhere`, `rename_session`, `export_session_json`, `set_reasoning_effort`, `fork_session`, `delete_session`, `workspace_relative_path`, `get_settings_overview`, `set_permission`, custom-provider `complete_setup`, `get_composer_menu`, `compact_now`, the streaming delta coalescer, workspace-index coverage, snapshot staging/message JOIN performance, security containment regressions, and the desktop palette commands/filtering/navigation, session-action/delete-confirm copy helpers, settings tab/permission/shortcut helpers, session-title validation, Home grouping/search, adjacent-session, composer/`@file`, project-menu/popover, tool-summary grouping, provider/friendly model labels + grouped options, reasoning-variant state/validation, turn-copy and clipboard helpers; plus fork history fidelity + compaction remap, delete active/non-active/busy/cascade/foreign-workspace tests, workspace-relative path containment + symlink-escape tests, settings overview (global-only permissions, pattern-table reporting, MCP secret redaction, project MCP ignored), live permission decisions (Allow silent / Deny blocked / Ask prompts), busy/invalid permission refusal, config preservation/rollback and IPC wire tests, expanded-catalog sanity (13 providers / 80 models, unique ids, limits, endpoints), user `models.toml` overlay merge/replace/malformed/external-override precedence, custom-provider validation/normalization/preservation/key-optional/local-placeholder/runtime-use/IPC-wire tests and onboarding browser/model-search/custom-form helper tests, `ReasoningEffort` serde/Anthropic budget/OpenAI `xhigh`/`max` wire tests and config `reasoning_effort` parsing/merge/default tests) are all deterministic and offline.

## Evaluations and audits

**Harness comparison — Muse Ember 1.1, 2026-12-15.** A hidden-grader benchmark ran 8 independent coding tasks × 2 trials × both harnesses (32 fresh-workspace CLI runs; paired A/B, same model, isolated XDG/state; shared host; 300 s per-run cap). Tasks covered bugfix, multi-file feature, debug/test loop, refactor, security fix, spec implementation, long-context repo change and read-only comprehension.

| Metric (2 trials/task) | TruongCode | OpenCode |
|---|---:|---:|
| Graded task success | **16/16** | **16/16** |
| Clean strict-scope pass | 15/16 | 15/16 |
| Finished within 300 s cap | 14/16 | **16/16** |
| Median wall time | 20.4 s | 20.0 s |
| Mean wall time | 53.8 s | **28.7 s** |
| Median total tokens / run | **44.5k** | 74.2k |
| Median tool calls / run | **11.5** | 13.5 |
| Out-of-scope discipline failures | 1 (README in debug task) | 1 (same task) |

TruongCode matched graded correctness and used 39% fewer tokens with fewer tool calls; it was faster on 4/8 tasks and within noise (~4%) on refactor, but slower on feature/spec tasks and hit the 300 s cap on both `security-safeio` trials — the edits already passed all 9 hidden tests, the model was still exploring `fnmatch` edge cases when killed. After adding the Muse prompt addendum parity, a single retrial of that same task on main finished in **130 s**, 9/9 hidden tests, 15 steps / 20 tool calls and 18.5k completion tokens (vs ~40–43k). OpenCode's new desktop sessions default to the `max` reasoning variant while TruongCode currently uses the provider's default chat-completions effort; the primary table compares OpenCode's CLI default variant. A separate OpenCode `#max` subset (3 tasks × 2 trials) graded 6/6, 5/6 within budget, median 279.8k total tokens — much heavier, reported separately and never pooled. The benchmark itself caught and excluded one invalid phase caused by a stale `PWD` in the harness driver (OpenCode default-service binds to `$PWD`); the clean phase verified 0 workspace-directory mismatches and 0 hidden-test/harness accesses, and TruongCode's workspace resolution was correct throughout. Full raw results/reports are in the local `TASKS.md` history and `/tmp/tc-eval-lab/reports` during the audit session.

**General performance & scalability** (Apple M3 Max, release builds; before/after same-host probes):

- **Startup/footprint:** CLI cold start ~6–8 ms vs OpenCode ~45 ms; desktop app bundle **19 MB** and idle ~117 MB RSS vs OpenCode's 762 MB Electron app and ~720 MB summed RSS.
- **Workspace `@` index:** bounded, directory-diverse selection now returns files from `apps/`, `crates/`, `docs/`, `src/` and `tests/` (before, a 10k-file repo returned 200/200 files from `apps/desktop` only); 500/2k/10k/50k tracked files = **4.5/4.9/9.5/20.5 ms**, and the `search_workspace_files` ranker gives exact deep matches (10k: ~11–14 ms).
- **Snapshots:** first snapshot still seeds the full tree; later snapshots stage only touched paths. Incremental single-file edit on 10k files went **44.5 → 24.6 ms**; a cold seed is ~4.5 s.
- **SQLite:** message loading is a single LEFT JOIN (2k messages/4k parts: **13.3 → 5.6 ms** on 1k DB, **14.7 → 6.8 ms** on 5k); session lists use `WHERE workspace_path` + an idempotent index (0.68 ms for 1k matching rows at 5k sessions); WAL + `synchronous=NORMAL` cut appends **0.54 → 0.085 ms**.
- **Streaming UI:** coalesced deltas + plain-text streaming tails + memoized cards cut an 8 KB stream's main-thread cost **1298 → 268 ms** (4.85×) and 16 KB **3833 → 652 ms** (5.9×); React commits for an 8 KB stream fell from 521 to 58, with no long tasks. Final Markdown, code copy and sanitization are unchanged at block completion.

**Security & supply chain.** An independent adversarial audit found 1 critical, 3 high, 4 medium, 7 low and 3 info findings. The critical/high issues and key mediums are fixed and regression-tested: project `opencode.toml` can no longer auto-spawn MCP servers or override trusted global ones; project permissions are narrowing-only; all file/search/write tools canonicalize through `path_guard` and reject `../`, absolute and symlink escapes; snapshot restore never writes through symlinks; `webfetch` blocks automatic redirects; shell allowlists no longer cover compound commands, workdirs are contained, provider `*_API_KEY` env vars are scrubbed from shell/MCP children and bash output is capped at 2 MiB. Verified before/after: a malicious project MCP marker no longer executes on runtime open, and a real `read /etc/hosts` tool call via Muse returns *“path resolves outside the workspace”* with no host content. `cargo audit` and `npm audit` report 0 vulnerabilities (5 unmaintained transitive warnings noted), and gitleaks found no secrets. Remaining hardening items: Apple notarization, loopback/private-IP SSRF policy for explicitly allowed fetches, 0600 data-at-rest/spill permissions, Markdown link routing through the shell allowlist, `affected_paths` CWD consistency — listed in the audit report.

## CI and releases

Pull requests and pushes to `main` run [CI](.github/workflows/ci.yml) on macOS and Windows: Node 22 builds the desktop frontend, then rustfmt, strict Clippy lints across all workspace targets, and the workspace unit/integration tests. Actions are pinned to commit SHAs and Dependabot checks them weekly.

The `installers` job runs after the Rust matrix: macOS builds `app,dmg` bundles and Windows builds the `nsis` installer, then collects canonical assets — `TruongCode-macOS.dmg`, `TruongCode-macOS.app.tar.gz`, `TruongCode-Windows-Setup.exe` and their updater `.sig` files when the signing secret is configured — and uploads them as workflow artifacts. Ordinary pushes and pull requests build and upload these installers but never publish a release.

Publishing is explicit: run the workflow via `workflow_dispatch` on `main` with `publish` enabled. The `release` job downloads the artifacts, refuses to publish unless both platform artifacts and non-empty updater signatures are present, generates `latest.json` (the `darwin-aarch64` and `windows-x86_64` entries used by the in-app updater), writes `SHA256SUMS`, derives release notes from commit messages and creates the latest GitHub Release `v<base>.<run_number>` with `gh release create`. The updater endpoint is `https://github.com/iant4093/TruongCode/releases/latest/download/latest.json` and every download is verified against the minisign public key in `apps/desktop/src-tauri/tauri.conf.json`.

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
├── apps/desktop/        Tauri 2 desktop host + React 19 / Codex Dark UI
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
