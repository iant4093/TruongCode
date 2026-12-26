import type { SessionSearchHit, SessionSearchVisibility, VisibleSessionSearch } from '../contract';
import { checkedSearchPage, SEARCH_EXPANDED_LIMIT, SEARCH_RESULT_LIMIT } from './search';
import { validAccessWorkspace } from './workspaceAccess';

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
