// Pure presentation data for Settings (T6.3 + T9 parity): nav order, the nine
// permission actions with labels/descriptions, Allow/Ask/Deny metadata, and
// helpers that group models by provider / split providers into connected vs
// available for the Models and Providers pages. The editable keyboard-shortcut
// model (T39) lives in `lib/keymap.ts`. Only real features are listed; no fake
// pages or shortcuts.

import type {
  McpAuthState,
  McpImportPreview,
  McpImportServerPreview,
  McpKeyValueInput,
  McpOAuthInput,
  McpProtocol,
  McpServerInput,
  McpServerSetting,
  McpTransport,
  ModelDto,
  NewChatAgentSettings,
  ProviderProfileGroup,
  ProviderProfiles,
  PermissionEffect,
  PermissionSetting,
  SettingsOverview,
  SetupInfo,
  SetupProvider,
} from '../contract';
import { modelDisplayLabel, providerLabel } from './view';
import { providerBrowser, setupWorkspaceKey } from './onboarding';
import { environmentHelp, environmentName, environmentOnly, missingEnvironment, validKeyPolicy } from './setupValidation';
import { firstModelChoices, matchModels } from './modelSearch';
import { modelCost, type ModelCost } from './modelPicker';
import { validateAgentName } from './agents';
import { validAccessWorkspace } from './workspaceAccess';

export type DefaultAgentFailure = 'changed' | 'model' | 'busy' | 'failed';
export interface DefaultAgentControl {
  review: NewChatAgentSettings | null;
  busy: boolean;
  locked: boolean;
  pending: boolean;
  save: (review: NewChatAgentSettings, agent: string) => Promise<DefaultAgentFailure | null>;
}

function settingsReceipt(review: { revision: string; workspace_path: string }, workspace: string) {
  return review.workspace_path === workspace && validAccessWorkspace(workspace) &&
    typeof review.revision === 'string' &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(review.revision);
}

/** Only the host's reviewed list can supply defaults. The regular composer
 * and the agent editor may also list local, shadowed or secondary agents. */
export function defaultAgentReview(
  review: NewChatAgentSettings | undefined, workspace: string,
): NewChatAgentSettings | null {
  if (!review || !settingsReceipt(review, workspace) ||
      !Array.isArray(review.choices) || review.choices[0]?.id !== 'build' ||
      review.choices[1]?.id !== 'plan') return null;
  const names = new Set<string>();
  for (const choice of review.choices) {
    const id = choice?.id;
    if (typeof id !== 'string' || id !== id.trim() || names.has(id) ||
        (id !== 'build' && id !== 'plan' && validateAgentName(id))) return null;
    const model = choice.model_id;
    if (model !== null && (typeof model !== 'string' || !model || /[\p{C}\p{Z}]/u.test(model))) return null;
    names.add(id);
  }
  return review.selected === null || names.has(review.selected) ? review : null;
}

export type ProfileSwitchFailure = 'busy' | 'changed' | 'failed' | 'reload' | 'unknown';
export interface ProviderProfileControl {
  revision: string;
  groups: ReadonlyMap<string, ProviderProfileGroup>;
  pending: string | null;
  busy: boolean;
  locked: boolean;
  apply: (group: ProviderProfileGroup, profile: string) => Promise<ProfileSwitchFailure | null>;
  refresh: () => void;
}

// Mirrored public label syntax. Only the host can compare names with
// credential values and authorize the switch against the current store.
function publicProfileName(value: string): boolean {
  return typeof value === 'string' && /^[a-z0-9._-]{1,64}$/i.test(value) &&
    !/authorization|api[_-]?key|password|passwd|secret|cookie|token|sk-|ghp_|github_pat_/i.test(value);
}

function usableProfiles(group: ProviderProfileGroup) {
  if (!group || !publicProfileName(group.provider_id) || !/^[a-z0-9]/i.test(group.provider_id) ||
      typeof group.environment_override !== 'boolean' || !Array.isArray(group.choices) ||
      group.choices.length < 2 || group.choices.length > 4096 || group.active !== group.choices[0]) return false;
  const names = new Set<string>();
  for (const name of group.choices) {
    if (!publicProfileName(name) || names.has(name.toLowerCase())) return false;
    names.add(name.toLowerCase());
  }
  return true;
}

/** Match against the whole setup inventory before applying any view filters.
 * A differently cased, padded or disconnected neighbour cannot authorize a row. */
export function providerProfileGroups(
  review: ProviderProfiles | undefined, setup: SetupInfo | null, workspace: string,
): ReadonlyMap<string, ProviderProfileGroup> {
  const rows = new Map<string, ProviderProfileGroup>();
  if (!review || !settingsReceipt(review, workspace) || !setup || setupWorkspaceKey(setup) !== workspace ||
      !Array.isArray(review.providers) || review.providers.length > 4096 || !Array.isArray(setup.providers)) return rows;
  const providers = new Map<string, SetupProvider | null>();
  for (const provider of setup.providers) {
    if (typeof provider?.id !== 'string') continue;
    const key = provider.id.trim().toLowerCase();
    providers.set(key, providers.has(key) ? null : provider);
  }
  const seen = new Map<string, string>();
  for (const group of review.providers) {
    if (typeof group?.provider_id !== 'string') continue;
    const key = group.provider_id.trim().toLowerCase();
    if (seen.has(key)) {
      rows.delete(seen.get(key)!);
      continue;
    }
    seen.set(key, group.provider_id);
    const provider = providers.get(key);
    if (!provider || provider.id !== group.provider_id || !usableProfiles(group)) continue;
    if (environmentOnly(provider) ||
        provider.key_source !== (group.environment_override ? 'environment' : 'stored')) continue;
    rows.set(group.provider_id, group);
  }
  return rows;
}

/** The global selections alone cannot tell us whether the project overrides
 * them. Only use a complete review for the exact current workspace. */
