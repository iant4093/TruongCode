// T72 — unified right-hand workspace dock model.
//
// The workbench used to own four independent right-side panels (Files, Review,
// Browser, Inspector) that each opened, closed and reserved space on their
// own. T72 replaces those booleans with one dock: a single open/tab/expanded
// state, one width preference and one place that answers "which workbench tool
// is showing?". Everything here is pure so the App shell, `WorkspaceDock` and
// the unit tests share the exact same transitions, clamping and persistence.

import { historyKey } from './historyNamespace';
import { SIDEBAR_MIN_WORKBENCH_WIDTH } from './sidebarLayout';

/** Tabs in their fixed visual order (top-right triggers and the dock strip). */
export const WORKSPACE_DOCK_TABS = ['files', 'review', 'browser', 'inspector'] as const;

export type WorkspaceDockTab = (typeof WORKSPACE_DOCK_TABS)[number];

export const WORKSPACE_DOCK_TAB_LABELS: Record<WorkspaceDockTab, string> = {
  files: 'Files',
  review: 'Review',
  browser: 'Browser',
  inspector: 'Inspector',
};

/** Tab tooltips (shortcuts are appended by the shell, which owns the keymap). */
export const WORKSPACE_DOCK_TAB_TITLES: Record<WorkspaceDockTab, string> = {
  files: 'Workspace files',
  review: 'Review changed files and diffs',
  browser: 'In-app browser',
  inspector: 'Selected tool, plan and diagnostics',
};

export interface WorkspaceDockState {
  /** Whether the dock is on screen. Closing keeps `tab` so the dock toggle can reopen it. */
  open: boolean;
  /** The primary tab (or the last tab shown while the dock is closed). */
  tab: WorkspaceDockTab | null;
  /** Temporary for this displayed chat. Never restored from preferences. */
  split?: true;
  /** Only for a reviewed source already in memory. Mutually exclusive with Inspector. */
  sourceBelow?: true;
  /** T61: Review temporarily fills the whole workbench body; reset on close/tab/session change. */
  expanded: boolean;
}

/** Transient state before any tab was remembered. */
export const CLOSED_WORKSPACE_DOCK: WorkspaceDockState = {
  open: false,
  tab: null,
  expanded: false,
};

// --- width preference -------------------------------------------------------

/** Persisted width preference (px), shared across all workspaces. */
export const WORKSPACE_DOCK_WIDTH_STORAGE_KEY = historyKey('truongcode.ui.workspaceDockWidth.v1');
/** Last shown tab, remembered so the dock toggle reopens where the user left off. */
export const WORKSPACE_DOCK_TAB_STORAGE_KEY = historyKey('truongcode.ui.workspaceDockTab.v1');

export const DEFAULT_WORKSPACE_DOCK_WIDTH = 520;
export const MIN_WORKSPACE_DOCK_WIDTH = 360;
/** Leave a full-width source toolbar and Find bar beside a 224px tree. */
export const MIN_TREE_PREVIEW_WIDTH = 640;
export const MAX_WORKSPACE_DOCK_WIDTH = 860;
/** Keyboard resize step; Shift uses the larger step. */
export const WORKSPACE_DOCK_WIDTH_STEP = 24;
export const WORKSPACE_DOCK_WIDTH_STEP_LARGE = 64;
/**
 * Traditional desktop cap, before accounting for the width left by the
 * sidebar and UI zoom. The measured column can narrow the dock further.
 */
export const WORKSPACE_DOCK_VIEWPORT_RESERVE = 720;
/** At or below this viewport width the dock is a full-workbench overlay (CSS). */
export const WORKSPACE_DOCK_OVERLAY_BREAKPOINT = 1100;

export interface WorkspaceDockStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

function defaultStorage(): WorkspaceDockStorage | null {
  try {
    if (typeof window === 'undefined') return null;
    return window.localStorage;
  } catch {
    // Storage can be blocked (private mode / sandboxed webview): fall back to defaults.
    return null;
  }
}

