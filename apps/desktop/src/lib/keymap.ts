// T39 editable keybindings — the single source of truth for the global
// keyboard shortcuts this build actually handles.
//
// The model is deliberately platform-aware:
//
//  * `Mod` means Command (⌘) on macOS and Control on every other platform.
//    `Ctrl`, `Alt`, `Shift` and `Meta` name the physical modifiers explicitly
//    (so `Ctrl+R` stays Control+R on macOS, matching OpenCode's rename chord).
//  * A chord is a set of modifiers plus one base key. Printable keys are
//    stored as their *base* key plus the Shift modifier (`Mod+Shift+P`), so a
//    recorded chord is layout-canonical (event.code is preferred when the
//    browser provides it, with event.key as fallback for synthetic events).
//  * Each editable action has 1–4 chords. An override is stored as a list of
//    canonical chord strings; `[]` means "explicitly unbound". Actions with no
//    override follow the platform defaults below. `shortcutHints` and the
//    Settings → Shortcuts editor both read the effective bindings, so the UI
//    can never show a shortcut the handler does not actually run.
//
// Fixed keys (not editable, shown with a `Fixed` badge in Settings):
//  * Esc — closes overlays / cancels recording / stops a running turn.
//  * Ctrl+G — stops a running turn (outside the find bar); ⌘G / ⇧⌘G find
//    next / previous while the find bar is open.
//  * Mod+= / Mod+- / Mod+0 — interface zoom.
//  * Mod+1…Mod+9 — switch to tab 1–9.
//  * Composer-local send and newline keys are editable. They never fire as
//    global bindings. Slash, @ and Esc remain fixed within their menus.
//  * Terminal-local copy/paste chords (⌘C/⌘V on macOS, Ctrl+Shift+C/V
//    elsewhere); the terminal owns the keyboard while focused.
//  * OS/WebView-reserved chords (quit, hide, minimize, app switcher, reload on
//    macOS) are rejected by validation.
//
// Persistence lives in the UI preferences blob (`keymapOverrides`; T99: `truongcode.ui.preferences.v2`, migrated from v1).
// Unknown action ids, malformed values, invalid/reserved chords, duplicates and
// cross-action conflicts are ignored per action, which falls back to that
// action's platform defaults — a corrupt preference can never brick input.

/**
 * Platform probe used by Settings → Shortcuts (and App's `IS_MAC_PLATFORM`):
 * macOS renders glyph chords, every other platform Ctrl/Alt spellings.
 */
export function detectMacPlatform(): boolean {
  try {
    if (typeof navigator === 'undefined') return false;
    const ua = typeof navigator.userAgent === 'string' ? navigator.userAgent : '';
    const platform = typeof navigator.platform === 'string' ? navigator.platform : '';
    return /Mac/i.test(ua) || /Mac/i.test(platform);
  } catch {
    return false;
  }
}

import { MODEL_SLOTS, presetAction, type PresetAction } from './modelSlots';

export type KeymapGroupId = 'general' | 'tabs' | 'sessions' | 'composer' | 'models' | 'terminal';

export type ComposerActionId = 'composerSend' | 'composerNewline' | 'composerSendMod' | 'composerQueue'
  | 'composerQueueFirst' | 'composerInPlace';

export function isComposerAction(id?: string): id is ComposerActionId {
  return id === 'composerSend' || id === 'composerNewline' || id === 'composerSendMod' || id === 'composerQueue' ||
    id === 'composerQueueFirst' || id === 'composerInPlace';
}

export type KeymapActionId =
  | ComposerActionId
  | 'commandPalette'
  | 'searchCommands'
  | 'selectProject'
  | 'selectDraftWorkspace'
  | 'cycleDraftWorkspace'
  | 'chooseDraftBranch'
  | 'attachFile'
  | 'attachReference'
  | 'goBack'
  | 'goForward'
  | 'manageMcp'
  | 'manageProviders'
  | 'searchSessions'
  | 'findInSession'
  | 'findNext'
  | 'findPrevious'
  | 'jumpMessage'
  | 'previousMessage'
  | 'nextMessage'
  | 'quickOpen'
  | 'addFileSelection'
  | 'toggleFiles'
  | 'toggleDock'
  | 'panelChatOnly'
  | 'panelSplit'
  | 'panelFull'
  | 'panelOverlay'
  | 'toggleReview'
  | 'expandReview'
  | 'toggleBrowser'
  | 'toggleHome'
  | 'openSettings'
  | 'openSettingsWindow'
  | 'openProject'
  | 'newSession'
  | 'closeTab'
  | 'closeSessionTab'
  | 'reopenClosedTab'
  | 'nextTab'
  | 'prevTab'
  | 'toggleSidebar'
  | 'parentSession'
  | 'workerSessions'
  | 'previousSession'
  | 'nextSession'
  | 'previousUnseen'
  | 'nextUnseen'
  | 'renameSession'
  | 'archiveSession'
  | 'toggleAutoAccept'
  | 'pickModel'
  | 'cycleVariant'
  | 'cycleAgent'
  | 'reverseCycleAgent'
  | PresetAction
  | 'toggleTerminal'
  | 'newTerminal'
  | 'terminalLeader'
  | 'togglePromptMode'
  | 'focusComposer';

/** Maximum chords bound to one action. */
export const MAX_CHORDS_PER_ACTION = 4;

export interface KeymapAction {
  id: KeymapActionId;
  group: KeymapGroupId;
  label: string;
  description: string;
  /** Platform defaults: canonical chords (see `canonicalChord`). */
  defaults: { mac: readonly string[]; other: readonly string[] };
}

// These alternatives used to be available for assignment. Preserve any
// saved owner while keeping the original primary shortcuts and their order.
const MAC_NAVIGATION = { nextTab: 'Mod+Shift+]', prevTab: 'Mod+Shift+[', jumpMessage: 'Mod+Alt+G' };
const OTHER_NAVIGATION = { toggleHome: 'Alt+Home', jumpMessage: 'Mod+Alt+G' };

export function navigationAlias(action: KeymapActionId, isMac: boolean): string | undefined {
  const aliases: Partial<Record<KeymapActionId, string>> = isMac ? MAC_NAVIGATION : OTHER_NAVIGATION;
  return aliases[action];
}

/**
 * Every editable action in display order. Actions are grouped for Settings;
 * `shortcutGroups` renders them in this order. Defaults reproduce OpenCode
 * 2.5.1's keymap (`opencode-ui/src/keymap/mod.rs` + `base.rs`) where one
 * exists, plus the TruongCode-specific actions; T54 corrected the palette,
 * model picker, browser and tab defaults that earlier builds had inverted.
 */
