// T28 — pure helpers for the integrated terminal panel.
//
// No React, DOM or Tauri imports here: height clamping/persistence, base64
// decoding of `tc://terminal-output` payloads, the terminal-focus keyboard
// guard and the terminal-tab state model are unit-testable in isolation and
// shared by `TerminalPanel.tsx` and `App.tsx`.

import { historyKey } from './historyNamespace';
import type { SessionDto, TerminalChat, TerminalExitEvent, TerminalInfo } from '../contract';

export function terminalChat(row: SessionDto | null): TerminalChat | null {
  return row && { sessionId: row.id, createdAt: row.created_at, parentId: row.parent_id ?? null };
}

export function terminalContextKey(workspace: string, chat?: TerminalChat | null) {
  return JSON.stringify([workspace, chat?.sessionId, chat?.createdAt, chat?.parentId]);
}

/** A local tab label. Empty restores the title supplied by the shell. */
export function terminalLabel(value: string): string | null {
  if (value.length > 128 || /[\p{Cc}\p{Bidi_Control}\u2028\u2029]/u.test(value)) return null;
  const clean = value.trim();
  return Array.from(clean).length <= 64 ? clean : null;
}

/** localStorage key for the persisted terminal panel height (px). */
export const TERMINAL_HEIGHT_STORAGE_KEY = historyKey('tc.terminal.panel.height');
/** Minimum panel height in CSS pixels. */
export const TERMINAL_MIN_HEIGHT = 140;
/** Default panel height when nothing (valid) is persisted. */
export const TERMINAL_DEFAULT_HEIGHT = 260;
/** The panel may take at most this fraction of the viewport height. */
export const TERMINAL_MAX_VIEWPORT_RATIO = 0.6;
/** xterm scrollback (lines) — modest so long sessions stay light. */
export const TERMINAL_SCROLLBACK = 5000;
/** Maximum terminal tabs — mirrors the backend session limit (8). */
export const TERMINAL_MAX_TABS = 8;

/** Minimal storage shape so tests can inject a fake localStorage. */
export interface TerminalHeightStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function defaultStorage(): TerminalHeightStorage | null {
  try {
    return typeof window !== 'undefined' ? window.localStorage : null;
  } catch {
    return null;
  }
}

/** All dimensions here are logical CSS pixels, including under app zoom. */
export function terminalHeightLimit(viewportHeight: number, chatAndTerminal?: number, finding = false): number {
  const viewport =
    Number.isFinite(viewportHeight) && viewportHeight > 0 ? viewportHeight : 800;
  const limit = Math.floor(viewport * TERMINAL_MAX_VIEWPORT_RATIO);
  // Leave room for the compact header, composer and readable transcript.
  // Find can add a second control row on narrow docked layouts.
  const room = chatAndTerminal && Number.isFinite(chatAndTerminal) && chatAndTerminal > 0
    ? Math.floor(chatAndTerminal) - (finding ? 272 : 172)
    : limit;
  return Math.max(TERMINAL_MIN_HEIGHT, Math.min(limit, room));
}

export function clampTerminalHeight(height: number, viewportHeight: number): number {
  const upper = terminalHeightLimit(viewportHeight);
  const requested = Number.isFinite(height) ? height : TERMINAL_DEFAULT_HEIGHT;
  return Math.round(Math.min(Math.max(requested, TERMINAL_MIN_HEIGHT), upper));
}

/** Keep the preferred height across small windows, zoom and temporary panels. */
export function preferredTerminalHeight(
  storage: TerminalHeightStorage | null = defaultStorage(),
): number {
  if (storage === null) return TERMINAL_DEFAULT_HEIGHT;
  try {
    const raw = storage.getItem(TERMINAL_HEIGHT_STORAGE_KEY);
    if (raw === null) return TERMINAL_DEFAULT_HEIGHT;
    const parsed = Number(raw);
    if (!Number.isSafeInteger(Math.round(parsed)) || parsed <= 0) return TERMINAL_DEFAULT_HEIGHT;
    return Math.max(TERMINAL_MIN_HEIGHT, Math.round(parsed));
  } catch {
    return TERMINAL_DEFAULT_HEIGHT;
  }
}

/** Legacy callers without a mounted workspace only know the viewport. */
export function loadTerminalHeight(storage: TerminalHeightStorage | null = defaultStorage()): number {
  return clampTerminalHeight(preferredTerminalHeight(storage), typeof window !== 'undefined' ? window.innerHeight : 900);
}

/** Persist the terminal panel height (best effort; storage failures are ignored). */
export function saveTerminalHeight(
  height: number,
  storage: TerminalHeightStorage | null = defaultStorage(),
): void {
  if (storage === null || !Number.isFinite(height)) return;
  try {
    storage.setItem(TERMINAL_HEIGHT_STORAGE_KEY, String(Math.round(height)));
  } catch {
    // Quota/private-mode failures must never break the terminal.
  }
}

