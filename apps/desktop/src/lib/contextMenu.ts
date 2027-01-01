// Pure helpers behind the T27 right-click context menus: pointer placement
// with viewport clamping/flipping, platform shortcut labels, text-range math
// for Cut/Copy/Paste on controlled inputs, and the item models for every menu
// surface (message, edit, link, tab, project, generic). No React/DOM/Tauri
// here so every decision is unit-testable.

import { QUOTE_COPY } from './messageQuotes';

export interface ContextMenuPoint {
  x: number;
  y: number;
}

export interface ContextMenuViewport {
  width: number;
  height: number;
}

export interface ContextMenuPlacementOptions {
  /** Preferred menu width in px (default 240). */
  width?: number;
  /** Smallest allowed width; the viewport can still shrink below it. */
  minWidth?: number;
  /** Hard cap on the preferred width (defaults to `width`). */
  maxWidth?: number;
  /** Hard cap on menu height (default 420). */
  maxHeight?: number;
  /** Height the menu wants before flipping above the pointer (default 240). */
  estimatedHeight?: number;
  /** Minimum distance from every viewport edge (default 8). */
  inset?: number;
  /** Gap between the pointer and the menu (default 2). */
  gap?: number;
}

export interface ContextMenuPlacement {
  side: 'above' | 'below';
  left: number;
  top: number;
  width: number;
  maxHeight: number;
}

/**
 * Place a pointer-triggered context menu inside the viewport.
 *
 * The menu opens just below/right of the pointer, flips above when there is
 * not enough room below (and more room above), and shifts left so its right
 * edge stays `inset` px from the viewport edge. `maxHeight` is clamped to the
 * space on the chosen side so long menus scroll instead of clipping; callers
 * pass the measured height as `estimatedHeight` after mount for an exact flip.
 */
export function placeContextMenu(
  point: ContextMenuPoint,
  viewport: ContextMenuViewport,
  options: ContextMenuPlacementOptions = {},
): ContextMenuPlacement {
  const inset = Math.max(0, options.inset ?? 8);
  const gap = Math.max(0, options.gap ?? 2);
  const vw = Math.max(0, Number.isFinite(viewport.width) ? viewport.width : 0);
  const vh = Math.max(0, Number.isFinite(viewport.height) ? viewport.height : 0);
  const rawX = Number.isFinite(point.x) ? point.x : 0;
  const rawY = Number.isFinite(point.y) ? point.y : 0;
  const cx = Math.min(Math.max(0, rawX), vw);
  const cy = Math.min(Math.max(0, rawY), vh);

  const availableWidth = Math.max(0, vw - 2 * inset);
  const preferred = Math.max(0, options.width ?? 240);
  const minWidth = Math.max(0, options.minWidth ?? 0);
  const maxWidth = Math.max(minWidth, options.maxWidth ?? preferred);
  const width = Math.min(availableWidth, Math.max(minWidth, Math.min(preferred, maxWidth)));
  const left = Math.max(
    inset,
    Math.min(cx, Math.max(inset, vw - inset - width)),
  );

  const maxHeightCap = Math.max(0, Math.min(options.maxHeight ?? 420, vh - 2 * inset));
  const estimatedHeight = Math.max(0, options.estimatedHeight ?? 240);
  const desiredHeight = Math.min(estimatedHeight, maxHeightCap);
  const belowSpace = Math.max(0, vh - inset - cy - gap);
  const aboveSpace = Math.max(0, cy - gap - inset);
  const side: 'above' | 'below' =
    belowSpace >= desiredHeight || belowSpace >= aboveSpace ? 'below' : 'above';
  const available = side === 'below' ? belowSpace : aboveSpace;
  const maxHeight = Math.max(0, Math.min(maxHeightCap, available));
  const height = Math.min(desiredHeight, maxHeight);
  const top =
    side === 'below'
      ? Math.max(inset, Math.min(cy + gap, vh - inset - height))
      : Math.max(inset, Math.min(cy - gap - height, vh - inset - height));

  return { side, left, top, width, maxHeight };
}

// ---------------------------------------------------------------------------
// Shortcut labels
// ---------------------------------------------------------------------------

export interface EditShortcuts {
  cut: string;
  copy: string;
  paste: string;
  selectAll: string;
}

/** True on macOS/iOS-style platforms (drives ⌘ vs Ctrl shortcut hints). */
export function isMacPlatform(platform?: string | null): boolean {
  const value =
    platform ?? (typeof navigator !== 'undefined' ? (navigator.platform || navigator.userAgent) : '');
  return /Mac|iPhone|iPad|iPod/i.test(value);
}

