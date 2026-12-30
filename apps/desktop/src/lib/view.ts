// Presentation helpers for the TruongCode workbench shell.
//
// Pure, deterministic view logic only: labels, option lists, prompt
// suggestions and path display. No Tauri access and no business state — the
// reducer lives in `workbench.ts`, host I/O in `contract.ts`.

import type { ModelDto, SessionDto } from '../contract';
import { formatRelativeTime } from './format';
import { modelName } from './modelLabel';
import {
  KEYMAP_ACTIONS,
  ariaKeyshortcuts,
  effectiveKeymap,
  formatChord,
  type KeymapActionId,
  type KeymapOverrides,
} from './keymap';
import type { ToolStatus } from './ledger';

/** Top-level shell views reachable from the sidebar. */
export type AppView = 'home' | 'search' | 'workbench' | 'settings';

/** Header title for each top-level view (top-bar breadcrumb fallback). */
export const VIEW_TITLES: Record<AppView, string> = {
  home: 'Home',
  search: 'Search sessions',
  workbench: 'Workbench',
  settings: 'Settings',
};

/** Display labels for the shell's global keyboard shortcuts. */
export interface ShortcutHints {
  /** mod+b — open Home / toggle back to the workbench. */
  home: string;
  /** mod+shift+f — global Search sessions. */
  search: string;
  /** mod+t (and mod+n) — new session. */
  newSession: string;
  /** The second default new-session chord (mod+n), or '' when only one binding exists. */
  newSessionAlt: string;
  /** mod+, — Settings. */
  settings: string;
  /** mod+shift+o — recent-project switcher. */
  projectSwitch: string;
  /** mod+o — open recent projects, sessions and files. */
  openProject: string;
  /** mod+k / mod+shift+p — command palette (OpenCode `command.palette`). */
  palette: string;
  searchCommands: string;
  attachFile: string;
  archiveSession: string;
  toggleAutoAccept: string;
  prevTab: string;
  nextTab: string;
  zoomIn: string;
  zoomOut: string;
  zoomReset: string;
  /** mod+' — open/focus the composer model picker (OpenCode `model.choose`). */
  modelPicker: string;
  /** ctrl+l — focus the composer prompt (OpenCode `input.focus`). */
  focusComposer: string;
  togglePromptMode: string;
  /** mod+shift+d — cycle the active model's reasoning variant. */
  cycleVariant: string;
  /** mod+. — cycle to the next primary agent (Build ↔ custom primaries; no-op when none). */
  cycleAgent: string;
  /** mod+shift+. — cycle to the previous primary agent (no-op when none). */
  reverseCycleAgent: string;
  parentSession: string;
  workerSessions: string;
  /** alt+up — previous top-level session in this workspace. */
  previousSession: string;
  /** alt+down — next top-level session in this workspace. */
  nextSession: string;
  /** alt+shift+up — previous unseen (unread/waiting) session across projects. */
  previousUnseen: string;
  /** alt+shift+down — next unseen (unread/waiting) session across projects. */
  nextUnseen: string;
  /** Ctrl+R (Ctrl on every platform) — rename the current session. */
  rename: string;
  /** mod+f — in-session find (transcript). */
  find: string;
  goBack: string;
  goForward: string;
  manageMcp: string;
  manageProviders: string;
  addFileSelection: string;
  jumpMessage: string;
  previousMessage: string;
  nextMessage: string;
  /** mod+g / mod+shift+g — next / previous find match while find is open. */
  findNext: string;
  findPrevious: string;
  /** mod+p — Quick Open workspace files (read-only viewer). */
  quickOpen: string;
  /** mod+j — show/hide the integrated terminal panel (T28). */
  terminal: string;
  newTerminal: string;
  /** mod+\ — show/hide the workspace Files tree (T32, OpenCode `fileTree.toggle`). */
  files: string;
  /** Optional shortcut for the last open workspace panel. */
  dock: string;
  /** mod+alt+b (macOS) / mod+shift+r — toggle the session Review pane (T30). */
  review: string;
  /** ⌃⌘B (macOS) / Ctrl+Alt+B — toggle the in-app Browser panel (T38; OpenCode browser `open`). */
  browser: string;
  /** mod+w — close the active file or panel before the session tab. */
  closeTab: string;
  /** mod+alt+w — close the session tab directly. */
  closeSessionTab: string;
  /** mod+shift+t — reopen the most recently closed tab. */
  reopenClosedTab: string;
  /** mod+shift+b — toggle the sidebar (Side tabs: full sidebar ↔ icon rail). */
  toggleSidebar: string;
}

/**
 * Render the effective keyboard shortcuts in the platform's convention:
 * compact glyphs on macOS (`⌘B`, `⇧⌘F`, `⌘T`) and `Ctrl+…` chords elsewhere.
 * Reads the same effective keymap as App's global keydown handler and the
 * Settings → Shortcuts editor (`overrides` = persisted `keymapOverrides`), so
 * hints/tooltips follow user rebinds; an unbound action yields `''`.
 */