export function projectModelOverrides(review: SettingsOverview['project_model_overrides'], workspace: string) {
  if (!review || Array.isArray(review) || review.workspace !== workspace || !validAccessWorkspace(workspace)) return null;
  const { title, explore, general } = review;
  if (typeof title !== 'boolean' || typeof explore !== 'boolean' || typeof general !== 'boolean') return null;
  return { title, explore, general };
}

/** Both settings rebuild the displayed runtime, so both reviews can rotate.
 * Never carry a prior receipt forward when it is absent from a new reply. */
export function updatedRouteReviews(previous: SettingsOverview, next: SettingsOverview, workspace: string) {
  return {
    ...previous,
    project_model_overrides: next.project_model_overrides,
    new_chat_agent: defaultAgentReview(next.new_chat_agent, workspace) ?? undefined,
    provider_profiles: next.provider_profiles && settingsReceipt(next.provider_profiles, workspace)
      ? next.provider_profiles : undefined,
  };
}

export type SettingsTabId =
  | 'preferences'
  | 'timeline'
  | 'appearance'
  | 'notifications'
  | 'shortcuts'
  | 'providers'
  | 'models'
  | 'commands'
  | 'agents'
  | 'skills'
  | 'projects'
  | 'worktrees'
  | 'about'
  | 'server'
  | 'permissions'
  | 'mcp'
  | 'secrets';

export interface SettingsTab {
  id: SettingsTabId;
  label: string;
}

/**
 * Settings nav in OpenCode's order (T9 + T10): Preferences, Timeline, Appearance,
 * Notifications, Shortcuts, Providers, Models, Projects, About, then our
 * advanced Permissions and MCP servers pages (T6.3); T37 adds the real
 * Worktrees page after Projects; T79 adds the real Commands manager after
 * Models; T82 adds the real Agents manager right after Commands; T86 adds the
 * real Skills manager right after Agents; T107 adds the real Secrets manager
 * (write-only env secrets) as the 16th tab after MCP servers. Unimplemented OpenCode categories
 * (Extensions, Pairing, Browser, Experimental) are omitted rather than faked;
 * Notifications only exposes real controls for this app's events (desktop
 * toggles for Agent/Permissions/Questions/Errors + T99 per-event sound
 * choices with an Interface toggle; no Extensions/Pairing/Browser/Experimental).
 */
export const SETTINGS_TABS: readonly SettingsTab[] = [
  { id: 'preferences', label: 'Preferences' },
  { id: 'timeline', label: 'Timeline' },
  { id: 'appearance', label: 'Appearance' },
  { id: 'notifications', label: 'Notifications' },
  { id: 'shortcuts', label: 'Shortcuts' },
  { id: 'providers', label: 'Providers' },
  { id: 'models', label: 'Models' },
  { id: 'commands', label: 'Commands' },
  { id: 'agents', label: 'Agents' },
  { id: 'skills', label: 'Skills' },
  { id: 'projects', label: 'Projects' },
  { id: 'worktrees', label: 'Worktrees' },
  { id: 'about', label: 'About' },
  { id: 'server', label: 'Server' },
  { id: 'permissions', label: 'Permissions' },
  { id: 'mcp', label: 'MCP servers' },
  { id: 'secrets', label: 'Secrets' },
];

// ---------------------------------------------------------------------------
// Models page helpers (T9)
// ---------------------------------------------------------------------------

export type ModelPriceFilter = ModelCost | 'all';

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
  price: ModelPriceFilter = 'all',
): ModelGroupsResult {
  const catalog = firstModelChoices(models);
  const candidates = price === 'all' ? catalog : catalog.filter((model) => modelCost(model) === price);
  const { matches } = matchModels(candidates, query);
  const groups = new Map<string, ModelGroup>();
  // A provider should stay in the same position even when its first model
  // is filtered out, especially while navigating the headings by keyboard.
  for (const { provider } of catalog) {
    if (!groups.has(provider)) {
      groups.set(provider, { providerId: provider, providerLabel: providerLabel(provider), models: [] });
    }
  }
  for (const model of matches) groups.get(model.provider)?.models.push(model);
  return {
    groups: Array.from(groups.values()).filter((group) => group.models.length > 0),
    matching: matches.length, total: catalog.length,
  };
}

export interface ModelGroupReview {
  query: string;
  price: ModelPriceFilter;
  ids: readonly string[];
}

/** An arriving catalog can add a matching route, change its price, or give
 * an ID to a different serving provider. Never expand a click to a new set. */
export function reviewedModelGroup(
  models: readonly ModelDto[], providerId: string, review: ModelGroupReview,
): readonly string[] | null {
  const current = groupModelsByProvider(models, review.query, review.price).groups
    .find((group) => group.providerId === providerId)?.models;
  if (!current?.length || current.length !== review.ids.length ||
      current.some(({ id }, i) => id !== review.ids[i] || !id || id.trim() !== id)) return null;
  return review.ids;
}

// ---------------------------------------------------------------------------
// Providers page helpers (T9)
// ---------------------------------------------------------------------------

export interface ProviderSections {
  connected: SetupProvider[];
  available: SetupProvider[];
}

/** The setup card and runtime catalog arrive independently. A connected
 * count may link to a heading only if it describes that exact group. */
export function providerModelLinks(
  setup: SetupInfo | null, workspace: string, models: readonly ModelDto[],
): Map<string, readonly string[]> {
  const links = new Map<string, readonly string[]>();
  if (!workspace || !setup || setupWorkspaceKey(setup) !== workspace) return links;
  const routes = new Map<string, string[]>();
  for (const { provider, id } of firstModelChoices(models)) {
    const entries = routes.get(provider);
    if (entries) entries.push(id);
    else routes.set(provider, [id]);
  }
  const seen = new Set<string>();
  for (const provider of setup.providers) {
    const { id, key_source: source } = provider;
    if (seen.has(id)) {
      links.delete(id);
      continue;
    }
    seen.add(id);
    const ids = routes.get(id);
    if (!id || !ids?.length || !validKeyPolicy(provider) || (source !== 'stored' && source !== 'environment') ||
        ids.length !== provider.models.length) continue;
    const declared = new Set(provider.models.map((model) => model.id));
    if (ids.every((route) => route && declared.has(route))) links.set(id, ids);
  }
  return links;
}