export function isWorkspaceDockTab(value: unknown): value is WorkspaceDockTab {
  return (
    typeof value === 'string' &&
    (WORKSPACE_DOCK_TABS as readonly string[]).includes(value)
  );
}

/**
 * Largest dock width that still leaves a workable transcript at this viewport.
 * At/below the overlay breakpoint the dock is full width (CSS), so the stored
 * preference simply clamps to the absolute maximum there.
 */
export function maxWorkspaceDockWidth(viewportWidth: number, room?: number): number {
  if (!Number.isFinite(viewportWidth) || viewportWidth <= WORKSPACE_DOCK_OVERLAY_BREAKPOINT) {
    return MAX_WORKSPACE_DOCK_WIDTH;
  }
  return Math.max(
    MIN_WORKSPACE_DOCK_WIDTH,
    Math.min(
      MAX_WORKSPACE_DOCK_WIDTH,
      Math.floor(viewportWidth - WORKSPACE_DOCK_VIEWPORT_RESERVE),
      room !== undefined && Number.isFinite(room)
        ? Math.floor(room) - SIDEBAR_MIN_WORKBENCH_WIDTH : MAX_WORKSPACE_DOCK_WIDTH,
    ),
  );
}

/** Clamp a width (finite, integer, min..max for this viewport); garbage → default. */
export function clampWorkspaceDockWidth(width: number, viewportWidth = 1440, room?: number): number {
  return Math.min(
    maxWorkspaceDockWidth(viewportWidth, room),
    clampStoredWorkspaceDockWidth(width),
  );
}

/**
 * Viewport-independent clamp for the *persisted* preference: the stored value
 * stays within the absolute 360..860 range, and the viewport-specific cap is
 * applied when the dock renders. This matters when a user sets 860 on a wide
 * window, reloads, and then widens the window again — the preference must not
 * have been silently truncated to the narrower window's budget.
 */
export function clampStoredWorkspaceDockWidth(width: number): number {
  if (!Number.isFinite(width)) return DEFAULT_WORKSPACE_DOCK_WIDTH;
  return Math.min(
    MAX_WORKSPACE_DOCK_WIDTH,
    Math.max(MIN_WORKSPACE_DOCK_WIDTH, Math.round(width)),
  );
}

/**
 * Pointer drag math for the separator on the dock's left edge: dragging left
 * (smaller clientX) widens the dock, dragging right narrows it.
 */
export function dragWorkspaceDockWidth(
  startWidth: number,
  startClientX: number,
  clientX: number,
  viewportWidth = 1440,
  room?: number,
  scale = 1,
): number {
  return clampWorkspaceDockWidth(startWidth + (startClientX - clientX) / scale, viewportWidth, room);
}

export type WorkspaceDockResizeKey = 'ArrowLeft' | 'ArrowRight' | 'Home' | 'End';

/**
 * Keyboard resize for the separator. ArrowLeft grows the dock (the handle
 * moves left), ArrowRight shrinks it, Home = minimum and End = maximum.
 * Returns `null` for any other key.
 */
export function stepWorkspaceDockWidth(
  width: number,
  key: string,
  viewportWidth = 1440,
  largeStep = false,
  room?: number,
): number | null {
  const step = largeStep ? WORKSPACE_DOCK_WIDTH_STEP_LARGE : WORKSPACE_DOCK_WIDTH_STEP;
  switch (key as WorkspaceDockResizeKey) {
    case 'ArrowLeft':
      return clampWorkspaceDockWidth(width + step, viewportWidth, room);
    case 'ArrowRight':
      return clampWorkspaceDockWidth(width - step, viewportWidth, room);
    case 'Home':
      return MIN_WORKSPACE_DOCK_WIDTH;
    case 'End':
      return maxWorkspaceDockWidth(viewportWidth, room);
    default:
      return null;
  }
}

