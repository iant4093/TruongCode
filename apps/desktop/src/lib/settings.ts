// Pure presentation data for Settings depth (T6.3): tab list, the seven
// permission actions with labels/descriptions, Allow/Ask/Deny metadata and the
// read-only keyboard-shortcuts reference. Only shortcuts the app really
// implements are listed; no archive/toggle-terminal/attach-shortcut fiction.

import type { McpServerSetting, PermissionEffect } from '../contract';

export type SettingsTabId = 'general' | 'permissions' | 'mcp' | 'shortcuts';

export interface SettingsTab {
  id: SettingsTabId;
  label: string;
}

/** Settings tabs in display order. */
export const SETTINGS_TABS: readonly SettingsTab[] = [
  { id: 'general', label: 'General' },
  { id: 'permissions', label: 'Permissions' },
  { id: 'mcp', label: 'MCP servers' },
  { id: 'shortcuts', label: 'Keyboard shortcuts' },
];

export interface PermissionActionMeta {
  action: string;
  label: string;
  description: string;
}

/**
 * The seven canonical permission actions, with plain-language labels and
 * one-line descriptions. Order is fixed and matches `PERMISSION_ACTIONS` in
 * the desktop backend / the permission engine.
 */
export const PERMISSION_ACTION_META: readonly PermissionActionMeta[] = [
  {
    action: 'read',
    label: 'Read files',
    description: 'Read files and inspect the workspace directory.',
  },
  {
    action: 'edit',
    label: 'Edit files',
    description: 'Create, edit, write or patch files in the workspace.',
  },
  {
    action: 'glob',
    label: 'Find files',
    description: 'Find workspace files by path pattern.',
  },
  {
    action: 'grep',
    label: 'Search contents',
    description: 'Search file contents in the workspace.',
  },
  {
    action: 'shell',
    label: 'Shell commands',
    description: 'Run shell commands through the bash tool.',
  },
  {
    action: 'webfetch',
    label: 'Web fetch',
    description: 'Fetch content from a URL with the webfetch tool.',
  },
  {
    action: 'subagent',
    label: 'Subagents',
    description: 'Spawn read-only Explore subagents for research.',
  },
];

export interface PermissionEffectMeta {
  effect: PermissionEffect;
  label: string;
  hint: string;
}

/** Accessible Allow / Ask / Deny segmentation with semantic hints. */
export const PERMISSION_EFFECT_META: readonly PermissionEffectMeta[] = [
  { effect: 'allow', label: 'Allow', hint: 'Runs silently' },
  { effect: 'ask', label: 'Ask', hint: 'Prompts first' },
  { effect: 'deny', label: 'Deny', hint: 'Blocks the action' },
];

/** Metadata for a permission action; unknown actions get a readable fallback. */
export function permissionMeta(action: string): PermissionActionMeta {
  const found = PERMISSION_ACTION_META.find((entry) => entry.action === action);
  if (found) return found;
  const label = action.length > 0 ? action[0]!.toUpperCase() + action.slice(1) : 'Permission';
  return { action, label, description: 'Workspace permission.' };
}

/** Label + hint for an effect (unknown values are shown as Ask, the fallback). */
export function permissionEffectMeta(effect: string): PermissionEffectMeta {
  return (
    PERMISSION_EFFECT_META.find((entry) => entry.effect === effect) ?? PERMISSION_EFFECT_META[1]!
  );
}

export function permissionLabel(action: string): string {
  return permissionMeta(action).label;
}

export function permissionEffectLabel(effect: string): string {
  return permissionEffectMeta(effect).label;
}

/**
 * Warning shown when an action currently uses a pattern table in the global
 * config: saving replaces all of its patterns with a single rule.
 */
export function permissionPatternNote(
  setting: Pick<{ has_pattern_rules: boolean; pattern_count: number }, 'has_pattern_rules' | 'pattern_count'>,
): string | null {
  if (!setting.has_pattern_rules) return null;
  const count = Math.max(0, Math.trunc(setting.pattern_count));
  return `Replaces ${count} pattern ${count === 1 ? 'rule' : 'rules'} for this action with one rule.`;
}

