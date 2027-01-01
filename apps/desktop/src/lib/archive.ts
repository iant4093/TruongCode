// Native rows are explicit overrides, including false. An absent row leaves
// the existing desktop preference alone so older archives remain available.
import type { SessionUiState } from './sessionState';
import { normalizeSessionId } from './sessionMentions';

export function mergeSessionArchives(
  current: SessionUiState,
  overrides: Record<string, boolean>,
  protectedIds?: ReadonlySet<string>,
): SessionUiState {
  if (!overrides || typeof overrides !== 'object' || Array.isArray(overrides)) return current;
  const archived = new Set(current.archived);
  let changed = false;
  for (const [id, value] of Object.entries(overrides)) {
    if (typeof value !== 'boolean' || !id || id.trim() !== id || protectedIds?.has(id)) continue;
    if (archived.has(id) === value) continue;
    if (value) archived.add(id);
    else archived.delete(id);
    changed = true;
  }
  return changed ? { ...current, archived: [...archived] } : current;
}

/** Order writes per chat. A read must ignore every id written during its
 * lifetime, even if the write has already settled by the time it returns. */
export class ArchiveSync {
  private writes = new Map<string, Promise<void>>();
  private localOnly = new Set<string>();
  private read: Set<string> | null = null;
  private pending = Promise.resolve();
  private lifetime = 0;

  constructor(
    private load: () => Promise<Record<string, boolean>>,
    private persist: (id: string, archived: boolean) => Promise<void>,
  ) {}

  refresh(commit: (values: Record<string, boolean>, protectedIds: ReadonlySet<string>) => void) {
    const protectedIds = new Set([...this.writes.keys(), ...this.localOnly]);
    this.read = protectedIds;
    this.pending = (async () => {
      let values: Record<string, boolean>;
      try {
        values = await this.load();
      } catch {
        // Offline or older host. The local overlay is already loaded.
        return;
      }
      if (this.read === protectedIds) commit(values, protectedIds);
    })();
    return this.pending;
  }

  async beforePrune() {
    // Protect native-only archives from legacy empty-session cleanup. No
    // other startup work waits for the optional IPC call.
    let pending;
    do {
      pending = this.pending;
      await pending;
    } while (this.pending !== pending);
    // Unmount invalidates the read as well as any deferred cleanup.
    return this.read !== null;
  }

  invalidate() {
    this.read = null;
    this.lifetime++;
  }

  set(id: string, archived: boolean) {
    this.read?.add(id);
    const previous = this.writes.get(id) ?? Promise.resolve();
    const write = previous.then(async () => {
      try {
        await this.persist(id, archived);
        this.localOnly.delete(id);
      } catch {
        // Keep the optimistic localStorage value through later refreshes.
        // A subsequent successful change returns this id to native sync.
        this.localOnly.add(id);
      }
    });
    this.writes.set(id, write);
    return write.then(() => {
      if (this.writes.get(id) !== write) return;
      this.writes.delete(id);
      return !this.localOnly.has(id);
    });
  }

  /** An older desktop could archive locally before native overrides existed.
   * Only a fresh, complete read can distinguish that from a later unarchive.
   * Reserve this row just like a replay so prior writes finish first. */
  async review(id: string): Promise<true | 'legacy' | null> {
    if (normalizeSessionId(id) !== id) return null;
    const lifetime = this.lifetime;
    let proof: true | 'legacy' | null = null;
    const current = await this.replay([id], async () => {
      if (this.lifetime !== lifetime) return false;
      const values = await this.load();
      if (!values || typeof values !== 'object' || Array.isArray(values) ||
          (Object.getPrototypeOf(values) !== Object.prototype && Object.getPrototypeOf(values) !== null) ||
          Object.keys(values).some(key => normalizeSessionId(key) !== key || typeof values[key] !== 'boolean')) return false;
      if (!Object.hasOwn(values, id)) proof = 'legacy';
      else if (values[id] === true) proof = true;
      return proof !== null;
    });
    return current && this.lifetime === lifetime ? proof : null;
  }

  /** Reserve every member while prior writes settle, then issue one native
   * compare-and-set. A newer toggle always gets the final say on its row. */
  async replay(ids: string[], send: () => Promise<boolean>): Promise<boolean> {
    if (!ids.length || new Set(ids).size !== ids.length) return false;
    const previous = ids.map((id) => this.writes.get(id));
    const current = () => ids.every((id) => this.writes.get(id) === write);
    let committed = false;
    const write: Promise<void> = Promise.all(previous).then(async () => {
      if (!current() || ids.some((id) => this.localOnly.has(id))) return;
      try {
        committed = (await send()) === true;
      } catch {
        // The next shared read resolves a lost or unsupported IPC response.
      }
    });
    for (const id of ids) {
      this.read?.add(id);
      this.writes.set(id, write);
    }
    await write;
    const applied = committed && current();
    for (const id of ids) {
      if (this.writes.get(id) === write) this.writes.delete(id);
    }
    return applied;
  }
}
