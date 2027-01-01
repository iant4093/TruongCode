// T96 — terminal shell + font-size preferences: pure helpers shared by
// Settings → Preferences, the terminal panel and the preference parser.
//
// The shell choice is a *curated* allowlist only (`default` = `$SHELL`, plus
// `zsh`/`bash`/`sh` on Unix and `pwsh`/`powershell`/`cmd`/`gitbash`/`wsl` on Windows). The
// backend validates the same allowlist independently — nothing here can ever
// make the host run an arbitrary command string. Open terminals keep the shell
// they were started with; new tabs use the current preference.
//
// Font size is an integer 11–20 px (default 13, matching the previous xterm
// default closely) applied live to every mounted xterm instance.

import type { TerminalShellInfo } from '../contract';

/** Curated shell ids persisted in preferences (superset across platforms). */
export type TerminalShellId =
  | 'default'
  | 'zsh'
  | 'bash'
  | 'sh'
  | 'pwsh'
  | 'powershell'
  | 'cmd'
  | 'gitbash'
  | 'wsl';

export type WindowsPromptMarks = Readonly<
  Record<'pwsh' | 'powershell' | 'cmd', boolean> & Partial<Record<'gitbash' | 'wsl', boolean>>
>;
export type TerminalLaunchChoice = TerminalShellId | { id: TerminalShellId; marks: WindowsPromptMarks };

/** Default can resolve to any curated Windows shell. Only the host knows
 * which executable was reviewed, so never infer it from display labels. */
export function terminalLaunchChoice(id: TerminalShellId, requested?: WindowsPromptMarks): TerminalLaunchChoice {
  const marks = {
    pwsh: requested?.pwsh === true,
    powershell: requested?.powershell === true,
    cmd: requested?.cmd === true,
  };
  // WSL and Git Bash require an explicit selection. A default launch never uses them.
  if (id === 'gitbash' || id === 'wsl') {
    return requested?.[id] === true ? { id, marks: { ...marks, [id]: true } } : id;
  }
  if (id === 'default') return Object.values(marks).some(Boolean) ? { id, marks } : id;
  if (id === 'pwsh' || id === 'powershell' || id === 'cmd') return marks[id] ? { id, marks } : id;
  return id;
}

/** Every shell id a preference may contain, in canonical display order. */
export const TERMINAL_SHELL_IDS: readonly TerminalShellId[] = [
  'default',
  'zsh',
  'bash',
  'sh',
  'pwsh',
  'powershell',
  'cmd',
  'gitbash',
  'wsl',
];

/** `default` resolves `$SHELL` (Unix) or pwsh → powershell → cmd (Windows). */
export const DEFAULT_TERMINAL_SHELL: TerminalShellId = 'default';

/** Terminal font size bounds (px) and default. */
export const TERMINAL_FONT_SIZE_MIN = 11;
export const TERMINAL_FONT_SIZE_MAX = 20;
export const TERMINAL_FONT_SIZE_DEFAULT = 13;

/** Selectable font sizes, ascending. */
export const TERMINAL_FONT_SIZE_OPTIONS: readonly number[] = Array.from(
  { length: TERMINAL_FONT_SIZE_MAX - TERMINAL_FONT_SIZE_MIN + 1 },
  (_, index) => TERMINAL_FONT_SIZE_MIN + index,
);

/** Helper under the shell select (T96 copy). */
export const TERMINAL_SHELL_NOTE =
  'Applies to new terminal tabs. Open terminals keep their shell.';

/** Helper under the font-size control. */
export const TERMINAL_FONT_SIZE_NOTE =
  'Applies live to open terminals and new tabs.';

/** True for a known curated shell id (anything else is rejected at parse). */
export function isTerminalShellId(value: unknown): value is TerminalShellId {
  return (
    typeof value === 'string' &&
    (TERMINAL_SHELL_IDS as readonly string[]).includes(value)
  );
}

/** Validate a persisted shell preference; unknown/missing values → `default`. */
export function normalizeTerminalShell(value: unknown): TerminalShellId {
  return isTerminalShellId(value) ? value : DEFAULT_TERMINAL_SHELL;
}

/**
 * Clamp a numeric font size into the 11–20 integer range. Non-finite values
 * fall back to the default; fractional finite values round to the nearest px.
 */
export function clampTerminalFontSize(value: number): number {
  if (!Number.isFinite(value)) return TERMINAL_FONT_SIZE_DEFAULT;
  return Math.min(
    TERMINAL_FONT_SIZE_MAX,
    Math.max(TERMINAL_FONT_SIZE_MIN, Math.round(value)),
  );
}

/** Validate a persisted font size: numbers clamp, anything else → default. */
export function normalizeTerminalFontSize(value: unknown): number {
  return typeof value === 'number'
    ? clampTerminalFontSize(value)
    : TERMINAL_FONT_SIZE_DEFAULT;
}

