import type { SessionSearchHit, SessionSearchVisibility, VisibleSessionSearch } from '../contract';
import { checkedSearchPage, SEARCH_EXPANDED_LIMIT, SEARCH_RESULT_LIMIT } from './search';
import { validAccessWorkspace } from './workspaceAccess';

/** Only positions are retained. Request each page again, including a move
 * back, so old snippets never reappear from a cached list. */
export interface SearchTrail {
  number: number;
  cursors: readonly (string | null)[];
}

export function destination(trail: SearchTrail | undefined, cursor: string | null): SearchTrail {
  if (cursor === null) {
    if (!trail || trail.cursors.length < 2) throw new Error('Search again.');
    return { number: trail.number - 1, cursors: trail.cursors.slice(0, -1) };
  }
  const previous = trail?.cursors ?? [null];
  if (!cursor || previous.includes(cursor)) throw new Error('Search again.');
  return { number: (trail?.number ?? 1) + 1, cursors: [...previous.slice(-31), cursor] };
}

export function adjacentResults(
  previous: readonly SessionSearchHit[], reply: VisibleSessionSearch | SessionSearchHit[],
  visibility: SessionSearchVisibility, workspace: string, trail: SearchTrail,
) {
  const invalid = () => new Error('The search results changed. Try again.');
  if (Array.isArray(reply) || trail.cursors.at(-1) !== (visibility.cursor ?? null)) throw invalid();
  const page = checkedSearchPage(reply, visibility, SEARCH_EXPANDED_LIMIT);
  if (page.next && trail.cursors.includes(page.next.cursor)) throw invalid();
  const seen = new Set(previous.map(row => row.id));
  for (const hit of page.hits) {
    if (seen.has(hit.id) || !validAccessWorkspace(hit.workspace_path) ||
        (workspace && hit.workspace_path !== workspace) ||
        !Number.isSafeInteger(hit.created_at) || hit.created_at <= 0) throw invalid();
  }
  return { ...page, trail, expanded: false, changed: false };
}

/** The host repeats the complete ranking in one bounded read. Never
 * concatenate across snapshots, even when the first page looks unchanged. */
export function expandedResults(
  previous: readonly SessionSearchHit[], reply: VisibleSessionSearch | SessionSearchHit[],
  visibility: SessionSearchVisibility, workspace: string,
) {
  const invalid = () => new Error('The search results changed. Try again.');
  if (previous.length !== SEARCH_RESULT_LIMIT || Array.isArray(reply)) throw invalid();
  const page = checkedSearchPage(reply, visibility, SEARCH_EXPANDED_LIMIT);
  const seen = new Map(previous.map(row => [row.id, row]));
  for (const hit of page.hits) {
    const original = seen.get(hit.id);
    if (!validAccessWorkspace(hit.workspace_path) || (workspace && hit.workspace_path !== workspace) ||
        !Number.isSafeInteger(hit.created_at) || hit.created_at <= 0 ||
        (original && (original.workspace_path !== hit.workspace_path || original.created_at !== hit.created_at))) {
      throw invalid();
    }
  }
  const changed = previous.some((row, index) => page.hits[index]?.id !== row.id);
  return { ...page, expanded: true, changed };
}
