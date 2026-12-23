import { useLayoutEffect, useMemo, useState } from 'react';
import type { HomeSession } from '../contract';
import { quickScopeRows } from './quickSwitch';
import type { ReferenceInventory } from './sessionReference';
import { readSessionState, SESSION_STATE_STORAGE_KEY, type SessionUiState } from './sessionState';

/** Intersect the live inventory with current visibility in shared preferences.
 * Never render stale titles while storage is missing or cannot be read. */
export function useQuickVisibility(enabled: boolean, archived = false) {
  const [stored, setStored] = useState<Pick<SessionUiState, 'hidden' | 'archived'> | null>(null);
  useLayoutEffect(() => {
    if (!enabled) {
      setStored(null);
      return;
    }
    const refresh = (event?: Event) => {
      if (event instanceof StorageEvent && event.key !== null && event.key !== SESSION_STATE_STORAGE_KEY) return;
      const latest = readSessionState();
      setStored(latest && { archived: latest.archived, hidden: latest.hidden });
    };
    refresh();
    window.addEventListener('storage', refresh);
    window.addEventListener('focus', refresh);
    return () => {
      window.removeEventListener('storage', refresh);
      window.removeEventListener('focus', refresh);
    };
  }, [enabled, archived]);
  return stored;
}

export function useQuickSwitchRows(
  enabled: boolean, archived: boolean, rows: readonly HomeSession[] | undefined,
  inventory?: ReferenceInventory, blocked?: string,
) {
  const stored = useQuickVisibility(enabled, archived);
  const status = !enabled ? null : blocked || (inventory?.loading ? 'Checking sessions…'
    : !stored || inventory?.error || !inventory?.source ? 'Could not verify these sessions.' : null);
  const filtered = useMemo(() => {
    if (!enabled || status || !inventory || !stored || !rows) return [];
    const hidden = new Set(stored.hidden);
    const saved = new Set(stored.archived);
    return quickScopeRows(rows, inventory, archived)
      .filter((row) => !hidden.has(row.id) && saved.has(row.id) === archived);
  }, [enabled, status, inventory, stored, rows, archived]);
  return { filtered, status };
}
