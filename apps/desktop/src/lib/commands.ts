// Pure custom-command helpers (T79/T91): editor validation mirroring the Rust
// host, description/template preview helpers, slash-draft expansion (`/name
// args` → prompt + T91 agent/model/subtask overrides) and the command list
// helpers used by Settings → Commands.
//
// No React, DOM or Tauri here so every rule is unit-testable and shared by
// `CommandsPanel.tsx` and `App.tsx`'s send/queue/steer boundary.

import type {
  CommandOverrides,
  ComposerCommand,
  CustomAgentSetting,
  CustomCommandInput,
  CustomCommandScope,
  CustomCommandSetting,
  ModelDto,
  ReasoningVariant,
} from '../contract';
import type { CommandArgumentSource } from './attachmentMentions';
import { desktopAction, parseCommandArguments } from './composer';
import { reviewedChoiceIndex } from './composerChoice';
import { MAX_DRAFT_ENTRIES } from './drafts';
import { isPrivateCommand } from './secretCommands';
import type { WorkbenchState } from './workbench';
import { modelName, modelRoutes } from './modelLabel';
import { providerLabel } from './view';

/** Largest accepted command name length (characters), mirroring the host. */
export const COMMAND_NAME_MAX_CHARS = 32;
/** Largest accepted one-line description (characters). */
export const COMMAND_DESCRIPTION_MAX_CHARS = 200;
/** Largest accepted one-line argument hint (characters). */
export const COMMAND_ARGUMENT_HINT_MAX_CHARS = 120;
/** Largest accepted prompt-template body (bytes, trimmed). */
export const COMMAND_BODY_MAX_BYTES = 16 * 1024;
/** Largest accepted `agent` frontmatter value (characters), mirroring the host. */
export const COMMAND_AGENT_MAX_CHARS = 32;
/** Largest accepted `model` frontmatter value (characters), mirroring the host. */
export const COMMAND_MODEL_MAX_CHARS = 128;
/** Built-in agent names a command `agent` may name. */
export const BUILTIN_COMMAND_AGENTS: readonly string[] = ['build', 'plan', 'explore', 'general'];

/**
 * Built-in slash commands reserved when saving templates. Hand-written
 * files with these names remain readable and removable.
 * Mirrors `RESERVED_COMMAND_NAMES` in `crates/integrations`.
 */
export const RESERVED_COMMAND_NAMES: readonly string[] = [
  'plan',
  'build',
  'compact',
  'undo',
  'redo',
  'clear',
  'model',
  'sessions',
  'new',
  'review',
  'init',
  'settings',
  'rename',
  'export',
  'import',
  'open',
  'fork',
  'terminal',
  'mcp',
  'reload',
  'btw',
  'side',
  'goal',
  'todos',
];

/** Editable state of the New/Edit command dialog. */
export interface CustomCommandFormState {
  name: string;
  description: string;
  argumentHint: string;
  /** T91: `agent` frontmatter ('' = Default / session agent). */
  agent: string;
  /** T91: `model` frontmatter ('' = Session model). */
  model: string;
  /** T91: `subtask` frontmatter (run the expanded template as a child task). */
  subtask: boolean;
  body: string;
  scope: CustomCommandScope;
}

/** Inline validation errors keyed by field; `form` is the dialog-level error. */
export interface CustomCommandFormErrors {
  name?: string;
  description?: string;
  argumentHint?: string;
  agent?: string;
  model?: string;
  body?: string;
}

/**
 * T91: live workspace context for editor validation. When `agents` / `models`
 * are supplied, an unknown (not-loaded) agent or a model outside the current
 * catalog is rejected; without context only the format/caps are checked.
 */
export interface CustomCommandValidationContext {
  /** Effective loaded custom agents (`SettingsOverview.custom_agents`). */
  agents?: readonly Pick<CustomAgentSetting, 'name' | 'mode'>[];
  /** Catalog models (`WorkspaceSnapshot.models`). */
  models?: readonly CommandModelRow[];
}

/** Initial form state: Project is the default scope for a new command. */
export function emptyCustomCommandForm(): CustomCommandFormState {
  return {
    name: '',
    description: '',
    argumentHint: '',
    agent: '',
    model: '',
    subtask: false,
    body: '',
    scope: 'project',
  };
}

