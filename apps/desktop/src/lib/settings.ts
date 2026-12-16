// Pure presentation data for Settings (T6.3 + T9 parity): nav order, the eight
// permission actions with labels/descriptions, Allow/Ask/Deny metadata, the
// read-only keyboard-shortcuts reference, and helpers that group models by
// provider / split providers into connected vs available for the Models and
// Providers pages. Only real features are listed; no fake pages or shortcuts.

import type {
  McpImportPreview,
  McpImportServerPreview,
  McpKeyValueInput,
  McpServerInput,
  McpServerSetting,
  McpTransport,
  ModelDto,
  PermissionEffect,
  PermissionSetting,
  SetupProvider,
} from '../contract';
import { modelDisplayName } from './format';
import { modelDisplayLabel, providerLabel } from './view';

export type SettingsTabId =
  | 'preferences'
  | 'appearance'
  | 'notifications'
  | 'shortcuts'
  | 'providers'
  | 'models'
  | 'projects'
  | 'worktrees'
  | 'about'
  | 'server'
  | 'permissions'
  | 'mcp';

export interface SettingsTab {
  id: SettingsTabId;
  label: string;
}

/**
 * Settings nav in OpenCode's order (T9 + T10): Preferences, Appearance,
 * Notifications, Shortcuts, Providers, Models, Projects, About, then our
 * advanced Permissions and MCP servers pages (T6.3); T37 adds the real
 * Worktrees page after Projects. Unimplemented OpenCode categories
 * (Extensions, Pairing, Browser, Experimental) are omitted rather than faked;
 * Notifications only exposes real toggles for this app's events (no
 * Questions, no named sound packs).
 */
export const SETTINGS_TABS: readonly SettingsTab[] = [
  { id: 'preferences', label: 'Preferences' },
  { id: 'appearance', label: 'Appearance' },
  { id: 'notifications', label: 'Notifications' },
  { id: 'shortcuts', label: 'Shortcuts' },
  { id: 'providers', label: 'Providers' },
  { id: 'models', label: 'Models' },
  { id: 'projects', label: 'Projects' },
  { id: 'worktrees', label: 'Worktrees' },
  { id: 'about', label: 'About' },
  { id: 'server', label: 'Server' },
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
  // T16: OpenCode's free gateway works without a key (public fallback); real
  // env/stored keys are still reported when present.
  if (provider.id === 'opencode' && !provider.key_required) {
    if (provider.key_source === 'environment') {
      return `Key from ${provider.env_var} (environment)`;
    }
    if (provider.key_source === 'stored') {
      return 'Key saved on this device';
    }
    return 'No key needed — free models via OpenCode public gateway';
  }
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
    description: 'Spawn read-only Explore subagents for research.',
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
  if (modelId === null) return 'Automatic';
  const model = models.find((entry) => entry.id === modelId);
  if (!model) return modelDisplayName(modelId);
  return `${providerLabel(model.provider)} / ${modelDisplayName(modelId)}`;
}

/** Friendly label for the configured title-generation model (`null` = Automatic). */
export function titleModelLabel(models: readonly ModelDto[], modelId: string | null): string {
  return modelChoiceLabel(models, modelId);
}

/** Friendly label for the configured subagent (Explore) model (`null` = Automatic). */
export function subagentModelLabel(models: readonly ModelDto[], modelId: string | null): string {
  return modelChoiceLabel(models, modelId);
}

/** Largest accepted subagent model id length; mirrors the Rust host. */
export const SUBAGENT_MODEL_MAX_CHARS = 200;

/**
 * Client-side validation for a subagent model id: trimmed, non-empty, bounded
 * and free of control characters. The host additionally resolves the id
 * against the live catalog and surfaces its error inline.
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

/** Limits mirrored from the Rust host validation (`settings.rs`). */
export const MCP_NAME_MAX_CHARS = 64;
export const MCP_ARGS_MAX = 64;
export const MCP_ENTRIES_MAX = 64;
export const MCP_KEY_MAX_CHARS = 128;
export const MCP_VALUE_MAX_CHARS = 16_384;
export const MCP_URL_MAX_CHARS = 2048;
export const MCP_COMMAND_MAX_CHARS = 1024;
export const MCP_ARG_MAX_CHARS = 2048;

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
  command: string;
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
}