/** Parse a stored width; invalid/garbage values return `null` (→ default). */
export function parseWorkspaceDockWidth(raw: string | null): number | null {
  if (raw === null) return null;
  const trimmed = raw.trim();
  if (trimmed.length === 0 || trimmed.length > 16) return null;
  const value = Number(trimmed);
  if (!Number.isFinite(value)) return null;
  return clampStoredWorkspaceDockWidth(value);
}

export function readWorkspaceDockWidth(storage: WorkspaceDockStorage | null = defaultStorage()): number {
  if (storage === null) return DEFAULT_WORKSPACE_DOCK_WIDTH;
  try {
    return parseWorkspaceDockWidth(storage.getItem(WORKSPACE_DOCK_WIDTH_STORAGE_KEY)) ??
      DEFAULT_WORKSPACE_DOCK_WIDTH;
  } catch {
    return DEFAULT_WORKSPACE_DOCK_WIDTH;
  }
}

/** Persist the width preference (clamped to its absolute range); never throws. */
export function writeWorkspaceDockWidth(
  width: number,
  storage: WorkspaceDockStorage | null = defaultStorage(),
): void {
  if (storage === null) return;
  try {
    storage.setItem(
      WORKSPACE_DOCK_WIDTH_STORAGE_KEY,
      String(clampStoredWorkspaceDockWidth(width)),
    );
  } catch {
    // Ignore quota/blocked storage — the in-memory width still works this session.
  }
}

export function readWorkspaceDockTab(
  storage: WorkspaceDockStorage | null = defaultStorage(),
): WorkspaceDockTab | null {
  if (storage === null) return null;
  try {
    const raw = storage.getItem(WORKSPACE_DOCK_TAB_STORAGE_KEY);
    return isWorkspaceDockTab(raw) ? raw : null;
  } catch {
    return null;
  }
}

export function writeWorkspaceDockTab(
  tab: WorkspaceDockTab | null,
  storage: WorkspaceDockStorage | null = defaultStorage(),
): void {
  if (storage === null || tab === null) return;
  try {
    storage.setItem(WORKSPACE_DOCK_TAB_STORAGE_KEY, tab);
  } catch {
    // Ignore blocked storage.
  }
}

/** Initial state: closed dock with the last-used tab remembered (or `null`). */
export function initialWorkspaceDockState(
  storage: WorkspaceDockStorage | null = defaultStorage(),
): WorkspaceDockState {
  return { open: false, tab: readWorkspaceDockTab(storage), expanded: false };
}

// Optional per-chat state. Only Files and the session's own Review can be
// recalled. Explicitly omit browser, inspector, selections and expanded state.
export const CHAT_DOCKS_KEY = historyKey('truongcode.ui.chatDocks.v1');
export const CHAT_DOCK_LIMIT = 48;
type ChatDockOwner = { workspace: string; session: string | null };
export type ChatDock = ChatDockOwner & { tab: 'files' | 'review'; open: boolean };

function validId(value: unknown, max: number): value is string {
  return typeof value === 'string' && value.length <= max && value.trim().length > 0 &&
    !/[\u0000-\u001f\u007f]/.test(value);
}

/** Exact workspace and chat identity. A worker has a separate slot, and
 * an unknown session or inconsistent snapshot cannot recover a panel. */
export function chatDockOwner(board: {
  workspacePath: string;
  activeSessionId: string | null;
  activeSession: { id: string } | null;
}): ChatDockOwner | null {
  const { workspacePath: workspace, activeSessionId: session, activeSession } = board;
  if (!validId(workspace, 4096)) return null;
  if (session === null ? activeSession !== null : !validId(session, 128) || activeSession?.id !== session) return null;
  return { workspace, session };
}

function sameChat(a: ChatDockOwner, b: ChatDockOwner): boolean {
  return a.session === b.session && a.workspace === b.workspace;
}

