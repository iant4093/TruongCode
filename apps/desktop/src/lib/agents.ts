// T65 — pure helpers for custom primary agents: composer picker labels, the
// `⌘.` / `⇧⌘.` cycle order and option badges. No React/DOM/Tauri here.

import type {
  AgentPermissionRule,
  AgentOption,
  CustomAgentInput,
  CustomAgentRow,
  CustomAgentScope,
  CustomAgentToolsMode,
  ModelDto,
  PermissionAction,
  PermissionEffect,
} from '../contract';
import { commandModelRows, commandModelSelection } from './commands';
import { permissionActionLabel } from './permission';
import { modelName } from './modelLabel';
import { providerLabel } from './view';

/** Built-in default agentic primary: always present, implicit in `agents`. */
export const BUILD_AGENT_ID = 'build';
/** Display label for the built-in Build agent. */
export const BUILD_AGENT_LABEL = 'Build';
export const UNAVAILABLE_AGENT = 'Agent unavailable. Choose Build or another available agent before sending.';

function offered(row: AgentOption) {
  return typeof row.name === 'string' && !!row.name && row.name.trim() === row.name &&
    row.name !== BUILD_AGENT_ID && (row.mode === 'primary' || row.mode === 'all');
}

/** Only a unique, explicitly offered primary can be named or selected.
 * A saved route is still its real identity when its label is withheld. */
export function agentAvailable(id: string, agents: readonly AgentOption[]) {
  if (id === BUILD_AGENT_ID) return true;
  const matching = agents.filter(row => row.name === id);
  return matching.length === 1 && offered(matching[0]);
}

export function offeredAgents(agents: readonly AgentOption[]) {
  const seen = new Set<string>();
  const ambiguous = new Set<string>();
  for (const row of agents) {
    if (seen.has(row.name)) ambiguous.add(row.name);
    seen.add(row.name);
  }
  return agents.filter(row => offered(row) && !ambiguous.has(row.name));
}

/** A stored ID requires a current inventory before display. */
export function agentDisplayName(agentId: string, agents?: readonly AgentOption[]): string {
  if (agents && !agentAvailable(agentId, agents)) return 'Unavailable';
  return agentId === BUILD_AGENT_ID ? BUILD_AGENT_LABEL : agentId;
}

/** Cycle/picker order: Build first, then custom primary agents in host order. */
export function agentPickerIds(agents: readonly AgentOption[]): string[] {
  return [BUILD_AGENT_ID, ...agents.map((agent) => agent.name)];
}

/**
 * Next agent id in the cycle (wrap both ways). Returns `null` when there are no
 * custom primary agents — the caller treats that as a clean no-op (no toast),
 * matching OpenCode where `⌘.` does nothing without custom agents.
 */
export function nextAgentId(
  current: string,
  agents: readonly AgentOption[],
  reverse = false,
): string | null {
  if (agents.length === 0) return null;
  const order = agentPickerIds(agents);
  const index = order.indexOf(current);
  const from = index < 0 ? 0 : index;
  const delta = reverse ? -1 : 1;
  return order[(from + delta + order.length) % order.length] ?? null;
}

type AgentModels = readonly ModelDto[] | ReadonlyMap<string, readonly ModelDto[]>;

/** Index the catalog once for long agent lists, retaining ambiguous IDs. */
export function agentModelIndex(models: readonly ModelDto[]) {
  const rows = new Map<string, ModelDto[]>();
  for (const model of models) {
    const group = rows.get(model.id);
    if (group) group.push(model);
    else rows.set(model.id, [model]);
  }
  return rows;
}

// Keep an unsupported effort editable without claiming the model is missing.
export function agentModelChoice(value: string, models: AgentModels) {
  const rows = value ? commandModelRows(value, models) : [];
  const selection = commandModelSelection(value, rows);
  const hash = value.indexOf('#');
  const base = !selection && hash > 0 && rows.length === 1
    ? commandModelSelection(value.slice(0, hash), rows) : null;
  return { selection: selection ?? base, unsupported: !!base, ambiguous: rows.length > 1 };
}

