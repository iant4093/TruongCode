// Native rows are explicit overrides, including false. An absent row leaves
// the existing desktop preference alone so older archives remain available.
import type { SessionUiState } from './sessionState';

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
      if (this.writes.get(id) === write) this.writes.delete(id);
    });
  }
}
