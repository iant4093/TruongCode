// Pure custom-skill helpers (T86): editor validation mirroring the Rust host,
// list-row labels/previews and editability checks used by Settings → Skills.
//
// No React, DOM or Tauri here so every rule is unit-testable and shared by
// `SkillsPanel.tsx`.

import type {
  CompatibleSkillRow, CustomSkillInput, CustomSkillRow, CustomSkillScope, SettingsOverview,
} from '../contract';

/** Largest accepted skill id length (characters), mirroring the host. */
export const SKILL_ID_MAX_CHARS = 32;
/** Largest accepted one-line description (characters). */
export const SKILL_DESCRIPTION_MAX_CHARS = 240;
/** Largest accepted optional display name (characters). */
export const SKILL_DISPLAY_NAME_MAX_CHARS = 120;
/** Largest accepted instructions body (bytes, trimmed). */
export const SKILL_BODY_MAX_BYTES = 32 * 1024;

/**
 * Reserved skill ids a custom skill may not take (T86): names owned by the
 * skill machinery itself (`skill` is the tool name, `skills` the `@Skills`
 * group label). Mirrors `RESERVED_SKILL_NAMES` in `crates/integrations`.
 */
export const RESERVED_SKILL_IDS: readonly string[] = ['skill', 'skills'];

/** Editable state of the New/Edit skill dialog. */
export interface CustomSkillFormState {
  id: string;
  name: string;
  description: string;
  body: string;
  scope: CustomSkillScope;
}

/** Inline validation errors keyed by field. */
export interface CustomSkillFormErrors {
  id?: string;
  name?: string;
  description?: string;
  body?: string;
}

/** Initial form state: Project is the default scope for a new skill. */
export function emptyCustomSkillForm(): CustomSkillFormState {
  return { id: '', name: '', description: '', body: '', scope: 'project' };
}

/** Prefill the editor from an existing row (or the empty new-skill form). */
export function customSkillFormFromRow(row: CustomSkillRow | null): CustomSkillFormState {
  if (row === null) return emptyCustomSkillForm();
  return {
    id: row.id,
    // A display name equal to the id is the loader default; leave the optional
    // field blank so saving does not add a redundant `name` key.
    name: row.name === row.id ? '' : row.name,
    description: row.description ?? '',
    body: row.body,
    scope: row.scope,
  };
}

/** Trimmed wire input built from a valid form (never called with invalid form). */
export function customSkillInputFromForm(form: CustomSkillFormState): CustomSkillInput {
  const name = form.name.trim();
  return {
    id: form.id.trim(),
    name: name.length > 0 ? name : null,
    description: form.description.trim(),
    body: form.body.trim(),
    scope: form.scope,
  };
}

function isWindowsReservedDeviceName(name: string): boolean {
  const lower = name.toLowerCase();
  if (lower === 'con' || lower === 'prn' || lower === 'aux' || lower === 'nul') return true;
  return /^(?:com|lpt)[1-9]$/.test(lower);
}

export type CompatibleSkillControls = {
  current: boolean;
  locked: boolean;
  pending: boolean;
  busy: boolean;
  error: string | null;
  onSet: (enabled: boolean) => void;
};