export const KEYMAP_ACTIONS: readonly KeymapAction[] = [
  {
    id: 'commandPalette',
    group: 'general',
    label: 'Command palette',
    description: 'Open the command palette',
    // OpenCode `command.palette`: mod+k, mod+shift+p (both platforms).
    defaults: { mac: ['Mod+K', 'Mod+Shift+P'], other: ['Mod+K', 'Mod+Shift+P'] },
  },
  {
    id: 'searchCommands',
    group: 'general',
    label: 'Search commands',
    description: 'Search actions without querying files or sessions',
    defaults: { mac: ['Mod+Shift+K'], other: ['Mod+Shift+K'] },
  },
  {
    id: 'goBack',
    group: 'general',
    label: 'Go back',
    description: 'Return to the previously visited page',
    defaults: { mac: ['Mod+['], other: ['Mod+['] },
  },
  {
    id: 'goForward',
    group: 'general',
    label: 'Go forward',
    description: 'Revisit the next page in history',
    defaults: { mac: ['Mod+]'], other: ['Mod+]'] },
  },
  {
    id: 'manageMcp',
    group: 'general',
    label: 'Manage MCP servers',
    description: 'Connect, inspect or disable tool servers',
    defaults: { mac: ['Mod+;'], other: ['Mod+;'] },
  },
  {
    id: 'manageProviders',
    group: 'general',
    label: 'Manage providers',
    description: 'Connect a provider or update credentials',
    defaults: { mac: ['Mod+Shift+;'], other: ['Mod+Shift+;'] },
  },
  {
    id: 'searchSessions',
    group: 'general',
    label: 'Search sessions',
    description: 'Search sessions across every project',
    defaults: { mac: ['Mod+Shift+F'], other: ['Mod+Shift+F'] },
  },
  {
    id: 'findInSession',
    group: 'general',
    label: 'Find in session',
    description: 'Find in the current session transcript (press again to select the query)',
    defaults: { mac: ['Mod+F'], other: ['Mod+F'] },
  },
  {
    id: 'findNext',
    group: 'general',
    label: 'Find next match in session',
    description: 'Advance while session Find is open. Enter also works in the query.',
    defaults: { mac: ['Mod+G', 'Ctrl+G'], other: ['Mod+G'] },
  },
  {
    id: 'findPrevious',
    group: 'general',
    label: 'Find previous match in session',
    description: 'Go back while session Find is open. Shift+Enter also works in the query.',
    defaults: { mac: ['Mod+Shift+G', 'Ctrl+Shift+G'], other: ['Mod+Shift+G'] },
  },
  {
    id: 'addFileSelection',
    group: 'general',
    label: 'Add selection to chat',
    description: 'Add selected source lines from the file viewer to the composer',
    defaults: { mac: ['Mod+Shift+L'], other: ['Mod+Shift+L'] },
  },
  {
    id: 'quickOpen',
    group: 'general',
    label: 'Quick Open',
    description: 'Quick Open a workspace file in the read-only viewer',
    defaults: { mac: ['Mod+P'], other: ['Mod+P'] },
  },
  {
    id: 'toggleFiles',
    group: 'general',
    label: 'Toggle Files tree',
    description: 'Toggle the workspace Files tree',
    defaults: { mac: ['Mod+\\'], other: ['Mod+\\'] },
  },
  {
    id: 'toggleDock',
    group: 'general',
    label: 'Toggle workspace dock',
    description: 'Hide the side panel or restore the last open panel',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'panelChatOnly',
    group: 'general',
    label: 'Chat only',
    description: 'Hide the workspace panel in a wide chat',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'panelSplit',
    group: 'general',
    label: 'Split panel',
    description: 'Show the last workspace panel beside the chat',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'panelFull',
    group: 'general',
    label: 'Full panel',
    description: 'Focus the workspace panel above the prompt or return to the previous layout',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'panelOverlay',
    group: 'general',
    label: 'Show or hide chat in Full panel',
    description: 'See the conversation while keeping the current workspace panel open',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'toggleReview',
    group: 'general',
    label: 'Review changes',
    description: 'Review changes in the current session',
    defaults: {
      // OpenCode parity: ⌥⌘B on macOS, with ⇧⌘R kept as a second macOS chord
      // (and the only default elsewhere).
      mac: ['Mod+Alt+B', 'Mod+Shift+R'],
      other: ['Mod+Shift+R'],
    },
  },
  {
    id: 'expandReview',
    group: 'general',
    label: 'Expand or restore Review',
    description: 'Switch between docked and full-width Review when the panel is open',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'toggleBrowser',
    group: 'general',
    label: 'Browser',
    description: 'Toggle the in-app Browser panel',
    // OpenCode browser plugin `open`: ctrl+mod+b on macOS, ctrl+alt+b elsewhere.
    defaults: { mac: ['Mod+Ctrl+B'], other: ['Ctrl+Alt+B'] },
  },
  {
    id: 'toggleHome',
    group: 'general',
    label: 'Home',
    description: 'Toggle Home ↔ workbench',
    defaults: { mac: ['Mod+B'], other: ['Mod+B', OTHER_NAVIGATION.toggleHome] },
  },
  {
    id: 'openSettings',
    group: 'general',
    label: 'Settings',
    description: 'Open Settings',
    defaults: { mac: ['Mod+,'], other: ['Mod+,'] },
  },
  {
    id: 'openSettingsWindow',
    group: 'general',
    label: 'Open display settings in a new window',
    description: 'Open appearance, layout and timeline preferences separately',
    defaults: { mac: ['Mod+Shift+,'], other: ['Mod+Shift+,'] },
  },
  {
    id: 'openProject',
    group: 'general',
    label: 'Quick switcher',
    description: 'Search recent projects, sessions and workspace files',
    defaults: { mac: ['Mod+O'], other: ['Mod+O'] },
  },
  {
    id: 'selectProject',
    group: 'general',
    label: 'Select project',
    description: 'Search project names and folders',
    defaults: { mac: ['Mod+Shift+O'], other: ['Mod+Shift+O'] },
  },
  {
    id: 'attachFile',
    group: 'general',
    label: 'Attach file',
    description: 'Insert a workspace file into the chat draft',
    defaults: { mac: ['Mod+U'], other: ['Mod+U'] },
  },
  {
    id: 'attachReference',
    group: 'general',
    label: 'Attach from reference',
    description: 'Choose a text file or folder listing from a local reference',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'focusComposer',
    group: 'general',
    label: 'Focus composer',
    description: 'Jump to the prompt from any view',
    // OpenCode `input.focus`: ctrl+l on every platform (Ctrl stays Control on macOS).
    defaults: { mac: ['Ctrl+L'], other: ['Ctrl+L'] },
  },
  {
    id: 'togglePromptMode',
    group: 'general',
    label: 'Toggle prompt mode',
    description: 'Switch between a chat draft and a local shell command',
    defaults: { mac: ['Mod+Shift+X'], other: ['Mod+Shift+X'] },
  },
  {
    id: 'newSession',
    group: 'tabs',
    label: 'New session',
    description: 'New tab / session',
    defaults: { mac: ['Mod+T', 'Mod+N'], other: ['Mod+T', 'Mod+N'] },
  },
  {
    id: 'closeTab',
    group: 'tabs',
    label: 'Close tab',
    description: 'Close the open file or side panel first, then the session tab',
    defaults: { mac: ['Mod+W'], other: ['Mod+W'] },
  },
  {
    id: 'closeSessionTab',
    group: 'tabs',
    label: 'Close session tab',
    description: 'Close the active session tab directly, even with a file or panel open',
    defaults: { mac: ['Mod+Alt+W'], other: ['Mod+Alt+W'] },
  },
  {
    id: 'reopenClosedTab',
    group: 'tabs',
    label: 'Reopen closed tab',
    description: 'Reopen closed tab',
    defaults: { mac: ['Mod+Shift+T'], other: ['Mod+Shift+T'] },
  },
  {
    id: 'nextTab',
    group: 'tabs',
    label: 'Next tab',
    description: 'Switch to the next open tab',
    // OpenCode `tab.next`: mod+alt+right first, ctrl+tab kept as the second chord.
    defaults: {
      mac: ['Mod+Alt+ArrowRight', 'Ctrl+Tab', MAC_NAVIGATION.nextTab],
      other: ['Mod+Alt+ArrowRight', 'Ctrl+Tab'],
    },
  },
  {
    id: 'prevTab',
    group: 'tabs',
    label: 'Previous tab',
    description: 'Switch to the previous open tab',
    // OpenCode `tab.prev`: mod+alt+left first, ctrl+shift+tab kept as the second chord.
    defaults: {
      mac: ['Mod+Alt+ArrowLeft', 'Ctrl+Shift+Tab', MAC_NAVIGATION.prevTab],
      other: ['Mod+Alt+ArrowLeft', 'Ctrl+Shift+Tab'],
    },
  },
  {
    id: 'toggleSidebar',
    group: 'tabs',
    label: 'Toggle sidebar',
    description: 'Toggle sidebar (Side tabs)',
    defaults: { mac: ['Mod+Shift+B'], other: ['Mod+Shift+B'] },
  },
  {
    id: 'jumpMessage',
    group: 'sessions',
    label: 'Jump to message…',
    description: 'Choose a user prompt',
    defaults: {
      mac: ['Mod+Shift+J', MAC_NAVIGATION.jumpMessage],
      other: ['Mod+Shift+J', OTHER_NAVIGATION.jumpMessage],
    },
  },
  {
    id: 'previousMessage',
    group: 'sessions',
    label: 'Previous message',
    description: 'Go to the previous user prompt',
    defaults: { mac: ['Mod+Alt+['], other: ['Mod+Alt+['] },
  },
  {
    id: 'nextMessage',
    group: 'sessions',
    label: 'Next message',
    description: 'Go to the next user prompt',
    defaults: { mac: ['Mod+Alt+]'], other: ['Mod+Alt+]'] },
  },
  {
    id: 'selectDraftWorkspace',
    group: 'sessions',
    label: 'Choose draft workspace',
    description: 'Show worktrees for a new chat in a Git project',
    defaults: { mac: ['Mod+Alt+O'], other: ['Mod+Alt+O'] },
  },
  {
    id: 'cycleDraftWorkspace',
    group: 'sessions',
    label: 'Cycle draft workspace',
    description: 'Move between new and existing worktree choices before opening one',
    defaults: { mac: ['Mod+Alt+L'], other: ['Mod+Alt+L'] },
  },
  {
    id: 'chooseDraftBranch',
    group: 'sessions',
    label: 'Choose base branch',
    description: 'Choose where a new worktree starts for a draft chat',
    // Mod+Alt+B already belongs to Review on macOS and Browser on Windows.
    defaults: { mac: ['Mod+Alt+Shift+B'], other: ['Mod+Alt+Shift+B'] },
  },
  {
    id: 'parentSession',
    group: 'sessions',
    label: 'Open parent chat',
    description: 'Go up one level from a worker transcript',
    defaults: { mac: ['Mod+Alt+ArrowUp'], other: ['Mod+Alt+ArrowUp'] },
  },
  {
    id: 'workerSessions',
    group: 'sessions',
    label: 'Browse workers',
    description: 'Find worker transcripts for the current chat',
    defaults: { mac: ['Mod+Alt+ArrowDown'], other: ['Mod+Alt+ArrowDown'] },
  },
  {
    id: 'previousSession',
    group: 'sessions',
    label: 'Previous session',
    description: 'Open the previous session in this workspace',
    defaults: { mac: ['Alt+ArrowUp'], other: ['Alt+ArrowUp'] },
  },
  {
    id: 'nextSession',
    group: 'sessions',
    label: 'Next session',
    description: 'Open the next session in this workspace',
    defaults: { mac: ['Alt+ArrowDown'], other: ['Alt+ArrowDown'] },
  },
  {
    id: 'previousUnseen',
    group: 'sessions',
    label: 'Previous unread session',
    description:
      'Open the previous unseen session that needs attention; wraps across every visible project',
    // OpenCode `session.previous.unseen`: shift+alt+up.
    defaults: { mac: ['Alt+Shift+ArrowUp'], other: ['Alt+Shift+ArrowUp'] },
  },
  {
    id: 'nextUnseen',
    group: 'sessions',
    label: 'Next unread session',
    description:
      'Open the next unseen session that needs attention; wraps across every visible project',
    // OpenCode `session.next.unseen`: shift+alt+down.
    defaults: { mac: ['Alt+Shift+ArrowDown'], other: ['Alt+Shift+ArrowDown'] },
  },
  {
    id: 'renameSession',
    group: 'sessions',
    label: 'Rename session',
    description: 'Rename the current session (Ctrl on every platform)',
    defaults: { mac: ['Ctrl+R'], other: ['Ctrl+R'] },
  },
  {
    id: 'archiveSession',
    group: 'sessions',
    label: 'Archive session',
    description: 'Archive or unarchive the active session (nothing is deleted)',
    // OpenCode `session.archive`: mod+shift+s.
    defaults: { mac: ['Mod+Shift+S'], other: ['Mod+Shift+S'] },
  },
  {
    id: 'toggleAutoAccept',
    group: 'sessions',
    label: 'Toggle auto-accept default',
    description:
      'Toggle the default access mode for chats without an explicit choice (Accept all / Ask)',
    defaults: { mac: ['Mod+Shift+A'], other: ['Mod+Shift+A'] },
  },
  {
    id: 'composerSend',
    group: 'composer',
    label: 'Send prompt',
    description: 'Send now or use your follow-up preference while a turn is running',
    defaults: { mac: ['Enter'], other: ['Enter'] },
  },
  {
    id: 'composerNewline',
    group: 'composer',
    label: 'Insert newline',
    description: 'Insert a line break at the cursor or replace the selection',
    defaults: { mac: ['Shift+Enter'], other: ['Shift+Enter'] },
  },
  {
    id: 'composerSendMod',
    group: 'composer',
    label: 'Additional send shortcuts',
    description: 'Send with the same follow-up behavior as Send prompt',
    // Preserve the existing Control and Command variants on macOS, including
    // Shift. Listing each one lets users remove otherwise implicit sends.
    defaults: {
      mac: ['Mod+Enter', 'Mod+Shift+Enter', 'Ctrl+Enter', 'Ctrl+Shift+Enter'],
      other: ['Mod+Enter', 'Mod+Shift+Enter'],
    },
  },
  {
    id: 'composerQueue',
    group: 'composer',
    label: 'Alternate follow-up',
    description: 'Swap Steer and Queue while busy. When idle, queue and send at standard speed.',
    defaults: { mac: ['Alt+Enter', 'Alt+Shift+Enter'], other: ['Alt+Enter', 'Alt+Shift+Enter'] },
  },
  {
    id: 'composerQueueFirst',
    group: 'composer',
    label: 'Queue first',
    description: 'Place a follow-up first while busy. When idle, send now at standard speed.',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'composerInPlace',
    group: 'composer',
    label: 'Send in place',
    description: 'Keep your place in the chat when sending. You can also Shift-click Send.',
    defaults: { mac: [], other: [] },
  },
  {
    id: 'pickModel',
    group: 'models',
    label: 'Model picker',
    description: 'Open the composer model picker from any view',
    // OpenCode `model.choose`: mod+' only. ⌘K belongs to the command palette.
    defaults: { mac: ["Mod+'"], other: ["Mod+'"] },
  },
  {
    id: 'cycleVariant',
    group: 'models',
    label: 'Cycle reasoning variant',
    description: 'Cycle the active model’s reasoning variant (wraps to Default)',
    defaults: { mac: ['Mod+Shift+D'], other: ['Mod+Shift+D'] },
  },
  {
    id: 'cycleAgent',
    group: 'models',
    label: 'Cycle agent',
    description:
      'Switch to the next primary agent (Build ↔ custom primary agents; no-op when none are loaded)',
    // OpenCode `agent.cycle` (`base::Bind::Agent`): mod+. on every platform.
    defaults: { mac: ['Mod+.'], other: ['Mod+.'] },
  },
  {
    id: 'reverseCycleAgent',
    group: 'models',
    label: 'Reverse cycle agent',
    description:
      'Switch to the previous primary agent (Build ↔ custom primary agents; no-op when none are loaded)',
    // OpenCode `agent.cycle.reverse` (`base::Bind::AgentBack`): mod+shift+.
    defaults: { mac: ['Mod+Shift+.'], other: ['Mod+Shift+.'] },
  },
  ...MODEL_SLOTS.map((slot): KeymapAction => ({
    id: presetAction(slot),
    group: 'models',
    label: 'Model preset ' + slot,
    description: 'Use the model and reasoning effort saved in slot ' + slot,
    defaults: { mac: ['Alt+' + slot], other: ['Alt+' + slot] },
  })),
  {
    id: 'toggleTerminal',
    group: 'terminal',
    label: 'Toggle terminal',
    description: 'Show or hide the integrated terminal',
    // OpenCode terminal plugin `terminal.toggle`: ctrl+` (kept alongside ⌘J).
    defaults: { mac: ['Mod+J', 'Ctrl+`'], other: ['Mod+J', 'Ctrl+`'] },
  },
  {
    id: 'newTerminal',
    group: 'terminal',
    label: 'New terminal',
    description: 'Open another terminal tab in this workspace',
    defaults: { mac: ['Ctrl+Alt+T'], other: ['Ctrl+Alt+T'] },
  },
  {
    id: 'terminalLeader',
    group: 'terminal',
    label: 'Terminal leader',
    description: 'Press before a navigation shortcut in the terminal. Press twice to send it to the shell. Esc cancels.',
    defaults: { mac: [], other: [] },
  },
];