export function shortcutHints(isMac: boolean, overrides: KeymapOverrides = {}): ShortcutHints {
  const { bindings } = effectiveKeymap(overrides, isMac);
  const label = (id: KeymapActionId, index = 0): string => {
    const chord = bindings[id][index];
    return chord === undefined ? '' : formatChord(chord, isMac);
  };
  return {
    home: label('toggleHome'),
    search: label('searchSessions'),
    newSession: label('newSession'),
    newSessionAlt: label('newSession', 1),
    settings: label('openSettings'),
    projectSwitch: label('selectProject'),
    openProject: label('openProject'),
    palette: label('commandPalette'),
    searchCommands: label('searchCommands'),
    attachFile: label('attachFile'),
    archiveSession: label('archiveSession'),
    toggleAutoAccept: label('toggleAutoAccept'),
    prevTab: label('prevTab'),
    nextTab: label('nextTab'),
    zoomIn: formatChord('Mod+=', isMac),
    zoomOut: formatChord('Mod+-', isMac),
    zoomReset: formatChord('Mod+0', isMac),
    modelPicker: label('pickModel'),
    focusComposer: label('focusComposer'),
    togglePromptMode: label('togglePromptMode'),
    cycleVariant: label('cycleVariant'),
    cycleAgent: label('cycleAgent'),
    reverseCycleAgent: label('reverseCycleAgent'),
    parentSession: label('parentSession'),
    workerSessions: label('workerSessions'),
    previousSession: label('previousSession'),
    nextSession: label('nextSession'),
    previousUnseen: label('previousUnseen'),
    nextUnseen: label('nextUnseen'),
    rename: label('renameSession'),
    find: label('findInSession'),
    goBack: label('goBack'),
    goForward: label('goForward'),
    manageMcp: label('manageMcp'),
    manageProviders: label('manageProviders'),
    addFileSelection: label('addFileSelection'),
    jumpMessage: label('jumpMessage'),
    previousMessage: label('previousMessage'),
    nextMessage: label('nextMessage'),
    findNext: label('findNext'),
    findPrevious: label('findPrevious'),
    quickOpen: label('quickOpen'),
    terminal: label('toggleTerminal'),
    newTerminal: label('newTerminal'),
    files: label('toggleFiles'),
    dock: label('toggleDock'),
    review: label('toggleReview'),
    browser: label('toggleBrowser'),
    closeTab: label('closeTab'),
    closeSessionTab: label('closeSessionTab'),
    reopenClosedTab: label('reopenClosedTab'),
    toggleSidebar: label('toggleSidebar'),
  };
}

/**
 * Effective `aria-keyshortcuts` strings per editable action (T50). Unlike the
 * compact display hints above, these list **every** effective chord in ARIA
 * token form (`Meta+T Meta+N Control+T Control+N` on macOS) and omit unbound
 * actions, so a component can pass `undefined` to drop the attribute instead
 * of advertising a stale default. Components that show an editable shortcut
 * in a tooltip, title or `aria-keyshortcuts` read from this map alongside
 * `shortcutHints`, so both follow the persisted keymap overrides.
 */
export type ShortcutAria = Partial<Record<KeymapActionId, string>>;

export function shortcutAria(isMac: boolean, overrides: KeymapOverrides = {}): ShortcutAria {
  const { bindings } = effectiveKeymap(overrides, isMac);
  const aria: ShortcutAria = {};
  for (const action of KEYMAP_ACTIONS) {
    const value = ariaKeyshortcuts(bindings[action.id], isMac);
    if (value !== undefined) aria[action.id] = value;
  }
  return aria;
}

/**
 * Format a label together with an optional shortcut hint: `Home (⌘B)` when a
 * hint exists, plain `Home` when the action is unbound (never `Home ()`).
 */
export function shortcutTitle(label: string, hint: string): string {
  const trimmed = hint.trim();
  return trimmed.length > 0 ? `${label} (${trimmed})` : label;
}

/** One starter prompt shown in the empty workbench. Fills the composer only. */
export interface PromptSuggestion {
  id: string;
  label: string;
  description: string;
  prompt: string;
}

/**
 * 2×2 starter prompts for a fresh thread. Picking one fills the composer; it
 * never sends on its own.
 */
export const PROMPT_SUGGESTIONS: readonly PromptSuggestion[] = [
  {
    id: 'explain-repo',
    label: 'Explain this repo',
    description: 'Architecture, modules and entry points',
    prompt:
      'Explain this repository: its architecture, the main modules, and how the pieces fit together.',
  },
  {
    id: 'fix-test',
    label: 'Fix a failing test',
    description: 'Reproduce, patch and verify',
    prompt:
      'Find the failing test, fix the underlying bug, and run the relevant tests to verify.',
  },
  {
    id: 'review-diff',
    label: 'Review the current diff',
    description: 'Bugs, regressions and edge cases',
    prompt:
      'Review the current uncommitted diff for bugs, regressions, and missed edge cases. Be specific about file and line.',
  },
  {
    id: 'map-feature',
    label: 'Map a feature',
    description: 'Trace it end to end',
    prompt:
      'Map out how session persistence works end to end: storage schema, repository API, and the UI state that reads it.',
  },
];