// Mirror the host's display bounds. Paths are inert labels, never inputs to
// native editing or file-open actions, even for a hand-written skill.
const unsafeLabel = /[\p{Cc}\p{Cs}\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/u;
const hiddenFolder = /^(?:node_modules|vendor|target|dist|build|out|coverage|__pycache__|venv|bower_components)$/i;

function compatiblePath(path: string, id: string): boolean {
  if (typeof path !== 'string' || path.length > 1024 || unsafeLabel.test(path) ||
      /[:\\]/.test(path) || new TextEncoder().encode(path).length > 1024) return false;
  const [root, skills, ...parts] = path.split('/');
  if (!['.opencode', '.agents', '.claude'].includes(root) || skills !== 'skills') return false;
  if (parts.length === 1) return parts[0] === id + '.md';
  // Direct .opencode/skills/<id>/SKILL.md files belong to the native editor.
  return parts.length >= (root === '.opencode' ? 3 : 2) && parts.length <= 7 &&
    parts.at(-1) === 'SKILL.md' && parts.at(-2) === id &&
    parts.every((part) => part && !part.startsWith('.') && !/[. ]$/.test(part) && !hiddenFolder.test(part));
}

/** Null indicates missing or malformed metadata. Never display a partial list.
 * Discovery IDs can contain uppercase letters and dots, unlike new editor IDs. */
export function compatibleSkillRows(
  settings: Pick<SettingsOverview,
    'compatible_skills' | 'compatible_skills_blocked' | 'compatible_skill_rows' | 'custom_skill_rows'>,
): CompatibleSkillRow[] | null {
  if (settings.compatible_skills !== true || settings.compatible_skills_blocked !== false) return [];
  const rows = settings.compatible_skill_rows;
  if (!Array.isArray(rows) || rows.length > 64) return null;
  const seen = new Set(settings.custom_skill_rows?.map((row) => row.id.toLowerCase()));
  const result: CompatibleSkillRow[] = [];
  for (const row of rows) {
    if (!row || typeof row !== 'object') return null;
    const { id, name, path, autoinvoke } = row;
    if (typeof id !== 'string' || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(id) ||
        id.endsWith('.') || isWindowsReservedDeviceName(id.split('.')[0]) ||
        isReservedSkillId(id.toLowerCase()) || seen.has(id.toLowerCase()) ||
        typeof name !== 'string' || name.length > 240 || !name.trim() || unsafeLabel.test(name) ||
        [...name].length > SKILL_DISPLAY_NAME_MAX_CHARS || typeof autoinvoke !== 'boolean' ||
        !compatiblePath(path, id)) return null;
    seen.add(id.toLowerCase());
    result.push({ id, name, path, autoinvoke });
  }
  return result;
}

/** True when `id` is one of the reserved skill machinery names. */
export function isReservedSkillId(id: string): boolean {
  return RESERVED_SKILL_IDS.includes(id.trim());
}

/**
 * Format-only id validation (`[a-z0-9][a-z0-9_-]{0,31}`, no Windows device
 * names). Mirrors the host's `validate_skill_id_format`; used by Edit/Delete
 * enablement so a pre-existing hand-written reserved/invalid-id skill can still
 * be removed.
 */
export function skillIdFormatError(id: string): string | null {
  if (id.length === 0) return 'Enter a skill id.';
  if (!/^[a-z0-9]/.test(id)) {
    return `\`${id}\` is not a valid skill id: use lowercase letters, numbers, \`-\` or \`_\`, starting with a letter or number.`;
  }
  if (!/^[a-z0-9_-]+$/.test(id)) {
    return `\`${id}\` is not a valid skill id: use lowercase letters, numbers, \`-\` or \`_\`, starting with a letter or number.`;
  }
  if (id.length > SKILL_ID_MAX_CHARS) {
    return `Skill ids can be at most ${SKILL_ID_MAX_CHARS} characters.`;
  }
  if (isWindowsReservedDeviceName(id)) {
    return `\`${id}\` is a reserved filename on Windows; choose another id.`;
  }
  return null;
}

/** Id validation for saving: format rules plus the reserved id list. */
export function validateSkillId(id: string): string | null {
  const trimmed = id.trim();
  if (trimmed !== id && trimmed.length === 0) return 'Enter a skill id.';
  const format = skillIdFormatError(trimmed);
  if (format !== null) return format;
  if (RESERVED_SKILL_IDS.includes(trimmed)) {
    return `\`${trimmed}\` is a reserved skill id (used by the skill tool and @Skills list). Choose another id.`;
  }
  return null;
}

/** Optional one-line display name (≤120 characters, no control characters). */
export function validateSkillDisplayName(name: string): string | null {
  const trimmed = name.trim();
  if (trimmed.length === 0) return null;
  if (trimmed.length > SKILL_DISPLAY_NAME_MAX_CHARS) {
    return `Keep the display name to ${SKILL_DISPLAY_NAME_MAX_CHARS} characters or fewer (currently ${trimmed.length}).`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) {
    return 'The display name must be a single line without control characters.';
  }
  return null;
}

/** Required one-line description (≤240 characters, no control characters). */
export function validateSkillDescription(description: string): string | null {
  const trimmed = description.trim();
  if (trimmed.length === 0) return 'Enter a short description for the skill.';
  if (trimmed.length > SKILL_DESCRIPTION_MAX_CHARS) {
    return `Keep the description to ${SKILL_DESCRIPTION_MAX_CHARS} characters or fewer (currently ${trimmed.length}).`;
  }
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(trimmed)) {
    return 'The description must be a single line without control characters.';
  }
  return null;
}

