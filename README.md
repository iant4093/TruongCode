<div align="center">

<img src="public/app-icon.png" width="96" alt="TruongCode app icon">

# TruongCode

A native AI coding workbench for macOS and Windows. Plan changes, edit code, and review diffs from the desktop app or your terminal.

[Download for macOS](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-macOS.dmg) · [Download for Windows](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-Windows-Setup.exe) · [Releases](https://github.com/iant4093/TruongCode/releases) · [Build status](https://github.com/iant4093/TruongCode/actions) · [Report an issue](https://github.com/iant4093/TruongCode/issues)

[![Download for macOS](https://img.shields.io/badge/Download_for_macOS-0A84FF?style=for-the-badge&logo=apple&logoColor=white)](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-macOS.dmg)
[![Download for Windows](https://img.shields.io/badge/Download_for_Windows-0A84FF?style=for-the-badge&logo=windows&logoColor=white)](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-Windows-Setup.exe)

![Tauri](https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white)
![React](https://img.shields.io/badge/React-19-61DAFB?logo=react&logoColor=black)
![Rust](https://img.shields.io/badge/Rust-1.94%2B-000000?logo=rust&logoColor=white)
![Platforms](https://img.shields.io/badge/platforms-macOS_(Apple_Silicon)_%7C_Windows_x64-555555)
[![CI](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml/badge.svg)](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml)

</div>

---

TruongCode brings the [OpenCode](https://github.com/anomalyco/opencode) workflow to a Rust desktop app and a standalone terminal client. Open a project, choose a provider and model, then ask the agent to trace a bug or make a change. You can resume the same conversation in either interface.

Session history and undo snapshots stay on your machine. The model provider you choose receives your prompts and the context you share. Use Plan or Explore for read-only work and switch to Build when you're ready to edit.

## Screenshots

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/screenshots/workbench.webp" width="100%" alt="Project sidebar and coding conversation with the model picker below the prompt">
      <p align="center"><sub><b>Workbench</b> · move between projects and conversations</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/screenshots/permission-accept-all.webp" width="100%" alt="Permission dialog showing the file targeted by an edit">
      <p align="center"><sub><b>Permissions</b> · inspect an action before it runs</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/screenshots/review-pane.webp" width="100%" alt="Review panel showing changed files and a code diff">
      <p align="center"><sub><b>Review</b> · check the changes alongside the conversation</sub></p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/screenshots/settings-about.webp" width="100%" alt="About page with version and update controls">
      <p align="center"><sub><b>Settings &amp; Updates</b> · check for signed updates</sub></p>
    </td>
  </tr>
</table>

## Features

**Coding with agents**

- Choose Anthropic, OpenAI, or a compatible endpoint and save model presets.
- Attach files, images, or PDFs and quote specific lines from a diff or terminal.
- Delegate work to subagents, queue follow-ups, and extend the available tools with MCP servers.

**Working locally**

- Search, fork, and resume conversations across the desktop app and terminal.
- Run commands, inspect diagnostics, and preview changes in the built-in browser.
- Review diffs, leave comments, and undo or redo edits with Git snapshots.

## Install

Download the latest build from [GitHub Releases](https://github.com/iant4093/TruongCode/releases/latest). On first launch, choose a provider, model, and project folder.

**macOS** (Apple Silicon)

Open [TruongCode-macOS.dmg](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-macOS.dmg) and drag TruongCode into Applications. The app is ad hoc signed and has no Apple notarization. If macOS blocks the first launch, verify the download against `SHA256SUMS` before using **System Settings › Privacy & Security › Open Anyway**.

**Windows** (x64)

Run [TruongCode-Windows-Setup.exe](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-Windows-Setup.exe). The installer can download WebView2 if needed. It has no Authenticode signature, so SmartScreen may ask for confirmation.

For subsequent updates, open **Settings › About › Check for Updates** to review release notes and install a signed update.

**Terminal**

Extract the [macOS archive](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-CLI-macOS-arm64.tar.gz) or [Windows archive](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-CLI-Windows-x64.zip) into a directory on your `PATH`. Run `opencode-rs` in a project or use `opencode-rs --help` for commands. Install Git for snapshots and worktrees.

## Tech stack

| Area | Technologies |
|---|---|
| Desktop | Tauri 2, React 19, TypeScript, Vite, WKWebView and WebView2 |
| Terminal | Ratatui, Crossterm, Clap |
| Runtime | Rust, Tokio, SQLite, Git, LSP and MCP |
| Delivery | GitHub Actions, macOS DMG, Windows NSIS, signed Tauri updates |

## Build locally

Install **Rust 1.94+**, **Node.js 22.12+**, Git, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your platform. From the repository root, run

```bash
cargo build --locked -p opencode-tui --bin opencode-rs

cd apps/desktop
npm ci
npm run app:dev
```

For a local installer without updater signing, run `npm run tauri -- build --config '{"bundle":{"createUpdaterArtifacts":false}}'` in `apps/desktop`. Maintainers can use `npm run app:build` with the matching updater key.

## Tests

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked

cd apps/desktop
node --test scripts/artifacts.test.mjs
npm run check
npm test
npm run build
```

## CI and releases

[CI](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml) checks the frontend, runs Rust tests on macOS and Windows, builds both installers and CLI archives, and tests a Windows installation.

Successful pushes to `main` publish `v<major>.<minor>.<run number>` on GitHub Releases. CI verifies both update signatures before publishing the installers, CLI archives, macOS update bundle, `latest.json`, and `SHA256SUMS`. Pull requests build test installers without access to the signing key.

## Repository layout

```text
.
├── apps/desktop/           React interface, Tauri host and release scripts
├── crates/                 Runtime, providers, tools, storage, integrations and terminal
├── config/                 Model catalog and system prompts
├── tests/cassettes/        Recorded provider responses for offline tests
├── docs/screenshots/       Desktop screenshots
├── public/                 App icon
├── .github/                CI, releases and Dependabot
└── README.md
```

TruongCode is licensed under the [MIT License](LICENSE).