export function agentModelLabel(models: AgentModels, value: string, style: 'brief' | 'route' | 'compact' = 'brief') {
  const { selection, unsupported, ambiguous } = agentModelChoice(value, models);
  if (ambiguous) return value + ' · Duplicate model ID, unavailable to run';
  if (unsupported) return value + ' · Unsupported effort';
  if (!selection) return null;
  const { model, variant } = selection;
  const name = modelName(model, style === 'brief' ? 'brief' : 'route');
  const label = style === 'compact' ? name : providerLabel(model.provider) + ' / ' + name;
  return variant ? label + ' · ' + (variant.id === 'default' ? 'Provider default' : variant.label) : label;
}

/** Automatic follows the chat. Preserve readable labels for retired IDs. */
export function agentModelBadge(
  agent: Pick<AgentOption, 'model'>,
  models: AgentModels,
  style: 'brief' | 'route' | 'compact' = 'brief',
): string {
  return agent.model === null ? 'Automatic' : agentModelLabel(models, agent.model, style) ?? modelName(agent.model);
}

// ---------------------------------------------------------------------------
// T82 — custom agents manager helpers: form state, validation mirroring the
// Rust host, tool-list parsing and list/preview helpers for Settings → Agents.
// ---------------------------------------------------------------------------


/** Largest accepted agent name length (characters), mirroring the host. */
export const AGENT_NAME_MAX_CHARS = 32;
/** Largest accepted one-line description (characters). */
export const AGENT_DESCRIPTION_MAX_CHARS = 240;
/** Largest accepted agent file/prompt size (bytes). */
export const AGENT_BODY_MAX_BYTES = 32 * 1024;
/** Largest accepted model id (characters). */
export const AGENT_MODEL_MAX_CHARS = 128;
export const AGENT_TEMPERATURE_MIN = 0;
export const AGENT_TEMPERATURE_MAX = 2;
export const AGENT_STEPS_MIN = 1;
export const AGENT_STEPS_MAX = 100;
/** Largest number of tool names in one managed policy. */
export const AGENT_TOOLS_MAX_COUNT = 64;
/** Largest accepted tool name (characters). */
export const AGENT_TOOL_NAME_MAX_CHARS = 64;
/** Built-in agent names a custom definition may not replace (manager). */
export const RESERVED_AGENT_NAMES: readonly string[] = ['build', 'plan', 'explore', 'general'];

export type CustomAgentModeValue = 'primary' | 'subagent' | 'all';

/** T85: canonical custom-agent permission action keys, in editor order. */
export const AGENT_PERMISSION_ACTIONS: readonly PermissionAction[] = [
  'read',
  'edit',
  'glob',
  'grep',
  'shell',
  'webfetch',
  'subagent',
  'mcp',
  'browser',
];
/** Largest accepted permission pattern length (characters), mirroring the host. */
export const AGENT_PERMISSION_PATTERN_MAX_CHARS = 256;
/** Largest number of rules one agent permission map may expand to. */
export const AGENT_PERMISSION_MAX_RULES = 128;

/** T85: per-action policy in the editor: inherit the base engine or set an effect. */
export type AgentPermissionPolicy = 'inherit' | PermissionEffect;

/** T85: one editable pattern-map row for an action (`git *` → allow). */
export interface AgentPermissionPatternRow {
  action: PermissionAction;
  pattern: string;
  effect: PermissionEffect;
}

/** T85: hint shown for project-scoped agents (narrowing only). */
export const PROJECT_AGENT_PERMISSION_HINT =
  'Project agents can only add Ask or Deny rules; Allow is available in global agents.';

/** T85: visible policy choices for one action's select. */
export const AGENT_PERMISSION_POLICY_OPTIONS: readonly {
  value: AgentPermissionPolicy;
  label: string;
}[] = [
  { value: 'inherit', label: 'Inherit' },
  { value: 'allow', label: 'Allow' },
  { value: 'ask', label: 'Ask' },
  { value: 'deny', label: 'Deny' },
];

/** Editable state of the New/Edit agent dialog. */
export interface CustomAgentFormState {
  name: string;
  description: string;
  mode: CustomAgentModeValue;
  /** Empty = Automatic (follow the chat model). */
  model: string;
  toolsMode: CustomAgentToolsMode;
  /** Comma/space-separated tool names for `allow`/`except`. */
  toolsText: string;
  /** Raw input; empty = unset. */
  temperature: string;
  /** Raw input; empty = unset. */
  steps: string;
  /** T85: action-level policy selects (canonical action → inherit/allow/ask/deny). */
  permissionPolicies: Record<PermissionAction, AgentPermissionPolicy>;
  /** T85: pattern-map rows (`action`, glob `pattern`, `effect`). */
  permissionPatterns: AgentPermissionPatternRow[];
  prompt: string;
  hidden: boolean;
  scope: CustomAgentScope;
}