const ACTION_BY_ID: ReadonlyMap<string, KeymapAction> = new Map(
  KEYMAP_ACTIONS.map((action) => [action.id, action]),
);

export function keymapAction(actionId: KeymapActionId): KeymapAction {
  // Callers only pass ids from the union / normalized overrides.
  const action = ACTION_BY_ID.get(actionId);
  if (action === undefined) {
    throw new Error(`Unknown shortcut action: ${String(actionId)}`);
  }
  return action;
}

export interface KeymapGroup {
  id: KeymapGroupId;
  title: string;
  note?: string;
}

/** Display groups, in Settings order. */
export const KEYMAP_GROUPS: readonly KeymapGroup[] = [
  { id: 'general', title: 'General' },
  { id: 'tabs', title: 'Tabs' },
  { id: 'sessions', title: 'Sessions' },
  {
    id: 'composer',
    title: 'Composer',
    note: 'Only active in the chat prompt. Unbind a key before moving it to another action. Menu keys stay fixed.',
  },
  {
    id: 'models',
    title: 'Models',
    note: 'Reasoning variants follow the model catalog (Default first); non-reasoning models expose only Default.',
  },
  {
    id: 'terminal',
    title: 'Terminal',
    note: 'The terminal receives your keystrokes by default. Set a leader to reach app navigation without leaving the terminal. Right-click for Copy, Paste, Select all and Clear.',
  },
];

// ---------------------------------------------------------------------------
// Chord parsing / capture / formatting
// ---------------------------------------------------------------------------

/** Canonical chord as parsed from a string (before platform resolution). */
export interface ParsedChord {
  mod: boolean;
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
  /** Normalized base key: `a`–`z`, `0`–`9`, a symbol, or a named key (`arrowup`, `tab`, `escape`, `f1`…). */
  key: string;
}

/** Minimal keyboard-event shape so pure tests need no real DOM event. */
export interface KeyEventLike {
  key: string;
  code?: string;
  ctrlKey?: boolean;
  metaKey?: boolean;
  altKey?: boolean;
  shiftKey?: boolean;
  isComposing?: boolean;
  keyCode?: number;
}

interface PhysicalChord {
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  meta: boolean;
  key: string;
}

/** Physical modifier flags for a parsed chord on a platform, or a human error. */
function physicalFromParsed(
  parsed: ParsedChord,
  isMac: boolean,
): PhysicalChord | { error: string } {
  if (isMac) {
    if (parsed.mod && parsed.meta) {
      return { error: 'Mod is already Command (⌘) on macOS — use Mod or Meta, not both.' };
    }
    return {
      ctrl: parsed.ctrl,
      alt: parsed.alt,
      shift: parsed.shift,
      meta: parsed.meta || parsed.mod,
      key: parsed.key,
    };
  }
  if (parsed.mod && parsed.ctrl) {
    return { error: 'Mod is already Ctrl on this platform — use Mod or Ctrl, not both.' };
  }
  return {
    ctrl: parsed.ctrl || parsed.mod,
    alt: parsed.alt,
    shift: parsed.shift,
    meta: parsed.meta,
    key: parsed.key,
  };
}

const NAMED_KEYS: Readonly<Record<string, string>> = {
  esc: 'escape',
  escape: 'escape',
  enter: 'enter',
  return: 'enter',
  tab: 'tab',
  space: 'space',
  spacebar: 'space',
  backspace: 'backspace',
  delete: 'delete',
  del: 'delete',
  arrowup: 'arrowup',
  up: 'arrowup',
  arrowdown: 'arrowdown',
  down: 'arrowdown',
  arrowleft: 'arrowleft',
  left: 'arrowleft',
  arrowright: 'arrowright',
  right: 'arrowright',
  home: 'home',
  end: 'end',
  pageup: 'pageup',
  pagedown: 'pagedown',
};

/** Display glyphs accepted back when parsing (so hint/keycap labels round-trip). */
const GLYPH_KEYS: Readonly<Record<string, string>> = {
  '↑': 'arrowup',
  '↓': 'arrowdown',
  '←': 'arrowleft',
  '→': 'arrowright',
  '⌫': 'backspace',
  '⌦': 'delete',
};

/** US-layout shifted symbols → base key. Capture uses event.code first, so this is the fallback. */
const SHIFTED_SYMBOLS: Readonly<Record<string, string>> = {
  '!': '1',
  '@': '2',
  '#': '3',
  $: '4',
  '%': '5',
  '^': '6',
  '&': '7',
  '*': '8',
  '(': '9',
  ')': '0',
  _: '-',
  '+': '=',
  '{': '[',
  '}': ']',
  '|': '\\',
  ':': ';',
  '"': "'",
  '<': ',',
  '>': '.',
  '?': '/',
  '~': '`',
};

const KEY_NAMES: Readonly<Record<string, string>> = {
  arrowup: 'ArrowUp',
  arrowdown: 'ArrowDown',
  arrowleft: 'ArrowLeft',
  arrowright: 'ArrowRight',
  escape: 'Escape',
  enter: 'Enter',
  tab: 'Tab',
  space: 'Space',
  backspace: 'Backspace',
  delete: 'Delete',
  home: 'Home',
  end: 'End',
  pageup: 'PageUp',
  pagedown: 'PageDown',
};

/** Canonical storage token for a normalized base key. */
function canonicalKeyToken(key: string): string {
  if (key.length === 1) return /[a-z]/.test(key) ? key.toUpperCase() : key;
  const named = KEY_NAMES[key];
  if (named !== undefined) return named;
  if (/^f([1-9]|1[0-2])$/.test(key)) return key.toUpperCase();
  return key;
}

/** Human label for a normalized base key in the current platform convention. */
function displayKey(key: string): string {
  switch (key) {
    case 'arrowup':
      return '↑';
    case 'arrowdown':
      return '↓';
    case 'arrowleft':
      return '←';
    case 'arrowright':
      return '→';
    case 'escape':
      return 'Esc';
    case 'enter':
      return 'Enter';
    case 'tab':
      return 'Tab';
    case 'space':
      return 'Space';
    case 'backspace':
      return 'Backspace';
    case 'delete':
      return 'Delete';
    case 'home':
      return 'Home';
    case 'end':
      return 'End';
    case 'pageup':
      return 'PageUp';
    case 'pagedown':
      return 'PageDown';
    default:
      if (key.length === 1 && /[a-z]/.test(key)) return key.toUpperCase();
      if (/^f([1-9]|1[0-2])$/.test(key)) return key.toUpperCase();
      return key;
  }
}

function parseModifierTokens(rawMods: string): Omit<ParsedChord, 'key'> | null {
  const flags = { mod: false, ctrl: false, alt: false, shift: false, meta: false };
  for (const rawMod of rawMods.split('+')) {
    const token = rawMod.trim().toLowerCase();
    if (token.length === 0) return null;
    switch (token) {
      case 'mod':
      case 'primary':
        if (flags.mod) return null;
        flags.mod = true;
        break;
      case 'ctrl':
      case 'control':
        if (flags.ctrl) return null;
        flags.ctrl = true;
        break;
      case 'alt':
      case 'option':
      case 'opt':
        if (flags.alt) return null;
        flags.alt = true;
        break;
      case 'shift':
        if (flags.shift) return null;
        flags.shift = true;
        break;
      case 'meta':
      case 'cmd':
      case 'command':
      case 'super':
      case 'win':
        if (flags.meta) return null;
        flags.meta = true;
        break;
      default:
        return null;
    }
  }
  return flags;
}

/**
 * Parse a chord string such as `Mod+Shift+P`, `Ctrl+R`, `Alt+ArrowUp` or
 * `mod+shift+p` (lenient: case-insensitive, common modifier aliases accepted,
 * shifted symbols folded into Shift + base key). Returns `null` for anything
 * that is not a well-formed chord. Platform duplicate-modifier errors are
 * reported by `canonicalChord` / `validateChordForBinding`.
 */
export function parseChord(raw: string): ParsedChord | null {
  if (typeof raw !== 'string') return null;
  const trimmed = raw.trim();
  if (trimmed.length === 0) return null;

  let keyToken: string;
  let modPart = '';
  if (trimmed === '+') {
    keyToken = '+';
  } else if (trimmed.endsWith('++')) {
    keyToken = '+';
    modPart = trimmed.slice(0, -2);
  } else {
    const splitAt = trimmed.lastIndexOf('+');
    if (splitAt === -1) {
      keyToken = trimmed;
    } else {
      keyToken = trimmed.slice(splitAt + 1).trim();
      modPart = trimmed.slice(0, splitAt);
      if (keyToken.length === 0) return null;
    }
  }

  let flags: Omit<ParsedChord, 'key'>;
  if (modPart.length === 0) {
    flags = { mod: false, ctrl: false, alt: false, shift: false, meta: false };
  } else {
    const parsedFlags = parseModifierTokens(modPart);
    if (parsedFlags === null) return null;
    flags = parsedFlags;
  }

  const lower = keyToken.toLowerCase();
  let key =
    NAMED_KEYS[lower] ??
    GLYPH_KEYS[keyToken] ??
    (/^f([1-9]|1[0-2])$/.test(lower) ? lower : null);
  if (key === null) {
    if (keyToken.length !== 1) return null;
    const shifted = SHIFTED_SYMBOLS[keyToken];
    if (shifted !== undefined) {
      key = shifted;
      flags.shift = true;
    } else {
      const code = keyToken.toLowerCase();
      if (code.charCodeAt(0) < 0x21 || code === ' ') return null;
      key = code;
    }
  }
  return { ...flags, key };
}

function tokensFromPhysical(physical: PhysicalChord, isMac: boolean): string[] {
  // Canonical token order: Mod, Ctrl, Alt, Shift, Meta, key. On macOS Mod is
  // Command (Meta) and an explicit Ctrl stays a separate modifier; elsewhere
  // Mod is Ctrl and an explicit Meta stays separate.
  const tokens: string[] = [];
  if (isMac) {
    if (physical.meta) tokens.push('Mod');
    if (physical.ctrl) tokens.push('Ctrl');
  } else if (physical.ctrl) {
    tokens.push('Mod');
  }
  if (physical.alt) tokens.push('Alt');
  if (physical.shift) tokens.push('Shift');
  if (!isMac && physical.meta) tokens.push('Meta');
  tokens.push(canonicalKeyToken(physical.key));
  return tokens;
}

