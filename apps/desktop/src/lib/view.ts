// Presentation helpers for the TruongCode workbench shell.
//
// Pure, deterministic view logic only: labels, option lists, prompt
// suggestions and path display. No Tauri access and no business state — the
// reducer lives in `workbench.ts`, host I/O in `contract.ts`.

import type { ModelDto, SessionDto } from '../contract';
import { formatRelativeTime, modeLabel, modelDisplayName } from './format';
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
  /** mod+, — Settings. */
  settings: string;
  /** mod+shift+o — recent-project switcher. */
  projectSwitch: string;
  /** mod+o — open the recent-project switcher / folder dialog. */
  openProject: string;
  /** mod+shift+p — command palette. */
  palette: string;
  /** mod+k — open/focus the composer model picker. */
  modelPicker: string;
  /** mod+shift+d — cycle the active model's reasoning variant. */
  cycleVariant: string;
  /** mod+. — toggle Build / Plan mode. */
  cycleMode: string;
  /** alt+up — previous top-level session in this workspace. */
  previousSession: string;
  /** alt+down — next top-level session in this workspace. */
  nextSession: string;
  /** Ctrl+R (Ctrl on every platform) — rename the current session. */
  rename: string;
  /** mod+f — in-session find (transcript). */
  find: string;
  /** mod+g / mod+shift+g — next / previous find match while find is open. */
  findNext: string;
  findPrevious: string;
  /** mod+p — Quick Open workspace files (read-only viewer). */
  quickOpen: string;
  /** mod+j — show/hide the integrated terminal panel (T28). */
  terminal: string;
  /** mod+\ — show/hide the workspace Files tree (T32, OpenCode `fileTree.toggle`). */
  files: string;
  /** mod+alt+b (macOS) / mod+shift+r — toggle the session Review pane (T30). */
  review: string;
  /** mod+shift+e — toggle the in-app Browser panel (T38). */
  browser: string;
}

/**
 * Render the keyboard shortcuts in the platform's convention: compact glyphs
 * on macOS (`⌘B`, `⇧⌘F`, `⌘T`) and `Ctrl+…` chords elsewhere. Pure so the
 * sidebar, Home/Search views and tooltips share one source of truth.
 */
export function shortcutHints(isMac: boolean): ShortcutHints {
  if (isMac) {
    return {
      home: '⌘B',
      search: '⇧⌘F',
      newSession: '⌘T',
      settings: '⌘,',
      projectSwitch: '⇧⌘O',
      openProject: '⌘O',
      palette: '⇧⌘P',
      modelPicker: '⌘K',
      cycleVariant: '⇧⌘D',
      cycleMode: '⌘.',
      previousSession: '⌥↑',
      nextSession: '⌥↓',
      rename: '⌃R',
      find: '⌘F',
      findNext: '⌘G',
      findPrevious: '⇧⌘G',
      quickOpen: '⌘P',
      terminal: '⌘J',
      files: '⌘\\',
      review: '⌥⌘B',
      browser: '⇧⌘E',
    };
  }
  return {
    home: 'Ctrl+B',
    search: 'Ctrl+Shift+F',
    newSession: 'Ctrl+T',
    settings: 'Ctrl+,',
    projectSwitch: 'Ctrl+Shift+O',
    openProject: 'Ctrl+O',
    palette: 'Ctrl+Shift+P',
    modelPicker: 'Ctrl+K',
    cycleVariant: 'Ctrl+Shift+D',
    cycleMode: 'Ctrl+.',
    previousSession: 'Alt+↑',
    nextSession: 'Alt+↓',
    rename: 'Ctrl+R',
    find: 'Ctrl+F',
    findNext: 'Ctrl+G',
    findPrevious: 'Ctrl+Shift+G',
    quickOpen: 'Ctrl+P',
    terminal: 'Ctrl+J',
    files: 'Ctrl+\\',
    review: 'Ctrl+Shift+R',
    browser: 'Ctrl+Shift+E',
  };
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
export function modelDisplayLabel(models: readonly ModelDto[], modelId: string): string {
  const friendly = modelDisplayName(modelId);
  const model = models.find((entry) => entry.id === modelId);
  if (!model) return friendly;
  return `${providerLabel(model.provider)} / ${friendly}`;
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
    (model) => [model.id, modelDisplayName(model.id), providerLabel(model.provider)] as const,
  );
  if (modelId.length > 0 && !options.some(([id]) => id === modelId)) {
    const prefix = modelId.includes('/') ? modelId.slice(0, modelId.indexOf('/')) : '';
    options.unshift([
      modelId,
      modelDisplayName(modelId),
      providerLabel(prefix),
    ] as const);
  }
  return options;
}

/**
 * Restrained one-line meta for a sidebar session row: `Build · 5m ago`, or
 * `Subagent · 2h ago` for nested child sessions.
 */
export function sessionMeta(session: SessionDto, nowMs: number = Date.now()): string {
  const kind = session.parent_id ? 'Subagent' : modeLabel(session.mode);
  return `${kind} · ${formatRelativeTime(session.updated_at, nowMs)}`;
}

/** Title-cased tool status for inspector and tool-row badges. */
export function toolStatusLabel(status: ToolStatus): string {
  switch (status) {
    case 'running':
      return 'Running';
    case 'error':
      return 'Failed';
    case 'completed':
      return 'Completed';
  }
}

/** Badge tone matching a tool status (template quiet semantic palette). */
export function toolStatusTone(status: ToolStatus): 'info' | 'danger' | 'ok' {
  switch (status) {
    case 'running':
      return 'info';
    case 'error':
      return 'danger';
    case 'completed':
      return 'ok';
  }
}
