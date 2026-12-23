import { useLayoutEffect, useMemo, useRef, useState } from 'react';
import {
  cancelSessionSearch, searchVisibleSessions, type SessionSearchRequest, type SessionSearchVisibility,
} from '../contract';
import { homeSessionTitle } from './home';
import { quickMessageKey, quickScopeRows } from './quickSwitch';
import { useQuickVisibility } from './quickSwitchRows';
import {
  checkedSearchPage, highlightSegments, SEARCH_DEBOUNCE_MS, SEARCH_QUERY_MAX_CHARS,
  SEARCH_RESULT_LIMIT, searchCharCount, searchFilterKey, searchPreferenceIds,
  searchQueryState, searchTarget, type HighlightSegment, type SearchTarget,
} from './search';
import { searchConsumerId } from './searchConsumer';
import type { ReferenceInventory } from './sessionReference';
import { readSessionState, type SessionUiState } from './sessionState';
import { validAccessWorkspace } from './workspaceAccess';

const LIMIT = 8;
export interface QuickMessage {
  kind: 'message';
  target: SearchTarget;
  title: string;
  parts: HighlightSegment[];
}

// A missing or stale filter must never enlarge the search. Empty chats and
// pending deletions are exclusions even before preferences reach storage.
function visibility(
  inventory: ReferenceInventory,
  stored: Pick<SessionUiState, 'hidden' | 'archived'> | null,
  pinned: readonly string[],
) {
  return stored && searchFilterKey({
    hiddenIds: searchPreferenceIds(stored.hidden),
    archivedIds: searchPreferenceIds([...stored.archived, ...inventory.archived]),
    pinnedIds: searchPreferenceIds(pinned),
    showHidden: false, showArchived: false,
  }, searchPreferenceIds(inventory.pending), searchPreferenceIds(inventory.hidden));
}

interface Scope {
  query: string;
  workspace: string;
  filters: string;
  inventory: ReferenceInventory;
}

/** Retain only the visible excerpts. Never retain tool matches, metadata
 * from another project or an older host's unfiltered response. */
function excerpts(scope: Scope, reply: Awaited<ReturnType<typeof searchVisibleSessions>>, filters: SessionSearchVisibility) {
  const { query, workspace, inventory } = scope;
  const page = checkedSearchPage(reply, filters);
  if (!page.counts || page.hits.some((hit) => hit.workspace_path !== workspace)) {
    throw new Error('Message search unavailable.');
  }
  const allowed = new Set(quickScopeRows(page.hits, inventory));
  const local = new Map(inventory.board.sessions.map((row) => [row.id, row]));
  const results = new Map<string, QuickMessage>();
  for (const hit of page.hits) {
    const row = local.get(hit.id);
    if (!allowed.has(hit) || !row || row.updated_at !== hit.updated_at ||
        !Array.isArray(hit.snippets) || hit.snippets.length > 2) continue;
    for (const [index, snippet] of hit.snippets.entries()) {
      const target = searchTarget(hit, query, index);
      if (!target || !snippet || typeof snippet.text !== 'string' ||
          snippet.text.length > 320 || !snippet.text.trim() || searchCharCount(snippet.text) > 160 ||
          !Array.isArray(snippet.highlights) || snippet.highlights.length > 160) continue;
      const key = quickMessageKey(target);
      if (!results.has(key)) results.set(key, {
        kind: 'message', target, title: homeSessionTitle(row),
        parts: highlightSegments(snippet.text, snippet.highlights),
      });
      if (results.size >= LIMIT) return [...results.values()];
    }
  }
  return [...results.values()];
}

export function useQuickMessages(
  query: string, workspace: string | undefined, inventory: ReferenceInventory | undefined, pinned: readonly string[],
) {
  const enabled = !!workspace && validAccessWorkspace(workspace) && !!inventory &&
    inventory.board.workspacePath === workspace && !inventory.loading && !inventory.error &&
    inventory.source?.workspace_path === workspace &&
    inventory.source.projects.filter((project) => project.path === workspace).length === 1 &&
    query.length <= SEARCH_QUERY_MAX_CHARS * 2 && searchQueryState(query) === 'ready' &&
    searchCharCount(query) <= SEARCH_QUERY_MAX_CHARS;
  const stored = useQuickVisibility(enabled);
  const filters = enabled ? visibility(inventory, stored, pinned) : null;
  const scope = useMemo(() => filters && workspace && inventory ? { query, workspace, inventory, filters } : null,
    [query, workspace, inventory, filters]);
  const [result, setResult] = useState<{ scope: Scope; rows: QuickMessage[] | null } | null>(null);
  const consumer = useRef<string | undefined>(undefined);
  const sequence = useRef(0);
  useLayoutEffect(() => {
    setResult(null);
    if (!scope) return;
    let disposed = false;
    let pending: SessionSearchRequest | undefined;
    const timer = window.setTimeout(async () => {
      if (disposed) return;
      try {
        // A disabled scope, cancelled debounce or ordinary file search must
        // never acquire a message search consumer.
        consumer.current ??= searchConsumerId();
        pending = { consumer: consumer.current, sequence: ++sequence.current };
        const policy = JSON.parse(scope.filters) as SessionSearchVisibility;
        const reply = await searchVisibleSessions(scope.query, SEARCH_RESULT_LIMIT, scope.workspace, pending, policy);
        if (!disposed) {
          const current = visibility(scope.inventory, readSessionState(), policy.pinned) === scope.filters;
          setResult({ scope, rows: current ? excerpts(scope, reply, policy) : null });
        }
      } catch {
        if (!disposed) setResult({ scope, rows: null });
      } finally {
        pending = undefined;
      }
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      if (pending) void cancelSessionSearch(pending).catch(() => {});
    };
  }, [scope]);
  const page = result?.scope === scope ? result : null;
  return {
    rows: page?.rows ?? [],
    pending: !!scope && !page,
    failed: !!scope && page?.rows === null,
    current(item: QuickMessage) {
      if (!scope || !page?.rows?.includes(item)) return false;
      if (visibility(scope.inventory, readSessionState(), pinned) === scope.filters) return true;
      setResult({ scope, rows: null });
      return false;
    },
  };
}
