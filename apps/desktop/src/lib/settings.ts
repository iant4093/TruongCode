// Pure presentation data for Settings (T6.3 + T9 parity): nav order, the seven
// permission actions with labels/descriptions, Allow/Ask/Deny metadata, the
// read-only keyboard-shortcuts reference, and helpers that group models by
// provider / split providers into connected vs available for the Models and
// Providers pages. Only real features are listed; no fake pages or shortcuts.

import type { McpServerSetting, ModelDto, PermissionEffect, SetupProvider } from '../contract';
import { modelDisplayLabel, providerLabel } from './view';

export type SettingsTabId =
  | 'preferences'
  | 'appearance'
  | 'notifications'
  | 'shortcuts'
  | 'providers'
  | 'models'
  | 'projects'
  | 'about'
  | 'permissions'
  | 'mcp';

export interface SettingsTab {
  id: SettingsTabId;
  label: string;
}

/**
 * Settings nav in OpenCode's order (T9 + T10): Preferences, Appearance,
 * Notifications, Shortcuts, Providers, Models, Projects, About, then our
 * advanced Permissions and MCP servers pages (T6.3). Unimplemented OpenCode
 * categories (Extensions, Worktrees, Server, Pairing, Browser, Experimental)
 * are omitted rather than faked; Notifications only exposes real toggles for
 * this app's events (no Questions, no named sound packs).
 */
export const SETTINGS_TABS: readonly SettingsTab[] = [
  { id: 'preferences', label: 'Preferences' },
  { id: 'appearance', label: 'Appearance' },
  { id: 'notifications', label: 'Notifications' },
  { id: 'shortcuts', label: 'Shortcuts' },
  { id: 'providers', label: 'Providers' },
  { id: 'models', label: 'Models' },
  { id: 'projects', label: 'Projects' },
  { id: 'about', label: 'About' },
  { id: 'permissions', label: 'Permissions' },
  { id: 'mcp', label: 'MCP servers' },
];

// ---------------------------------------------------------------------------
// Models page helpers (T9)
// ---------------------------------------------------------------------------

export interface ModelGroup {
  providerId: string;
  providerLabel: string;
  models: ModelDto[];
}

export interface ModelGroupsResult {
  groups: ModelGroup[];
  /** Models matching the search query (before/after visibility is per-row). */
  matching: number;
  total: number;
}

/**
 * Group catalog models by provider (catalog provider order) for the Models
 * settings page. `query` matches friendly model label, raw model id, provider
 * label or provider id (case-insensitive); each group keeps catalog order and
 * empty groups are dropped while searching.
 */
export function groupModelsByProvider(
  models: readonly ModelDto[],
  query: string,
): ModelGroupsResult {
  const needle = query.trim().toLowerCase();
  const groups: ModelGroup[] = [];
  let matching = 0;
  for (const model of models) {
    const pLabel = providerLabel(model.provider);
    const mLabel = modelDisplayLabel(models, model.id);
    if (needle.length > 0) {
      const haystack = `${mLabel} ${model.id} ${pLabel} ${model.provider}`.toLowerCase();
      if (!haystack.includes(needle)) continue;
    }
    matching += 1;
    let group = groups.find((entry) => entry.providerId === model.provider);
    if (group === undefined) {
      group = { providerId: model.provider, providerLabel: pLabel, models: [] };
      groups.push(group);
    }
    group.models.push(model);
  }
  return { groups, matching, total: models.length };
}

// ---------------------------------------------------------------------------
// Providers page helpers (T9)
// ---------------------------------------------------------------------------

export interface ProviderSections {
  connected: SetupProvider[];
  available: SetupProvider[];
}

/** Split setup providers into connected (env/stored key) and available. */
export function splitProvidersByConnection(providers: readonly SetupProvider[]): ProviderSections {
  const connected: SetupProvider[] = [];
  const available: SetupProvider[] = [];
  for (const provider of providers) {
    (provider.key_source === 'missing' ? available : connected).push(provider);
  }
  return { connected, available };
}

/** Search providers by label, id or description (case-insensitive). */
export function filterSetupProviders(
  providers: readonly SetupProvider[],
  query: string,
): SetupProvider[] {
  const needle = query.trim().toLowerCase();
  if (needle.length === 0) return providers.slice();
  return providers.filter((provider) =>
    `${provider.label} ${provider.id} ${provider.description}`.toLowerCase().includes(needle),
  );
}

/** Human explanation of where a provider's key comes from (Providers page). */
export function providerKeySourceLabel(provider: SetupProvider): string {
  if (provider.custom && !provider.key_required) {
    if (provider.key_source === 'environment') {
      return `Key from ${provider.env_var} (environment)`;
    }
    if (provider.key_source === 'stored') {
      return 'Key or local placeholder stored — key optional';
    }
    return 'No key required — local endpoint';
  }
  if (provider.key_source === 'environment') {
    return `Key from ${provider.env_var} (environment)`;
  }
  if (provider.key_source === 'stored') {
    return 'Key saved on this device';
  }
  return 'No key connected';
}

/** `N models` / `1 model` for provider rows. */
export function providerModelCount(provider: Pick<SetupProvider, 'models'>): string {
  return `${provider.models.length} model${provider.models.length === 1 ? '' : 's'}`;
}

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
          keys: [chord('⇧⌘P', 'Ctrl+Shift+P')],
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
          keys: [chord('⌘=', 'Ctrl+='), chord('⌘-', 'Ctrl+-'), chord('⌘0', 'Ctrl+0')],
          description: 'Zoom in, out or reset the interface to 100%',
        },
        {
          keys: ['Esc', 'Ctrl+G'],
          description: 'Esc closes the palette or menu first; either stops a running turn',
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
        {
          keys: [chord('⇧⌘A', 'Ctrl+Shift+A')],
          description: 'Toggle auto-accept permissions (new prompts allow once)',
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
      note: 'Reasoning variants follow the model catalog (Default first); non-reasoning models expose only Default.',
      rows: [
        {
          keys: ['/model'],
          description: 'Open the composer model menu (type it in the composer and press Enter)',
        },
        {
          keys: [chord('⌘K', 'Ctrl+K')],
          description: 'Open the composer model picker from any view',
        },
        {
          keys: [chord('⇧⌘D', 'Ctrl+Shift+D')],
          description: 'Cycle the active model’s reasoning variant (wraps to Default)',
        },
        {
          keys: [chord('⌘.', 'Ctrl+.'), chord('⇧⌘.', 'Ctrl+Shift+.')],
          description: 'Toggle Build ↔ Plan mode (Explore stays read-only)',
        },
      ],
    },
  ];
}