/** Inline validation errors keyed by field; `{}` means the form can be saved. */
export interface CustomAgentFormErrors {
  name?: string;
  description?: string;
  model?: string;
  tools?: string;
  temperature?: string;
  steps?: string;
  permissions?: string;
  prompt?: string;
}

/** T85: every action defaults to Inherit. */
export function emptyAgentPermissionPolicies(): Record<PermissionAction, AgentPermissionPolicy> {
  const policies = {} as Record<PermissionAction, AgentPermissionPolicy>;
  for (const action of AGENT_PERMISSION_ACTIONS) policies[action] = 'inherit';
  return policies;
}

/** Initial form state: Project is the default scope for a new agent. */
export function emptyCustomAgentForm(): CustomAgentFormState {
  return {
    name: '',
    description: '',
    mode: 'all',
    model: '',
    toolsMode: 'inherit',
    toolsText: '',
    temperature: '',
    steps: '',
    permissionPolicies: emptyAgentPermissionPolicies(),
    permissionPatterns: [],
    prompt: '',
    hidden: false,
    scope: 'project',
  };
}

function normalizeToolsMode(value: string): CustomAgentToolsMode {
  return value === 'allow' || value === 'except' ? value : 'inherit';
}

function normalizeMode(value: string): CustomAgentModeValue {
  return value === 'primary' || value === 'subagent' ? value : 'all';
}

/** T85: canonicalize a permission action key (`bash` is an alias for `shell`). */
export function canonicalAgentPermissionAction(raw: string): PermissionAction | null {
  const key = raw.trim().toLowerCase();
  const canonical = key === 'bash' ? 'shell' : key;
  return AGENT_PERMISSION_ACTIONS.find((action) => action === canonical) ?? null;
}

/**
 * T85: split parsed row rules into the editor's per-action policies and pattern
 * rows. A `*` rule becomes the action's policy select; every other pattern
 * (including extra patterns alongside a `*` catch-all) becomes a pattern row.
 */
export function agentPermissionsToForm(rules: readonly AgentPermissionRule[]): {
  policies: Record<PermissionAction, AgentPermissionPolicy>;
  patterns: AgentPermissionPatternRow[];
} {
  const policies = emptyAgentPermissionPolicies();
  const patterns: AgentPermissionPatternRow[] = [];
  for (const rule of rules) {
    const action = canonicalAgentPermissionAction(rule.action);
    if (action === null) continue;
    const effect: PermissionEffect =
      rule.effect === 'allow' || rule.effect === 'ask' || rule.effect === 'deny'
        ? rule.effect
        : 'ask';
    if (rule.pattern === '*') {
      policies[action] = effect;
    } else {
      patterns.push({ action, pattern: rule.pattern, effect });
    }
  }
  return { policies, patterns };
}

/** Prefill the editor from an existing row (or the empty new-agent form). */
export function customAgentFormFromRow(row: CustomAgentRow | null): CustomAgentFormState {
  if (row === null) return emptyCustomAgentForm();
  const permissions = agentPermissionsToForm(row.permissions ?? []);
  return {
    name: row.name,
    description: row.description,
    mode: normalizeMode(row.mode),
    model: row.model ?? '',
    toolsMode: normalizeToolsMode(row.tools_mode),
    toolsText: row.tools_list.join(', '),
    temperature: row.temperature === null ? '' : String(row.temperature),
    steps: row.steps === null ? '' : String(row.steps),
    permissionPolicies: permissions.policies,
    permissionPatterns: permissions.patterns,
    prompt: row.prompt,
    hidden: row.hidden,
    scope: row.scope,
  };
}

/**
 * T85: build the wire rule list from the form (canonical action order).
 * For a project scope `allow` entries are dropped here (and by the host), and
 * blank pattern rows are ignored (validation blocks them before save).
 */
