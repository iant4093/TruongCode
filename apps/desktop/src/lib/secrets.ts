// T107: pure helpers for Settings → Secrets. The Rust host is authoritative for
// validation; these mirror its rules so the editor can show inline errors
// before an IPC round-trip. Nothing here ever stores, logs or reads a secret
// value beyond the form state passed in by the caller.
import type { EnvSecretDto, EnvSecretScope, EnvSecretsOverview } from '../contract';

/** Maximum secret name length in bytes (`[A-Z][A-Z0-9_]{0,63}`). */
export const SECRET_NAME_MAX_CHARS = 64;

/** Maximum secret value size in bytes (16 KiB). */
export const SECRET_VALUE_MAX_BYTES = 16 * 1024;

/** Maximum secrets per scope (global, and each project bucket). */
export const SECRETS_PER_SCOPE_MAX = 100;

/** Uppercase POSIX identifier accepted as a secret name. */
export const SECRET_NAME_PATTERN = /^[A-Z][A-Z0-9_]{0,63}$/;

/** Fixed dots shown in place of a value. Values are never prefilled or listed. */
export const MASKED_SECRET_VALUE = '••••••••';

/**
 * Reserved/dangerous environment variable names (mirrors
 * `RESERVED_ENV_SECRET_NAMES` in `crates/integrations/src/env_secrets.rs`).
 * Ordinary `*_API_KEY` / `*_TOKEN` / `*_SECRET` / `*_PASSWORD` names are not
 * reserved.
 */
export const RESERVED_SECRET_NAMES: readonly string[] = [
  'PATH',
  'HOME',
  'SHELL',
  'USER',
  'LOGNAME',
  'PWD',
  'OLDPWD',
  'IFS',
  'ENV',
  'BASH_ENV',
  'BASHOPTS',
  'SHELLOPTS',
  'BASH_XTRACEFD',
  'BASH_COMPAT',
  'PROMPT_COMMAND',
  'PROMPT_DIRTRIM',
  'PS1',
  'PS2',
  'PS3',
  'PS4',
  'TMPDIR',
  'TMP',
  'TEMP',
  'TERM',
  'SHLVL',
  'CDPATH',
  'GLOBIGNORE',
  'HISTFILE',
  'HISTSIZE',
  'HISTFILESIZE',
  'MAIL',
  'MAILPATH',
  'ZDOTDIR',
  'NODE_OPTIONS',
  'NODE_PATH',
  'NODE_EXTRA_CA_CERTS',
  'PYTHONSTARTUP',
  'PYTHONPATH',
  'PYTHONHOME',
  'PYTHONINSPECT',
  'PERL5OPT',
  'PERL5LIB',
  'RUBYOPT',
  'RUBYLIB',
  'GIT_SSH_COMMAND',
  'GIT_SSH',
  'GIT_EXEC_PATH',
  'GIT_CONFIG_GLOBAL',
  'GIT_CONFIG_SYSTEM',
  'GIT_CONFIG_NOSYSTEM',
  'LESSOPEN',
  'LESSCLOSE',
  'OPENCODE_SESSION_ID',
  'OPENCODE_PASSWORD',
  'OPENCODE_FLAGS',
  'OPENCODE_CONFIG',
];

/** Prefixes of reserved environment variable names. */
export const RESERVED_SECRET_PREFIXES: readonly string[] = [
  'LD_',
  'DYLD_',
  'XDG_',
  'OPENCODE_',
  'TRUONGCODE_',
  'BASH_FUNC_',
];

/** Display metadata for each scope. */
export const SECRET_SCOPE_META: Record<
  EnvSecretScope,
  { id: EnvSecretScope; label: string; hint: string }
> = {
  project: {
    id: 'project',
    label: 'Project',
    hint: 'Only this workspace. Overrides a global secret with the same name.',
  },
  global: {
    id: 'global',
    label: 'Global',
    hint: 'Every workspace. A project secret with the same name overrides it.',
  },
};

/** Human label for a scope (`Project` / `Global`). */
export function secretScopeLabel(scope: EnvSecretScope): string {
  return SECRET_SCOPE_META[scope]?.label ?? scope;
}

/** Whether `name` is reserved for the shell/process environment. */
export function isReservedSecretName(name: string): boolean {
  return (
    RESERVED_SECRET_NAMES.includes(name) ||
    RESERVED_SECRET_PREFIXES.some((prefix) => name.startsWith(prefix))
  );
}

/** A safe example name suggested when the user picks a reserved name. */
export function reservedSecretSuggestion(name: string): string {
  if (name.startsWith('LD_') || name.startsWith('DYLD_')) return 'APP_LD_PRELOAD';
  if (name.startsWith('OPENCODE_')) return 'OPENCODE_APP_TOKEN';
  if (name.startsWith('TRUONGCODE_')) return 'TRUONGCODE_APP_TOKEN';
  if (name.startsWith('XDG_')) return 'XDG_APP_SETTING';
  return 'APP_API_KEY';
}

/**
 * Validate a secret name. Returns an error message, or `null` when valid.
 * Mirrors the host: exact name, no trimming; `[A-Z][A-Z0-9_]{0,63}`; not
 * reserved.
 */
export function validateSecretName(name: string): string | null {
  if (name.length === 0) return 'Enter a name for the secret.';
  if (!SECRET_NAME_PATTERN.test(name)) {
    return 'Use uppercase letters, digits and underscores, starting with a letter (for example DEPLOY_TOKEN).';
  }
  if (isReservedSecretName(name)) {
    return `${name} is reserved for the shell environment. Choose a dedicated name such as ${reservedSecretSuggestion(name)}.`;
  }
  return null;
}