/**
 * Canonicalize a raw chord for a platform. The result is the canonical chord
 * string used for storage, matching, conflict detection and formatting.
 * Returns `null` if the chord is malformed or aliases the same physical
 * modifier twice on this platform (`Mod+Meta` on macOS, `Mod+Ctrl` elsewhere).
 */
export function canonicalChord(raw: string, isMac: boolean): string | null {
  const parsed = parseChord(raw);
  if (parsed === null) return null;
  const physical = physicalFromParsed(parsed, isMac);
  if ('error' in physical) return null;
  return tokensFromPhysical(physical, isMac).join('+');
}

function formatPhysical(physical: PhysicalChord, isMac: boolean): string {
  const key = displayKey(physical.key);
  if (isMac) {
    let mods = '';
    if (physical.ctrl) mods += '⌃';
    if (physical.alt) mods += '⌥';
    if (physical.shift) mods += '⇧';
    if (physical.meta) mods += '⌘';
    return mods + key;
  }
  const mods: string[] = [];
  if (physical.ctrl) mods.push('Ctrl');
  if (physical.alt) mods.push('Alt');
  if (physical.shift) mods.push('Shift');
  if (physical.meta) mods.push('Meta');
  mods.push(key);
  return mods.join('+');
}

/** A sequence occupies one alternative. A space separates consecutive
 * strokes. Single chords, the terminal leader and composer actions keep
 * their existing syntax and never acquire an implicit prefix. */
export const MAX_SEQUENCE_STROKES = 4;
const NAVIGATION_ACTIONS = new Set<KeymapActionId>([
  'commandPalette', 'searchCommands', 'searchSessions', 'openProject', 'selectProject',
  'toggleHome', 'toggleSidebar', 'openSettings', 'quickOpen', 'toggleFiles', 'toggleDock', 'toggleReview', 'expandReview',
  'panelChatOnly', 'panelSplit', 'panelFull', 'panelOverlay',
  'findInSession', 'jumpMessage', 'previousMessage', 'nextMessage', 'focusComposer', 'pickModel',
  'goBack', 'goForward', 'nextTab', 'prevTab', 'previousSession', 'nextSession', 'previousUnseen', 'nextUnseen',
  'workerSessions', 'parentSession',
]);

export function canBindSequence(id: KeymapActionId): boolean {
  return NAVIGATION_ACTIONS.has(id);
}

/** Only physical primary-modifier letter shortcuts and a small set of
 * function keys. Keep typing, AltGr, Option, editing, F6 and OS keys free. */
export function validSequenceStroke(stroke: string, isMac: boolean): boolean {
  if (/^F(?:[1-4]|[7-9])$/.test(stroke)) return true;
  return /^Mod\+(?:Shift\+)?[A-Z]$/.test(stroke) &&
    !/^Mod\+(?:Shift\+)?[ACVWXYZ]$/.test(stroke) &&
    !/^Mod\+Shift\+[QU]$/.test(stroke) && reservedChordMessage(stroke, isMac) === null;
}

export function canonicalSequence(input: string, isMac: boolean): string | null {
  if (typeof input !== 'string' || input.length > 128 || !input.includes(' ') || /[^ -~]/.test(input)) return null;
  const parts = input.trim().split(/ +/);
  if (parts.length < 2 || parts.length > MAX_SEQUENCE_STROKES) return null;
  const strokes = parts.map(value => canonicalChord(value, isMac));
  return strokes.every(stroke => stroke && validSequenceStroke(stroke, isMac)) ? strokes.join(' ') : null;
}

function overlaps(a: string, b: string): boolean {
  return a === b || a.startsWith(b + ' ') || b.startsWith(a + ' ');
}

// A valid sequence can share a prefix with another sequence only when
// neither completes there. Never consume e.g. a Send or an approval binding
// as a continuation. Their own handlers may run before the window handler.
function bindingConflict(id: KeymapActionId, a: string, other: KeymapActionId, b: string): boolean {
  if (!a.includes(' ') && !b.includes(' ')) return a === b;
  return overlaps(a, b) || (!canBindSequence(id) && b.split(' ').includes(a)) ||
    (!canBindSequence(other) && a.split(' ').includes(b));
}

/** Render a chord in the platform's convention (`⇧⌘P` on macOS, `Ctrl+Shift+P` elsewhere). */
export function formatChord(chord: string, isMac: boolean): string {
  const sequence = canonicalSequence(chord, isMac);
  if (sequence) return sequence.split(' ').map(stroke => formatChord(stroke, isMac)).join(' ');
  const parsed = parseChord(chord);
  if (parsed === null) return chord;
  const physical = physicalFromParsed(parsed, isMac);
  if ('error' in physical) return chord;
  return formatPhysical(physical, isMac);
}

/** Format a list of chords as keycap labels. */
export function formatChords(chords: readonly string[], isMac: boolean): string[] {
  return chords.map((chord) => formatChord(chord, isMac));
}

const ARIA_KEY_NAMES: Readonly<Record<string, string>> = {
  arrowup: 'ArrowUp',
  arrowdown: 'ArrowDown',
  arrowleft: 'ArrowLeft',
  arrowright: 'ArrowRight',
  escape: 'Escape',
  enter: 'Enter',
  tab: 'Tab',
  space: 'Space',
  backspace: 'Backspace',
  delete: 'Delete',
  home: 'Home',
  end: 'End',
  pageup: 'PageUp',
  pagedown: 'PageDown',
};

/**
 * One canonical chord as an ARIA `aria-keyshortcuts` token (`Meta+Shift+P`,
 * `Control+Tab`, `Alt+ArrowUp`), or `null` when the chord is malformed. This
 * is the machine-readable spelling for assistive tech; visible keycaps still
 * use the platform glyphs from `formatChord`. `Mod` resolves to `Meta` on
 * macOS and `Control` elsewhere, and the explicit `Ctrl` token becomes
 * `Control` on every platform.
 */
export function ariaKeyshortcutsForChord(chord: string, isMac: boolean): string | null {
  const parsed = parseChord(chord);
  if (parsed === null) return null;
  const physical = physicalFromParsed(parsed, isMac);
  if ('error' in physical) return null;
  const mods: string[] = [];
  if (physical.meta) mods.push('Meta');
  if (physical.ctrl) mods.push('Control');
  if (physical.alt) mods.push('Alt');
  if (physical.shift) mods.push('Shift');
  let key = ARIA_KEY_NAMES[physical.key];
  if (key === undefined) {
    if (physical.key.length === 1 && /[a-z]/.test(physical.key)) key = physical.key.toUpperCase();
    else if (/^f([1-9]|1[0-2])$/.test(physical.key)) key = physical.key.toUpperCase();
    else key = physical.key;
  }
  return [...mods, key].join('+');
}

/**
 * `aria-keyshortcuts` value for an effective binding list: space-separated
 * ARIA tokens (`Meta+K Meta+' Control+K Control+'`). Returns `undefined` when
 * nothing is bound so callers omit the attribute entirely instead of
 * advertising a stale historical default.
 */
export function ariaKeyshortcuts(
  chords: readonly string[],
  isMac: boolean,
): string | undefined {
  const tokens: string[] = [];
  for (const chord of chords) {
    const token = ariaKeyshortcutsForChord(chord, isMac);
    if (token !== null && !tokens.includes(token)) tokens.push(token);
  }
  return tokens.length === 0 ? undefined : tokens.join(' ');
}

/** The three Review toolbars and the palette share the same effective binding. */
export function reviewExpansionShortcut(keymap?: EffectiveKeymap) {
  const chords = keymap?.bindings.expandReview;
  return keymap && chords?.length
    ? { hint: formatChord(chords[0], keymap.isMac), aria: ariaKeyshortcuts(chords, keymap.isMac) }
    : undefined;
}

/**
 * Effective `aria-keyshortcuts` string for one editable action under the
 * persisted overrides; `undefined` when the action is unbound.
 */
export function ariaKeyshortcutsForAction(
  actionId: KeymapActionId,
  overrides: KeymapOverrides,
  isMac: boolean,
): string | undefined {
  return ariaKeyshortcuts(effectiveKeymap(overrides, isMac).bindings[actionId], isMac);
}

/** Map a physical `KeyboardEvent.code` to a normalized base key. */
function keyFromCode(code: string): string | null {
  if (code.length === 0) return null;
  const letter = /^Key([A-Z])$/.exec(code);
  if (letter !== null) return letter[1].toLowerCase();
  const digit = /^Digit([0-9])$/.exec(code);
  if (digit !== null) return digit[1];
  if (/^F([1-9]|1[0-2])$/.test(code)) return code.toLowerCase();
  switch (code) {
    case 'Backquote':
      return '`';
    case 'Minus':
      return '-';
    case 'Equal':
      return '=';
    case 'BracketLeft':
      return '[';
    case 'BracketRight':
      return ']';
    case 'Backslash':
      return '\\';
    case 'IntlBackslash':
      return '\\';
    case 'Semicolon':
      return ';';
    case 'Quote':
      return "'";
    case 'Comma':
      return ',';
    case 'Period':
      return '.';
    case 'Slash':
      return '/';
    case 'Space':
      return 'space';
    case 'Enter':
    case 'NumpadEnter':
      return 'enter';
    case 'Tab':
      return 'tab';
    case 'Escape':
      return 'escape';
    case 'Backspace':
      return 'backspace';
    case 'Delete':
      return 'delete';
    case 'ArrowUp':
      return 'arrowup';
    case 'ArrowDown':
      return 'arrowdown';
    case 'ArrowLeft':
      return 'arrowleft';
    case 'ArrowRight':
      return 'arrowright';
    case 'Home':
      return 'home';
    case 'End':
      return 'end';
    case 'PageUp':
      return 'pageup';
    case 'PageDown':
      return 'pagedown';
    default:
      return null;
  }
}

const PURE_MODIFIER_KEYS = new Set(['Shift', 'Control', 'Alt', 'Meta', 'AltGraph', 'CapsLock', 'OS']);

/** Normalize `event.key` when no usable `event.code` is available. */
function keyFromEventKey(rawKey: string): { key: string; autoShift: boolean } | null {
  if (rawKey === ' ' || rawKey === 'Spacebar') return { key: 'space', autoShift: false };
  const lower = rawKey.toLowerCase();
  const named = NAMED_KEYS[lower];
  if (named !== undefined) return { key: named, autoShift: false };
  if (/^f([1-9]|1[0-2])$/.test(lower)) return { key: lower, autoShift: false };
  if (rawKey.length !== 1) return null;
  const shifted = SHIFTED_SYMBOLS[rawKey];
  if (shifted !== undefined) return { key: shifted, autoShift: true };
  const code = rawKey.charCodeAt(0);
  if (code < 0x21) return null;
  return { key: lower, autoShift: false };
}

/**
 * In text fields, Option or an unflagged Windows AltGr can type ASCII
 * symbols on shortcut keys. Keep the shortcut for the base character and
 * US Option symbols such as ™, which also use the model preset keys.
 */
export function producesLayoutText(event: KeyEventLike, isMac: boolean): boolean {
  if (!event.altKey || event.metaKey || (isMac ? event.ctrlKey : !event.ctrlKey) ||
      !/^[!-~]$/.test(event.key)) return false;
  const base = keyFromCode(event.code ?? '') ?? keyFromEventKey(event.key)?.key;
  return event.key.toLowerCase() !== base;
}