/** Prefill the editor from an existing row (or the empty new-command form). */
export function customCommandFormFromSetting(
  setting: CustomCommandSetting | null,
): CustomCommandFormState {
  if (setting === null) return emptyCustomCommandForm();
  return {
    name: setting.name,
    description: setting.description ?? '',
    argumentHint: setting.argument_hint ?? '',
    agent: setting.agent ?? '',
    model: setting.model ?? '',
    subtask: setting.subtask === true,
    body: setting.template,
    scope: setting.scope,
  };
}

/** Trimmed wire input built from a valid form (never called with invalid form). */
export function customCommandInputFromForm(form: CustomCommandFormState): CustomCommandInput {
  const hint = form.argumentHint.trim();
  const agent = form.agent.trim();
  const model = form.model.trim();
  return {
    name: form.name.trim(),
    description: form.description.trim(),
    argument_hint: hint.length > 0 ? hint : null,
    agent: agent.length > 0 ? agent : null,
    model: model.length > 0 ? model : null,
    subtask: form.subtask,
    body: form.body.trim(),
    scope: form.scope,
  };
}

function isWindowsReservedDeviceName(name: string): boolean {
  const lower = name.toLowerCase();
  if (lower === 'con' || lower === 'prn' || lower === 'aux' || lower === 'nul') return true;
  const match = /^(?:com|lpt)([1-9])$/.exec(lower);
  return match !== null;
}

/** True when `name` matches one of the reserved built-in slash commands. */
export function isReservedCommandName(name: string): boolean {
  return RESERVED_COMMAND_NAMES.includes(name.trim());
}

/**
 * Format-only name validation (`[a-z0-9][a-z0-9_-]{0,31}`, no Windows device
 * names). Mirrors the host's `validate_command_name_format`; used by Delete
 * (a pre-existing hand-written reserved-name file can still be removed).
 */
export function commandNameFormatError(name: string): string | null {
  if (name.length === 0) return 'Enter a command name.';
  if (!/^[a-z0-9]/.test(name)) {
    return `/${name} is not a valid command name: use lowercase letters, numbers, \`-\` or \`_\`, starting with a letter or number.`;
  }
  if (!/^[a-z0-9_-]+$/.test(name)) {
    return `/${name} is not a valid command name: use lowercase letters, numbers, \`-\` or \`_\`, starting with a letter or number.`;
  }
  if (name.length > COMMAND_NAME_MAX_CHARS) {
    return `Command names can be at most ${COMMAND_NAME_MAX_CHARS} characters.`;
  }
  if (isWindowsReservedDeviceName(name)) {
    return `/${name} is a reserved filename on Windows; choose another name.`;
  }
  return null;
}

/** Name validation for saving: format rules plus the reserved built-in list. */
export function validateCommandName(name: string): string | null {
  const trimmed = name.trim();
  if (trimmed !== name) {
    // Leading/trailing spaces would silently change the filename; reject them.
    if (trimmed.length === 0) return 'Enter a command name.';
  }
  const format = commandNameFormatError(trimmed);
  if (format !== null) return format;
  if (RESERVED_COMMAND_NAMES.includes(trimmed)) {
    return `/${trimmed} is a built-in command and cannot be replaced. Choose another name.`;
  }
  return null;
}

/** Required one-line description (≤200 characters, no control characters). */
export function validateCommandDescription(description: string): string | null {
  const trimmed = description.trim();
  if (trimmed.length === 0) return 'Enter a short description for the command.';
  if (trimmed.length > COMMAND_DESCRIPTION_MAX_CHARS) {
    return `Keep the description to ${COMMAND_DESCRIPTION_MAX_CHARS} characters or fewer (currently ${trimmed.length}).`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) {
    return 'The description must be a single line without control characters.';
  }
  return null;
}

/** Optional one-line argument hint (≤120 characters, no control characters). */
export function validateCommandArgumentHint(hint: string): string | null {
  const trimmed = hint.trim();
  if (trimmed.length === 0) return null;
  if (trimmed.length > COMMAND_ARGUMENT_HINT_MAX_CHARS) {
    return `Keep the argument hint to ${COMMAND_ARGUMENT_HINT_MAX_CHARS} characters or fewer.`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) {
    return 'The argument hint must be a single line without control characters.';
  }
  return null;
}