/**
 * Decode a base64 `tc://terminal-output` payload into raw bytes for
 * `xterm.write(Uint8Array)`. Invalid/empty input yields an empty array (a
 * malformed event must never crash the terminal).
 */
export function decodeTerminalBase64(encoded: string): Uint8Array {
  if (typeof encoded !== 'string' || encoded.length === 0) return new Uint8Array(0);
  try {
    const binary = atob(encoded);
    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index += 1) {
      bytes[index] = binary.charCodeAt(index);
    }
    return bytes;
  } catch {
    return new Uint8Array(0);
  }
}

/** Shape needed to evaluate a keyboard shortcut (a subset of KeyboardEvent). */
export interface TerminalShortcutEvent {
  key: string;
  /** Physical key code (`KeyJ`), used because Ctrl+J can report key `\n`. */
  code?: string;
  metaKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  shiftKey: boolean;
}

/**
 * ⌘J (macOS) / Ctrl+J (Windows/Linux) toggles the terminal panel. This is the
 * only app-level shortcut that stays active while the terminal owns focus.
 */
export function isTerminalToggleShortcut(event: TerminalShortcutEvent): boolean {
  const isJ = event.key.toLowerCase() === 'j' || event.code === 'KeyJ';
  return (
    (event.metaKey || event.ctrlKey) &&
    !event.altKey &&
    !event.shiftKey &&
    isJ
  );
}

/**
 * Copy chord while the terminal has focus: ⌘C on macOS (Ctrl+C is always
 * SIGINT there); Ctrl+Shift+C on Windows/Linux. The conditional Windows
 * copy-and-clear shortcut is handled separately when a selection exists.
 */
export function isTerminalCopyShortcut(
  event: TerminalShortcutEvent,
  isMac: boolean,
): boolean {
  if (event.altKey || event.key.toLowerCase() !== 'c') return false;
  if (isMac) return event.metaKey && !event.ctrlKey && !event.shiftKey;
  return event.ctrlKey && event.shiftKey && !event.metaKey;
}

/**
 * Paste chord while the terminal has focus: ⌘V on macOS, Ctrl+Shift+V on
 * Windows/Linux (leaving Ctrl+V for the shell, e.g. quoted-insert).
 */
export function isTerminalPasteShortcut(
  event: TerminalShortcutEvent,
  isMac: boolean,
): boolean {
  if (event.altKey || event.key.toLowerCase() !== 'v') return false;
  if (isMac) return event.metaKey && !event.ctrlKey && !event.shiftKey;
  return event.ctrlKey && event.shiftKey && !event.metaKey;
}

/**
 * True when the key event originates inside the terminal panel (xterm's
 * textarea, a tab, the exit overlay or the terminal's own context menu).
 */
export function isTerminalFocusTarget(target: EventTarget | null): boolean {
  if (target === null || target === undefined) return false;
  if (typeof Element === 'undefined' || !(target instanceof Element)) return false;
  return target.closest('.terminal-panel') !== null;
}

/**
 * True when the app's global keymap must yield to the terminal: every key
 * typed while focus is inside the terminal belongs to the shell (Ctrl+C/D/R/L,
 * Esc, arrows, plain letters …), with the single exception of the ⌘J/Ctrl+J
 * panel toggle. This is what keeps `k`, `f`, `p`, Ctrl+G, ⌘W etc. from
 * opening the model picker/find/palette or stopping a turn while typing.
 */
export function shouldSuspendGlobalShortcut(
  event: TerminalShortcutEvent,
  target: EventTarget | null,
): boolean {
  return isTerminalFocusTarget(target) && !isTerminalToggleShortcut(event);
}

// ---------------------------------------------------------------------------
// Terminal tabs
// ---------------------------------------------------------------------------

export type TerminalTabStatus = 'starting' | 'running' | 'exited' | 'error';

/** One terminal tab. `key` is a stable local React key; `id` is the backend PTY id. */
export interface TerminalTab {
  key: number;
  /** Backend terminal id once `terminal_open` resolved (null while starting). */
  id: string | null;
  title: string;
  /** Local override only. Never pass this text to the shell or storage. */
  label?: string;
  cwd: string;
  shell: string;
  status: TerminalTabStatus;
  exitCode: number | null;
  exitSignal: string | null;
  error: string | null;
}

/** Placeholder title shown between creating a tab and `terminal_open` resolving. */
export const TERMINAL_PLACEHOLDER_TITLE = 'Terminal';