export function recordChatDock(all: ChatDock[], owner: ChatDockOwner, dock: WorkspaceDockState): ChatDock[] {
  const existing = all.find((entry) => sameChat(entry, owner));
  const safe = dock.tab === 'files' || dock.tab === 'review';
  // Leaving a safe tab for a browser page or tool closes the remembered
  // panel. A manual toggle can recover the last safe choice.
  const tab = safe ? dock.tab : existing?.tab;
  const open = safe && dock.open;
  if ((tab !== 'files' && tab !== 'review') || (existing?.tab === tab && existing.open === open)) return all;
  const entry: ChatDock = { workspace: owner.workspace, session: owner.session, tab, open };
  return [entry, ...all.filter((row) => !sameChat(row, owner))].slice(0, CHAT_DOCK_LIMIT);
}

export function restoreChatDock(all: ChatDock[], owner: ChatDockOwner): WorkspaceDockState {
  const match = all.find((entry) => sameChat(entry, owner));
  return match ? { open: match.open, tab: match.tab, expanded: false } : CLOSED_WORKSPACE_DOCK;
}

/** Called only by the originating send's verified new-session reply. */
export function adoptDraftDock(all: ChatDock[], workspace: string, session: string): ChatDock[] {
  const draft = all.find((entry) => entry.workspace === workspace && entry.session === null);
  if (!draft || !validId(session, 128)) return all;
  const rest = all.filter((entry) => entry !== draft);
  if (rest.some((entry) => sameChat(entry, { workspace, session }))) return rest;
  return [{ ...draft, session }, ...rest];
}

function persistedDocks(value: unknown): ChatDock[] {
  if (!Array.isArray(value)) return [];
  const result: ChatDock[] = [];
  for (const row of value.slice(0, CHAT_DOCK_LIMIT)) {
    if (!row || typeof row !== 'object') continue;
    const { workspace, session, tab, open } = row;
    if (!validId(workspace, 4096) || !validId(session, 128) || typeof open !== 'boolean' ||
        (tab !== 'files' && tab !== 'review') || result.some((entry) => sameChat(entry, row))) continue;
    result.push({ workspace, session, tab, open });
  }
  return result;
}

export function readChatDocks(storage: WorkspaceDockStorage | null = defaultStorage()): ChatDock[] {
  try {
    const raw = storage?.getItem(CHAT_DOCKS_KEY);
    return raw && raw.length <= 512 * 1024 ? persistedDocks(JSON.parse(raw)) : [];
  } catch {
    return [];
  }
}

/** Draft entries are memory-only and can never be loaded from disk. */
export function writeChatDocks(all: ChatDock[], storage: WorkspaceDockStorage | null = defaultStorage()): void {
  try {
    storage?.setItem(CHAT_DOCKS_KEY, JSON.stringify(persistedDocks(all)));
  } catch {
    // Keep the current window usable with restricted or full local storage.
  }
}

// --- state transitions ------------------------------------------------------

/** True only when the dock is open and `tab` is the primary tab. */
export function dockTabOpen(state: WorkspaceDockState, tab: WorkspaceDockTab): boolean {
  return state.open && state.tab === tab;
}

export function splitsWithInspector(tab: WorkspaceDockTab | null): tab is 'files' | 'review' {
  return tab === 'files' || tab === 'review';
}

export function sourceBelowReview(state: WorkspaceDockState) {
  return !!state.sourceBelow && dockTabOpen(state, 'review') && !state.expanded && !state.split;
}

export function keepBelowReview(state: WorkspaceDockState): WorkspaceDockState {
  return dockTabOpen(state, 'review') && !state.expanded && !state.split && !state.sourceBelow
    ? { ...state, sourceBelow: true } : state;
}

export function inspectorVisible(state: WorkspaceDockState) {
  return dockTabOpen(state, 'inspector') ||
    (state.split === true && state.open && !state.expanded && splitsWithInspector(state.tab));
}