/** UTF-8 byte length of a template body (mirrors the host's 16 KiB cap). */
export function commandBodyByteLength(body: string): number {
  return new TextEncoder().encode(body).length;
}

/** Required prompt template (non-empty, ≤16 KiB, no NUL bytes). */
export function validateCommandBody(body: string): string | null {
  const trimmed = body.trim();
  if (trimmed.length === 0) return 'Enter the prompt template for the command.';
  if (trimmed.includes('\u0000')) return 'The template cannot contain NUL bytes.';
  const bytes = commandBodyByteLength(trimmed);
  if (bytes > COMMAND_BODY_MAX_BYTES) {
    return `The template is ${bytes} bytes; the maximum is 16 KiB (${COMMAND_BODY_MAX_BYTES} bytes).`;
  }
  return null;
}

/** Format-only `agent` validation (`[a-z0-9][a-z0-9_-]{0,31}` or a built-in). */
export function commandAgentFormatError(agent: string): string | null {
  const trimmed = agent.trim();
  if (trimmed.length === 0) return null;
  if (trimmed.length > COMMAND_AGENT_MAX_CHARS) {
    return `Agent names can be at most ${COMMAND_AGENT_MAX_CHARS} characters.`;
  }
  if (!/^[a-z0-9][a-z0-9_-]*$/.test(trimmed)) {
    return `\`${trimmed}\` is not a valid agent name: use lowercase letters, numbers, \`-\` or \`_\` (max ${COMMAND_AGENT_MAX_CHARS}), or a built-in name (\`build\`, \`plan\`, \`explore\`, \`general\`).`;
  }
  return null;
}

/** Format-only `model` validation (≤128 chars, no spaces/control characters). */
export function commandModelFormatError(model: string): string | null {
  const trimmed = model.trim();
  if (trimmed.length === 0) return null;
  if (Array.from(trimmed).length > COMMAND_MODEL_MAX_CHARS) {
    return `Model ids must be ${COMMAND_MODEL_MAX_CHARS} characters or fewer.`;
  }
  // eslint-disable-next-line no-control-regex
  if (/\s/.test(trimmed) || /[\u0000-\u001f\u007f-\u009f]/.test(trimmed)) {
    return 'Model ids cannot contain spaces, control characters or line breaks.';
  }
  return null;
}

/**
 * Resolve a command `agent` against the loaded custom agents and the subtask
 * flag. Mirrors the host's save/send-time rules:
 * - empty → Default (the session's current agent);
 * - `build` → built-in Build; `plan` → read-only Plan mode (main turn only);
 * - `explore` / `general` → subagent-only, valid only with `subtask: true`;
 * - a custom agent must be loaded, and a `mode: subagent` definition is valid
 *   only with `subtask: true`.
 */
export function commandAgentIssue(
  agent: string | null | undefined,
  subtask: boolean,
  agents: readonly Pick<CustomAgentSetting, 'name' | 'mode'>[],
): string | null {
  const value = (agent ?? '').trim();
  if (value.length === 0) return null;
  const format = commandAgentFormatError(value);
  if (format !== null) return format;
  if (value === 'build') return null;
  if (value === 'plan') {
    if (subtask) {
      return '`plan` cannot run as a subtask. Use `explore` for a read-only child or a custom agent, or turn off Run as subtask.';
    }
    return null;
  }
  if (value === 'explore' || value === 'general') {
    if (!subtask) {
      return `\`${value}\` is a subagent-only agent and can only run with “Run as subtask” turned on. Choose build, plan, or a custom primary agent.`;
    }
    return null;
  }
  const custom = agents.find((candidate) => candidate.name === value);
  if (custom === undefined) {
    return `Agent \`${value}\` is not loaded. Choose a loaded custom agent, or \`explore\`/\`general\` with Run as subtask.`;
  }
  if (!subtask && custom.mode === 'subagent') {
    return `\`${value}\` is a subagent-only agent and can only run with “Run as subtask” turned on. Choose build, plan, or a custom primary agent.`;
  }
  return null;
}

