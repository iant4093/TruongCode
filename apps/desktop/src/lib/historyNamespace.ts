// This module must not import contract.ts or a key owner. Each window binds
// once before importing App, SettingsWindow or ChatWindow. In particular, the
// renderer cannot switch histories by changing its URL or a saved preference.
const histories = 'truongcode.history.v1.';
let prefix: string | null | undefined;

export async function bindHistoryStorage(read: () => Promise<unknown>) {
  if (prefix !== undefined) throw new Error('History storage is already bound.');
  // Leave the window blocked if the native request fails or is malformed.
  prefix = null;
  const namespace = await read();
  if (namespace === null) prefix = '';
  else if (typeof namespace === 'string' && /^[0-9a-f]{64}$/.test(namespace)) {
    prefix = histories + namespace + '.';
  } else throw new Error('History storage is unavailable.');
}

function currentPrefix(): string {
  if (prefix === undefined) {
    // Plain browser utilities can run standalone. A native document must
    // never implicitly select the default, even on an accidental eager import.
    if (typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window) {
      throw new Error('History storage was read before startup.');
    }
    prefix = '';
  }
  if (prefix === null) throw new Error('History storage is unavailable.');
  return prefix;
}

/** Resolve a versioned persistent key, Web Lock or IndexedDB name. */
export function historyKey(name: string): string {
  return currentPrefix() + name;
}

/** Most listeners match a specific historyKey. Only needed for listeners
 * which must invalidate on any write to this history, including a clear. */
export function currentHistoryWrite(key: string | null): boolean {
  const base = currentPrefix();
  return key === null || (base ? key.startsWith(base) : !key.startsWith(histories));
}