export function setInspectorSplit(state: WorkspaceDockState, split: boolean): WorkspaceDockState {
  if (sourceBelowReview(state)) return state;
  const next = split && state.open && !state.expanded && splitsWithInspector(state.tab);
  if (next === !!state.split) return state;
  return next ? { ...state, split: true } : { open: state.open, tab: state.tab, expanded: state.expanded };
}

/** Tool and plan jumps should reuse a visible lower Inspector. Selecting
 * the Inspector tab itself always requests the full dock. */
export function revealInspector(state: WorkspaceDockState) {
  return inspectorVisible(state) ? state : openWorkspaceDockTab(state, 'inspector');
}

/** Open the dock on `tab` (or switch to it). Opening a different tab resets T61 expansion. */
export function openWorkspaceDockTab(
  state: WorkspaceDockState,
  tab: WorkspaceDockTab,
): WorkspaceDockState {
  if (state.open && state.tab === tab) return state;
  if (state.split && inspectorVisible(state) && splitsWithInspector(tab)) {
    return { open: true, tab, expanded: false, split: true };
  }
  return { open: true, tab, expanded: false };
}

/** Close the dock, remembering the tab so the dock toggle can reopen it. */
export function closeWorkspaceDock(state: WorkspaceDockState): WorkspaceDockState {
  if (!state.open && !state.expanded) return state;
  return { tab: state.tab, open: false, expanded: false };
}

/** Dock trigger semantics: an inactive tab opens/switches; the active tab closes the dock. */
export function toggleWorkspaceDockTab(
  state: WorkspaceDockState,
  tab: WorkspaceDockTab,
): WorkspaceDockState {
  return state.open && state.tab === tab ? closeWorkspaceDock(state) : openWorkspaceDockTab(state, tab);
}

/** Single dock toggle: close when open, otherwise reopen the remembered tab (Files fallback). */
export function toggleWorkspaceDock(state: WorkspaceDockState): WorkspaceDockState {
  return state.open
    ? closeWorkspaceDock(state)
    : openWorkspaceDockTab(state, state.tab ?? 'files');
}

/** Close the dock only if `tab` is the one showing (session/inspector resets). */
export function closeWorkspaceDockTab(
  state: WorkspaceDockState,
  tab: WorkspaceDockTab,
): WorkspaceDockState {
  if (state.split && tab === 'inspector') return setInspectorSplit(state, false);
  if (tab === 'files' && sourceBelowReview(state)) return { tab: 'review', open: true, expanded: false };
  return state.open && state.tab === tab ? closeWorkspaceDock(state) : state;
}

/** Close the dock if the active tab is one of `tabs` (e.g. Review/Inspector on a view change). */
export function closeWorkspaceDockTabs(
  state: WorkspaceDockState,
  tabs: readonly WorkspaceDockTab[],
): WorkspaceDockState {
  return state.open && state.tab !== null && tabs.includes(state.tab)
    ? closeWorkspaceDock(state)
    : state.split && tabs.includes('inspector') ? setInspectorSplit(state, false)
    : sourceBelowReview(state) && tabs.includes('files') ? closeWorkspaceDockTab(state, 'files') : state;
}

/** T61: expand/restore only applies to an open Review tab; everything else is a no-op. */
export function setWorkspaceDockExpanded(
  state: WorkspaceDockState,
  expanded: boolean,
): WorkspaceDockState {
  if (!state.open || state.tab !== 'review') return state;
  if (state.expanded === expanded) return state;
  return { open: true, tab: 'review', expanded };
}

/** Accessible trigger label: states exactly what clicking does. */
export function dockTriggerLabel(tab: WorkspaceDockTab, active: boolean): string {
  const label = WORKSPACE_DOCK_TAB_LABELS[tab];
  return active ? `Close ${label} tab` : `Open ${label} tab`;
}

export function dockToggleLabel(open: boolean, tab: WorkspaceDockTab | null): string {
  if (open) return 'Close workspace dock';
  const label = WORKSPACE_DOCK_TAB_LABELS[tab ?? 'files'];
  return `Open workspace dock — ${label}`;
}
