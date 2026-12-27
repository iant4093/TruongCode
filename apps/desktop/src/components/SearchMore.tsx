import { useId, useLayoutEffect, useRef, useState } from 'react';
import {
  cancelSessionSearch, searchVisibleSessions, type SessionSearchHit, type SessionSearchRequest,
  type SessionSearchNext, type SessionSearchVisibility,
} from '../contract';
import { SEARCH_EXPANDED_LIMIT } from '../lib/search';
import { adjacentResults, destination, expandedResults, type SearchTrail } from '../lib/searchMore';
import { resultFieldBlocked, RESULT_KEYS } from '../lib/sessionResultKeys';
import { Spinner } from './ui';

interface CurrentPage {
  hits: readonly SessionSearchHit[];
  query: string;
  workspace: string;
  filterKey: string | null;
  next?: SessionSearchNext;
  trail?: SearchTrail;
}

type Action = 'expand' | 'next' | 'previous' | 'restart';

/** Keep the first page usable until the user explicitly asks for and
 * receives a complete replacement for the same query and filters. */
export function SearchMore({ page, expand, current, begin, accept, restart }: {
  page: CurrentPage;
  expand: boolean;
  restart: () => void;
  current: (request: SessionSearchRequest | null) => boolean;
  begin: () => SessionSearchRequest;
  accept: (next: ReturnType<typeof expandedResults> | ReturnType<typeof adjacentResults>) => void;
}) {
  const pending = useRef<SessionSearchRequest | null>(null);
  const [status, setStatus] = useState<'idle' | 'error' | Action>('idle');
  const busy = status !== 'idle' && status !== 'error';
  const id = useId();

  function stop() {
    const request = pending.current;
    pending.current = null;
    if (request) void cancelSessionSearch(request).catch(() => {});
  }
  function cancel() {
    if (!pending.current) return;
    stop();
    setStatus('idle');
  }
  useLayoutEffect(() => {
    window.addEventListener('blur', cancel);
    document.addEventListener('visibilitychange', cancel);
    return () => {
      window.removeEventListener('blur', cancel);
      document.removeEventListener('visibilitychange', cancel);
      stop();
    };
  }, [page]);

  async function load(button: HTMLButtonElement, action: Action) {
    if (pending.current) {
      if (status === action) cancel();
      return;
    }
    const valid = () => button.isConnected && !resultFieldBlocked(button) && current(pending.current);
    if (!page.filterKey || !valid()) return;
    button.focus({ preventScroll: true });
    if (!valid() || document.activeElement !== button) return;
    if (action === 'restart') return restart();
    const request = begin();
    pending.current = request;
    setStatus(action);
    try {
      const visibility = JSON.parse(page.filterKey) as SessionSearchVisibility;
      const trail = action === 'expand' ? null :
        destination(page.trail, action === 'previous' ? null : page.next?.cursor ?? '');
      const cursor = trail?.cursors.at(-1);
      if (cursor) visibility.cursor = cursor;
      const reply = await searchVisibleSessions(
        page.query, SEARCH_EXPANDED_LIMIT, page.workspace || undefined, request, visibility,
      );
      if (pending.current !== request) return;
      if (!valid() || document.activeElement !== button) return cancel();
      const next = trail
        ? adjacentResults(page.hits, reply, visibility, page.workspace, trail)
        : expandedResults(page.hits, reply, visibility, page.workspace);
      pending.current = null;
      accept(next);
    } catch {
      if (pending.current !== request) return;
      pending.current = null;
      setStatus(valid() ? 'error' : 'idle');
    }
  }

  function control(action: Action, label: string) {
    return (
      <button className="button" data-search-page={action} disabled={busy && status !== action} type="button" data-result-item="" aria-keyshortcuts={RESULT_KEYS}
        aria-describedby={id} onBlur={cancel}
        onMouseDown={event => {
          if (event.button === 0 && pending.current) event.preventDefault();
        }}
        onKeyDown={event => {
          if (event.key === 'Escape' && pending.current) {
            event.stopPropagation();
            event.preventDefault();
            cancel();
          }
          if ((event.key === 'Enter' || event.key === ' ') &&
              (event.altKey || event.metaKey || event.ctrlKey || event.shiftKey || event.repeat ||
               event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229)) event.preventDefault();
        }}
        onClick={event => {
          if (!event.defaultPrevented && !event.altKey && !event.metaKey && !event.ctrlKey && !event.shiftKey &&
              event.button === 0 && event.detail <= 1) void load(event.currentTarget, action);
        }}>
        {status === action ? <><Spinner size={13} />Cancel</> : label}
      </button>
    );
  }

  return (
    <div className="search-more">
      {page.trail && page.trail.cursors.length > 1 && control('previous', 'Previous results')}
      {expand ? control('expand', 'Show up to ' + SEARCH_EXPANDED_LIMIT + ' results') :
        page.next && control('next', page.next.kind === 'matches' ? 'Next matches' : 'Search older chats')}
      {(status === 'error' || (page.trail && page.trail.number > 2)) && control('restart', 'Search again')}
      <span id={id} aria-live="polite">{busy ? 'Checking for more matches…' :
        status === 'error' ? 'Could not load more results. Try again.' : ''}</span>
    </div>
  );
}