type CommandModelRow = Pick<ModelDto, 'id'> & Partial<Pick<ModelDto, 'provider' | 'reasoning_variants'>>;

interface CommandSelection<T> {
  model: T;
  /** Original route including any explicit provider prefix. */
  route: string;
  variant: ReasoningVariant | null;
}

// A literal ID wins even when it contains a slash or hash. Keep all rows
// for the matched ID so a provider prefix cannot hide duplicate routes.
export function commandModelRows<T extends CommandModelRow>(
  value: string, models: readonly T[] | ReadonlyMap<string, readonly T[]>,
): readonly T[] {
  const rows = (id: string) => 'get' in models ? models.get(id) ?? [] : models.filter(model => model.id === id);
  const literal = rows(value);
  if (literal.length) return literal;
  const split = value.indexOf('#');
  const route = split < 0 ? value : value.slice(0, split);
  if (split >= 0) {
    const bare = rows(route);
    if (bare.length) return bare;
  }
  const prefix = route.indexOf('/');
  if (prefix <= 0) return [];
  const qualified = rows(route.slice(prefix + 1));
  return qualified.some(model => model.provider === route.slice(0, prefix)) ? qualified : [];
}

/** Match the native command selector. A bare name must identify one catalog row. */
export function commandModelSelection<T extends CommandModelRow>(
  value: string,
  models: readonly T[],
): CommandSelection<T> | null {
  const candidates = commandModelRows(value, models);
  if (candidates.length !== 1) return null;
  const model = candidates[0]!;
  const split = model.id === value ? -1 : value.indexOf('#');
  const route = split < 0 ? value : value.slice(0, split);
  if (split < 0) return { model, route, variant: null };
  const suffix = value.slice(split + 1);
  if (suffix === 'default') return { model, route, variant: { id: 'default', label: 'Default' } };
  const id = suffix.toLowerCase().replace(/^x_high$/, 'xhigh');
  const variant = model.reasoning_variants?.find((item) =>
    item.id !== 'persistent' && item.id !== 'default' && item.id === id,
  );
  return variant ? { model, route, variant } : null;
}

/** Each offered effort must round-trip to the intended model and effort.
 * A literal hash ID can shadow one effort without hiding the others. */
export function commandEffortOptions(
  selection: CommandSelection<ModelDto>,
  models: readonly ModelDto[],
  current: string,
): Array<{ value: string; label: string }> {
  const { model, route } = selection;
  const variants: ReasoningVariant[] = [
    { id: 'default', label: 'Provider default' },
    ...model.reasoning_variants.filter(({ id }) => id !== 'persistent' && id !== 'default'),
  ];
  const options = variants.flatMap(({ id, label }) => {
    const value = id === selection.variant?.id ? current : route + '#' + id;
    if (commandModelFormatError(value)) return [];
    const result = commandModelSelection(value, models);
    return result?.model === model && result.variant?.id === id ? [{ value, label }] : [];
  });
  if (!selection.variant && !options.some(({ value }) => value !== route + '#default')) return [];
  return [{ value: route, label: 'Inherit' }, ...options];
}

/** Resolve a command `model` against the catalog (format + known id). */
export function commandModelIssue(
  model: string | null | undefined,
  models: readonly CommandModelRow[],
): string | null {
  const value = (model ?? '').trim();
  if (value.length === 0) return null;
  const format = commandModelFormatError(value);
  if (format !== null) return format;
  if (!commandModelSelection(value, models)) {
    if (models.some((candidate) => candidate.id === value)) return 'Duplicate model IDs. Choose a unique catalog model.';
    if (value.includes('#')) {
      const base = commandModelSelection(value.slice(0, value.indexOf('#')), models);
      if (base) return 'Unsupported reasoning variant for this command. Choose a model and effort again.';
    }
    return `Model \`${value}\` is not in the current catalog. Choose a catalog model or Session model.`;
  }
  return null;
}