/** UTF-8 byte length of a string (the host caps the encoded value at 16 KiB). */
export function secretValueByteLength(value: string): number {
  return new TextEncoder().encode(value).length;
}

/**
 * Validate a secret value. Returns an error message, or `null` when valid.
 * Mirrors the host: non-empty, not all whitespace, ≤16 KiB, no NUL; the value
 * is never trimmed.
 */
export function validateSecretValue(value: string): string | null {
  if (value.length === 0) return 'Enter a secret value.';
  if (value.trim().length === 0) return 'The value cannot be only whitespace.';
  if (value.includes('\0')) return 'The value cannot contain a NUL character.';
  if (secretValueByteLength(value) > SECRET_VALUE_MAX_BYTES) {
    return 'The value is too large (max 16 KiB).';
  }
  return null;
}

/** Editor form state. `value` lives only in the open modal and is cleared on close/save. */
export interface SecretFormState {
  name: string;
  value: string;
  scope: EnvSecretScope;
}

/** Inline errors for the secret editor (absent key = no error). */
export interface SecretFormErrors {
  name?: string;
  value?: string;
}

/**
 * Validate the add/rotate form. On rotate (`editing`), the name is locked and
 * the value is a *new* value for the same name/scope.
 */
export function validateSecretForm(
  form: SecretFormState,
  options: { editing: boolean },
): SecretFormErrors {
  const errors: SecretFormErrors = {};
  if (!options.editing) {
    const nameError = validateSecretName(form.name);
    if (nameError !== null) errors.name = nameError;
  }
  const valueError = options.editing
    ? form.value.length === 0
      ? 'Enter a new value to rotate this secret.'
      : validateSecretValue(form.value)
    : validateSecretValue(form.value);
  if (valueError !== null) errors.value = valueError;
  return errors;
}

/** Whether the form has at least one validation error. */
export function secretFormHasErrors(errors: SecretFormErrors): boolean {
  return errors.name !== undefined || errors.value !== undefined;
}

/**
 * Whether saving `name` in `scope` would rotate an existing secret (the host
 * treats set as create-or-rotate). Used for the inline "will rotate" hint.
 */
export function secretWillRotate(
  overview: Pick<EnvSecretsOverview, 'global' | 'project'> | null,
  name: string,
  scope: EnvSecretScope,
): boolean {
  if (overview === null || name.length === 0) return false;
  const rows = scope === 'global' ? overview.global : overview.project;
  return rows.some((row) => row.name === name);
}

/** Whether a project secret with this name shadows a global one. */
export function secretOverridesGlobal(
  overview: Pick<EnvSecretsOverview, 'global'> | null,
  name: string,
): boolean {
  return overview !== null && overview.global.some((row) => row.name === name);
}

/** Whether the scope is at its 100-secret cap for a new (non-existing) name. */
export function secretScopeAtCapacity(
  overview: Pick<EnvSecretsOverview, 'global' | 'project' | 'max_per_scope'> | null,
  name: string,
  scope: EnvSecretScope,
): boolean {
  if (overview === null) return false;
  const rows = scope === 'global' ? overview.global : overview.project;
  if (rows.some((row) => row.name === name)) return false;
  return rows.length >= overview.max_per_scope;
}

/** Stable React/test key for a secret row. */
export function secretRowKey(row: Pick<EnvSecretDto, 'name' | 'scope'>): string {
  return `${row.scope}:${row.name}`;
}

/**
 * Row label for the last update: `Updated just now`, `Updated 5m ago`,
 * `Updated 2h ago`, `Updated 3d ago`, then `Updated 2026-12-16`.
 */
export function secretUpdatedLabel(updatedAt: number, now: number = Date.now()): string {
  if (!Number.isFinite(updatedAt) || updatedAt <= 0) return 'Updated —';
  const diff = Math.max(0, now - updatedAt);
  const minute = 60_000;
  const hour = 60 * minute;
  const day = 24 * hour;
  if (diff < minute) return 'Updated just now';
  if (diff < hour) return `Updated ${Math.floor(diff / minute)}m ago`;
  if (diff < day) return `Updated ${Math.floor(diff / hour)}h ago`;
  if (diff < 7 * day) return `Updated ${Math.floor(diff / day)}d ago`;
  const date = new Date(updatedAt);
  if (Number.isNaN(date.getTime())) return 'Updated —';
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const dayOfMonth = String(date.getDate()).padStart(2, '0');
  return `Updated ${year}-${month}-${dayOfMonth}`;
}

/** The write-only helper line shown under the value field. */
export function secretInjectionHint(name: string): string {
  const display = name.trim().length > 0 ? name.trim() : 'NAME';
  return `Injected into shell commands as $${display}. Values are write-only and never shown again.`;
}

/** Counts shown in the toolbar. */
export function secretCounts(overview: Pick<EnvSecretsOverview, 'global' | 'project'>): {
  total: number;
  global: number;
  project: number;
} {
  return {
    total: overview.global.length + overview.project.length,
    global: overview.global.length,
    project: overview.project.length,
  };
}

/** Sorted rows for rendering a section (host already sorts; keep it defensive). */
export function sortedSecretRows(rows: readonly EnvSecretDto[]): EnvSecretDto[] {
  return [...rows].sort((left, right) =>
    left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
  );
}