/** Platform shortcut hints for the edit menu rows. */
export function editShortcuts(isMac: boolean): EditShortcuts {
  return isMac
    ? { cut: '⌘X', copy: '⌘C', paste: '⌘V', selectAll: '⌘A' }
    : { cut: 'Ctrl+X', copy: 'Ctrl+C', paste: 'Ctrl+V', selectAll: 'Ctrl+A' };
}

// ---------------------------------------------------------------------------
// Text-range math shared by the editable-field Cut/Copy/Paste handlers
// ---------------------------------------------------------------------------

export interface TextRange {
  start: number;
  end: number;
}

/** Clamp and order a UTF-16 selection range inside `value`. */
export function clampTextRange(value: string, start: number, end: number): TextRange {
  const length = value.length;
  const a = Math.min(Math.max(Number.isFinite(start) ? Math.trunc(start) : 0, 0), length);
  const b = Math.min(Math.max(Number.isFinite(end) ? Math.trunc(end) : a, 0), length);
  return a <= b ? { start: a, end: b } : { start: b, end: a };
}

export interface TextReplacement {
  value: string;
  /** Caret position after the edit (before the inserted text + its length). */
  caret: number;
  start: number;
  end: number;
}

/** Replace `[start, end)` in `value` with `replacement` (pure; no DOM). */
export function replaceTextRange(
  value: string,
  start: number,
  end: number,
  replacement: string,
): TextReplacement {
  const range = clampTextRange(value, start, end);
  const next = `${value.slice(0, range.start)}${replacement}${value.slice(range.end)}`;
  const caret = range.start + replacement.length;
  return { value: next, caret, start: range.start, end: range.start + replacement.length };
}

export interface TextDeletion {
  value: string;
  caret: number;
  removed: string;
}

/** Delete `[start, end)` from `value`, returning the removed text for Cut. */
export function deleteTextRange(value: string, start: number, end: number): TextDeletion {
  const range = clampTextRange(value, start, end);
  return {
    value: `${value.slice(0, range.start)}${value.slice(range.end)}`,
    caret: range.start,
    removed: value.slice(range.start, range.end),
  };
}

// ---------------------------------------------------------------------------
// Menu item models (pure descriptors; components attach icons + handlers)
// ---------------------------------------------------------------------------

export interface MenuItemSpec {
  id: string;
  label: string;
  description?: string;
  shortcut?: string;
  enabled: boolean;
  danger?: boolean;
}

export interface MenuSectionSpec {
  id: string;
  label?: string;
  items: MenuItemSpec[];
}

function section(id: string, items: MenuItemSpec[], label?: string): MenuSectionSpec {
  return label === undefined ? { id, items } : { id, label, items };
}

/** Rough height used for the initial placement before the menu is measured. */
export function estimateContextMenuHeight(
  sections: readonly { label?: string; items: readonly unknown[] }[],
  options: { header?: boolean } = {},
): number {
  let height = 12; // top + bottom padding + border
  if (options.header) height += 44;
  height += Math.max(0, sections.length - 1) * 9; // separators
  for (const entry of sections) {
    if (entry.label) height += 22;
    height += entry.items.length * 30;
  }
  return height;
}

/** Return a copy of `sections` with one item patched (used for async Paste state). */
export function patchMenuSections(
  sections: readonly MenuSectionSpec[],
  itemId: string,
  patch: Partial<Omit<MenuItemSpec, 'id'>>,
): MenuSectionSpec[] {
  return sections.map((entry) => ({
    ...entry,
    items: entry.items.map((item) => (item.id === itemId ? { ...item, ...patch } : item)),
  }));
}

export interface EditMenuOptions {
  hasSelection: boolean;
  /** False for readOnly/disabled fields (Cut/Paste disabled, Copy/Select all stay). */
  canEdit: boolean;
  canPaste: boolean;
  /** Only a field with a dedicated literal insertion path opts in. */
  plainPaste?: { enabled: boolean; shortcut: boolean };
  history?: { undo: boolean; redo: boolean; undoShortcut: boolean; redoShortcut: boolean };
  isMac?: boolean;
}