/** Validate every editor field; returns `{}` when the form can be saved. */
export function validateCustomCommandForm(
  form: CustomCommandFormState,
  context?: CustomCommandValidationContext,
): CustomCommandFormErrors {
  const errors: CustomCommandFormErrors = {};
  const name = validateCommandName(form.name);
  if (name !== null) errors.name = name;
  const description = validateCommandDescription(form.description);
  if (description !== null) errors.description = description;
  const hint = validateCommandArgumentHint(form.argumentHint);
  if (hint !== null) errors.argumentHint = hint;
  const agent =
    context?.agents === undefined
      ? commandAgentFormatError(form.agent)
      : commandAgentIssue(form.agent, form.subtask, context.agents);
  if (agent !== null) errors.agent = agent;
  const model =
    context?.models === undefined
      ? commandModelFormatError(form.model)
      : commandModelIssue(form.model, context.models);
  if (model !== null) errors.model = model;
  const body = validateCommandBody(form.body);
  if (body !== null) errors.body = body;
  return errors;
}

/** True when `errors` has no field keys. */
export function customCommandFormHasErrors(errors: CustomCommandFormErrors): boolean {
  return Object.keys(errors).length > 0;
}

/** Human scope label (`Project` / `Global`). */
export function customCommandScopeLabel(scope: CustomCommandScope): string {
  return scope === 'project' ? 'Project' : 'Global';
}

/** List description: the explicit frontmatter description, else a quiet fallback. */
export function customCommandDescription(setting: CustomCommandSetting): string {
  const explicit = setting.description?.trim() ?? '';
  return explicit.length > 0 ? explicit : 'No description yet — edit to add one.';
}

/** Single-line truncated template preview for list rows (whitespace collapsed). */
export function customCommandPreview(template: string, maxChars = 140): string {
  const collapsed = template.replace(/\s+/g, ' ').trim();
  if (collapsed.length <= maxChars) return collapsed;
  return `${collapsed.slice(0, Math.max(0, maxChars - 1)).trimEnd()}…`;
}

const commandArgument = /\$(?:ARGUMENTS|([1-9]\d*))/g;

/** True when the template contains `$ARGUMENTS` or a `$1..$N` placeholder. */
export function customCommandTemplateUsesArguments(template: string): boolean {
  return template.search(commandArgument) !== -1;
}

/** `/name` — the slash form shown in lists and menus. */
export function customCommandSlashName(name: string): string {
  return `/${name}`;
}

/**
 * Expand a custom command template with the text typed after `/name`.
 *
 * The highest numbered placeholder gets its argument and all following
 * arguments joined by spaces, even if repeated or out of order. Lower
 * positions get one argument. Missing arguments expand to empty text.
 * `$ARGUMENTS` keeps the original trimmed input, including its quotes.
 *
 * When the template has neither placeholder and the user typed arguments, the
 * arguments are appended after a blank line (so `/standup extra notes` never
 * loses text). Substitution is single-pass: inserted argument text is never
 * re-expanded. No shell interpolation (`!`cmd``) is performed.
 */
export function expandCustomCommandTemplate(
  template: string, argsText: string, source?: CommandArgumentSource,
): string {
  const args = argsText.trim();
  let used = false;
  let highest = 0;
  for (const [, digits] of template.matchAll(commandArgument)) {
    used = true;
    if (digits === undefined) continue;
    const position = Number(digits);
    // Any index outside the safe integer range exceeds every argument list.
    if (!Number.isSafeInteger(position)) {
      highest = Infinity;
      break;
    }
    highest = Math.max(highest, position);
  }
  if (!used) return args ? `${template}\n\n${args}`.trim() : template.trim();
  const positional = highest > 0 ? parseCommandArguments(args, 'template', source) : [];
  const tail = highest > 0 ? positional.slice(highest - 1).join(' ') : '';
  const output = template.replace(commandArgument, (_match, digits: string | undefined) => {
    if (digits === undefined) return args;
    const position = Number(digits);
    if (position > positional.length) return '';
    return position === highest ? tail : positional[position - 1];
  });
  return output.trim();
}

/** Result of matching a typed draft against the loaded custom commands. */
export interface CustomCommandDraftMatch {
  name: string;
  template: string;
  argsText: string;
  /** T91: `agent` frontmatter (`null` = session agent). */
  agent: string | null;
  /** T91: `model` frontmatter (`null` = session model). */
  model: string | null;
  /** T91: `subtask` frontmatter (`false` = main turn). */
  subtask: boolean;
  /** Description used as the child-session title for a subtask command. */
  title: string;
}