export function agentPermissionsFromForm(
  form: Pick<CustomAgentFormState, 'scope' | 'permissionPolicies' | 'permissionPatterns'>,
): AgentPermissionRule[] {
  const rules: AgentPermissionRule[] = [];
  for (const action of AGENT_PERMISSION_ACTIONS) {
    const policy = form.permissionPolicies[action] ?? 'inherit';
    const rows = form.permissionPatterns.filter((row) => row.action === action);
    if (policy === 'inherit' && rows.length === 0) continue;
    if (policy !== 'inherit') rules.push({ action, pattern: '*', effect: policy });
    for (const row of rows) {
      const pattern = row.pattern.trim();
      if (pattern.length === 0) continue;
      rules.push({ action, pattern, effect: row.effect });
    }
  }
  return form.scope === 'project' ? rules.filter((rule) => rule.effect !== 'allow') : rules;
}

/**
 * T85: switching a new agent's scope to Project removes choices that would
 * widen: `allow` policies reset to Inherit and `allow` pattern rows are
 * dropped. (Scope is locked on edit, and project rows never contain allow.)
 */
export function narrowPermissionsForProject(
  policies: Record<PermissionAction, AgentPermissionPolicy>,
  patterns: readonly AgentPermissionPatternRow[],
): {
  policies: Record<PermissionAction, AgentPermissionPolicy>;
  patterns: AgentPermissionPatternRow[];
} {
  const nextPolicies = { ...policies };
  for (const action of AGENT_PERMISSION_ACTIONS) {
    if (nextPolicies[action] === 'allow') nextPolicies[action] = 'inherit';
  }
  return {
    policies: nextPolicies,
    patterns: patterns.filter((row) => row.effect !== 'allow').map((row) => ({ ...row })),
  };
}

/** Split the comma/space tool input into trimmed, de-duplicated names. */
export function parseAgentToolList(text: string): string[] {
  const names: string[] = [];
  for (const raw of text.split(/[\s,]+/)) {
    const name = raw.trim();
    if (name.length > 0 && !names.includes(name)) names.push(name);
  }
  return names;
}

function optionalTrimmed(raw: string): string | null {
  const trimmed = raw.trim();
  return trimmed.length > 0 ? trimmed : null;
}

/**
 * Trimmed wire input built from a valid form. `temperature`/`steps` blank
 * inputs become `null`; `tools` is empty for `inherit` and the parsed names
 * otherwise.
 */
export function customAgentInputFromForm(form: CustomAgentFormState): CustomAgentInput {
  const temperatureText = form.temperature.trim();
  const stepsText = form.steps.trim();
  // An empty tool list is always Inherit: selecting Allowlist/Exclude but
  // leaving the names blank means "no restriction" (the host rejects an
  // explicit empty allowlist, so normalize here).
  const parsedTools = form.toolsMode === 'inherit' ? [] : parseAgentToolList(form.toolsText);
  return {
    name: form.name.trim(),
    description: form.description.trim(),
    mode: form.mode,
    model: optionalTrimmed(form.model),
    tools_mode: parsedTools.length === 0 ? 'inherit' : form.toolsMode,
    tools: parsedTools,
    temperature: temperatureText.length > 0 ? Number(temperatureText) : null,
    steps: stepsText.length > 0 ? Number.parseInt(stepsText, 10) : null,
    permissions: agentPermissionsFromForm(form),
    prompt: form.prompt.trim(),
    hidden: form.hidden,
    scope: form.scope,
  };
}

/**
 * T85: lightweight glob validation mirroring the host's globset checks for the
 * common invalid shapes (empty/too long/control characters, unbalanced `[]`
 * or `{}` groups). The host remains authoritative for full glob syntax and
 * returns a clean save error for anything this misses.
 */
export function validateAgentPermissionPattern(pattern: string): string | null {
  const trimmed = pattern.trim();
  if (trimmed.length === 0) {
    return 'Enter a pattern for each permission rule (use `*` to match everything).';
  }
  if (trimmed.length > AGENT_PERMISSION_PATTERN_MAX_CHARS) {
    return `Permission patterns can be at most ${AGENT_PERMISSION_PATTERN_MAX_CHARS} characters.`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) {
    return 'Permission patterns cannot contain control characters.';
  }
  if (!balancedGlobGroup(trimmed, '[', ']') || !balancedGlobGroup(trimmed, '{', '}')) {
    return `\`${trimmed}\` is not a valid permission pattern.`;
  }
  return null;
}

