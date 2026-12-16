// Pure custom-command helpers (T79): editor validation mirroring the Rust host,
// description/template preview helpers, slash-draft expansion (`/name args` →
// prompt) and the command list helpers used by Settings → Commands.
//
// No React, DOM or Tauri here so every rule is unit-testable and shared by
// `CommandsPanel.tsx` and `App.tsx`'s send/queue/steer boundary.

import type {
  ComposerCommand,
  CustomCommandInput,
  CustomCommandScope,
  CustomCommandSetting,
} from '../contract';
import { parseMcpPromptArguments } from './composer';

/** Largest accepted command name length (characters), mirroring the host. */
export const COMMAND_NAME_MAX_CHARS = 32;
/** Largest accepted one-line description (characters). */
export const COMMAND_DESCRIPTION_MAX_CHARS = 200;
/** Largest accepted one-line argument hint (characters). */
export const COMMAND_ARGUMENT_HINT_MAX_CHARS = 120;
/** Largest accepted prompt-template body (bytes, trimmed). */
export const COMMAND_BODY_MAX_BYTES = 16 * 1024;

/**
 * Built-in slash-command names a custom command may not take (T79): the union
 * of the TUI's eight built-ins and the desktop composer's sixteen built-ins.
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
];

/** Editable state of the New/Edit command dialog. */
export interface CustomCommandFormState {
  name: string;
  description: string;
  argumentHint: string;
  body: string;
  scope: CustomCommandScope;
}

/** Inline validation errors keyed by field; `form` is the dialog-level error. */
export interface CustomCommandFormErrors {
  name?: string;
  description?: string;
  argumentHint?: string;
  body?: string;
}

/** Initial form state: Project is the default scope for a new command. */
export function emptyCustomCommandForm(): CustomCommandFormState {
  return { name: '', description: '', argumentHint: '', body: '', scope: 'project' };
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
    body: setting.template,
    scope: setting.scope,
  };
}

/** Trimmed wire input built from a valid form (never called with invalid form). */
export function customCommandInputFromForm(form: CustomCommandFormState): CustomCommandInput {
  const hint = form.argumentHint.trim();
  return {
    name: form.name.trim(),
    description: form.description.trim(),
    argument_hint: hint.length > 0 ? hint : null,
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

/** Validate every editor field; returns `{}` when the form can be saved. */
export function validateCustomCommandForm(form: CustomCommandFormState): CustomCommandFormErrors {
  const errors: CustomCommandFormErrors = {};
  const name = validateCommandName(form.name);
  if (name !== null) errors.name = name;
  const description = validateCommandDescription(form.description);
  if (description !== null) errors.description = description;
  const hint = validateCommandArgumentHint(form.argumentHint);
  if (hint !== null) errors.argumentHint = hint;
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

/** True when the template contains `$ARGUMENTS` or a `$1..$N` placeholder. */
export function customCommandTemplateUsesArguments(template: string): boolean {
  return /\$ARGUMENTS|\$\d+/.test(template);
}

/** `/name` — the slash form shown in lists and menus. */
export function customCommandSlashName(name: string): string {
  return `/${name}`;
}

/**
 * Expand a custom command template with the text typed after `/name`.
 *
 * OpenCode-compatible placeholders:
 * - `$ARGUMENTS` → the full argument text (trimmed);
 * - `$1`, `$2`, … → positional arguments split like MCP prompt arguments
 *   (whitespace separated, quoted strings kept whole; missing → empty).
 *
 * When the template has neither placeholder and the user typed arguments, the
 * arguments are appended after a blank line (so `/standup extra notes` never
 * loses text). Substitution is single-pass: inserted argument text is never
 * re-expanded. No shell interpolation (`!`cmd``) is performed.
 */
export function expandCustomCommandTemplate(template: string, argsText: string): string {
  const args = argsText.trim();
  const positional = args.length > 0 ? parseMcpPromptArguments(args) : [];
  let used = false;
  const output = template.replace(/\$ARGUMENTS|\$(\d+)/g, (match, digits: string | undefined) => {
    used = true;
    if (match === '$ARGUMENTS') return args;
    const index = Number.parseInt(digits ?? '', 10) - 1;
    return index >= 0 && index < positional.length ? (positional[index] as string) : '';
  });
  if (!used && args.length > 0) return `${output}\n\n${args}`.trim();
  return output.trim();
}

/** Result of matching a typed draft against the loaded custom commands. */
export interface CustomCommandDraftMatch {
  name: string;
  template: string;
  argsText: string;
}

const CUSTOM_COMMAND_DRAFT = /^\/([a-z0-9][a-z0-9_-]{0,31})(?:\s+([\s\S]*))?$/;

/**
 * Match a draft that starts with a **custom** slash command (`/name` or
 * `/name args…`) against the composer's current command list. Returns `null`
 * for ordinary text, built-ins, MCP prompts (`server:prompt`) and unknown
 * names, so every non-custom path stays exactly as it was. The popup still
 * prefills templates on selection; this handles a command typed directly and
 * sent with Enter (including `/name hello` after a Settings save).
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
  return { name, template: command.template, argsText: (match[2] ?? '').trim() };
}

/**
 * Whether a row can be opened in the editor: only valid, non-reserved names
 * are editable. Pre-existing hand-written files with reserved/invalid names
 * stay listed with an explanation and can be deleted instead.
 */
export function customCommandEditable(setting: CustomCommandSetting): boolean {
  return validateCommandName(setting.name) === null;
}