/**
 * Capture the chord for a keydown event. Returns the canonical chord string,
 * or `null` for pure modifier presses, composing/IME input and unidentifiable
 * keys. The caller decides what to do with `Escape` (the Settings recorder
 * cancels on it) and with invalid/reserved chords.
 */
export function chordFromEvent(event: KeyEventLike, isMac: boolean): string | null {
  if (event.isComposing === true || event.keyCode === 229) return null;
  const rawKey = typeof event.key === 'string' ? event.key : '';
  if (rawKey.length === 0 || PURE_MODIFIER_KEYS.has(rawKey)) return null;

  let key: string | null;
  let autoShift = false;
  const fromCode = typeof event.code === 'string' ? keyFromCode(event.code) : null;
  if (fromCode !== null) {
    key = fromCode;
  } else {
    const fromKey = keyFromEventKey(rawKey);
    if (fromKey === null) return null;
    key = fromKey.key;
    autoShift = fromKey.autoShift;
  }

  const physical: PhysicalChord = {
    ctrl: event.ctrlKey === true,
    alt: event.altKey === true,
    shift: event.shiftKey === true || autoShift,
    meta: event.metaKey === true,
    key,
  };
  return tokensFromPhysical(physical, isMac).join('+');
}

// ---------------------------------------------------------------------------
// Validation, reserved keys and conflict detection
// ---------------------------------------------------------------------------

export const TAB_DIGITS: readonly string[] = ['1', '2', '3', '4', '5', '6', '7', '8', '9'];

function buildReservedEntries(isMac: boolean): Map<string, string> {
  const pairs: Array<[string, string]> = [
    ['Mod+Q', 'the system uses it to quit the app.'],
    ['Mod+H', isMac ? 'the system uses it to hide the app.' : 'it searches recently closed tabs (fixed).'],
    ['Mod+M', 'the system uses it to minimize the window.'],
    ['Meta+Tab', 'it switches apps at the OS level.'],
    ['Alt+Tab', 'it switches apps at the OS level.'],
    // Mod is the platform primary modifier: ⌘ on macOS, Ctrl elsewhere.
    ['Mod+G', isMac ? 'it is a fixed find-bar shortcut (find next).' : 'it stops a running turn and finds the next match (fixed).'],
    ['Mod+Shift+G', 'it is a fixed find-bar shortcut (find previous).'],
    ['Mod+=', 'it is a fixed zoom shortcut.'],
    ['Mod+Shift+=', 'it is a fixed zoom shortcut.'],
    ['Mod+-', 'it is a fixed zoom shortcut.'],
    ['Mod+Shift+-', 'it is a fixed zoom shortcut.'],
    ['Mod+0', 'it is a fixed zoom shortcut.'],
    ['Mod+Enter', 'edit this key under Composer.'],
    ['Alt+Enter', 'edit this key under Composer.'],
  ];
  for (const digit of TAB_DIGITS) {
    pairs.push([`Mod+${digit}`, 'it is a fixed tab shortcut (switch to tab 1–9).']);
  }
  if (isMac) {
    pairs.push(
      ['Ctrl+G', 'Ctrl+G stops a running turn outside Find.'],
      ['Ctrl+Shift+G', 'it is a fixed find-bar shortcut (find previous).'],
      ['Mod+Tab', 'it is the macOS app switcher.'],
      ['Mod+R', 'the WebView reload is disabled on macOS.'],
      ['Mod+Ctrl+R', 'the WebView reload is disabled on macOS.'],
    );
  } else {
    pairs.push(['Alt+F4', 'the system uses it to close the window.']);
  }
  const map = new Map<string, string>();
  for (const [raw, reason] of pairs) {
    const chord = canonicalChord(raw, isMac);
    if (chord === null || map.has(chord)) continue;
    map.set(chord, reason);
  }
  return map;
}

const RESERVED: { mac: Map<string, string>; other: Map<string, string> } = {
  mac: buildReservedEntries(true),
  other: buildReservedEntries(false),
};

/** Full message when a chord is reserved for a fixed/system shortcut, else `null`. */
export function reservedChordMessage(raw: string, isMac: boolean): string | null {
  const canonical = canonicalChord(raw, isMac);
  if (canonical === null) return null;
  const parsed = parseChord(canonical);
  if (parsed !== null && parsed.key === 'escape') {
    return 'Esc is reserved: it closes overlays, stops a turn and cancels recording.';
  }
  const reason = (isMac ? RESERVED.mac : RESERVED.other).get(canonical);
  if (reason === undefined) return null;
  return `${formatChord(canonical, isMac)} is reserved: ${reason}`;
}

function modifierMessage(isMac: boolean): string {
  return isMac
    ? 'Global shortcuts need a modifier (⌘, Ctrl or Alt) or an F-key.'
    : 'Global shortcuts need a modifier (Ctrl or Alt) or an F-key.';
}
const UNRECOGNIZED_MESSAGE = 'Unrecognized key combination. Use a modifier plus a key, or an F-key.';
const EDITING_RESERVED = 'This shortcut is reserved for text editing or the operating system.';

/** Validate a modifier-less/F-key rule for a chord independent of other actions. */
function basicChordMessage(physical: PhysicalChord, isMac: boolean): string | null {
  const hasPrimary = physical.ctrl || physical.alt || physical.meta;
  const isFunctionKey = /^f([1-9]|1[0-2])$/.test(physical.key);
  if (hasPrimary || isFunctionKey) return null;
  return modifierMessage(isMac);
}

/**
 * Validate a chord as a global shortcut binding. Returns a human message when
 * it must be rejected (malformed, modifier-less printable key, duplicate
 * physical modifier, fixed/reserved key), or `null` when it is structurally
 * usable. Cross-action conflicts are checked by `checkKeymapChord`.
 */
export function validateChordForBinding(raw: string, isMac: boolean, actionId?: KeymapActionId): string | null {
  const parsed = parseChord(raw);
  if (parsed === null) return UNRECOGNIZED_MESSAGE;
  const physical = physicalFromParsed(parsed, isMac);
  if ('error' in physical) return physical.error;
  const canonical = tokensFromPhysical(physical, isMac).join('+');
  // Esc is special: captured Escape always cancels the recorder.
  if (physical.key === 'escape') {
    return 'Esc is reserved for closing overlays, stopping a turn and cancelling recording.';
  }
  if (isSessionFindAction(actionId)) {
    // The session owns these chords only while its own Find is open.
    // Other panels and the fixed Stop gesture keep their ownership.
    if (defaultsFor(actionId, isMac).includes(canonical)) return null;
    const { key, ctrl, meta, alt, shift } = physical;
    if ((!isMac && meta) || (ctrl && (alt || meta)) ||
        (!/^f([1-9]|1[0-2])$/.test(key) && (
          !/^[a-z0-9]$/.test(key) || alt || (isMac && ctrl) ||
          'acvxyz'.includes(key) || (!isMac && shift && key === 'u')
        ))) return EDITING_RESERVED;
  }
  if (isComposerAction(actionId)) {
    // Bare Enter and Shift+Enter are valid only here. Leave Windows-key
    // actions, AltGr, dead keys, text navigation, clipboard and undo alone.
    const { key, ctrl, meta, alt, shift } = physical;
    if ((!isMac && meta) || (ctrl && alt) || (ctrl && meta)) return EDITING_RESERVED;
    if (key === 'enter') return null;
    if (/^f([1-9]|1[0-2])$/.test(key)) {
      if (['f5', 'f6', 'f10', 'f11', 'f12'].includes(key)) return EDITING_RESERVED;
    } else if (!/^[a-z0-9]$/.test(key) || alt || (isMac && ctrl) ||
               'acvxyz'.includes(key) || (!isMac && shift && key === 'u')) {
      return EDITING_RESERVED;
    }
  }
  if (actionId === 'newTerminal') {
    const { key, ctrl, meta, alt, shift } = physical;
    if (!alt && ((ctrl && !meta && (!shift || 'cv'.includes(key))) ||
        (isMac && meta && !ctrl && !shift && 'cvf'.includes(key)))) {
      return 'Choose a shortcut that leaves shell input, clipboard and search available.';
    }
  }
  if (actionId === 'terminalLeader') {
    // Keep typing, AltGr, OS shortcuts, interrupt, EOF, suspend and the
    // terminal's own clipboard and search chords available to xterm.
    const { key, ctrl, meta, alt, shift } = physical;
    const fn = !ctrl && !meta && !alt && !shift && /^f(?:[1-4]|[7-9])$/.test(key);
    const control = ctrl && !meta && !alt && /^[a-z]$/.test(key);
    if (!(fn || control)) return 'Choose Ctrl with a letter, or F1–F4 or F7–F9.';
    if (control && ((!shift && 'cdvz'.includes(key)) ||
        (!isMac && (shift ? 'cv'.includes(key) : key === 'f')))) {
      return 'That key is reserved for terminal input, clipboard or search.';
    }
  }
  const reserved = reservedChordMessage(canonical, isMac);
  if (reserved !== null) return reserved;
  return basicChordMessage(physical, isMac);
}

/** True when `raw` is a syntactically valid chord that passes binding validation. */
export function isValidBindingChord(raw: string, isMac: boolean): boolean {
  return validateChordForBinding(raw, isMac) === null;
}

export type KeymapIssueKind = 'invalid' | 'reserved' | 'conflict' | 'limit';

export interface KeymapIssue {
  kind: KeymapIssueKind;
  /** Canonical chord that caused the issue (when it parsed). */
  chord: string | null;
  /** The other action already using the chord (same action for duplicates). */
  actionId?: KeymapActionId;
  /** One-line explanation naming the conflicting action or fixed shortcut. */
  message: string;
}

export type KeymapOverrides = Partial<Record<KeymapActionId, string[]>>;

function sameChords(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((chord, index) => chord === b[index]);
}

function defaultsFor(actionId: KeymapActionId, isMac: boolean): string[] {
  const action = ACTION_BY_ID.get(actionId);
  if (action === undefined) return [];
  const source = isMac ? action.defaults.mac : action.defaults.other;
  const result: string[] = [];
  for (const raw of source) {
    const canonical = canonicalChord(raw, isMac);
    if (canonical !== null) result.push(canonical);
  }
  return result;
}

/** Canonical platform defaults for an action (what Reset restores). */
export function defaultBindings(actionId: KeymapActionId, isMac: boolean): string[] {
  return defaultsFor(actionId, isMac);
}

// ---------------------------------------------------------------------------
// Effective keymap
// ---------------------------------------------------------------------------

export interface EffectiveKeymap {
  isMac: boolean;
  /** Effective canonical chords per action; `[]` means explicitly unbound. */
  bindings: Record<KeymapActionId, string[]>;
  /** Canonical chord → action id. First action in registry order wins. */
  byChord: Record<string, KeymapActionId>;
}

/**
 * Validate one stored/raw override list for a platform. Returns the canonical
 * chords, or `null` when the value is malformed / invalid / reserved / has
 * duplicates or more than `MAX_CHORDS_PER_ACTION` entries. An empty array is
 * valid and means "explicitly unbound".
 */