function balancedGlobGroup(pattern: string, open: string, close: string): boolean {
  let depth = 0;
  let escaped = false;
  for (const character of pattern) {
    if (escaped) {
      escaped = false;
      continue;
    }
    if (character === '\\') {
      escaped = true;
      continue;
    }
    if (character === open) depth += 1;
    else if (character === close) {
      if (depth === 0) return false;
      depth -= 1;
    }
  }
  return depth === 0;
}

/** T85: validate the editor's permission selects and pattern rows. */
export function validateAgentPermissions(
  form: Pick<CustomAgentFormState, 'scope' | 'permissionPolicies' | 'permissionPatterns'>,
): string | null {
  if (form.scope === 'project') {
    for (const action of AGENT_PERMISSION_ACTIONS) {
      if (form.permissionPolicies[action] === 'allow') return PROJECT_AGENT_PERMISSION_HINT;
    }
    for (const row of form.permissionPatterns) {
      if (row.effect === 'allow') return PROJECT_AGENT_PERMISSION_HINT;
    }
  }
  let total = 0;
  for (const action of AGENT_PERMISSION_ACTIONS) {
    if (form.permissionPolicies[action] !== 'inherit') total += 1;
  }
  for (let index = 0; index < form.permissionPatterns.length; index += 1) {
    const row = form.permissionPatterns[index];
    if (row === undefined) continue;
    const error = validateAgentPermissionPattern(row.pattern);
    if (error !== null) return `Rule ${index + 1}: ${error}`;
    total += 1;
  }
  if (total > AGENT_PERMISSION_MAX_RULES) {
    return `A permission map can contain at most ${AGENT_PERMISSION_MAX_RULES} rules.`;
  }
  return null;
}

function isWindowsReservedDeviceName(name: string): boolean {
  const lower = name.toLowerCase();
  if (lower === 'con' || lower === 'prn' || lower === 'aux' || lower === 'nul') return true;
  return /^(?:com|lpt)[1-9]$/.test(lower);
}

/**
 * Format-only agent name validation (`[a-z0-9][a-z0-9_-]{0,31}`, no Windows
 * device names). Mirrors the host's `validate_agent_name_format`; used by
 * Delete, which may remove a pre-existing hand-written reserved-name file.
 */
export function agentNameFormatError(name: string): string | null {
  if (name.length === 0) return 'Enter an agent name.';
  if (!/^[a-z0-9]/.test(name) || !/^[a-z0-9_-]+$/.test(name)) {
    return `\`${name}\` is not a valid agent name: use lowercase letters, numbers, \`-\` or \`_\`, starting with a letter or number.`;
  }
  if (name.length > AGENT_NAME_MAX_CHARS) {
    return `Agent names can be at most ${AGENT_NAME_MAX_CHARS} characters.`;
  }
  if (isWindowsReservedDeviceName(name)) {
    return `\`${name}\` is a reserved filename on Windows; choose another name.`;
  }
  return null;
}

/** True when `name` is one of the reserved built-in agent names. */
export function isReservedAgentName(name: string): boolean {
  return RESERVED_AGENT_NAMES.includes(name.trim());
}

/** Name validation for saving: format rules plus the reserved built-in names. */
export function validateAgentName(name: string): string | null {
  const trimmed = name.trim();
  if (trimmed.length === 0) return 'Enter an agent name.';
  const format = agentNameFormatError(trimmed);
  if (format !== null) return format;
  if (RESERVED_AGENT_NAMES.includes(trimmed)) {
    return `\`${trimmed}\` is a built-in agent name and cannot be replaced. Choose another name.`;
  }
  return null;
}

/** Required one-line description (≤240 characters, no control characters). */
export function validateAgentDescription(description: string): string | null {
  const trimmed = description.trim();
  if (trimmed.length === 0) return 'Enter a short description for the agent.';
  if (trimmed.length > AGENT_DESCRIPTION_MAX_CHARS) {
    return `Keep the description to ${AGENT_DESCRIPTION_MAX_CHARS} characters or fewer (currently ${trimmed.length}).`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) {
    return 'The description must be a single line without control characters.';
  }
  return null;
}

/** Optional model id: trimmed, ≤128 characters, no spaces/control characters. */
export function validateAgentModel(raw: string, models?: readonly ModelDto[]): string | null {
  const model = raw.trim();
  if (model.length === 0) return null;
  if (Array.from(model).length > AGENT_MODEL_MAX_CHARS) {
    return `Model ids must be ${AGENT_MODEL_MAX_CHARS} characters or fewer.`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\s\u0000-\u001f\u007f-\u009f]/.test(model)) {
    return 'Model ids cannot contain spaces or control characters.';
  }
  if (models && agentModelChoice(model, models).unsupported) {
    return 'Unsupported reasoning effort for this model. Choose an available effort or Inherit.';
  }
  return null;
}

