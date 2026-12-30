<div align="center">

<img src="public/app-icon.png" width="96" alt="TruongCode app icon">

# TruongCode

Plan, edit, and review code with AI agents on macOS and Windows, from the desktop or your terminal.

[![Download for macOS](https://img.shields.io/badge/Download_for_macOS-0A84FF?style=for-the-badge&logo=apple&logoColor=white)](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-macOS.dmg)
[![Download for Windows](https://img.shields.io/badge/Download_for_Windows-0A84FF?style=for-the-badge&logo=windows&logoColor=white)](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-Windows-Setup.exe)

[![CI](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml/badge.svg)](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml)
![Platforms](https://img.shields.io/badge/macOS_(Apple_Silicon)_%7C_Windows_x64_%2B_ARM64-555555)

</div>

TruongCode brings the [OpenCode](https://github.com/anomalyco/opencode) workflow to a native Rust app. Pick a project and model, then ask a question, review proposed changes, or hand part of a task to another agent. Session history and undo snapshots stay on your machine, and your chosen provider receives the prompts and context you share.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/1-workbench.webp" alt="A new session beside the project file tree"><p align="center"><sub><b>Project workbench</b></sub></p></td>
    <td width="50%"><img src="docs/screenshots/2-file-tabs.webp" alt="A TypeScript file open in a tab, ready to select lines for the agent"><p align="center"><sub><b>Source and file tabs</b></sub></p></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/3-review.webp" alt="A list of changed files and the selected diff"><p align="center"><sub><b>Change review</b></sub></p></td>
    <td width="50%"><img src="docs/screenshots/4-models.webp" alt="Model picker with reasoning levels, context limits and prices"><p align="center"><sub><b>Model selection</b></sub></p></td>
  </tr>
  <tr>
    <td width="50%"><img src="docs/screenshots/5-commands.webp" alt="Command palette for actions, files, sessions and settings"><p align="center"><sub><b>Command palette</b></sub></p></td>
    <td width="50%"><img src="docs/screenshots/6-shortcuts.webp" alt="Keyboard shortcut editor in Settings"><p align="center"><sub><b>Keyboard shortcuts</b></sub></p></td>
  </tr>
</table>

## Features

- **Agents** can explore a codebase in read-only mode or edit files and run commands with your permission.
- **Models** include Anthropic, OpenAI, and compatible providers, with saved favorites and reasoning presets.
- **Sessions** move between the desktop and terminal with local history, search, and forks.
- **Project files** open in tabs so you can select lines to send to the agent.
- **Background jobs** let you keep working while a command runs, then inspect its output.
- **Review** shows diffs and lets you undo edits using local Git snapshots.
- **Signed updates** are available in **Settings › About** on desktop and through `/update` in the terminal.

## Install

- **macOS** (Apple Silicon) — Open the [disk image](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-macOS.dmg) and drag TruongCode to Applications. The app is ad hoc signed and lacks Apple notarization.
- **Windows** — Run the [x64](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-Windows-Setup.exe) or [ARM64](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-Windows-arm64-Setup.exe) installer. It installs WebView2 if needed. SmartScreen may prompt because the installer lacks an Authenticode signature.
- **Terminal** — Extract the [macOS](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-CLI-macOS-arm64.tar.gz), [Windows x64](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-CLI-Windows-x64.zip), or [Windows ARM64](https://github.com/iant4093/TruongCode/releases/latest/download/TruongCode-CLI-Windows-arm64.zip) archive onto your `PATH`. Run `opencode-rs` in your project and `opencode-rs upgrade` for signed updates.

## Tech

| Area | Stack |
|---|---|
| Desktop (`apps/desktop`) | Tauri 2, React 19, TypeScript, Vite |
| Runtime and terminal (`crates`) | Rust, Tokio, SQLite, Git, Ratatui, Clap |
| Integrations | Model catalog in `config`, LSP diagnostics, MCP servers |
| Delivery | GitHub Actions, DMG and NSIS installers, signed updates, SHA-256 checksums |

## Build and test

Install Rust 1.94+, Node.js 22.12+, Git, and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/). From the repository root, run

```bash
cargo build --locked -p opencode-tui --bin opencode-rs
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cd apps/desktop
npm ci
npm run check && npm test
npm run app:dev
```

[CI](https://github.com/iant4093/TruongCode/actions/workflows/ci.yml) tests macOS and Windows, then verifies that each installer opens the provider chooser. Each successful push to `main` publishes the installers, CLI archives, `latest.json`, and `SHA256SUMS` on [GitHub Releases](https://github.com/iant4093/TruongCode/releases).

TruongCode is licensed under the [MIT License](LICENSE).