function normalizeOverrideList(value: unknown, isMac: boolean, actionId: KeymapActionId): string[] | null {
  if (!Array.isArray(value) || value.length > MAX_CHORDS_PER_ACTION) return null;
  if (actionId === 'terminalLeader' && value.length > 1) return null;
  if (value.length === 0) return [];
  const result: string[] = [];
  for (const item of value) {
    if (typeof item !== 'string') return null;
    const sequence = canBindSequence(actionId) ? canonicalSequence(item, isMac) : null;
    const canonical = sequence ?? canonicalChord(item, isMac);
    if (canonical === null) return null;
    if (!sequence && validateChordForBinding(canonical, isMac, actionId) !== null) return null;
    if (result.some(existing => overlaps(existing, canonical))) return null;
    result.push(canonical);
  }
  return result;
}

/** A previous version allowed global overrides on some modified Enter
 * variants. Keep those explicit assignments ahead of new local defaults. */
function preserveGlobalBindings(overrides: KeymapOverrides, isMac: boolean) {
  const claimed = new Set(Object.entries(overrides).flatMap(([id, list]) =>
    isComposerAction(id) || id === 'terminalLeader' ? [] : list));
  if (!claimed.size) return;
  for (const { id } of KEYMAP_ACTIONS) {
    if (!isComposerAction(id) || overrides[id] !== undefined) continue;
    const defaults = defaultsFor(id, isMac);
    const available = defaults.filter((key) => !claimed.has(key));
    if (available.length !== defaults.length) overrides[id] = available;
  }
}

/**
 * Resolve the effective keymap for a platform: platform defaults plus validated
 * overrides. Every invalid override falls back to the action's defaults; an
 * override whose chords collide with another action's effective bindings is
 * ignored (also falling back to defaults) until the resolution is conflict-free.
 * An override that unbinds an action (`[]`) frees its default chords for others.
 */
export function effectiveKeymap(overrides: KeymapOverrides, isMac: boolean): EffectiveKeymap {
  const defaults = {} as Record<KeymapActionId, string[]>;
  for (const { id } of KEYMAP_ACTIONS) {
    const chords = defaultsFor(id, isMac);
    const alias = navigationAlias(id, isMac);
    defaults[id] = alias ? chords.filter(chord => chord !== alias) : chords;
  }

  // 1) Per-action platform validation. `undefined` means "no valid override"
  //    (use defaults); an array (possibly empty) is a validated override.
  const acceptedOverride: Partial<Record<KeymapActionId, string[]>> = {};
  for (const action of KEYMAP_ACTIONS) {
    const raw = (overrides as Record<string, unknown>)[action.id];
    if (raw === undefined) continue;
    const normalized = normalizeOverrideList(raw, isMac, action.id);
    if (normalized !== null) acceptedOverride[action.id] = normalized;
  }
  preserveGlobalBindings(acceptedOverride, isMac);

  // 2) Resolve cross-action conflicts. Each pass can only invalidate overrides,
  //    so the loop always terminates. Overrides conflicting with a default of
  //    another action (that is not itself overridden away) are ignored.
  const candidate = {} as Record<KeymapActionId, string[]>;
  for (const action of KEYMAP_ACTIONS) {
    candidate[action.id] = acceptedOverride[action.id] ?? defaults[action.id];
  }
  let changed = true;
  while (changed) {
    changed = false;
    for (const action of KEYMAP_ACTIONS) {
      if (acceptedOverride[action.id] === undefined) continue;
      const own = candidate[action.id];
      let conflict = false;
      for (const chord of own) {
        for (const other of KEYMAP_ACTIONS) {
          // A corrupt, conflicting leader preference must never displace a
          // previously saved app shortcut. Drop the leader instead.
          if (other.id === action.id) continue;
          const sequence = chord.includes(' ');
          // Keep every single shortcut ahead of a malformed or stale sequence.
          if (!sequence && other.id === 'terminalLeader') continue;
          if (sequence
            ? candidate[other.id].some(key => bindingConflict(action.id, chord, other.id, key))
            : candidate[other.id].includes(chord)) {
            conflict = true;
            break;
          }
        }
        if (conflict) break;
      }
      if (conflict) {
        delete acceptedOverride[action.id];
        candidate[action.id] = defaults[action.id];
        changed = true;
      }
    }
  }

  // Only add the new alternatives after resolving conflicts. This keeps a
  // valid existing assignment on another command and avoids
  // persisting a synthetic override when a shortcut is already taken.
  for (const { id } of KEYMAP_ACTIONS) {
    const alias = navigationAlias(id, isMac);
    if (alias && acceptedOverride[id] === undefined &&
        !Object.values(candidate).some(keys => keys.includes(alias))) {
      candidate[id].push(alias);
    }
  }

  const bindings = {} as Record<KeymapActionId, string[]>;
  const byChord: Record<string, KeymapActionId> = {};
  for (const action of KEYMAP_ACTIONS) {
    const chords = candidate[action.id];
    bindings[action.id] = chords;
    for (const chord of chords) {
      if (byChord[chord] === undefined) byChord[chord] = action.id;
    }
  }
  return { isMac, bindings, byChord };
}

/** Brackets are editable on macOS. Elsewhere the pane-only alias is
 * available when its direction is enabled and the key is unclaimed. */
export function paneTabAlias(chord: string | null, keymap: EffectiveKeymap) {
  if (keymap.isMac || !chord) return null;
  const action = chord === 'Mod+Shift+[' ? 'prevTab' : chord === 'Mod+Shift+]' ? 'nextTab' : null;
  if (!action || !keymap.bindings[action].length ||
      Object.keys(keymap.byChord).some(binding => binding.split(' ').includes(chord))) return null;
  return action;
}

/**
 * Resolve a keydown event to the editable action it triggers under the
 * effective keymap (or `null`). Fixed keys are handled by the `fixed*` helpers
 * below; editable bindings are validated so they never collide with them.
 */
export function resolveKeymapAction(
  event: KeyEventLike,
  keymap: EffectiveKeymap,
  isMac: boolean = keymap.isMac,
): KeymapActionId | null {
  const chord = chordFromEvent(event, isMac);
  if (chord === null) return null;
  const id = keymap.byChord[chord];
  return isComposerAction(id) || isSessionFindAction(id) || id === 'terminalLeader' ? null : id ?? null;
}

function isSessionFindAction(id?: string): id is 'findNext' | 'findPrevious' {
  return id === 'findNext' || id === 'findPrevious';
}

/** Resolve only in the open transcript search. A custom binding's Shift
 * modifier does not indicate direction. Neither action is global. */
export function sessionFindStep(event: KeyEventLike, keymap: EffectiveKeymap): 1 | -1 | null {
  const chord = chordFromEvent(event, keymap.isMac);
  if (chord === null) return null;
  const id = keymap.byChord[chord];
  if (id === 'findNext') return 1;
  return id === 'findPrevious' ? -1 : null;
}

// ---------------------------------------------------------------------------
// Fixed shortcuts that stay hardcoded in App's global keydown handler
// ---------------------------------------------------------------------------

/** 0-based tab index selected by the fixed Mod+1…Mod+9 chords, else `null`. */
export function fixedTabIndex(event: KeyEventLike, isMac: boolean): number | null {
  const chord = chordFromEvent(event, isMac);
  if (chord === null) return null;
  const match = /^Mod\+([1-9])$/.exec(chord);
  if (match === null) return null;
  return Number(match[1]) - 1;
}

/** Fixed zoom step: `1` in, `-1` out, `0` reset to 100 %, or `null`. */
export function fixedZoomStep(event: KeyEventLike, isMac: boolean): 1 | -1 | 0 | null {
  const chord = chordFromEvent(event, isMac);
  switch (chord) {
    case 'Mod+=':
    case 'Mod+Shift+=':
      return 1;
    case 'Mod+-':
    case 'Mod+Shift+-':
      return -1;
    case 'Mod+0':
      return 0;
    default:
      return null;
  }
}

/**
 * Fixed find next / previous chords while the find bar is open: Mod+G /
 * Mod+Shift+G (⌘G / ⇧⌘G on macOS, Ctrl+G / Ctrl+Shift+G elsewhere). On macOS
 * the legacy Ctrl+G spelling is accepted too, matching the pre-editor handler.
 */
export function matchesFixedFindNext(event: KeyEventLike, isMac: boolean): boolean {
  const chord = chordFromEvent(event, isMac);
  return chord === 'Mod+G' || chord === 'Ctrl+G';
}

export function matchesFixedFindPrevious(event: KeyEventLike, isMac: boolean): boolean {
  const chord = chordFromEvent(event, isMac);
  return chord === 'Mod+Shift+G' || chord === 'Ctrl+Shift+G';
}

/** macOS owns Cmd+H (Hide) and Ctrl+H (delete backward). */
export function matchesClosedSearch(event: KeyEventLike, isMac: boolean): boolean {
  return !isMac && chordFromEvent(event, false) === 'Mod+H';
}

/** Fixed stop-turn chord: Ctrl+G on macOS, Mod+G (Ctrl+G) elsewhere. */
export function matchesFixedStopTurn(event: KeyEventLike, isMac: boolean): boolean {
  const chord = chordFromEvent(event, isMac);
  return chord === (isMac ? 'Ctrl+G' : 'Mod+G');
}

/**
 * macOS only: Cmd+R would reload the WebView, so it is swallowed (and reserved
 * from binding) even when the rename action has been rebound or unbound.
 */
export function matchesFixedReloadSwallow(event: KeyEventLike, isMac: boolean): boolean {
  if (!isMac) return false;
  const chord = chordFromEvent(event, isMac);
  return chord === 'Mod+R' || chord === 'Mod+Ctrl+R';
}

const DEFAULT_SWALLOW: { mac: Set<string>; other: Set<string> } = {
  mac: buildDefaultSwallow(true),
  other: buildDefaultSwallow(false),
};

/**
 * Chords that used to be hardcoded defaults for an editable action. App still
 * swallows these when an action is rebound or unbound, so the old chord never
 * falls through to the WebView (native find/print/close/reload) — it simply
 * does nothing. Paragraph/word navigation defaults (previous/next session) are
 * excluded so unbound Alt+↑/↓ keeps normal text-field behaviour.
 */
function buildDefaultSwallow(isMac: boolean): Set<string> {
  const chords = new Set<string>();
  for (const action of KEYMAP_ACTIONS) {
    // Keep text navigation and AltGr input native when these context-specific
    // shortcuts are unbound. Draft defaults do not hide browser commands.
    if (
      action.id === 'selectDraftWorkspace' ||
      action.id === 'cycleDraftWorkspace' ||
      action.id === 'chooseDraftBranch' ||
      isComposerAction(action.id) ||
      isSessionFindAction(action.id) ||
      action.id.startsWith('modelPreset') ||
      action.id === 'addFileSelection' ||
      action.id === 'previousMessage' ||
      action.id === 'nextMessage' ||
      action.id === 'jumpMessage' ||
      action.id === 'workerSessions' ||
      action.id === 'parentSession' ||
      action.id === 'previousSession' ||
      action.id === 'nextSession' ||
      action.id === 'previousUnseen' ||
      action.id === 'nextUnseen'
    ) {
      continue;
    }
    for (const chord of defaultsFor(action.id, isMac)) chords.add(chord);
  }
  return chords;
}

/** Set of old default chords App should preventDefault when no action claims them. */
export function defaultSwallowChords(isMac: boolean): ReadonlySet<string> {
  return isMac ? DEFAULT_SWALLOW.mac : DEFAULT_SWALLOW.other;
}