/** Cut / Copy / Paste + Select all with real enablement and shortcut hints. */
export function editMenuSections(options: EditMenuOptions): MenuSectionSpec[] {
  const shortcuts = editShortcuts(options.isMac ?? false);
  const clipboard: MenuItemSpec[] = [
    {
      id: 'cut',
      label: 'Cut',
      description: 'Cut selection',
      shortcut: shortcuts.cut,
      enabled: options.canEdit && options.hasSelection,
    },
    {
      id: 'copy',
      label: 'Copy',
      description: 'Copy selection',
      shortcut: shortcuts.copy,
      enabled: options.hasSelection,
    },
    {
      id: 'paste',
      label: 'Paste',
      description: 'Paste from clipboard',
      shortcut: shortcuts.paste,
      enabled: options.canEdit && options.canPaste,
    },
  ];
  if (options.plainPaste) {
    clipboard.push({
      id: 'paste-plain',
      label: 'Paste as plain text',
      description: 'Insert text without attachments or linked mentions',
      shortcut: options.plainPaste.shortcut ? (options.isMac ? '⇧⌘V' : 'Ctrl+Shift+V') : undefined,
      enabled: options.canEdit && options.canPaste && options.plainPaste.enabled,
    });
  }
  const history = options.history;
  return [
    ...(history ? [section('history', [
      { id: 'undo', label: 'Undo', description: 'Undo a draft edit', enabled: options.canEdit && history.undo,
        shortcut: history.undoShortcut ? (options.isMac ? '⌘Z' : 'Ctrl+Z') : undefined },
      { id: 'redo', label: 'Redo', description: 'Redo a draft edit', enabled: options.canEdit && history.redo,
        shortcut: history.redoShortcut ? (options.isMac ? '⇧⌘Z' : 'Ctrl+Y') : undefined },
    ])] : []),
    section('clipboard', clipboard),
    section('selection', [
      {
        id: 'select-all',
        label: 'Select all',
        description: 'Select everything in this field',
        shortcut: shortcuts.selectAll,
        enabled: true,
      },
    ]),
  ];
}

export interface TabMenuOptions {
  /** True for the tab currently active (the tab's own session may be live). */
  isActive: boolean;
  /** Number of open tabs (drives Close others / Close all tabs). */
  tabCount: number;
  /** True when a closed-tab record is available for Reopen closed tab. */
  canReopen: boolean;
  /** True when this tab's session is known, so Session actions… is real. */
  canOpenSession: boolean;
  /** False while an update/modal locks tab actions. */
  canOpen?: boolean;
  /** T78: this tab's session owns a running/starting turn (offers Stop turn). */
  tabRunning?: boolean;
  /** T78: a targeted Stop for this tab's turn is still winding down. */
  tabStopping?: boolean;
}

/**
 * Tab context menu: Open / Duplicate, Close / Close others / Close all tabs /
 * Reopen closed tab, then the existing session actions menu for the tab's
 * session. Every row maps to an existing T22 tab handler (no fake entries).
 */
export function tabMenuSections(options: TabMenuOptions): MenuSectionSpec[] {
  const canOpen = options.canOpen ?? true;
  return [
    // T78: background Stop for a running tab. Targets the tab's session id
    // directly — the active tab/display never changes and other turns keep
    // running. Omitted for idle tabs (the old menu shape is unchanged).
    ...(options.tabRunning === true
      ? [
          section('stop', [
            {
              id: 'tab-stop',
              label: options.tabStopping === true ? 'Stopping…' : 'Stop turn',
              description:
                options.tabStopping === true
                  ? 'Waiting for this tab’s turn to stop; other sessions keep running'
                  : 'Stop this tab’s running turn. Other sessions keep running.',
              enabled: true,
            },
          ]),
        ]
      : []),
    section('tab', [
      {
        id: 'tab-open',
        label: 'Open tab',
        description: 'Switch to this tab',
        enabled: canOpen && !options.isActive,
      },
      {
        id: 'tab-duplicate',
        label: 'Duplicate tab',
        description: 'Open another tab for the same session',
        enabled: canOpen,
      },
    ]),
    section('close', [
      {
        id: 'tab-close',
        label: 'Close tab',
        description: 'Close this tab',
        enabled: canOpen,
      },
      {
        id: 'tab-close-others',
        label: 'Close others',
        description: 'Keep only this tab open',
        enabled: canOpen && options.tabCount > 1,
      },
      {
        id: 'tab-close-all',
        label: 'Close all tabs',
        description: 'Close every open tab',
        enabled: canOpen && options.tabCount > 0,
      },
      {
        id: 'tab-reopen',
        label: 'Reopen closed tab',
        description: 'Restore the most recently closed tab',
        enabled: canOpen && options.canReopen,
      },
      {
        id: 'tab-closed-search',
        label: 'Search recently closed…',
        description: 'Find a closed tab or a recent chat',
        enabled: canOpen,
      },
    ]),
    section('session', [
      {
        id: 'tab-session-actions',
        label: 'Session actions…',
        description: 'Rename, fork, unread, mute, hide, copy, save or delete this session',
        enabled: canOpen && options.canOpenSession,
      },
    ]),
  ];
}