/** UTF-8 byte length of an instructions body (mirrors the host's 32 KiB cap). */
export function skillBodyByteLength(body: string): number {
  return new TextEncoder().encode(body).length;
}

/** Required instructions body (non-empty, ≤32 KiB, no NUL bytes). */
export function validateSkillBody(body: string): string | null {
  const trimmed = body.trim();
  if (trimmed.length === 0) return 'Enter the instructions for the skill.';
  if (trimmed.includes('\u0000')) return 'The instructions cannot contain NUL bytes.';
  const bytes = skillBodyByteLength(trimmed);
  if (bytes > SKILL_BODY_MAX_BYTES) {
    return `The instructions are ${bytes} bytes; the maximum is 32 KiB (${SKILL_BODY_MAX_BYTES} bytes).`;
  }
  return null;
}

/** Validate every editor field; returns `{}` when the form can be saved. */
export function validateCustomSkillForm(form: CustomSkillFormState): CustomSkillFormErrors {
  const errors: CustomSkillFormErrors = {};
  const id = validateSkillId(form.id);
  if (id !== null) errors.id = id;
  const name = validateSkillDisplayName(form.name);
  if (name !== null) errors.name = name;
  const description = validateSkillDescription(form.description);
  if (description !== null) errors.description = description;
  const body = validateSkillBody(form.body);
  if (body !== null) errors.body = body;
  return errors;
}

/** True when `errors` has no field keys. */
export function customSkillFormHasErrors(errors: CustomSkillFormErrors): boolean {
  return Object.keys(errors).length > 0;
}

/** Human scope label (`Project` / `Global`). */
export function customSkillScopeLabel(scope: CustomSkillScope): string {
  return scope === 'project' ? 'Project' : 'Global';
}

/** List description: the explicit frontmatter description, else a quiet fallback. */
export function customSkillDescription(row: CustomSkillRow): string {
  const explicit = row.description?.trim() ?? '';
  return explicit.length > 0 ? explicit : 'No description yet — edit to add one.';
}

/** Single-line truncated instructions preview for list rows (whitespace collapsed). */
export function customSkillBodyPreview(body: string, maxChars = 140): string {
  const collapsed = body.replace(/\s+/g, ' ').trim();
  if (collapsed.length <= maxChars) return collapsed;
  return `${collapsed.slice(0, Math.max(0, maxChars - 1)).trimEnd()}…`;
}

/** True when the skill id is a valid, non-reserved id the editor may save. */
export function customSkillEditable(row: CustomSkillRow): boolean {
  return skillIdFormatError(row.id) === null && !isReservedSkillId(row.id);
}

/** Human label for a row's display name when it differs from the id. */
export function customSkillDisplayName(row: CustomSkillRow): string | null {
  return row.name.trim().length > 0 && row.name !== row.id ? row.name : null;
}

/** Where a new skill will be written for the given scope + (possibly empty) id. */
export function customSkillTargetPath(scope: CustomSkillScope, id: string, workspaceHint = ''): string {
  const trimmed = id.trim();
  const leaf = trimmed.length > 0 ? `${trimmed}/SKILL.md` : '<id>/SKILL.md';
  if (scope === 'global') return `skills/${leaf}`;
  return workspaceHint.length > 0
    ? `${workspaceHint}/.opencode/skills/${leaf}`
    : `.opencode/skills/${leaf}`;
}