/**
 * True when a keydown event's canonical chord is one of `chords`. Used by the
 * terminal panel to let the effective terminal-toggle chord reach App's handler
 * (xterm would otherwise swallow it) instead of a hardcoded Mod+J.
 */
export function eventMatchesChords(
  event: KeyEventLike,
  chords: readonly string[],
  isMac: boolean,
): boolean {
  const chord = chordFromEvent(event, isMac);
  return chord !== null && chords.includes(chord);
}

/** Display label for a fixed chord used in shortcut hints. */
export function fixedShortcutLabel(id: 'findNext' | 'findPrevious', isMac: boolean): string {
  if (id === 'findNext') return isMac ? '⌘G' : 'Ctrl+G';
  return isMac ? '⇧⌘G' : 'Ctrl+Shift+G';
}

// ---------------------------------------------------------------------------
// Editing helpers used by Settings → Shortcuts
// ---------------------------------------------------------------------------

/** Validate a single candidate chord for an action (parse/reserved/modifier rules). */
function validateCandidateChord(
  chord: string,
  actionId: KeymapActionId,
  isMac: boolean,
): { action: KeymapAction; canonical: string } | { issue: KeymapIssue } {
  const action = ACTION_BY_ID.get(actionId);
  if (action === undefined) {
    return { issue: { kind: 'invalid', chord: null, message: 'Unknown shortcut action.' } };
  }
  const sequence = canBindSequence(actionId) ? canonicalSequence(chord, isMac) : null;
  if (sequence) return { action, canonical: sequence };
  const parsed = parseChord(chord);
  if (parsed === null) {
    return { issue: { kind: 'invalid', chord: null, message: UNRECOGNIZED_MESSAGE } };
  }
  const canonical = canonicalChord(chord, isMac);
  if (canonical === null) {
    const physical = physicalFromParsed(parsed, isMac);
    const message = 'error' in physical ? physical.error : UNRECOGNIZED_MESSAGE;
    return { issue: { kind: 'invalid', chord: null, message } };
  }
  const invalid = validateChordForBinding(canonical, isMac, actionId);
  if (invalid !== null) {
    const reserved = reservedChordMessage(canonical, isMac);
    if (reserved !== null || invalid === EDITING_RESERVED) {
      return { issue: { kind: 'reserved', chord: canonical, message: reserved ?? invalid } };
    }
    return { issue: { kind: 'invalid', chord: canonical, message: invalid } };
  }
  return { action, canonical };
}

/**
 * Check whether assigning `chord` to `actionId` is allowed against the current
 * overrides. `replaceIndex` is the binding slot being replaced, or `null` when
 * adding a new chord. Returns the first issue (invalid, reserved, duplicate in
 * the same action, conflict with another action, or the 4-chord limit).
 */
export function checkKeymapChord(
  chord: string,
  actionId: KeymapActionId,
  replaceIndex: number | null,
  overrides: KeymapOverrides,
  isMac: boolean,
): KeymapIssue | null {
  const checked = validateCandidateChord(chord, actionId, isMac);
  if ('issue' in checked) return checked.issue;
  const { action, canonical } = checked;

  const effective = effectiveKeymap(overrides, isMac);
  const current = effective.bindings[actionId];
  if (replaceIndex !== null && (replaceIndex < 0 || replaceIndex >= current.length)) {
    return { kind: 'invalid', chord: canonical, message: 'That shortcut slot no longer exists.' };
  }

  for (const other of KEYMAP_ACTIONS) {
    const bindings = effective.bindings[other.id];
    for (let index = 0; index < bindings.length; index += 1) {
      if (!bindingConflict(actionId, canonical, other.id, bindings[index])) continue;
      if (other.id === actionId && replaceIndex !== null && index === replaceIndex) continue;
      const label = formatChord(canonical, isMac);
      if (canonical !== bindings[index]) {
        return {
          kind: 'conflict', chord: canonical, actionId: other.id,
          message: label + ' conflicts with ' + formatChord(bindings[index], isMac) + ' for “' + other.label + '”. Choose a different key.',
        };
      }
      if (other.id === actionId) {
        return {
          kind: 'conflict',
          chord: canonical,
          actionId: other.id,
          message: `${label} is already bound to “${action.label}”.`,
        };
      }
      return {
        kind: 'conflict',
        chord: canonical,
        actionId: other.id,
        message: `${label} is already used by “${other.label}”. Unbind or change it first.`,
      };
    }
  }

  if (actionId === 'terminalLeader' && replaceIndex === null && current.length) {
    return { kind: 'limit', chord: canonical, message: 'Edit or remove the current terminal leader first.' };
  }
  if (replaceIndex === null && current.length >= MAX_CHORDS_PER_ACTION) {
    return {
      kind: 'limit',
      chord: canonical,
      message: `“${action.label}” already has ${MAX_CHORDS_PER_ACTION} shortcuts. Remove one first.`,
    };
  }
  return null;
}

export type KeymapEditResult =
  | { ok: true; overrides: KeymapOverrides }
  | { ok: false; issue: KeymapIssue };

/**
 * Apply one recorded chord to an action. With `replaceIndex` the chord at that
 * slot is replaced; with `null` it is appended (up to 4). Overrides that end up
 * identical to the defaults are dropped so "customized" always means "differs
 * from the platform defaults".
 */
export function applyKeymapChord(
  overrides: KeymapOverrides,
  actionId: KeymapActionId,
  chord: string,
  replaceIndex: number | null,
  isMac: boolean,
): KeymapEditResult {
  const issue = checkKeymapChord(chord, actionId, replaceIndex, overrides, isMac);
  if (issue !== null) return { ok: false, issue };
  const canonical = canonicalSequence(chord, isMac) ?? canonicalChord(chord, isMac);
  if (canonical === null) {
    return { ok: false, issue: { kind: 'invalid', chord: null, message: UNRECOGNIZED_MESSAGE } };
  }
  const effective = effectiveKeymap(overrides, isMac);
  const current = effective.bindings[actionId];
  let next: string[];
  if (replaceIndex === null) {
    next = [...current, canonical];
  } else {
    next = current.map((existing, index) => (index === replaceIndex ? canonical : existing));
  }
  if (sameChords(next, defaultsFor(actionId, isMac))) {
    return { ok: true, overrides: resetKeymapAction(overrides, actionId) };
  }
  return { ok: true, overrides: { ...overrides, [actionId]: next } };
}

/**
 * Remove one chord from an action's effective bindings. Removing the last
 * remaining chord unbinds the action (`[]`, the same state as Unbind);
 * removing one of several keeps the others in order. A shortened list that
 * matches the platform defaults again drops the override (Reset semantics),
 * otherwise it becomes the new override list. Removing an out-of-range slot is
 * rejected without touching the stored keymap.
 */
export function removeKeymapChord(
  overrides: KeymapOverrides,
  actionId: KeymapActionId,
  index: number,
  isMac: boolean,
): KeymapEditResult {
  const effective = effectiveKeymap(overrides, isMac);
  const current = effective.bindings[actionId];
  if (!Number.isInteger(index) || index < 0 || index >= current.length) {
    return {
      ok: false,
      issue: { kind: 'invalid', chord: null, message: 'That shortcut is no longer bound.' },
    };
  }
  const next = current.filter((_, slot) => slot !== index);
  if (next.length === 0) {
    return { ok: true, overrides: unbindKeymapAction(overrides, actionId) };
  }
  if (sameChords(next, defaultsFor(actionId, isMac))) {
    return { ok: true, overrides: resetKeymapAction(overrides, actionId) };
  }
  return { ok: true, overrides: { ...overrides, [actionId]: next } };
}

/**
 * "Edit" semantics for a multi-chord action: replace *all* of the action's
 * current chords with the one recorded chord (use `applyKeymapChord` with a
 * `replaceIndex` to change one slot, or `null` to add another chord).
 * The action's own existing bindings are ignored for conflict detection, then
 * every other action is checked exactly like a single-slot edit. A result
 * identical to the platform defaults drops the override.
 */
export function setKeymapActionChord(
  overrides: KeymapOverrides,
  actionId: KeymapActionId,
  chord: string,
  isMac: boolean,
): KeymapEditResult {
  const checked = validateCandidateChord(chord, actionId, isMac);
  if ('issue' in checked) return { ok: false, issue: checked.issue };
  const { canonical } = checked;
  const effective = effectiveKeymap(overrides, isMac);
  for (const other of KEYMAP_ACTIONS) {
    if (other.id === actionId) continue;
    if (!effective.bindings[other.id].some(key => bindingConflict(actionId, canonical, other.id, key))) continue;
    return {
      ok: false,
      issue: {
        kind: 'conflict',
        chord: canonical,
        actionId: other.id,
        message: `${formatChord(canonical, isMac)} is already used by “${other.label}”. Unbind or change it first.`,
      },
    };
  }
  if (sameChords([canonical], defaultsFor(actionId, isMac))) {
    return { ok: true, overrides: resetKeymapAction(overrides, actionId) };
  }
  return { ok: true, overrides: { ...overrides, [actionId]: [canonical] } };
}

/** Explicitly unbind an action (`[]` override, meaning "no shortcut"). */
export function unbindKeymapAction(
  overrides: KeymapOverrides,
  actionId: KeymapActionId,
): KeymapOverrides {
  return { ...overrides, [actionId]: [] };
}

// A reset must never reclaim a moved key at the expense of another row.
// Reset all remains an explicit way to restore every default together.
export function keymapResetConflict(
  overrides: KeymapOverrides, actionId: KeymapActionId, isMac: boolean,
): string | null {
  const { byChord } = effectiveKeymap(overrides, isMac);
  for (const key of defaultsFor(actionId, isMac)) {
    const owner = Object.entries(byChord).find(([binding, id]) =>
      id !== actionId && bindingConflict(actionId, key, id, binding))?.[1];
    if (!owner) continue;
    return formatChord(key, isMac) + ' is already used by “' + keymapAction(owner).label + '”. Unbind or change it first.';
  }
  return null;
}

/** Remove one action's override so its platform defaults apply again. */
export function resetKeymapAction(
  overrides: KeymapOverrides,
  actionId: KeymapActionId,
): KeymapOverrides {
  if (!(actionId in overrides)) return overrides;
  const next: KeymapOverrides = { ...overrides };
  delete next[actionId];
  return next;
}

/** True when an action's effective bindings differ from its platform defaults. */
export function actionIsCustomized(
  overrides: KeymapOverrides,
  actionId: KeymapActionId,
  isMac: boolean,
): boolean {
  const effective = effectiveKeymap(overrides, isMac);
  return !sameChords(effective.bindings[actionId], defaultsFor(actionId, isMac));
}

/** Number of actions whose effective bindings differ from their defaults. */
export function customizedActionCount(overrides: KeymapOverrides, isMac: boolean): number {
  const effective = effectiveKeymap(overrides, isMac);
  let count = 0;
  for (const action of KEYMAP_ACTIONS) {
    if (!sameChords(effective.bindings[action.id], defaultsFor(action.id, isMac))) count += 1;
  }
  return count;
}

/**
 * Validate and canonicalize arbitrary persisted `keymapOverrides` data for a
 * platform. Unknown action ids, malformed values, invalid/reserved chords,
 * duplicates, over-long lists and cross-action conflicts are ignored per
 * action (defaults apply); canonical no-op overrides are dropped. Returns a
 * fresh object safe to store in validated UI preferences.
 */