export interface MessageHistoryMenuOptions {
  /** Available for the main workbench with a native recovery buffer. */
  undo?: boolean;
  keepFiles?: boolean;
  /**
   * Persisted message id (the turn's user request or first assistant row) that
   * Fork from here / Rewind to here… operate on. `null` while the turn is an
   * unsaved optimistic/streaming entry: both entries stay visible but disabled
   * with an honest explanation instead of pretending to work.
   */
  messageId: string | null;
}

/**
 * T46 quote rows for the message menu. Both fields are already scoped to what
 * can honestly be quoted: `messageText` is empty unless the right-click landed
 * on a user message or assistant prose (tool-only output and reasoning do not
 * offer Quote message), and `selectionText` is empty unless a transcript
 * selection resolves to one message. Empty fields hide their row; omitting
 * `quote` entirely keeps the pre-T46 menu unchanged.
 */
export interface MessageQuoteMenuOptions {
  askOnSide?: boolean;
  /** Plain text for Quote message (full message text, capped when added). */
  messageText: string;
  /** Quotable selection text for Quote selection. */
  selectionText: string;
}

export interface MessageMenuOptions {
  reuse?: { enabled: boolean; description: string };
  /** Plain text of the right-clicked message (request text or assistant prose). */
  messageText: string;
  /** Current document selection, copied verbatim by Copy selection. */
  selectionText: string;
  /** Text of the code block under the pointer (empty when not in one). */
  codeText: string;
  /** True when the message has any selectable text at all. */
  hasContent: boolean;
  /** T36: when present, appends the Fork from here / Rewind to here… actions. */
  history?: MessageHistoryMenuOptions;
  /** T46: adds Quote message / Quote selection for transcript quoting. */
  quote?: MessageQuoteMenuOptions;
}

/**
 * Transcript message menu: Copy message (plain text), Copy selection when a
 * selection exists, Copy code when right-clicking a code block, Select all
 * (the message's text), T46's Quote message / Quote selection (when `quote`
 * is provided and the surface can honestly be quoted), and — when `history`
 * is provided — T36's Fork from here / Rewind to here… actions. Returns []
 * when there is nothing real to offer.
 */