/** Field-level inline validation messages (null = valid). */
export interface McpFormErrors {
  name: string | null;
  command: string | null;
  url: string | null;
  args: string | null;
  env: string | null;
  headers: string | null;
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
      command: '',
      argsText: '',
      url: '',
      envRows: [],
      headerRows: [],
      enabled: true,
      removedEnvKeys: [],
      removedHeaderKeys: [],
      originalName: null,
    };
  }
  return {
    name: server.name,
    transport: server.transport,
    command: server.command,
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
  return {
    name: form.name.trim(),
    originalName: form.originalName,
    transport: form.transport,
    command: stdio ? form.command.trim() : '',
    args: stdio ? splitMcpArgs(form.argsText) : [],
    url: stdio ? '' : form.url.trim(),
    env: stdio ? rowsToInput(form.envRows) : [],
    headers: stdio ? [] : rowsToInput(form.headerRows),
    removeEnvKeys: stdio ? [...form.removedEnvKeys] : [],
    removeHeaderKeys: stdio ? [] : [...form.removedHeaderKeys],
    enabled: form.enabled,
  };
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

export interface ShortcutRow {
  /** One or more alternative chords, rendered as keycaps (for example `⌘K`, `⇧⌘P`). */
  keys: string[];
  description: string;
}

export interface ShortcutGroup {
  id: 'general' | 'tabs' | 'sessions' | 'composer' | 'models' | 'terminal';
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
          keys: [chord('⌘F', 'Ctrl+F')],
          description: 'Find in the current session transcript (⌘F again selects the query)',
        },
        {
          keys: [chord('⌘G', 'Ctrl+G'), chord('⇧⌘G', 'Ctrl+Shift+G')],
          description: 'Find next / previous match while the find bar is open (Enter / Shift+Enter also work)',
        },
        {
          keys: [chord('⌘P', 'Ctrl+P')],
          description: 'Quick Open a workspace file in the read-only viewer',
        },
        {
          keys: [chord('⌘\\', 'Ctrl+\\')],
          description: 'Toggle the workspace Files tree',
        },
        {
          keys: [chord('⌥⌘B', 'Ctrl+Shift+R')],
          description: 'Review changes in the current session (⌥⌘B; ⇧⌘R also works on macOS)',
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
          description: 'Esc closes find, Quick Open, the file viewer, the Files tree, the palette or a menu first; Ctrl+G (outside find) or Esc stops a running turn',
        },
      ],
    },
    {
      id: 'tabs',
      title: 'Tabs',
      rows: [
        {
          keys: [chord('⌘T', 'Ctrl+T'), chord('⌘N', 'Ctrl+N')],
          description: 'New tab / session',
        },
        {
          keys: [chord('⌘W', 'Ctrl+W')],
          description: 'Close active tab',
        },
        {
          keys: [chord('⇧⌘T', 'Ctrl+Shift+T')],
          description: 'Reopen closed tab',
        },
        {
          keys: [chord('⌘1…⌘9', 'Ctrl+1…9')],
          description: 'Switch to tab 1–9',
        },
        {
          keys: ['Ctrl+Tab', 'Ctrl+Shift+Tab'],
          description: 'Next / previous tab',
        },
        {
          keys: [chord('⇧⌘B', 'Ctrl+Shift+B')],
          description: 'Toggle sidebar (Side tabs)',
        },
      ],
    },
    {
      id: 'sessions',
      title: 'Sessions',
      rows: [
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
    {
      id: 'terminal',
      title: 'Terminal',
      rows: [
        {
          keys: [chord('⌘J', 'Ctrl+J')],
          description: 'Show or hide the integrated terminal',
        },
        {
          keys: [chord('⌘C', 'Ctrl+Shift+C')],
          description: 'Copy selected terminal text (⌘C on macOS; Ctrl+C always interrupts)',
        },
        {
          keys: [chord('⌘V', 'Ctrl+Shift+V')],
          description: 'Paste into the terminal',
        },
      ],
      note: 'While the terminal has focus it owns the keyboard: Ctrl+C, Ctrl+D, Ctrl+R, Esc, arrows and letters go to the shell, and only ⌘J / Ctrl+J stays available. Right-click the terminal for Copy, Paste, Select all and Clear.',
    },
  ];
}
