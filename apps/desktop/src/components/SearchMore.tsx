import { useId, useLayoutEffect, useRef, useState } from 'react';
import {
  cancelSessionSearch, searchVisibleSessions, type SessionSearchHit, type SessionSearchRequest,
  type SessionSearchVisibility,
} from '../contract';
import { SEARCH_EXPANDED_LIMIT } from '../lib/search';
import { expandedResults } from '../lib/searchMore';
import { resultFieldBlocked, RESULT_KEYS } from '../lib/sessionResultKeys';
import { Spinner } from './ui';

interface CurrentPage {
  hits: readonly SessionSearchHit[];
  query: string;
  workspace: string;
  filterKey: string | null;
}

/** Keep the first page usable until the user explicitly asks for and
 * receives a complete replacement for the same query and filters. */
export function SearchMore({ page, current, begin, accept }: {
  page: CurrentPage;
  current: (request: SessionSearchRequest | null) => boolean;
  begin: () => SessionSearchRequest;
  accept: (next: ReturnType<typeof expandedResults>) => void;
}) {
  const pending = useRef<SessionSearchRequest | null>(null);
  const [status, setStatus] = useState<'idle' | 'busy' | 'error'>('idle');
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

  async function expand(button: HTMLButtonElement) {
    if (pending.current) return cancel();
    const valid = () => button.isConnected && !resultFieldBlocked(button) && current(pending.current);
    if (!page.filterKey || !valid()) return;
    button.focus({ preventScroll: true });
    if (!valid() || document.activeElement !== button) return;
    const request = begin();
    pending.current = request;
    setStatus('busy');
    try {
      const visibility = JSON.parse(page.filterKey) as SessionSearchVisibility;
      const reply = await searchVisibleSessions(
        page.query, SEARCH_EXPANDED_LIMIT, page.workspace || undefined, request, visibility,
      );
      if (pending.current !== request) return;
      if (!valid() || document.activeElement !== button) return cancel();
      const next = expandedResults(page.hits, reply, visibility, page.workspace);
      pending.current = null;
      accept(next);
    } catch {
      if (pending.current !== request) return;
      pending.current = null;
      setStatus(valid() ? 'error' : 'idle');
    }
  }

  return (
    <div className="search-more">
      <button className="button" type="button" data-result-item="" aria-keyshortcuts={RESULT_KEYS}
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
              event.button === 0 && event.detail <= 1) void expand(event.currentTarget);
        }}>
        {status === 'busy' ? <><Spinner size={13} />Cancel</> : 'Show up to ' + SEARCH_EXPANDED_LIMIT + ' results'}
      </button>
      <span id={id} aria-live="polite">{status === 'busy' ? 'Checking for more matches…' :
        status === 'error' ? 'Could not load more results. Try again.' : ''}</span>
    </div>
  );
}