export function messageMenuSections(options: MessageMenuOptions): MenuSectionSpec[] {
  const message = options.messageText.trim().length > 0;
  const selection = options.selectionText.length > 0;
  const code = options.codeText.trim().length > 0;
  const anchor = options.history?.messageId ?? null;
  const historyAvailable = anchor !== null && anchor.trim().length > 0;
  const quoteMessage = (options.quote?.messageText ?? '').trim();
  const quoteSelection = (options.quote?.selectionText ?? '').trim();
  if (
    !options.hasContent &&
    !selection &&
    !code &&
    !historyAvailable && !options.reuse &&
    quoteMessage.length === 0 &&
    quoteSelection.length === 0
  ) {
    return [];
  }
  const copy: MenuItemSpec[] = [];
  if (options.hasContent || message) {
    copy.push({
      id: 'copy-message',
      label: 'Copy message',
      description: 'Copy this message as plain text',
      enabled: message,
    });
  }
  if (selection) {
    copy.push({
      id: 'copy-selection',
      label: 'Copy selection',
      description: 'Copy the selected text',
      enabled: true,
    });
  }
  if (code) {
    copy.push({
      id: 'copy-code',
      label: 'Copy code',
      description: 'Copy this code block',
      enabled: true,
    });
  }
  const sections: MenuSectionSpec[] = [];
  if (copy.length > 0) sections.push(section('copy', copy));
  // T46: quote rows sit between the copy actions and Select all (the copy
  // group itself is unchanged). Quote message is offered only for real user /
  // assistant prose text; Quote selection only when the selection resolved to
  // a quotable transcript message.
  const quote: MenuItemSpec[] = [];
  if (quoteMessage.length > 0) {
    quote.push({
      id: 'quote-message',
      label: QUOTE_COPY.quoteMessage,
      description: 'Quote this message into your next prompt',
      enabled: true,
    });
  }
  if (quoteSelection.length > 0) {
    quote.push({
      id: 'quote-selection',
      label: QUOTE_COPY.quoteSelection,
      description: 'Quote the selected text into your next prompt',
      enabled: true,
    });
    if (options.quote?.askOnSide) quote.push({
      id: 'ask-on-side',
      label: 'Ask on the side',
      description: 'Review a separate question about this selection',
      enabled: true,
    });
  }
  if (quote.length > 0) sections.push(section('quote', quote));
  if (options.hasContent) {
    sections.push(
      section('select', [
        {
          id: 'select-all',
          label: 'Select all',
          description: 'Select this message’s text',
          enabled: true,
        },
      ]),
    );
  }
  if (options.reuse) {
    sections.push(section('draft', [{
      id: 'use-as-draft',
      label: 'Use as draft',
      description: options.reuse.description,
      enabled: options.reuse.enabled,
    }]));
  }
  if (options.history !== undefined) {
    // T36 history actions sit last, separated from the copy actions. Rewind is
    // destructive and stays enabled only for a persisted message; the confirm
    // modal and the backend enforce the busy refusal.
    sections.push(
      section('history', [
        {
          id: 'fork-message',
          label: 'Fork from here',
          description: historyAvailable
            ? 'Copy this conversation into a new session'
            : 'Available once this message is saved',
          enabled: historyAvailable,
        },
        ...(options.history.undo ? [{
          id: 'undo-message',
          label: 'Undo from here…',
          description: historyAvailable
            ? 'Review the changes and keep one Redo in this chat'
            : 'Available once this message is saved',
          enabled: historyAvailable,
        }] : []),
        ...(options.history.undo && options.history.keepFiles && historyAvailable ? [{
          id: 'undo-message-keep-files',
          label: 'Undo, keep files…',
          description: 'Review removing messages and returning this request to your draft',
          enabled: true,
        }] : []),
        {
          id: 'rewind-message',
          label: 'Rewind to here…',
          description: historyAvailable
            ? 'Permanently remove this turn and later messages and restore files'
            : 'Available once this message is saved',
          enabled: historyAvailable,
          danger: true,
        },
      ]),
    );
  }
  return sections;
}

export interface LinkMenuOptions {
  url: string;
  /** True inside the Tauri WebView (shell:allow-open scope applies). */
  tauri: boolean;
}

/**
 * Tauri `shell:allow-open` scope (mirrors `src-tauri/tauri.conf.json`): GitHub
 * TruongCode URLs plus the provider API-key console pages used by onboarding.
 * Any other link only offers Copy link, because opening it would be rejected.
 */