/** A fresh tab in the `starting` state. */
export function createTerminalTab(key: number, cwd = ''): TerminalTab {
  return {
    key,
    id: null,
    title: TERMINAL_PLACEHOLDER_TITLE,
    cwd,
    shell: '',
    status: 'starting',
    exitCode: null,
    exitSignal: null,
    error: null,
  };
}

/** Next unused local tab key (max + 1, never reuses a disposed key). */
export function nextTerminalTabKey(tabs: readonly TerminalTab[]): number {
  return tabs.reduce((max, tab) => Math.max(max, tab.key), 0) + 1;
}

/** Visible tab label: backend title, else shell name, else `Terminal`. */
export function terminalTabTitle(tab: Pick<TerminalTab, 'title' | 'shell' | 'label'>): string {
  if (tab.label) return tab.label;
  const title = tab.title.trim();
  if (title.length > 0 && title !== TERMINAL_PLACEHOLDER_TITLE) return title;
  const shell = tab.shell.trim();
  if (shell.length > 0) return shell;
  return title.length > 0 ? title : TERMINAL_PLACEHOLDER_TITLE;
}

/** Tooltip: `shell — cwd` for the tab. */
export function terminalTabTooltip(tab: Pick<TerminalTab, 'shell' | 'cwd' | 'title'>): string {
  const parts: string[] = [];
  if (tab.shell.trim().length > 0) parts.push(tab.shell.trim());
  if (tab.cwd.trim().length > 0) parts.push(tab.cwd.trim());
  return parts.length > 0 ? parts.join(' — ') : terminalTabTitle(tab);
}

/** Apply the backend `TerminalInfo` to the matching tab (running). */
export function applyTerminalInfo(tab: TerminalTab, info: TerminalInfo): TerminalTab {
  return {
    ...tab,
    id: info.id,
    title: info.title,
    cwd: info.cwd,
    shell: info.shell,
    status: 'running',
    exitCode: null,
    exitSignal: null,
    error: null,
  };
}

/** Mark the tab whose backend id matches the exit event as exited. */
export function applyTerminalExit(
  tabs: readonly TerminalTab[],
  event: TerminalExitEvent,
): TerminalTab[] {
  return tabs.map((tab) =>
    tab.id === event.id
      ? {
          ...tab,
          status: 'exited',
          exitCode: event.code ?? null,
          exitSignal: event.signal ?? null,
          error: null,
        }
      : tab,
  );
}

/** Mark a tab as failed to start / restart (with a compact human message). */
export function applyTerminalFailure(
  tabs: readonly TerminalTab[],
  key: number,
  message: string,
): TerminalTab[] {
  return tabs.map((tab) =>
    tab.key === key
      ? {
          ...tab,
          status: 'error',
          id: null,
          exitCode: null,
          exitSignal: null,
          error: message,
        }
      : tab,
  );
}

/** Human line for an exited terminal overlay, e.g. `[process exited with code 0]`. */
export function terminalExitMessage(
  tab: Pick<TerminalTab, 'exitCode' | 'exitSignal'>,
): string {
  if (tab.exitSignal && tab.exitSignal.trim().length > 0) {
    return `[process exited: ${tab.exitSignal.trim()}]`;
  }
  if (tab.exitCode !== null) {
    return `[process exited with code ${tab.exitCode}]`;
  }
  return '[process exited]';
}

/**
 * Which tab becomes active after closing `closingKey`: the next tab to the
 * right, else the previous/nearest one, else `null` (closing the last tab
 * closes the panel).
 */
export function nextActiveKeyAfterClose(
  tabs: readonly TerminalTab[],
  closingKey: number,
): number | null {
  const index = tabs.findIndex((tab) => tab.key === closingKey);
  if (index < 0) return null;
  const remaining = tabs.filter((tab) => tab.key !== closingKey);
  if (remaining.length === 0) return null;
  const neighbour = remaining[Math.min(index, remaining.length - 1)];
  return neighbour === undefined ? null : neighbour.key;
}

/** True while the terminal can accept input (shell running or still starting). */
export function isTerminalInputLive(
  tab: Pick<TerminalTab, 'status'> | undefined,
): boolean {
  return tab !== undefined && (tab.status === 'running' || tab.status === 'starting');
}

/** Compact inline error text for a failed terminal operation. */
export function terminalErrorMessage(reason: unknown): string {
  if (typeof reason === 'string') {
    const trimmed = reason.trim();
    return trimmed.length > 0 ? trimmed : 'Could not start the terminal.';
  }
  if (reason instanceof Error) {
    const trimmed = reason.message.trim();
    return trimmed.length > 0 ? trimmed : 'Could not start the terminal.';
  }
  return 'Could not start the terminal.';
}