const CUSTOM_COMMAND_DRAFT = /^\/([a-z0-9][a-z0-9_-]{0,31})(?:\s+([\s\S]*))?$/;

/** Keep the name available to the submit-time expander. Plain templates
 * remain editable prefills, as do setup aliases which cannot take arguments. */
export function customCommandCompletion(command: ComposerCommand): string | null {
  const token = '/' + command.name;
  if (isPrivateCommand(token)) return null;
  const match = matchCustomCommandDraft(token, [command]);
  if (!match) return null;
  // Legacy templates can shadow local actions such as /agent. Keep their
  // editable prefill unless that would discard an execution override.
  if (commandMatchHasOverrides(match)) return token + ' ';
  if (desktopAction(token) || match.name === 'cd') return null;
  return customCommandTemplateUsesArguments(match.template) ? token + ' ' : null;
}

function commandName(draft: string): string | undefined {
  return CUSTOM_COMMAND_DRAFT.exec(draft)?.[1];
}

/** A missing menu cannot establish that a slash draft is ordinary text.
 * Keep the strict template grammar. Local setup, questions, goals and
 * the explicitly authored /cd route have their own submission guards. */
export function mayMatchCustomCommand(draft: string): boolean {
  const name = commandName(draft);
  return !!name && name !== 'cd' && !isPrivateCommand(draft);
}

/** Never interpret a broken command listing as an empty registry. Older
 * hosts can omit optional overrides, but supplied routes must be usable. */
export function validCommandListing(commands: readonly ComposerCommand[]): boolean {
  return Array.isArray(commands) && commands.every(row =>
    typeof row?.name === 'string' && !!row.name && typeof row.builtin === 'boolean' &&
    typeof row.description === 'string' && (row.hint == null || typeof row.hint === 'string') &&
    (row.builtin || typeof row.template === 'string') && row.mcp === undefined &&
    (row.agent == null || typeof row.agent === 'string') &&
    (row.model == null || typeof row.model === 'string') &&
    (row.subtask === undefined || typeof row.subtask === 'boolean'));
}

/** Never send an existing selection to a different template, primary agent,
 * model or worker after a menu refresh. Arguments can still be edited. */
export function customCommandIssue(
  draft: string, picked: ComposerCommand | undefined, commands: readonly ComposerCommand[],
): string | undefined {
  const name = commandName(draft);
  if (!name || isPrivateCommand(draft)) return;
  const rows = commands.filter(row => !row.builtin && !row.mcp && row.name === name);
  if (rows.length > 1) return 'Multiple custom commands have this name. Choose a different command.';
  if (picked && picked.name === name && reviewedChoiceIndex(
    rows.map(command => ({ kind: 'command', command })), { kind: 'command', command: picked },
  ) < 0) return 'The selected command changed. Choose it again or edit the command name.';
}

type CommandOwner = Pick<WorkbenchState, 'workspacePath' | 'activeSessionId' | 'activeSession'>;

function commandOwner(board: CommandOwner) {
  return JSON.stringify([board.workspacePath, board.activeSessionId, board.activeSession?.created_at]);
}

/** A parked selection is evidence of what was picked, never an execution
 * target. The live menu must still agree before a draft can be submitted. */
export class SelectedCommands {
  private readonly parked = new Map<string, ComposerCommand>();

  forDraft(picked: ComposerCommand | undefined, draft: string) {
    return picked && commandName(draft) === picked.name ? picked : undefined;
  }

  switch(before: CommandOwner, picked: ComposerCommand | undefined, after: CommandOwner, draft: string) {
    if (picked) {
      this.parked.set(commandOwner(before), picked);
      if (this.parked.size > MAX_DRAFT_ENTRIES) {
        const oldest = this.parked.keys().next().value;
        if (oldest !== undefined) this.parked.delete(oldest);
      }
    }
    const key = commandOwner(after);
    const saved = this.parked.get(key);
    this.parked.delete(key);
    return this.forDraft(saved, draft);
  }
}

/**
 * Match a draft that starts with a **custom** slash command (`/name` or
 * `/name args…`) against the composer's current command list. Returns `null`
 * for ordinary text, built-ins, MCP prompts (`server:prompt`) and unknown
 * names. Selected commands with arguments or routing use the same
 * invocation as a command entered directly.
 */
