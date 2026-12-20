import type { SessionDto } from '../contract';

type Link = Pick<SessionDto, 'id' | 'parent_id'>;

/** Index one workspace. A missing, cyclic or contradictory link never makes
 * a worker an independent root. Resolve each branch once, without recursion
 * or a depth limit on malformed/imported history. */
export function sessionRoots(sessions: readonly Link[]): Map<string, string | null> {
  const parents = new Map<string, string | null>();
  const roots = new Map<string, string | null>();
  for (const { id, parent_id } of sessions) {
    if (parents.has(id) && parents.get(id) !== parent_id) roots.set(id, null);
    parents.set(id, parent_id);
  }
  for (const start of parents.keys()) {
    if (roots.has(start)) continue;
    let current = start;
    let root: string | null = null;
    const path: string[] = [];
    while (current && parents.has(current)) {
      if (roots.has(current)) {
        root = roots.get(current) ?? null;
        break;
      }
      roots.set(current, null); // a second encounter on this path is a cycle
      path.push(current);
      const parent = parents.get(current);
      if (parent === null) {
        root = current;
        break;
      }
      if (!parent) break;
      current = parent;
    }
    if (root !== null) for (const id of path) roots.set(id, root);
  }
  return roots;
}

/** Transitive closure, including the seeds. Traverse all reported edges so
 * a hidden ancestor stays hidden even in a duplicate or partial snapshot. */
export function sessionDescendants(sessions: readonly Link[], seeds: readonly string[]) {
  const seen = new Set(seeds);
  if (!seen.size) return seen;
  const children = new Map<string, string[]>();
  for (const { id, parent_id } of sessions) {
    if (!parent_id) continue;
    const list = children.get(parent_id) ?? [];
    list.push(id);
    children.set(parent_id, list);
  }
  // Set iteration also visits newly appended children in insertion order.
  for (const id of seen) for (const child of children.get(id) ?? []) seen.add(child);
  return seen;
}