export function sanitizeKeymapOverrides(raw: unknown, isMac: boolean): KeymapOverrides {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) return {};
  const record = raw as Record<string, unknown>;
  const candidate: KeymapOverrides = {};
  for (const action of KEYMAP_ACTIONS) {
    if (!(action.id in record)) continue;
    const value = record[action.id];
    if (value === undefined) continue;
    const normalized = normalizeOverrideList(value, isMac, action.id);
    if (normalized !== null) candidate[action.id] = normalized;
  }
  preserveGlobalBindings(candidate, isMac);
  // Keep assignments saved before these defaults existed. In particular,
  // Open project previously owned both Mod+O and Mod+Shift+O. Explicitly
  // unbind the new action if another saved action already uses its chord.
  for (const id of [
    'selectProject', 'searchCommands', 'attachFile', 'selectDraftWorkspace', 'chooseDraftBranch',
    'closeSessionTab', 'workerSessions', 'parentSession', 'openSettingsWindow', 'cycleDraftWorkspace',
  ] as const) {
    if (candidate[id] !== undefined) continue;
    if (defaultsFor(id, isMac).some((key) => Object.entries(candidate).some(
      ([owner, list]) => owner !== 'terminalLeader' && list.includes(key),
    ))) {
      candidate[id] = [];
    }
  }
  const effective = effectiveKeymap(candidate, isMac);
  const clean: KeymapOverrides = {};
  for (const action of KEYMAP_ACTIONS) {
    const stored = candidate[action.id];
    if (stored === undefined) continue;
    const resolved = effective.bindings[action.id];
    // An override that was ignored due to a conflict resolves to the defaults.
    if (!sameChords(resolved, stored)) continue;
    // A no-op override (identical to defaults) is dropped.
    if (sameChords(resolved, defaultsFor(action.id, isMac))) continue;
    clean[action.id] = resolved;
  }
  return clean;
}

// ---------------------------------------------------------------------------
// Settings → Shortcuts display model
// ---------------------------------------------------------------------------

export type KeymapRow =
  | {
      kind: 'action';
      action: KeymapAction;
      /** Effective canonical chords (empty when unbound). */
      bindings: string[];
      /** Keycap labels in platform convention. */
      keys: string[];
      /** True when the effective bindings differ from the platform defaults. */
      changed: boolean;
    }
  | {
      kind: 'fixed';
      id: string;
      label: string;
      description: string;
      keys: string[];
    };

export interface KeymapGroupRows extends KeymapGroup {
  rows: KeymapRow[];
}

// The Quick Open binding means Add project while choosing a project.
// Only single strokes can be advertised inside a modal text field.
export function projectFolderShortcut(keymap: EffectiveKeymap) {
  const chord = keymap.bindings.openProject.find(key => !key.includes(' ') && keymap.byChord[key] === 'openProject');
  if (!chord) return;
  return { label: formatChord(chord, keymap.isMac), aria: ariaKeyshortcutsForChord(chord, keymap.isMac) ?? undefined };
}

export const PROJECT_HOME_CHORD = 'Mod+Alt+N';
export function projectHomeShortcutAvailable({ byChord }: EffectiveKeymap): boolean {
  return !Object.keys(byChord).some(binding => binding.split(' ').includes(PROJECT_HOME_CHORD));
}

// Two panel-local actions use this chord. A configured binding wins in
// either pane, including as one stroke in a longer sequence.
export const DICTATION_CHORD = 'Mod+Shift+M';
export function dictationShortcutAvailable({ byChord }: EffectiveKeymap): boolean {
  return !Object.keys(byChord).some(binding => binding.split(' ').includes(DICTATION_CHORD));
}

export function matchesDictationShortcut(
  event: KeyEventLike & Pick<KeyboardEvent, 'isTrusted' | 'getModifierState' | 'defaultPrevented'>,
  isMac: boolean,
): boolean {
  return event.isTrusted && !event.defaultPrevented && !event.isComposing && event.keyCode !== 229 &&
    !event.getModifierState('AltGraph') && event.key.toLowerCase() === 'm' &&
    chordFromEvent(event, isMac) === DICTATION_CHORD;
}

const windowChords = { windowNew: 'Mod+Shift+N', windowFullscreen: 'F11', windowClose: 'Mod+Shift+W' } as const;
type WindowKey = keyof typeof windowChords;

export function windowKeyFree(keymap: EffectiveKeymap, id: WindowKey): boolean {
  return !keymap.isMac && !Object.keys(keymap.byChord).some(binding =>
    binding.split(' ').includes(windowChords[id]));
}

/** Native main-window accelerators. Never take a mapped sequence stroke. */
export function captionKey(event: KeyEventLike, keymap: EffectiveKeymap): WindowKey | null {
  const key = event.key.toLowerCase();
  const id = key === 'n' ? 'windowNew' : key === 'w' ? 'windowClose' : key === 'f11' ? 'windowFullscreen' : null;
  if (!id) return null;
  return chordFromEvent(event, keymap.isMac) === windowChords[id] && windowKeyFree(keymap, id) ? id : null;
}

interface FixedShortcutDef {
  id: string;
  group: KeymapGroupId;
  label: string;
  description: string;
  keys: { mac: readonly string[]; other: readonly string[] };
}

const FIXED_SHORTCUT_ROWS: readonly FixedShortcutDef[] = [
  {
    id: 'searchClosedTabs',
    group: 'tabs',
    label: 'Search recently closed tabs',
    description: 'Search tab history outside text fields and the terminal',
    keys: { mac: [], other: ['Ctrl+H'] },
  },
  {
    id: 'findNextPrev',
    group: 'general',
    label: 'Find next / previous in other panels',
    description:
      'Step through file, review and inspector matches. Enter and Shift+Enter also work in Find fields.',
    keys: { mac: ['⌘G', '⇧⌘G'], other: ['Ctrl+G', 'Ctrl+Shift+G'] },
  },
  {
    id: 'windowNew',
    group: 'general',
    label: 'New chat window',
    description: 'Open a separate chat for this project on Windows',
    keys: { mac: [], other: ['Ctrl+Shift+N'] },
  },
  {
    id: 'windowFullscreen',
    group: 'general',
    label: 'Toggle full screen',
    description: 'Enter or leave full screen in the main window on Windows',
    keys: { mac: [], other: ['F11'] },
  },
  {
    id: 'windowClose',
    group: 'general',
    label: 'Close window',
    description: 'Close the main window using your Windows tray preference',
    keys: { mac: [], other: ['Ctrl+Shift+W'] },
  },
  {
    id: 'zoom',
    group: 'general',
    label: 'Interface zoom',
    description: 'Zoom in, out or reset the interface to 100%',
    keys: { mac: ['⌘=', '⌘-', '⌘0'], other: ['Ctrl+=', 'Ctrl+-', 'Ctrl+0'] },
  },
  {
    id: 'stopTurn',
    group: 'general',
    label: 'Stop turn / close overlays',
    description:
      'Esc closes find, Quick Open, the file viewer, the Files tree, the palette or a menu first; Ctrl+G (outside find) or Esc stops a running turn',
    keys: { mac: ['Esc', 'Ctrl+G'], other: ['Esc', 'Ctrl+G'] },
  },
  {
    id: 'tabDigits',
    group: 'tabs',
    label: 'Switch to tab 1–9',
    description: 'Switch to tab 1–9',
    keys: { mac: ['⌘1…⌘9'], other: ['Ctrl+1…9'] },
  },
  {
    id: 'composerSlash',
    group: 'composer',
    label: 'Slash command menu',
    description: 'Open the slash command menu',
    keys: { mac: ['/'], other: ['/'] },
  },
  {
    id: 'composerMention',
    group: 'composer',
    label: 'Mention context',
    description: 'Mention a skill, a custom primary agent, a session or a workspace file',
    keys: { mac: ['@'], other: ['@'] },
  },
  {
    id: 'composerEscape',
    group: 'composer',
    label: 'Close composer popup',
    description: 'Close the slash or @ popup',
    keys: { mac: ['Esc'], other: ['Esc'] },
  },
  {
    id: 'composerDictation',
    group: 'composer',
    label: 'Dictate into draft',
    description: 'Tap to toggle on-device dictation or hold to talk. Review the words in the focused draft.',
    keys: { mac: ['⇧⌘M'], other: ['Ctrl+Shift+M'] },
  },
  {
    id: 'modelSlash',
    group: 'models',
    label: 'Model menu',
    description: 'Open the composer model menu (type it in the composer and press Enter)',
    keys: { mac: ['/model'], other: ['/model'] },
  },
  {
    id: 'terminalCopy',
    group: 'terminal',
    label: 'Copy terminal text',
    description: 'Copy selected terminal text',
    keys: { mac: ['⌘C'], other: ['Ctrl+Shift+C'] },
  },
  {
    id: 'terminalKillLine',
    group: 'terminal',
    label: 'Clear terminal input line',
    description: 'Send Ctrl+U to the focused terminal',
    keys: { mac: ['⌘⌫'], other: [] },
  },
  {
    id: 'terminalPaste',
    group: 'terminal',
    label: 'Paste into terminal',
    description: 'Paste into the terminal',
    keys: { mac: ['⌘V'], other: ['Ctrl+Shift+V'] },
  },
];

/**
 * Settings → Shortcuts model: the six display groups in order, each with its
 * editable actions (current effective chords, display labels, customized flag)
 * followed by the fixed rows that belong to that group. Every editable row is
 * a shortcut that App's handler genuinely resolves; every fixed row is
 * handled outside the editable keymap and shows a `Fixed` badge in the UI.
 */
export function shortcutGroups(isMac: boolean, overrides: KeymapOverrides = {}): KeymapGroupRows[] {
  const effective = effectiveKeymap(overrides, isMac);
  return KEYMAP_GROUPS.map((group) => {
    const rows: KeymapRow[] = [];
    for (const action of KEYMAP_ACTIONS) {
      if (action.group !== group.id) continue;
      const bindings = effective.bindings[action.id];
      rows.push({
        kind: 'action',
        action,
        bindings,
        keys: formatChords(bindings, isMac),
        changed: !sameChords(bindings, defaultsFor(action.id, isMac)),
      });
    }
    for (const fixed of FIXED_SHORTCUT_ROWS) {
      if (fixed.id === 'composerDictation' && !dictationShortcutAvailable(effective)) continue;
      if ((fixed.id === 'windowNew' || fixed.id === 'windowClose' || fixed.id === 'windowFullscreen') &&
          !windowKeyFree(effective, fixed.id)) continue;
      if (fixed.group !== group.id || !(isMac ? fixed.keys.mac : fixed.keys.other).length) continue;
      rows.push({
        kind: 'fixed',
        id: fixed.id,
        label: fixed.label,
        description: isMac && fixed.id === 'terminalCopy'
          ? effective.byChord['Ctrl+Shift+C']
            ? 'Copy selected terminal text. Ctrl+C interrupts the shell.'
            : 'Copy selected terminal text. Ctrl+Shift+C also copies. Ctrl+C interrupts the shell.'
          : fixed.description,
        keys: [...(isMac ? fixed.keys.mac : fixed.keys.other)],
      });
    }
    return { ...group, rows };
  });
}

/** Count editable + fixed rows per group (used by tests and docs). */
export function shortcutRowCounts(groups: readonly KeymapGroupRows[]): {
  editable: number;
  fixed: number;
} {
  let editable = 0;
  let fixed = 0;
  for (const group of groups) {
    for (const row of group.rows) {
      if (row.kind === 'action') editable += 1;
      else fixed += 1;
    }
  }
  return { editable, fixed };
}