const TAURI_OPEN_SCOPES: readonly RegExp[] = [
  /^https:\/\/github\.com\/iant4093\/TruongCode(?:\/[A-Za-z0-9\-_~%][A-Za-z0-9\-._~%#?=&]*)*\/?$/,
  /^https:\/\/console\.anthropic\.com\/settings\/keys$/,
  /^https:\/\/platform\.openai\.com\/api-keys$/,
  /^https:\/\/aistudio\.google\.com\/apikey$/,
  /^https:\/\/openrouter\.ai\/keys$/,
  /^https:\/\/console\.groq\.com\/keys$/,
  /^https:\/\/console\.x\.ai\/$/,
  /^https:\/\/platform\.deepseek\.com\/api_keys$/,
  /^https:\/\/console\.mistral\.ai\/api-keys$/,
  /^https:\/\/api\.together\.ai\/settings\/api-keys$/,
  /^https:\/\/fireworks\.ai\/account\/api-keys$/,
  /^https:\/\/cloud\.cerebras\.ai\/$/,
  /^https:\/\/vercel\.com\/account\/settings\/ai-gateway$/,
];

/** Whether an external link can be opened with the existing helper. */
export function canOpenLink(url: string, tauri: boolean): boolean {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return false;
  }
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') return false;
  if (!tauri) return true;
  return TAURI_OPEN_SCOPES.some((pattern) => pattern.test(parsed.href));
}

/** External-link menu: Copy link, plus Open link only when the helper allows it. */
export function linkMenuSections(options: LinkMenuOptions): MenuSectionSpec[] {
  const url = options.url.trim();
  if (url.length === 0) return [];
  const items: MenuItemSpec[] = [
    {
      id: 'copy-link',
      label: 'Copy link',
      description: 'Copy the link address',
      enabled: true,
    },
  ];
  if (/^https?:\/\//i.test(url) && canOpenLink(url, options.tauri)) {
    items.push({
      id: 'open-link',
      label: 'Open link',
      description: 'Open in the system browser',
      enabled: true,
    });
  }
  return [section('link', items)];
}

export interface ProjectMenuOptions {
  path: string;
  /** Search is available on a registered Home project row. */
  offerSearch?: boolean;
  /** Only verified Home and Settings rows may edit a local display name. */
  canEditName?: boolean;
  /** Eligible unread chats among this project's visible Home recents. */
  readableCount?: number;
  isCurrent: boolean;
  canOpen: boolean;
  /** Platform wording for the T32 reveal action (`Reveal in Finder`, …). */
  revealLabel?: string;
}

/**
 * Home / Settings project row menu: Open project, Copy path and (for the
 * active workspace only) Reveal in Finder / File Explorer. Revealing another
 * project's path is never possible: the host only reveals inside the active
 * workspace, so the item stays visible but disabled for non-current rows.
 */
export function projectMenuSections(options: ProjectMenuOptions): MenuSectionSpec[] {
  const path = options.path.trim();
  const count = options.readableCount ?? 0;
  return [
    section('project', [
      {
        id: 'project-open',
        label: 'Open project',
        description: options.isCurrent ? 'Open the current project' : 'Switch to this project',
        enabled: options.canOpen && path.length > 0,
      },
      ...(options.offerSearch ? [{
        id: 'project-search',
        label: 'Search sessions here',
        description: 'Search this project without switching workspaces',
        enabled: options.canOpen && path.length > 0,
      }] : []),
      ...(options.canEditName === undefined ? [] : [{
        id: 'project-name',
        label: 'Edit project name…',
        description: 'Choose a display name for this profile',
        enabled: options.canEditName && options.canOpen && path.length > 0,
      }, {
        id: 'project-icon',
        label: 'Choose project icon…',
        description: 'Use a different icon for this project in this profile',
        enabled: options.canEditName && options.canOpen && path.length > 0,
      }]),
      ...(options.offerSearch && Number.isSafeInteger(count) && count > 0 ? [{
        id: 'project-read',
        label: `Mark ${count} recent chat${count === 1 ? '' : 's'} as read`,
        description: 'Mark only visible unread chats in this project as read. Running and muted chats stay unchanged.',
        enabled: options.canOpen && path.length > 0,
      }] : []),
      {
        id: 'project-copy-path',
        label: 'Copy path',
        description: 'Copy the project path',
        enabled: path.length > 0,
      },
    ]),
    section('system', [
      {
        id: 'project-reveal',
        label: options.revealLabel ?? 'Reveal in Finder',
        description: options.isCurrent
          ? 'Show the workspace folder in the system file manager'
          : 'Only the current workspace can be revealed',
        enabled: options.isCurrent && path.length > 0,
      },
    ]),
  ];
}

export interface ProjectSwitcherMenuOptions {
  path: string;
  canOpen: boolean;
  /** Platform wording for the T32 reveal action (`Reveal in Finder`, …). */
  revealLabel?: string;
}

/** Sidebar project-switcher menu: Switch project…, Copy path + Reveal in Finder. */
export function projectSwitcherMenuSections(
  options: ProjectSwitcherMenuOptions,
): MenuSectionSpec[] {
  const path = options.path.trim();
  return [
    section('project', [
      {
        id: 'project-switch',
        label: 'Switch project…',
        description: 'Choose another recent project or folder',
        enabled: options.canOpen && path.length > 0,
      },
      {
        id: 'project-copy-path',
        label: 'Copy path',
        description: 'Copy the current project path',
        enabled: path.length > 0,
      },
    ]),
    section('system', [
      {
        id: 'project-reveal',
        label: options.revealLabel ?? 'Reveal in Finder',
        description: 'Show the workspace folder in the system file manager',
        enabled: path.length > 0,
      },
    ]),
  ];
}

export interface GenericMenuOptions {
  selectionText: string;
}

/** Fallback for non-editable text: Copy selection + Select all (never empty). */
export function genericMenuSections(options: GenericMenuOptions): MenuSectionSpec[] {
  return [
    section('page', [
      {
        id: 'generic-copy',
        label: 'Copy',
        description: 'Copy the selected text',
        enabled: options.selectionText.length > 0,
      },
      {
        id: 'generic-select-all',
        label: 'Select all',
        description: 'Select the text on this page',
        enabled: true,
      },
    ]),
  ];
}
