// T65 — pure helpers for custom primary agents: composer picker labels, the
// `⌘.` / `⇧⌘.` cycle order and option badges. No React/DOM/Tauri here.

import type {
  AgentOption,
  CustomAgentInput,
  CustomAgentRow,
  CustomAgentScope,
  CustomAgentToolsMode,
  ModelDto,
} from '../contract';
import { modelDisplayLabel } from './view';

/** Built-in default agentic primary: always present, implicit in `agents`. */
export const BUILD_AGENT_ID = 'build';
/** Display label for the built-in Build agent. */
export const BUILD_AGENT_LABEL = 'Build';

/** Human label for an agent id: `Build` or the custom agent's own name. */
export function agentDisplayName(agentId: string): string {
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

/**
 * Model badge for a custom primary option: the configured override resolved
 * through the catalog's friendly label, or `Automatic` when the agent follows
 * the chat model.
 */
export function agentModelBadge(
  agent: Pick<AgentOption, 'model'>,
  models: readonly ModelDto[],
): string {
  return agent.model === null ? 'Automatic' : modelDisplayLabel(models, agent.model);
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
  prompt?: string;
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

/** Prefill the editor from an existing row (or the empty new-agent form). */
export function customAgentFormFromRow(row: CustomAgentRow | null): CustomAgentFormState {
  if (row === null) return emptyCustomAgentForm();
  return {
    name: row.name,
    description: row.description,
    mode: normalizeMode(row.mode),
    model: row.model ?? '',
    toolsMode: normalizeToolsMode(row.tools_mode),
    toolsText: row.tools_list.join(', '),
    temperature: row.temperature === null ? '' : String(row.temperature),
    steps: row.steps === null ? '' : String(row.steps),
    prompt: row.prompt,
    hidden: row.hidden,
    scope: row.scope,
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
    prompt: form.prompt.trim(),
    hidden: form.hidden,
    scope: form.scope,
  };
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
export function validateAgentModel(raw: string): string | null {
  const model = raw.trim();
  if (model.length === 0) return null;
  if (model.length > AGENT_MODEL_MAX_CHARS) {
    return `Model ids must be ${AGENT_MODEL_MAX_CHARS} characters or fewer.`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\s\u0000-\u001f\u007f]/.test(model)) {
    return 'Model ids cannot contain spaces or control characters.';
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
): CustomAgentFormErrors {
  const errors: CustomAgentFormErrors = {};
  if (originalName === null) {
    const name = validateAgentName(form.name);
    if (name !== null) errors.name = name;
  }
  const description = validateAgentDescription(form.description);
  if (description !== null) errors.description = description;
  const model = validateAgentModel(form.model);
  if (model !== null) errors.model = model;
  const tools = validateAgentTools(form.toolsMode, form.toolsText);
  if (tools !== null) errors.tools = tools;
  const temperature = validateAgentTemperature(form.temperature);
  if (temperature !== null) errors.temperature = temperature;
  const steps = validateAgentSteps(form.steps);
  if (steps !== null) errors.steps = steps;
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