export function matchCustomCommandDraft(
  draft: string,
  commands: readonly ComposerCommand[],
): CustomCommandDraftMatch | null {
  const match = CUSTOM_COMMAND_DRAFT.exec(draft);
  if (match === null) return null;
  const name = match[1] as string;
  const command = commands.find(
    (candidate) =>
      !candidate.builtin &&
      candidate.mcp === undefined &&
      candidate.name === name &&
      typeof candidate.template === 'string',
  );
  if (command === undefined || command.template === null) return null;
  const agent = command.agent?.trim() ?? '';
  const model = command.model?.trim() ?? '';
  const subtask = command.subtask === true;
  return {
    name,
    template: command.template,
    argsText: (match[2] ?? '').trim(),
    agent: agent.length > 0 ? agent : null,
    model: model.length > 0 ? model : null,
    subtask,
    title: command.description?.trim() || `/${name}`,
  };
}

/** True when a command match carries any T91 execution override. */
export function commandMatchHasOverrides(match: CustomCommandDraftMatch): boolean {
  return match.agent !== null || match.model !== null || match.subtask;
}

/**
 * Build the per-invocation override payload for a matched command. Returns
 * `null` for ordinary custom commands (no execution frontmatter), so their
 * send/queue/steer payloads keep the exact pre-T91 shape.
 */
export function commandOverridesForMatch(
  match: CustomCommandDraftMatch,
): CommandOverrides | null {
  if (!commandMatchHasOverrides(match)) return null;
  return {
    agent: match.agent,
    model: match.model,
    subtask: match.subtask,
    ...(match.subtask ? { title: match.title } : {}),
  };
}

/** True when an overrides value actually changes execution. */
export function hasCommandOverrides(
  overrides: CommandOverrides | null | undefined,
): boolean {
  return (
    overrides !== null &&
    overrides !== undefined &&
    (overrides.agent !== null || overrides.model !== null || overrides.subtask === true)
  );
}

/**
 * Short human summary of a queued prompt's per-invocation overrides, shown
 * beside the queued text so a queued `/name args` makes its agent/model or
 * subtask routing visible before it drains.
 */
export function commandOverrideSummary(
  overrides: CommandOverrides | null | undefined,
): string | null {
  if (overrides === null || overrides === undefined) return null;
  const parts: string[] = [];
  const agent = overrides.agent?.trim() ?? '';
  const model = overrides.model?.trim() ?? '';
  if (agent.length > 0) parts.push(`agent: ${agent}`);
  if (model.length > 0) parts.push(`model: ${model}`);
  if (overrides.subtask === true) parts.push('subtask');
  return parts.length > 0 ? parts.join(' · ') : null;
}

/**
 * Validate/clean an overrides value read from persisted storage (queued
 * follow-ups). Returns `null` when nothing effective is set or the shape is
 * invalid — a corrupt override never turns a command into something else.
 */
export function cleanCommandOverrides(raw: unknown): CommandOverrides | null {
  if (raw === null || typeof raw !== 'object' || Array.isArray(raw)) return null;
  const record = raw as Record<string, unknown>;
  const rawAgent = typeof record.agent === 'string' ? record.agent.trim() : '';
  const rawModel = typeof record.model === 'string' ? record.model.trim() : '';
  const subtask = record.subtask === true;
  const rawTitle = typeof record.title === 'string' ? record.title.trim() : '';
  if (rawAgent.length === 0 && rawModel.length === 0 && !subtask) return null;
  if (rawAgent.length > 0 && commandAgentFormatError(rawAgent) !== null) return null;
  if (rawModel.length > 0 && commandModelFormatError(rawModel) !== null) return null;
  const title = rawTitle.length > 120 ? rawTitle.slice(0, 119).trimEnd() + '…' : rawTitle;
  return {
    agent: rawAgent.length > 0 ? rawAgent : null,
    model: rawModel.length > 0 ? rawModel : null,
    subtask,
    ...(subtask && title.length > 0 ? { title } : {}),
  };
}