/** Optional temperature input: blank or a finite number between 0 and 2. */
export function validateAgentTemperature(raw: string): string | null {
  const value = raw.trim();
  if (value.length === 0) return null;
  if (!/^-?(?:\d+\.?\d*|\.\d+)$/.test(value)) {
    return 'Temperature must be a number between 0 and 2.';
  }
  const parsed = Number(value);
  if (!Number.isFinite(parsed) || parsed < AGENT_TEMPERATURE_MIN || parsed > AGENT_TEMPERATURE_MAX) {
    return 'Temperature must be a number between 0 and 2.';
  }
  return null;
}

/** Optional steps input: blank or a whole number between 1 and 100. */
export function validateAgentSteps(raw: string): string | null {
  const value = raw.trim();
  if (value.length === 0) return null;
  if (!/^\d+$/.test(value)) {
    return 'Steps must be a positive integer between 1 and 100.';
  }
  const parsed = Number.parseInt(value, 10);
  if (parsed < AGENT_STEPS_MIN || parsed > AGENT_STEPS_MAX) {
    return 'Steps must be a positive integer between 1 and 100.';
  }
  return null;
}

/** UTF-8 byte length of the prompt body (mirrors the host's 32 KiB cap). */
export function agentPromptByteLength(prompt: string): number {
  return new TextEncoder().encode(prompt.trim()).length;
}

/** Validate the prompt body (required, ≤32 KiB, no NUL/stray control chars). */
export function validateAgentPrompt(prompt: string): string | null {
  const trimmed = prompt.trim();
  if (trimmed.length === 0) return 'Enter the system prompt for the agent.';
  if (trimmed.includes('\u0000')) return 'The prompt cannot contain NUL bytes.';
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/.test(trimmed)) {
    return 'The prompt cannot contain control characters (except line breaks and tabs).';
  }
  const bytes = agentPromptByteLength(trimmed);
  if (bytes > AGENT_BODY_MAX_BYTES) {
    return `The prompt is ${bytes} bytes; the maximum is 32 KiB (${AGENT_BODY_MAX_BYTES} bytes).`;
  }
  return null;
}

function validateAgentTools(mode: CustomAgentToolsMode, text: string): string | null {
  if (mode === 'inherit') return null;
  const names = parseAgentToolList(text);
  // An empty list is normalized to Inherit when saving; nothing to validate.
  if (names.length === 0) return null;
  if (names.length > AGENT_TOOLS_MAX_COUNT) {
    return `List at most ${AGENT_TOOLS_MAX_COUNT} tool names.`;
  }
  for (const name of names) {
    if (name.length > AGENT_TOOL_NAME_MAX_CHARS) {
      return `Tool names can be at most ${AGENT_TOOL_NAME_MAX_CHARS} characters.`;
    }
    if (!/^[A-Za-z0-9_.*-]+$/.test(name)) {
      return `\`${name}\` is not a valid tool name: use letters, numbers, \`_\`, \`-\`, \`.\` or \`*\`.`;
    }
  }
  return null;
}

/** Validate every editor field; returns `{}` when the form can be saved. */
export function validateCustomAgentForm(
  form: CustomAgentFormState,
  originalName: string | null = null,
  models?: readonly ModelDto[],
): CustomAgentFormErrors {
  const errors: CustomAgentFormErrors = {};
  if (originalName === null) {
    const name = validateAgentName(form.name);
    if (name !== null) errors.name = name;
  }
  const description = validateAgentDescription(form.description);
  if (description !== null) errors.description = description;
  const model = validateAgentModel(form.model, models);
  if (model !== null) errors.model = model;
  const tools = validateAgentTools(form.toolsMode, form.toolsText);
  if (tools !== null) errors.tools = tools;
  const temperature = validateAgentTemperature(form.temperature);
  if (temperature !== null) errors.temperature = temperature;
  const steps = validateAgentSteps(form.steps);
  if (steps !== null) errors.steps = steps;
  const permissions = validateAgentPermissions(form);
  if (permissions !== null) errors.permissions = permissions;
  const prompt = validateAgentPrompt(form.prompt);
  if (prompt !== null) errors.prompt = prompt;
  return errors;
}