/** Final path component for display in the sidebar workspace row. */
export function workspaceBasename(path: string | null | undefined): string {
  const raw = typeof path === 'string' ? path.trim() : '';
  if (raw.length === 0) {
    return 'No workspace';
  }
  const trimmed = raw.replace(/[\\/]+$/, '');
  if (trimmed.length === 0 || /^[A-Za-z]:$/.test(trimmed)) {
    // A filesystem root (`/` or `C:\`) has no basename; show the root itself.
    return raw;
  }
  const parts = trimmed.split(/[\\/]/).filter((part) => part.length > 0);
  return parts[parts.length - 1] ?? raw;
}

/** Header title for the active top-level view. */
export function viewTitle(view: AppView): string {
  return VIEW_TITLES[view];
}

/** Friendly provider names for the composer model label + picker groups. */
const PROVIDER_LABELS: Record<string, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  meta: 'Meta',
  google: 'Google',
  deepseek: 'DeepSeek',
  mistral: 'Mistral',
  xai: 'xAI',
  openrouter: 'OpenRouter',
  opencode: 'OpenCode',
  groq: 'Groq',
  togetherai: 'Together AI',
  fireworks: 'Fireworks AI',
  cerebras: 'Cerebras',
  vercel: 'Vercel AI Gateway',
};

/**
 * Human provider label (`anthropic` → `Anthropic`, `meta` → `Meta`, `openai` →
 * `OpenAI`). Unknown ids are title-cased token by token so catalog edits stay
 * readable without a frontend change.
 */
export function providerLabel(providerId: string): string {
  const raw = providerId.trim();
  if (raw.length === 0) return 'Other';
  const known = PROVIDER_LABELS[raw.toLowerCase()];
  if (known) return known;
  return raw
    .split(/[-_\s]+/)
    .filter((token) => token.length > 0)
    .map((token) =>
      token.length <= 3 ? token.toUpperCase() : token[0]!.toUpperCase() + token.slice(1),
    )
    .join(' ');
}

/**
 * `Provider / Friendly Model` label for the composer model button (e.g.
 * `Meta / Muse Ember 1.1`, `Anthropic / Claude Sonnet 4.5`, `OpenAI / GPT-4.1`).
 * The raw catalog id stays in the button tooltip and the option values.
 */
export function modelDisplayLabel(
  models: readonly ModelDto[],
  modelId: string,
  style: 'brief' | 'route' = 'brief',
): string {
  const model = models.find((entry) => entry.id === modelId);
  if (!model) return modelName(modelId);
  return `${providerLabel(model.provider)} / ${modelName(model, style)}`;
}

/**
 * Dropdown choices for the grouped model picker: raw catalog ids as values,
 * friendly model names as labels, and the provider label as the third tuple
 * element so the menu can render provider headings. The trigger shows
 * [`modelDisplayLabel`] (`Provider / Friendly Model`). Models come from
 * `bootstrap`; when the active id is missing from the catalog it is still
 * offered under its id prefix provider so the trigger never renders blank.
 */
export function modelOptions(
  models: readonly ModelDto[],
  modelId: string,
): Array<readonly [string, string, string]> {
  const options: Array<readonly [string, string, string]> = models.map(
    (model) => [model.id, modelName(model, 'route'), providerLabel(model.provider)] as const,
  );
  if (modelId.length > 0 && !options.some(([id]) => id === modelId)) {
    const prefix = modelId.includes('/') ? modelId.slice(0, modelId.indexOf('/')) : '';
    options.unshift([
      modelId,
      modelName(modelId),
      providerLabel(prefix),
    ] as const);
  }
  return options;
}

/**
 * Restrained one-line meta for a sidebar session row: the relative last-used
 * time, or `Subagent · 2h ago` for nested child sessions. T60 removed the
 * artificial Build/Plan label from top-level rows (straight agentic flow).
 */
export function sessionMeta(session: SessionDto, nowMs: number = Date.now()): string {
  const relative = formatRelativeTime(session.updated_at, nowMs);
  return session.parent_id ? `Subagent · ${relative}` : relative;
}

/** Title-cased tool status for inspector and tool-row badges. */
export function toolStatusLabel(status: ToolStatus): string {
  switch (status) {
    case 'cancelled':
      return 'Cancelled';
    case 'unknown':
      return 'Outcome unknown';
    case 'running':
      return 'Running';
    case 'error':
      return 'Failed';
    case 'completed':
      return 'Completed';
  }
}

/** Badge tone matching a tool status (template quiet semantic palette). */
export function toolStatusTone(status: ToolStatus): 'info' | 'danger' | 'ok' | 'warn' {
  switch (status) {
    case 'cancelled':
    case 'unknown':
      return 'warn';
    case 'running':
      return 'info';
    case 'error':
      return 'danger';
    case 'completed':
      return 'ok';
  }
}