/** One selectable option in the editor's Agent select. */
export interface CommandAgentOption {
  value: string;
  label: string;
  description: string;
  builtin: boolean;
}

/**
 * Agent choices for the command editor: Default (the chat's current agent),
 * built-ins valid for the current subtask flag, and loaded custom agents
 * (subagent-only definitions are offered only when Run as subtask is on). A
 * currently saved value that is not available any more is kept as an option
 * so the user can see it; validation rejects saving it without a fix.
 */
export function commandAgentOptions(
  agents: readonly Pick<CustomAgentSetting, 'name' | 'mode' | 'description' | 'scope'>[],
  subtask: boolean,
  current?: string | null,
): CommandAgentOption[] {
  const options: CommandAgentOption[] = [
    {
      value: '',
      label: 'Default — use the chat’s current agent',
      description: 'The session’s current agent (Build or a custom primary).',
      builtin: true,
    },
    {
      value: 'build',
      label: 'Build — built-in default agent',
      description: 'Built-in agentic Build agent for this invocation.',
      builtin: true,
    },
  ];
  if (subtask) {
    options.push(
      {
        value: 'explore',
        label: 'Explore — built-in read-only subagent',
        description: 'Read-only research child task.',
        builtin: true,
      },
      {
        value: 'general',
        label: 'General — built-in write-capable subagent',
        description: 'Write-capable child task (general prompt, full toolset).',
        builtin: true,
      },
    );
  } else {
    options.push({
      value: 'plan',
      label: 'Plan — built-in read-only planning',
      description: 'Read-only Plan mode for this main turn (session mode is unchanged).',
      builtin: true,
    });
  }
  const seen = new Set(options.map((option) => option.value));
  const sorted = [...agents].sort((left, right) => left.name.localeCompare(right.name));
  for (const agent of sorted) {
    if (!subtask && agent.mode === 'subagent') continue;
    if (seen.has(agent.name)) continue;
    seen.add(agent.name);
    const mode =
      agent.mode === 'primary'
        ? 'Primary'
        : agent.mode === 'subagent'
          ? 'Subagent'
          : 'Primary + subagent';
    const description = [mode, agent.scope, agent.description].filter(Boolean).join(' · ');
    options.push({
      value: agent.name,
      label: `${agent.name} — ${description}`,
      description,
      builtin: false,
    });
  }
  const currentValue = (current ?? '').trim();
  if (currentValue.length > 0 && !seen.has(currentValue)) {
    options.push({
      value: currentValue,
      label: `${currentValue} — not available in the current configuration`,
      description: 'Not loaded / not valid for this subtask setting.',
      builtin: false,
    });
  }
  return options;
}

/** One provider group of models for the editor's Model select. */
export interface CommandModelGroup {
  providerId: string;
  providerLabel: string;
  models: Array<{ id: string; label: string }>;
}

/** Group the catalog by provider (catalog order), labelled for the editor. */
export function commandModelGroups(models: readonly ModelDto[]): CommandModelGroup[] {
  const groups = new Map<string, CommandModelGroup>();
  for (const model of modelRoutes(models).values()) {
    let group = groups.get(model.provider);
    if (group === undefined) {
      group = {
        providerId: model.provider,
        providerLabel: providerLabel(model.provider),
        models: [],
      };
      groups.set(model.provider, group);
    }
    group.models.push({ id: model.id, label: modelName(model, 'route') });
  }
  return [...groups.values()];
}

/** Display label for a saved model id (`Provider / Friendly`), or the raw id. */
export function commandModelLabel(
  models: readonly ModelDto[],
  modelId: string | null | undefined,
): string {
  const value = (modelId ?? '').trim();
  if (value.length === 0) return '';
  const selection = commandModelSelection(value, models);
  if (!selection) return value;
  const { model, variant } = selection;
  const label = `${providerLabel(model.provider)} / ${modelName(model, 'route')}`;
  return variant ? label + ' · ' + variant.label : label;
}

/**
 * Whether a row can be opened in the editor: only valid, non-reserved names
 * are editable. Pre-existing hand-written files with reserved/invalid names
 * stay listed with an explanation and can be deleted instead.
 */
export function customCommandEditable(setting: CustomCommandSetting): boolean {
  return validateCommandName(setting.name) === null;
}
