import type { HomeSession } from '../contract';
import { quickCandidates } from './homeQuick';
import { defaultBindings, type EffectiveKeymap } from './keymap';
import { normalizeSessionId } from './sessionMentions';
import type { ReferenceInventory } from './sessionReference';
import type { SearchTarget } from './search';

export function quickMessageKey(target: SearchTarget): string {
  return `message:${target.sessionId}:${target.createdAt}:${target.messageId}`;
}

/** The archived list can include local rows outside the recent page.
 * Mutating one without opening it needs its exact owner in that project's
 * board or in the current verified overview. Never trust a search row alone. */
export function quickArchiveOwner(row: HomeSession, inventory: ReferenceInventory): boolean {
  const { board, source } = inventory;
  if (!source || typeof row.title !== 'string' || !Number.isSafeInteger(row.updated_at) ||
      quickScopeRows([row], inventory, true).length !== 1) return false;
  const running = source.running_session_ids;
  if (running !== undefined && !Array.isArray(running)) return false;
  for (const value of running ?? []) {
    const id = normalizeSessionId(value);
    if (!id || id === row.id) return false;
  }
  const recent = source.sessions.filter(item => normalizeSessionId(item.id) === row.id);
  const local = board.sessions.filter(item => normalizeSessionId(item.id) === row.id);
  if (recent.length > 1 || local.length > 1 || recent.some(item => item.id !== row.id) ||
      local.some(item => item.id !== row.id)) return false;
  const target = row.workspace_path === board.workspacePath ? local[0] : recent[0];
  return target?.id === row.id && target.created_at === row.created_at &&
    target.title === row.title && target.updated_at === row.updated_at;
}

export const QUICK_SCOPES = ['quick', 'sessions', 'projects', 'commands', 'archived'] as const;
export type QuickScope = typeof QUICK_SCOPES[number];
export const SCOPE_LABELS: Record<QuickScope, string> = {
  quick: 'All', sessions: 'Sessions', projects: 'Projects', commands: 'Commands', archived: 'Archived',
};

/** Native text editing wins inside a query, on selections, and for mixed
 * direction text. Archived always requires explicitly activating its tab. */
export function edgeScope(
  scope: QuickScope,
  key: string,
  input: Pick<HTMLInputElement, 'selectionStart' | 'selectionEnd' | 'value'>,
  rtl: boolean,
  repeat: boolean,
): QuickScope | null {
  if (key !== 'ArrowLeft' && key !== 'ArrowRight') return null;
  const { selectionStart, selectionEnd, value } = input;
  const step = (key === 'ArrowRight') !== rtl ? 1 : -1;
  if (selectionStart !== selectionEnd || selectionStart !== (step === 1 ? value.length : 0) ||
      (repeat && value) || /[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u.test(value)) return null;
  for (const char of value) {
    if (!/\p{L}/u.test(char)) continue;
    const reversed = /[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff\u{10800}-\u{10fff}\u{1e800}-\u{1efff}]/u.test(char);
    if (rtl !== reversed) return null;
  }
  return stepScope(scope, step === -1, !repeat);
}

export function stepScope(scope: QuickScope, backward: boolean, wrap = true): QuickScope | null {
  const next = QUICK_SCOPES.indexOf(scope) + (backward ? -1 : 1);
  if (next >= 0 && next < QUICK_SCOPES.indexOf('archived')) return QUICK_SCOPES[next]!;
  if (!wrap) return null;
  return backward ? 'commands' : 'quick';
}

/** The switcher borrows the standard tab pair only when neither direction
 * has been customized. A reassigned chord belongs to its new action. */
export function defaultScopeKeys(keymap?: EffectiveKeymap): boolean {
  if (!keymap) return true;
  return (['nextTab', 'prevTab'] as const).every(action => {
    const expected = defaultBindings(action, keymap.isMac);
    const keys = keymap.bindings[action];
    return keys.length === expected.length &&
      expected.every((key, i) => key === keys[i] && keymap.byChord[key] === action);
  });
}

/** Recent global and project-specific rows can have overlapping IDs. The
 * selected owner must agree everywhere it is already known. Local rows may
 * be older than the bounded Home list. */
export function quickScopeRows(
  rows: readonly HomeSession[],
  inventory: ReferenceInventory,
  archived = false,
): HomeSession[] {
  const { board, source, loading, error } = inventory;
  if (!source || loading || error) return [];
  const known = new Map<string, HomeSession | null>();
  for (const row of source.sessions) known.set(row.id, known.has(row.id) ? null : row);
  const excluded = new Set([...inventory.hidden, ...inventory.pending]);
  const archive = new Set(inventory.archived);
  return quickCandidates({ ...source, sessions: [...rows] }, board, rows).filter((row) => {
    const before = known.get(row.id);
    return before !== null && !excluded.has(row.id) && archive.has(row.id) === archived &&
      (!before || (before.parent_id === null && before.workspace_path === row.workspace_path &&
        before.created_at === row.created_at));
  });
}