/** Split setup providers into connected (env/stored key) and available. */
export function splitProvidersByConnection(providers: readonly SetupProvider[]): ProviderSections {
  const connected: SetupProvider[] = [];
  const available: SetupProvider[] = [];
  for (const provider of providers) {
    (provider.key_source === 'missing' || !validKeyPolicy(provider) ? available : connected).push(provider);
  }
  return { connected, available };
}

/** Same matches as guided setup, including a single model's ID or label. */
export function filterSetupProviders(
  providers: readonly SetupProvider[],
  query: string,
): SetupProvider[] {
  return setupProviderResults(providers, query).providers;
}

export function setupProviderResults(providers: readonly SetupProvider[], query: string) {
  const { matching } = providerBrowser({ providers }, query);
  const models = new Map<SetupProvider, string>();
  for (const { provider, modelMatch } of matching) {
    if (!modelMatch) continue;
    const { id, label } = modelMatch.model;
    models.set(provider, id === label ? id : `${label} (${id})`);
  }
  return { providers: matching.map((item) => item.provider), models };
}

/** Human explanation of where a provider's key comes from (Providers page). */
export function providerKeySourceLabel(provider: SetupProvider): string {
  if (missingEnvironment(provider)) return environmentHelp(provider.env_var);
  if (environmentOnly(provider)) return `Using ${environmentName(provider.env_var)}`;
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
 * The nine canonical permission actions, with plain-language labels and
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
    description:
      'Spawn read-only Explore subagents for research or write-capable General subagents for multi-step tasks. ' +
      'This permission also covers paid classifications when enabled.',
  },
  {
    action: 'mcp',
    label: 'MCP tools',
    description: 'Call tools exposed by configured MCP servers.',
  },
  {
    action: 'browser',
    label: 'Browser',
    description: 'Use the in-app browser and browser tools.',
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

export type PermissionChange =
  | { kind: 'mode'; action: string; effect: PermissionEffect; replaceRevision?: string }
  | { kind: 'add' | 'remove'; action: string; effect: PermissionEffect; pattern: string };

export function hasPermissionRevision(overview: SettingsOverview | null): boolean {
  return !!overview && Object.hasOwn(overview, 'permission_revision');
}

export function permissionWorkspaceMatches(overview: SettingsOverview, workspace: string): boolean {
  return (overview.openai_decisions_workspace === undefined || overview.openai_decisions_workspace === workspace) &&
    (overview.google_decisions_workspace === undefined || overview.google_decisions_workspace === workspace) &&
    (overview.lsp_navigation_workspace === undefined || overview.lsp_navigation_workspace === workspace) &&
    (overview.compatible_skills_workspace === undefined || overview.compatible_skills_workspace === workspace);
}

/** Only an absent field on a host that has never offered revisions is legacy. */
export function permissionRevision(overview: SettingsOverview | null, required: boolean): string | null {
  if (!overview) return null;
  if (!hasPermissionRevision(overview)) return required ? null : 'legacy';
  const revision = overview.permission_revision;
  return typeof revision === 'string' && /^[0-9a-f]{64}$/.test(revision) ? revision : null;
}

function permissionEffect(value: unknown): value is PermissionEffect {
  return value === 'allow' || value === 'ask' || value === 'deny';
}

/** In particular, a legacy shell string can hide a bash table in rules.
 * Never permit a simple save when the flags and the actual list disagree. */
export function reviewedPermission(overview: SettingsOverview | null, action: string): PermissionSetting | null {
  if (!Array.isArray(overview?.permissions) || !PERMISSION_ACTION_META.some((item) => item.action === action)) return null;
  const matches = overview.permissions.filter((row) => row?.action === action);
  const row = matches[0];
  if (matches.length !== 1 || !row || !permissionEffect(row.effect) || typeof row.has_pattern_rules !== 'boolean' ||
      !Array.isArray(row.rules) || row.pattern_count !== row.rules.length ||
      (!row.has_pattern_rules && row.rules.length) || !row.rules.every((rule) =>
        rule?.action === action && typeof rule.pattern === 'string' && permissionEffect(rule.effect))) return null;
  return row;
}

export function canChangePermission(
  overview: SettingsOverview | null, revision: string | null, change: PermissionChange,
): boolean {
  const row = reviewedPermission(overview, change.action);
  if (!row || !revision || revision !== permissionRevision(overview, false) || !permissionEffect(change.effect)) return false;
  if (change.kind === 'mode') {
    return row.has_pattern_rules
      ? revision !== 'legacy' && change.replaceRevision === revision
      : change.replaceRevision === undefined && change.effect !== row.effect;
  }
  const matching = row.rules.filter((rule) => rule.pattern === change.pattern);
  return matching.length <= 1 && (change.kind === 'add'
    ? validatePermissionPattern(change.pattern) === null
    : matching[0]?.effect === change.effect);
}

/** Verify the affected row before adopting a reply. A host may return the
 * same revision for a no-op pattern addition. */
export function confirmsPermission(
  overview: SettingsOverview, revision: string, change: PermissionChange, previous: SettingsOverview | null,
): boolean {
  const row = reviewedPermission(overview, change.action);
  const next = permissionRevision(overview, revision !== 'legacy');
  if (!row || !next) return false;
  if (revision !== 'legacy' && revision === next) {
    if (change.kind !== 'add' || !reviewedPermission(previous, change.action)?.rules.some((rule) =>
      rule.pattern === change.pattern && rule.effect === change.effect)) return false;
  }
  if (change.kind === 'mode') return !row.has_pattern_rules && row.effect === change.effect;
  const matching = row.rules.filter((rule) => rule.pattern === change.pattern);
  return change.kind === 'add'
    ? matching.length === 1 && matching[0]?.effect === change.effect
    : !matching.length;
}

/** Largest accepted permission pattern length; mirrors the Rust host. */
export const PERMISSION_PATTERN_MAX_CHARS = 200;

/**
 * Client-side validation for the permission pattern input: non-empty, bounded
 * and free of control characters. Glob syntax is validated by the host with the
 * same `globset` compiler the permission engine uses, and its error is shown
 * inline via the action error banner.
 */
export function validatePermissionPattern(raw: string): string | null {
  const pattern = raw.trim();
  if (pattern.length === 0) {
    return 'Enter a permission pattern, for example `git *`, `src/**` or `https://*.example.test`.';
  }
  if (pattern.length > PERMISSION_PATTERN_MAX_CHARS) {
    return `Permission patterns must be ${PERMISSION_PATTERN_MAX_CHARS} characters or fewer.`;
  }
  if (/[\u0000-\u001f\u007f]/.test(pattern)) {
    return 'Permission patterns cannot contain control characters or line breaks.';
  }
  return null;
}

/** Toggle label for one action's expandable pattern-rule editor. */
export function permissionRulesLabel(setting: Pick<PermissionSetting, 'rules'>): string {
  const count = setting.rules.length;
  return count === 0 ? 'Pattern rules' : `Pattern rules (${count})`;
}

/**
 * Friendly label for one configured model preference (`null` = Automatic).
 * The Models selects render `Automatic` plus catalog options in provider
 * groups; this is used for summaries/toasts.
 */
function modelChoiceLabel(models: readonly ModelDto[], modelId: string | null): string {
  return modelId === null ? 'Automatic' : modelDisplayLabel(models, modelId, 'route');
}

/** Friendly label for the configured title-generation model (`null` = Automatic). */
export function titleModelLabel(models: readonly ModelDto[], modelId: string | null): string {
  return modelChoiceLabel(models, modelId);
}

/** Friendly label for the configured Explore subagent model (`null` = Automatic). */
export function subagentModelLabel(models: readonly ModelDto[], modelId: string | null): string {
  return modelChoiceLabel(models, modelId);
}

/** Friendly label for the configured General subagent model (`null` = Automatic, T47). */
export function generalModelLabel(models: readonly ModelDto[], modelId: string | null): string {
  return modelChoiceLabel(models, modelId);
}

/** Largest accepted subagent model id length; mirrors the Rust host. */
export const SUBAGENT_MODEL_MAX_CHARS = 200;

/** Largest accepted General subagent model id length; mirrors the Rust host. */
export const GENERAL_MODEL_MAX_CHARS = 200;

/**
 * Client-side validation for an Explore subagent model id: trimmed, non-empty,
 * bounded and free of control characters. The host additionally resolves the
 * id against the live catalog and surfaces its error inline.
 */
export function validateSubagentModel(raw: string): string | null {
  const model = raw.trim();
  if (model.length === 0) {
    return 'Choose a subagent model, or Automatic to follow the chat model.';
  }
  if ([...model].length > SUBAGENT_MODEL_MAX_CHARS) {
    return `Subagent model ids must be ${SUBAGENT_MODEL_MAX_CHARS} characters or fewer.`;
  }
  if (/[\u0000-\u001f\u007f]/.test(model)) {
    return 'Subagent model ids cannot contain control characters or line breaks.';
  }
  return null;
}

/**
 * Client-side validation for a General subagent model id (T47): trimmed,
 * non-empty, bounded and free of control characters. The host additionally
 * resolves the id against the live catalog and surfaces its error inline.
 */
export function validateGeneralModel(raw: string): string | null {
  const model = raw.trim();
  if (model.length === 0) {
    return 'Choose a general subagent model, or Automatic to follow the chat model.';
  }
  if ([...model].length > GENERAL_MODEL_MAX_CHARS) {
    return `General subagent model ids must be ${GENERAL_MODEL_MAX_CHARS} characters or fewer.`;
  }
  if (/[\u0000-\u001f\u007f]/.test(model)) {
    return 'General subagent model ids cannot contain control characters or line breaks.';
  }
  return null;
}

/** Friendly transport label for the MCP list (`stdio` / `HTTP`). */
export function mcpTransportLabel(transport: string): string {
  return transport === 'http' ? 'HTTP' : 'stdio';
}

/** Secondary label for one MCP server row (transport + enabled state). */
export function mcpServerMeta(server: Pick<McpServerSetting, 'transport' | 'enabled'>): string {
  return `${mcpTransportLabel(server.transport)} · ${server.enabled ? 'Enabled' : 'Disabled'}`;
}

// ---------------------------------------------------------------------------
// MCP server management helpers (T13)
// ---------------------------------------------------------------------------

export const MCP_PROTOCOL_OPTIONS = [
  {
    id: 'auto', label: 'Auto',
    hint: 'Try 2026-07-28 discovery first. Use legacy initialization if the server rejects discovery.',
  },
  {
    id: '2026-07-28', label: '2026-07-28',
    hint: 'Require 2026-07-28 discovery and sessionless requests.',
  },
  {
    id: 'legacy', label: 'Legacy',
    hint: 'Use only the legacy initialize handshake.',
  },
] as const satisfies readonly { id: McpProtocol; label: string; hint: string }[];

export function mcpProtocolOption(protocol: McpProtocol | undefined) {
  return MCP_PROTOCOL_OPTIONS.find((option) => option.id === protocol) ?? {
    id: undefined,
    label: 'Compatibility',
    hint: 'Keep the original behavior. Try legacy initialization first, then discovery if the server rejects initialize.',
  };
}

export interface McpDiscoveryReview {
  name: string;
  revision: string;
  /** The proposed setting, separate from the server's own enabled state. */
  enabled: boolean;
  origin: string;
}

/** Keep arguments, full paths, headers and account information out of the review. */
export function mcpDiscoveryReview(server: McpServerSetting): McpDiscoveryReview | null {
  const { name, skills_revision: revision } = server;
  if (typeof revision !== 'string' || !/^[a-f0-9]{32}$/.test(revision) || typeof name !== 'string' ||
      !/^[ -~]{1,256}$/.test(name) || name.trim() !== name ||
      (server.skills !== undefined && typeof server.skills !== 'boolean')) return null;
  const enabled = server.skills !== true;
  if (enabled && (server.enabled !== true || name.length > MCP_NAME_MAX_CHARS || !/^[a-z0-9][a-z0-9_-]*$/.test(name))) return null;
  let origin = 'Saved registration';
  if (server.transport === 'http') {
    try {
      const url = new URL(server.url);
      if (url.protocol === 'https:' || url.protocol === 'http:') origin = url.origin;
      else if (enabled) return null;
      if (enabled && (url.username || url.password)) return null;
    } catch {
      if (enabled) return null;
    }
  } else if (server.transport === 'stdio') {
    const file = server.command?.split(/[\\/]/).pop() ?? '';
    if (enabled && !file) return null;
    origin = /^[a-zA-Z0-9._-]{1,80}$/.test(file) ? 'Local process · ' + file : 'Local process';
  } else if (enabled) return null;
  return { name, revision, enabled, origin };
}

export function currentMcpDiscovery(rows: McpServerSetting[], review: McpDiscoveryReview): boolean {
  const matches = rows.filter((row) => row.name === review.name);
  const current = matches.length === 1 ? mcpDiscoveryReview(matches[0]) : null;
  return current?.revision === review.revision && current.enabled === review.enabled && current.origin === review.origin;
}

export function confirmsMcpDiscovery(rows: McpServerSetting[], review: McpDiscoveryReview): boolean {
  const matches = rows.filter((row) => row.name === review.name);
  if (matches.length !== 1 || matches[0].skills_revision === review.revision) return false;
  const server = matches[0];
  if (!review.enabled) return server.skills === undefined || server.skills === false;
  const current = mcpDiscoveryReview(server);
  return server.enabled && !!current && !current.enabled && current.origin === review.origin;
}

/** Limits mirrored from the Rust host validation (`settings.rs`). */
export const MCP_NAME_MAX_CHARS = 64;
export const MCP_ARGS_MAX = 64;
export const MCP_ENTRIES_MAX = 64;
export const MCP_KEY_MAX_CHARS = 128;
export const MCP_VALUE_MAX_CHARS = 16_384;
export const MCP_URL_MAX_CHARS = 2048;
export const MCP_COMMAND_MAX_CHARS = 1024;
export const MCP_ARG_MAX_CHARS = 2048;
/** T67 OAuth field limits mirrored from the Rust host (`settings.rs`). */
export const MCP_OAUTH_CLIENT_ID_MAX_CHARS = 512;
export const MCP_OAUTH_CLIENT_SECRET_MAX_CHARS = 4096;
export const MCP_OAUTH_SCOPE_MAX_CHARS = 1024;

/** One env/header key-value row in the MCP add/edit form. */
export interface McpFormRow {
  /** Stable React key; not sent to the host. */
  id: string;
  key: string;
  value: string;
  /**
   * True for a key already stored on the server: the key text is locked and a
   * blank value means "keep the stored secret". Values are never prefilled.
   */
  configured: boolean;
}

/** Mutable state of the MCP add/edit modal (never contains a stored secret). */
export interface McpServerFormState {
  name: string;
  transport: McpTransport;
  protocol: McpProtocol | undefined;
  command: string;
  cwd: string;
  originalCwd: string;
  shareCwd: boolean;
  originalShareCwd: boolean;
  /** One argument per line. */
  argsText: string;
  url: string;
  envRows: McpFormRow[];
  headerRows: McpFormRow[];
  enabled: boolean;
  /** Stored keys the user removed; sent so the host deletes them. */
  removedEnvKeys: string[];
  removedHeaderKeys: string[];
  /** Config key being edited, or null when adding. */
  originalName: string | null;
  /** T67: OAuth sign-in enabled for this HTTP server (false = `oauth = false`). */
  oauthEnabled: boolean;
  /** T67: true when the config already has an `oauth` key (`true`, `false` or table). */
  oauthConfigured: boolean;
  /** T67: pre-registered client id (not a secret; empty = dynamic registration). */
  oauthClientId: string;
  /** T67: write-only client secret; always empty when loaded (blank = keep stored). */
  oauthClientSecret: string;
  /** T67: requested OAuth scope (empty = none). */
  oauthScope: string;
}

/** Field-level inline validation messages (null = valid). */
export interface McpFormErrors {
  name: string | null;
  command: string | null;
  cwd?: string;
  url: string | null;
  args: string | null;
  env: string | null;
  headers: string | null;
  oauthClientId: string | null;
  oauthClientSecret: string | null;
  oauthScope: string | null;
}

const ENV_KEY_PATTERN = /^[A-Za-z_][A-Za-z0-9_]*$/;
// RFC 9110 token characters accepted for header names.
const HEADER_KEY_PATTERN = /^[A-Za-z0-9!#$%&'*+\-.^_`|~]+$/;
const CONTROL_CHARS = /[\u0000-\u001f\u007f]/;

/** Split the one-argument-per-line textarea into trimmed, non-empty args. */
export function splitMcpArgs(argsText: string): string[] {
  return argsText
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

function emptyRow(id: string): McpFormRow {
  return { id, key: '', value: '', configured: false };
}

/**
 * Build the add/edit form state from a listed server (or a clean add form).
 * Existing env/header keys become locked rows with an empty value so the user
 * can leave the secret untouched; stored values never reach this function.
 */
export function mcpFormFromServer(server?: McpServerSetting | null): McpServerFormState {
  if (!server) {
    return {
      name: '',
      transport: 'stdio',
      protocol: 'auto',
      command: '',
      argsText: '',
      cwd: '',
      originalCwd: '',
      shareCwd: false,
      originalShareCwd: false,
      url: '',
      envRows: [],
      headerRows: [],
      enabled: true,
      removedEnvKeys: [],
      removedHeaderKeys: [],
      originalName: null,
      oauthEnabled: true,
      oauthConfigured: false,
      oauthClientId: '',
      oauthClientSecret: '',
      oauthScope: '',
    };
  }
  return {
    name: server.name,
    transport: server.transport,
    protocol: server.protocol,
    command: server.command,
    cwd: server.cwd ?? '',
    originalCwd: server.cwd ?? '',
    shareCwd: server.share_cwd === true,
    originalShareCwd: server.share_cwd === true,
    argsText: server.args.join('\n'),
    url: server.url,
    envRows: server.env_keys.map((key, index) => ({
      id: `env-configured-${index}-${key}`,
      key,
      value: '',
      configured: true,
    })),
    headerRows: server.header_keys.map((key, index) => ({
      id: `header-configured-${index}-${key}`,
      key,
      value: '',
      configured: true,
    })),
    enabled: server.enabled,
    removedEnvKeys: [],
    removedHeaderKeys: [],
    originalName: server.name,
    // T67: OAuth settings are prefilled except the write-only client secret.
    oauthEnabled: server.oauth?.enabled ?? true,
    oauthConfigured: server.oauth?.configured ?? false,
    oauthClientId: server.oauth?.client_id ?? '',
    oauthClientSecret: '',
    oauthScope: server.oauth?.scope ?? '',
  };
}

/** Append a blank editable row to the env or header list. */
export function mcpAddRow(
  form: McpServerFormState,
  field: 'env' | 'header',
  id: string,
): McpServerFormState {
  return field === 'env'
    ? { ...form, envRows: [...form.envRows, emptyRow(id)] }
    : { ...form, headerRows: [...form.headerRows, emptyRow(id)] };
}

/**
 * Remove one row. Removing a stored (configured) key also records it in
 * `removedEnvKeys` / `removedHeaderKeys` so the host deletes the secret.
 */
export function mcpRemoveRow(
  form: McpServerFormState,
  field: 'env' | 'header',
  id: string,
): McpServerFormState {
  if (field === 'env') {
    const row = form.envRows.find((candidate) => candidate.id === id);
    if (!row) return form;
    const envRows = form.envRows.filter((candidate) => candidate.id !== id);
    return row.configured
      ? { ...form, envRows, removedEnvKeys: [...new Set([...form.removedEnvKeys, row.key])] }
      : { ...form, envRows };
  }
  const row = form.headerRows.find((candidate) => candidate.id === id);
  if (!row) return form;
  const headerRows = form.headerRows.filter((candidate) => candidate.id !== id);
  return row.configured
    ? {
        ...form,
        headerRows,
        removedHeaderKeys: [...new Set([...form.removedHeaderKeys, row.key])],
      }
    : { ...form, headerRows };
}

/** Update one row's key or value in place (by id). */
export function mcpUpdateRow(
  form: McpServerFormState,
  field: 'env' | 'header',
  id: string,
  patch: Partial<Pick<McpFormRow, 'key' | 'value'>>,
): McpServerFormState {
  const update = (rows: McpFormRow[]) =>
    rows.map((row) => (row.id === id ? { ...row, ...patch } : row));
  return field === 'env'
    ? { ...form, envRows: update(form.envRows) }
    : { ...form, headerRows: update(form.headerRows) };
}

function validateKeyValueRows(
  rows: readonly McpFormRow[],
  field: 'env' | 'header',
): string | null {
  const kind = field === 'env' ? 'environment variable' : 'header';
  if (rows.length > MCP_ENTRIES_MAX) {
    return `Add at most ${MCP_ENTRIES_MAX} ${kind}s per server.`;
  }
  const seen = new Set<string>();
  for (const row of rows) {
    const key = row.key.trim();
    const blankValue = row.value.trim().length === 0;
    if (key.length === 0) {
      if (blankValue) continue;
      return `Enter a name for each ${kind}, or remove the row.`;
    }
    if (key.length > MCP_KEY_MAX_CHARS) {
      return `The ${kind} name must be ${MCP_KEY_MAX_CHARS} characters or fewer.`;
    }
    if (field === 'env' && !ENV_KEY_PATTERN.test(key)) {
      return `Invalid environment variable name \`${key}\`: use letters, numbers and \`_\`, starting with a letter or \`_\`.`;
    }
    if (field === 'header' && !HEADER_KEY_PATTERN.test(key)) {
      return `Invalid header name \`${key}\`: use letters, numbers and \`-\` (for example \`Authorization\`).`;
    }
    if (seen.has(key)) {
      return `Duplicate ${kind} \`${key}\`; list each key once.`;
    }
    seen.add(key);
    if (blankValue) {
      if (row.configured) continue;
      return `Enter a value for ${kind} \`${key}\`, or remove the row.`;
    }
    if (row.value.length > MCP_VALUE_MAX_CHARS) {
      return `The value for ${kind} \`${key}\` must be ${MCP_VALUE_MAX_CHARS} characters or fewer.`;
    }
    if (CONTROL_CHARS.test(row.value)) {
      return `The value for ${kind} \`${key}\` cannot contain control characters or line breaks.`;
    }
  }
  return null;
}

function mcpUrlError(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.length === 0) {
    return 'Enter the server URL, for example `http://localhost:3000/mcp` or `https://mcp.example.com/mcp`.';
  }
  if (trimmed.length > MCP_URL_MAX_CHARS) {
    return `The server URL must be ${MCP_URL_MAX_CHARS} characters or fewer.`;
  }
  if (/[\s\u0000-\u001f\u007f]/.test(trimmed)) {
    return 'The server URL cannot contain spaces or control characters.';
  }
  const rest = trimmed.startsWith('https://')
    ? trimmed.slice('https://'.length)
    : trimmed.startsWith('http://')
      ? trimmed.slice('http://'.length)
      : null;
  if (rest === null) {
    return 'The server URL must start with `http://` or `https://`.';
  }
  if (trimmed.split('://').length !== 2) {
    return 'Enter a valid server URL such as `https://mcp.example.com/mcp`.';
  }
  const authority = rest.split(/[/?#]/)[0] ?? '';
  const at = authority.lastIndexOf('@');
  const host = at >= 0 ? authority.slice(at + 1) : authority;
  const hostOnly = host.split(':')[0] ?? '';
  if (
    hostOnly.length === 0 ||
    (!hostOnly.includes('.') && hostOnly !== 'localhost' && !hostOnly.startsWith('['))
  ) {
    return 'Enter a full server URL with a host, for example `http://localhost:3000/mcp` or `https://mcp.example.com/mcp`.';
  }
  return null;
}

function mcpNameError(form: McpServerFormState, existing: readonly McpServerSetting[]): string | null {
  const name = form.name.trim();
  if (name.length === 0) {
    return 'Enter a server name, for example `linear` or `local-tools`.';
  }
  if (name.length > MCP_NAME_MAX_CHARS) {
    return `Server names must be ${MCP_NAME_MAX_CHARS} characters or fewer.`;
  }
  if (!/^[a-z0-9][a-z0-9_-]*$/.test(name)) {
    return 'Use lowercase letters, numbers, `-` or `_` for the server name (start with a letter or number).';
  }
  const exists = existing.some((server) => server.name === name);
  if (form.originalName === null) {
    if (exists) {
      return `An MCP server named \`${name}\` already exists. Edit it instead, or choose a different name.`;
    }
  } else if (name !== form.originalName && exists) {
    return `An MCP server named \`${name}\` already exists. Choose a different name.`;
  }
  return null;
}

/**
 * Validate the add/edit form before sending it to the host. Messages mirror the
 * Rust validation in `settings.rs` so inline errors match host refusals.
 */
export function validateMcpServerForm(
  form: McpServerFormState,
  existing: readonly McpServerSetting[],
): McpFormErrors {
  const errors: McpFormErrors = {
    name: mcpNameError(form, existing),
    command: null,
    url: null,
    args: null,
    env: null,
    headers: null,
    oauthClientId: null,
    oauthClientSecret: null,
    oauthScope: null,
  };
  if (form.transport === 'stdio') {
    const command = form.command.trim();
    if (command.length === 0) {
      errors.command = 'Enter the command to run for this stdio server.';
    } else if (command.length > MCP_COMMAND_MAX_CHARS) {
      errors.command = `The command must be ${MCP_COMMAND_MAX_CHARS} characters or fewer.`;
    } else if (CONTROL_CHARS.test(command)) {
      errors.command = 'The command cannot contain control characters.';
    }
    if (form.cwd.length > 2048 || CONTROL_CHARS.test(form.cwd) || form.cwd !== form.cwd.trim()) {
      errors.cwd = 'Use at most 2048 characters, without control characters or outer spaces.';
    } else if (form.shareCwd && !/^(?:\/(?!\/)|[A-Za-z]:[\\/])/.test(form.cwd)) {
      errors.cwd = 'Choose an absolute local folder to share.';
    }
    const args = splitMcpArgs(form.argsText);
    if (args.length > MCP_ARGS_MAX) {
      errors.args = `Add at most ${MCP_ARGS_MAX} arguments per server.`;
    } else if (args.some((arg) => arg.length > MCP_ARG_MAX_CHARS)) {
      errors.args = `Each argument must be ${MCP_ARG_MAX_CHARS} characters or fewer.`;
    } else if (args.some((arg) => CONTROL_CHARS.test(arg))) {
      errors.args = 'Arguments cannot contain control characters.';
    }
    errors.env = validateKeyValueRows(form.envRows, 'env');
  } else {
    errors.url = mcpUrlError(form.url);
    errors.headers = validateKeyValueRows(form.headerRows, 'header');
    if (form.oauthEnabled) {
      const clientId = form.oauthClientId.trim();
      if (clientId.length > MCP_OAUTH_CLIENT_ID_MAX_CHARS) {
        errors.oauthClientId = `Client ID must be ${MCP_OAUTH_CLIENT_ID_MAX_CHARS} characters or fewer.`;
      } else if (CONTROL_CHARS.test(clientId)) {
        errors.oauthClientId = 'Client ID cannot contain control characters.';
      }
      if (form.oauthClientSecret.length > MCP_OAUTH_CLIENT_SECRET_MAX_CHARS) {
        errors.oauthClientSecret = `Client secret must be ${MCP_OAUTH_CLIENT_SECRET_MAX_CHARS} characters or fewer.`;
      } else if (CONTROL_CHARS.test(form.oauthClientSecret)) {
        errors.oauthClientSecret = 'Client secret cannot contain control characters or line breaks.';
      }
      const scope = form.oauthScope.trim();
      if (scope.length > MCP_OAUTH_SCOPE_MAX_CHARS) {
        errors.oauthScope = `Scope must be ${MCP_OAUTH_SCOPE_MAX_CHARS} characters or fewer.`;
      } else if (CONTROL_CHARS.test(scope)) {
        errors.oauthScope = 'Scope cannot contain control characters.';
      }
    }
  }
  return errors;
}

/** True when any field carried an inline validation message. */
export function mcpFormHasErrors(errors: McpFormErrors): boolean {
  return Object.values(errors).some((message) => message !== null);
}

function rowsToInput(rows: readonly McpFormRow[]): McpKeyValueInput[] {
  return rows
    .filter((row) => row.key.trim().length > 0 || row.value.trim().length > 0)
    .map((row) => ({ key: row.key.trim(), value: row.value }));
}

/**
 * Map validated form state to the `upsert_mcp_server` payload. Only the active
 * transport's fields are sent; stored keys left blank are sent with an empty
 * value so the host keeps the secret; explicit removals are sent as key lists.
 */
export function mcpServerInputFromForm(form: McpServerFormState): McpServerInput {
  const stdio = form.transport === 'stdio';
  const oauth: McpOAuthInput | undefined = stdio
    ? undefined
    : form.oauthEnabled
      ? {
          // `auto` keeps an existing `oauth = true` (or turns OAuth on with
          // dynamic registration) when every table field stays empty; the
          // write-only secret is blank unless the user typed a replacement.
          auto: form.oauthConfigured,
          clientId: form.oauthClientId.trim(),
          clientSecret: form.oauthClientSecret,
          scope: form.oauthScope.trim(),
        }
      : { disabled: true };
  return {
    name: form.name.trim(),
    originalName: form.originalName,
    transport: form.transport,
    ...(form.protocol === undefined ? {} : { protocol: form.protocol }),
    command: stdio ? form.command.trim() : '',
    ...(stdio && (form.cwd || form.originalCwd) ? { cwd: form.cwd } : {}),
    ...(stdio && (form.shareCwd || form.originalShareCwd) ? { shareCwd: form.shareCwd } : {}),
    args: stdio ? splitMcpArgs(form.argsText) : [],
    url: stdio ? '' : form.url.trim(),
    env: stdio ? rowsToInput(form.envRows) : [],
    headers: stdio ? [] : rowsToInput(form.headerRows),
    removeEnvKeys: stdio ? [...form.removedEnvKeys] : [],
    removeHeaderKeys: stdio ? [] : [...form.removedHeaderKeys],
    enabled: form.enabled,
    ...(oauth === undefined ? {} : { oauth }),
  };
}

/**
 * T67: whether the Sign in action is available for a server row. HTTP, enabled
 * and OAuth not explicitly disabled (`oauth = false`).
 */
export function mcpOAuthSignInAvailable(
  server: Pick<McpServerSetting, 'transport' | 'enabled' | 'oauth'>,
): boolean {
  return server.transport === 'http' && server.enabled && server.oauth?.enabled !== false;
}

/** T67: short auth state label for the MCP server row (null = no auth line). */
export function mcpAuthLabel(state: McpAuthState): string | null {
  switch (state) {
    case 'needs_auth':
      return 'Sign-in required';
    case 'pending':
      return 'Signing in…';
    case 'authorized':
      return 'Authorized';
    case 'error':
      return 'Sign-in failed';
    case 'none':
    default:
      return null;
  }
}

// ---------------------------------------------------------------------------
// OpenCode MCP import helpers (T29)
// ---------------------------------------------------------------------------

/** Human kind label for one review row. */
export function mcpImportKindLabel(kind: McpImportServerPreview['kind']): string {
  return kind === 'remote' ? 'Remote' : 'Local';
}

/**
 * Count label for the secret-free config summary of one review row: `N env`
 * for local servers, `N header(s)` for remote servers, or `null` when no
 * env/header keys are configured. Only key counts ever reach the frontend.
 */
export function mcpImportKeyCountLabel(server: McpImportServerPreview): string | null {
  if (server.kind === 'local') {
    const count = server.env_keys.length;
    return count > 0 ? `${count} env` : null;
  }
  const count = server.header_keys.length;
  return count > 0 ? `${count} ${count === 1 ? 'header' : 'headers'}` : null;
}

/** Names selected by default in the review: every importable server. */
export function mcpImportInitialSelection(preview: McpImportPreview): string[] {
  return preview.servers.filter((server) => server.importable).map((server) => server.name);
}

/** Toggle one importable server in the selection; non-importable names are ignored. */
export function mcpImportToggleSelection(
  selected: readonly string[],
  name: string,
  preview: McpImportPreview,
): string[] {
  const server = preview.servers.find((entry) => entry.name === name);
  if (!server || !server.importable) return [...selected];
  return selected.includes(name)
    ? selected.filter((entry) => entry !== name)
    : [...selected, name];
}

/** Selected names in preview order (never includes non-importable or unknown names). */
export function mcpImportOrderedSelection(
  selected: readonly string[],
  preview: McpImportPreview,
): string[] {
  const chosen = new Set(selected);
  return preview.servers
    .filter((server) => server.importable && chosen.has(server.name))
    .map((server) => server.name);
}

/** Confirm-button label: `Import N servers` / `Import 1 server` / `Import`. */
export function mcpImportConfirmLabel(count: number): string {
  if (count <= 0) return 'Import';
  return `Import ${count} ${count === 1 ? 'server' : 'servers'}`;
}

/** Review count summary: `3 servers found` / `1 of 2 servers can be imported`. */
export function mcpImportCountLabel(preview: McpImportPreview): string {
  const total = preview.servers.length;
  const importable = preview.servers.filter((server) => server.importable).length;
  if (total === 0) return 'No servers';
  if (importable === 0) return `0 of ${total} ${total === 1 ? 'server' : 'servers'} can be imported`;
  if (importable === total) return `${total} ${total === 1 ? 'server' : 'servers'} found`;
  return `${importable} of ${total} servers can be imported`;
}

/** How many currently selected servers would replace an existing global server. */
export function mcpImportReplacementCount(
  selected: readonly string[],
  preview: McpImportPreview,
): number {
  const chosen = new Set(selected);
  return preview.servers.filter(
    (server) => server.importable && chosen.has(server.name) && server.replaces_existing,
  ).length;
}