/** Step the font size by `delta` px, clamped to 11–20. */
export function stepTerminalFontSize(current: number, delta: number): number {
  const base = clampTerminalFontSize(current);
  const step = Number.isFinite(delta) ? Math.round(delta) : 0;
  return clampTerminalFontSize(base + step);
}

/** Human label for a font-size value (`13 px`). */
export function terminalFontSizeLabel(size: number): string {
  return `${clampTerminalFontSize(size)} px`;
}

function cleanShellText(value: unknown): string {
  if (typeof value !== 'string') return '';
  return value
    .replace(/[\u0000-\u001f\u007f-\u009f]/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
}

/**
 * Defensively validate a `list_terminal_shells` payload: keep only allowlisted
 * ids (deduped, canonical order), coerce `available` to a strict boolean,
 * sanitize control characters and cap the display length of labels/paths.
 * Unknown shells returned by a buggy/old host are dropped before reaching the
 * UI; a malformed payload becomes an empty list.
 */
export function sanitizeTerminalShells(raw: unknown): TerminalShellInfo[] {
  if (!Array.isArray(raw)) return [];
  const rows: TerminalShellInfo[] = [];
  const seen = new Set<TerminalShellId>();
  for (const entry of raw) {
    if (typeof entry !== 'object' || entry === null || Array.isArray(entry)) continue;
    const record = entry as Record<string, unknown>;
    const id = record.id;
    if (!isTerminalShellId(id) || seen.has(id)) continue;
    seen.add(id);
    const label = cleanShellText(record.label).slice(0, 200) || id;
    const cleanedPath = cleanShellText(record.path).slice(0, 300);
    rows.push({
      id,
      label,
      available: record.available === true,
      path: cleanedPath.length > 0 ? cleanedPath : null,
    });
  }
  return rows.sort(
    (left, right) =>
      TERMINAL_SHELL_IDS.indexOf(left.id as TerminalShellId) -
      TERMINAL_SHELL_IDS.indexOf(right.id as TerminalShellId),
  );
}

/**
 * Shell id new terminal tabs should request.
 *
 * - `default` always stays `default`.
 * - A preference is used only when the loaded host list confirms the shell is
 *   available. Before the list has loaded (`null`/`undefined`), after a load
 *   error, or when the row is absent/unavailable, it falls back to `default`
 *   (`$SHELL`) — new tabs still open instead of surfacing a stale-shell error.
 *   The terminal panel waits for a non-default preference's list before
 *   auto-creating its first tab; explicit user actions still hit the host
 *   allowlist, which rejects unavailable/invalid ids cleanly.
 */
export function effectiveTerminalShell(
  preferred: TerminalShellId,
  shells: readonly TerminalShellInfo[] | null | undefined,
): TerminalShellId {
  const wanted = normalizeTerminalShell(preferred);
  if (wanted === 'default') return 'default';
  if (shells === null || shells === undefined) return 'default';
  const row = shells.find((shell) => shell.id === wanted);
  return row !== undefined && row.available ? wanted : 'default';
}

/** True when the persisted preference is known to be unavailable on this host. */
export function terminalShellUnavailable(
  preferred: TerminalShellId,
  shells: readonly TerminalShellInfo[] | null | undefined,
): boolean {
  const wanted = normalizeTerminalShell(preferred);
  if (wanted === 'default' || shells === null || shells === undefined) return false;
  const row = shells.find((shell) => shell.id === wanted);
  return row === undefined || !row.available;
}

/** Explanation shown when a stale persisted shell falls back to Default. */
export function terminalShellFallbackNote(
  preferred: TerminalShellId,
  shells: readonly TerminalShellInfo[] | null | undefined,
): string | null {
  if (!terminalShellUnavailable(preferred, shells)) return null;
  return `${preferred === 'gitbash' ? 'Git Bash' : preferred === 'wsl' ? 'WSL' : preferred} isn't available here — new terminals use Default.`;
}

/** `default` row summary shown under the shell select. */
export function defaultShellSummary(
  shells: readonly TerminalShellInfo[] | null | undefined,
): string {
  const row = shells?.find((shell) => shell.id === 'default');
  if (row === undefined) return 'Default shell is unresolved.';
  if (!row.available) return 'Default shell was not found on this system.';
  if (row.path !== null && row.path.length > 0) {
    return `Default resolves to ${row.path}.`;
  }
  return `${row.label}.`;
}

/** Option label for the shell select; unavailable shells are clearly marked. */
export function terminalShellOptionLabel(
  shell: Pick<TerminalShellInfo, 'id' | 'label' | 'available'>,
): string {
  const base = shell.id === 'default' ? shell.label || 'Default' :
    shell.id === 'gitbash' ? 'Git Bash' :
    shell.id === 'wsl' ? (shell.available ? 'WSL (default distribution)' : 'WSL') : shell.label || shell.id;
  if (shell.available || shell.id === 'default') return base;
  return `${base} (not available)`;
}