/** True when any field carried an inline validation message. */
export function customAgentFormHasErrors(errors: CustomAgentFormErrors): boolean {
  return Object.keys(errors).length > 0;
}

/** Human scope label (`Project` / `Global`). */
export function customAgentScopeLabel(scope: CustomAgentScope | string): string {
  return scope === 'project' ? 'Project' : 'Global';
}

/** Human badge label for an OpenCode agent mode. */
export function customAgentModeLabel(mode: string): string {
  switch (mode) {
    case 'primary':
      return 'Primary';
    case 'subagent':
      return 'Subagent';
    default:
      return 'All';
  }
}

/** One-line mode help shown under the mode segmented control. */
export function customAgentModeHelp(mode: CustomAgentModeValue): string {
  switch (mode) {
    case 'primary':
      return 'Selectable as the main chat agent from the composer picker and @ menu; not a subagent tool target.';
    case 'subagent':
      return 'Callable only through the subagent tool; hidden from the composer picker.';
    default:
      return 'Both a selectable main chat agent and a subagent tool target.';
  }
}

/** List description fallback when a row somehow has an empty description. */
export function customAgentDescription(row: Pick<CustomAgentRow, 'description'>): string {
  const explicit = row.description.trim();
  return explicit.length > 0 ? explicit : 'No description yet — edit to add one.';
}

/** Single-line truncated prompt preview for list rows (whitespace collapsed). */
export function customAgentPromptPreview(prompt: string, maxChars = 140): string {
  const collapsed = prompt.replace(/\s+/g, ' ').trim();
  if (collapsed.length <= maxChars) return collapsed;
  return `${collapsed.slice(0, Math.max(0, maxChars - 1)).trimEnd()}…`;
}

/** Compact human summary of a row's configured sampling fields. */
export function customAgentSamplingSummary(
  row: Pick<CustomAgentRow, 'temperature' | 'steps'>,
): string {
  const parts: string[] = [];
  if (row.temperature !== null) parts.push(`temperature ${row.temperature}`);
  if (row.steps !== null) parts.push(`steps ${row.steps}`);
  return parts.join(' · ');
}

/** T85: concise human summary of a row's per-agent permission rules. */
export function customAgentPermissionSummary(
  rules: readonly AgentPermissionRule[] | undefined,
): string {
  const list = rules ?? [];
  const parts: string[] = [];
  for (const action of AGENT_PERMISSION_ACTIONS) {
    const actionRules = list.filter((rule) => rule.action === action);
    if (actionRules.length === 0) continue;
    const label = permissionActionLabel(action);
    const catchAll = actionRules.find((rule) => rule.pattern === '*');
    const patterns = actionRules.filter((rule) => rule.pattern !== '*');
    if (catchAll !== undefined && patterns.length === 0) {
      parts.push(`${label} ${catchAll.effect}`);
      continue;
    }
    const bits: string[] = [];
    if (catchAll !== undefined) bits.push(`* ${catchAll.effect}`);
    bits.push(`${patterns.length} pattern${patterns.length === 1 ? '' : 's'}`);
    parts.push(`${label} ${bits.join(' + ')}`);
  }
  return parts.join(' · ');
}

/** T85: compact badge label for a row with permissions (`null` when unset). */
export function customAgentPermissionBadge(
  rules: readonly AgentPermissionRule[] | undefined,
): string | null {
  const count = (rules ?? []).length;
  if (count === 0) return null;
  return `Permissions: ${count} rule${count === 1 ? '' : 's'}`;
}

/**
 * Whether a row can be opened in the editor: only valid, non-reserved names
 * from the canonical `agents/` folder are editable. Legacy `agent/` alias rows
 * and pre-existing hand-written reserved-name files stay listed with an
 * explanation; alias rows cannot be deleted here either (move the file first),
 * while reserved-name files can be removed with Delete.
 */
export function customAgentEditable(row: Pick<CustomAgentRow, 'name' | 'alias'>): boolean {
  return !row.alias && validateAgentName(row.name) === null;
}

/** Whether a row can be deleted through the manager (canonical `agents/` only). */
export function customAgentDeletable(row: Pick<CustomAgentRow, 'alias'>): boolean {
  return !row.alias;
}