/** Friendly transport label for the MCP list (`stdio` / `HTTP`). */
export function mcpTransportLabel(transport: string): string {
  return transport === 'http' ? 'HTTP' : 'stdio';
}

/** Secondary label for one MCP server row (transport + enabled state). */
export function mcpServerMeta(server: Pick<McpServerSetting, 'transport' | 'enabled'>): string {
  return `${mcpTransportLabel(server.transport)} · ${server.enabled ? 'Enabled' : 'Disabled'}`;
}

export interface ShortcutRow {
  /** One or more alternative chords, rendered as keycaps (for example `⌘K`, `⇧⌘P`). */
  keys: string[];
  description: string;
}

export interface ShortcutGroup {
  id: 'general' | 'sessions' | 'composer' | 'models';
  title: string;
  note?: string;
  rows: ShortcutRow[];
}

/**
 * Read-only keyboard-shortcuts reference for the shortcuts this build actually
 * implements. `isMac` selects glyph chords (⌘/⇧/⌥/⌃) versus Ctrl/Shift/Alt
 * spellings.
 */
export function shortcutGroups(isMac: boolean): ShortcutGroup[] {
  const chord = (mac: string, other: string) => (isMac ? mac : other);
  return [
    {
      id: 'general',
      title: 'General',
      rows: [
        {
          keys: [chord('⌘K', 'Ctrl+K'), chord('⇧⌘P', 'Ctrl+Shift+P')],
          description: 'Open the command palette',
        },
        {
          keys: [chord('⇧⌘F', 'Ctrl+Shift+F')],
          description: 'Search sessions across every project',
        },
        {
          keys: [chord('⌘B', 'Ctrl+B')],
          description: 'Toggle Home ↔ workbench',
        },
        {
          keys: [chord('⌘,', 'Ctrl+,')],
          description: 'Open Settings',
        },
        {
          keys: [chord('⌘O', 'Ctrl+O'), chord('⇧⌘O', 'Ctrl+Shift+O')],
          description: 'Open the recent-project switcher',
        },
        {
          keys: ['Esc'],
          description: 'Close the palette or an open menu first; otherwise stop a running turn',
        },
      ],
    },
    {
      id: 'sessions',
      title: 'Sessions',
      rows: [
        {
          keys: [chord('⌘T', 'Ctrl+T'), chord('⌘N', 'Ctrl+N')],
          description: 'Start a new session',
        },
        {
          keys: [chord('⌥↑', 'Alt+↑')],
          description: 'Open the previous session in this workspace',
        },
        {
          keys: [chord('⌥↓', 'Alt+↓')],
          description: 'Open the next session in this workspace',
        },
        {
          keys: [chord('⌃R', 'Ctrl+R')],
          description: 'Rename the current session',
        },
      ],
    },
    {
      id: 'composer',
      title: 'Composer',
      rows: [
        { keys: ['Enter'], description: 'Send the prompt' },
        { keys: ['Shift+Enter'], description: 'Insert a newline' },
        {
          keys: [chord('⌘Enter', 'Ctrl+Enter')],
          description: 'Send the prompt from the composer',
        },
        { keys: ['/'], description: 'Open the slash command menu' },
        { keys: ['@'], description: 'Mention a workspace file as context' },
        { keys: ['Esc'], description: 'Close the slash or @ popup' },
      ],
    },
    {
      id: 'models',
      title: 'Models',
      note: 'Reasoning variants are chosen from the button beside the model; there is no dedicated variant shortcut.',
      rows: [
        {
          keys: ['/model'],
          description: 'Open the composer model menu (type it in the composer and press Enter)',
        },
        {
          keys: [chord('⌘K', 'Ctrl+K')],
          description: 'Command palette → “Open model menu” or “Cycle reasoning variant”',
        },
      ],
    },
  ];
}
