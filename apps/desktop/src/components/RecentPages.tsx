import { useId, useLayoutEffect, useRef, useState } from 'react';
import { getHomeOverview } from '../contract';
import { adjacentRecents, type RecentPage } from '../lib/searchRecents';
import { resultFieldBlocked, RESULT_KEYS } from '../lib/sessionResultKeys';
import { Spinner } from './ui';

type Action = 'older' | 'newer' | 'refresh';

/** Keep browsing local to Search. Leaving the control cancels delivery,
 * including when a different project or query replaces this page. */
export function RecentPages({ page, current, accept, refresh }: {
  page: RecentPage;
  current: () => boolean;
  accept: (page: RecentPage) => void;
  refresh: () => void;
}) {
  const id = useId();
  const pending = useRef<{ action: Action } | null>(null);
  const [status, setStatus] = useState<Action | 'error' | null>(null);
  const busy = status === 'older' || status === 'newer';
  function cancel() {
    if (!pending.current) return;
    pending.current = null;
    setStatus(null);
  }
  useLayoutEffect(() => {
    setStatus(null);
    window.addEventListener('blur', cancel);
    document.addEventListener('visibilitychange', cancel);
    return () => {
      pending.current = null;
      window.removeEventListener('blur', cancel);
      document.removeEventListener('visibilitychange', cancel);
    };
  }, [page]);

  async function load(button: HTMLButtonElement, action: Action) {
    if (pending.current) {
      if (pending.current.action === action) cancel();
      return;
    }
    const valid = () => button.isConnected && !resultFieldBlocked(button) && current();
    if (!valid()) return;
    button.focus({ preventScroll: true });
    if (!valid() || document.activeElement !== button) return;
    if (action === 'refresh') return refresh();
    const anchor = page[action];
    if (!anchor) return;
    const request = { action };
    pending.current = request;
    setStatus(action);
    let reply;
    try {
      reply = await getHomeOverview(page.workspace || undefined, anchor);
    } catch {
      // Host failures can include private paths. Only show a local retry.
    }
    if (pending.current !== request) return;
    if (!valid() || document.activeElement !== button) return cancel();
    pending.current = null;
    const next = reply && adjacentRecents(page, action, reply);
    if (next) accept(next);
    else setStatus('error');
  }

  function control(action: Action, label: string) {
    return (
      <button type="button" className="button" data-recent-page={action} data-result-item=""
        aria-keyshortcuts={RESULT_KEYS} aria-describedby={id} disabled={busy && status !== action}
        onBlur={cancel}
        onMouseDown={event => { if (event.button === 0 && pending.current) event.preventDefault(); }}
        onKeyDown={event => {
          if (event.key === 'Escape' && pending.current) {
            event.preventDefault();
            event.stopPropagation();
            cancel();
          }
          if ((event.key === 'Enter' || event.key === ' ') &&
              (event.repeat || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229 ||
                event.altKey || event.ctrlKey || event.metaKey || event.shiftKey)) event.preventDefault();
        }}
        onClick={event => {
          if (!event.defaultPrevented && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
              event.button === 0 && event.detail <= 1) void load(event.currentTarget, action);
        }}>
        {status === action ? <><Spinner size={13} />Cancel</> : label}
      </button>
    );
  }

  return (
    <div className="search-more">
      {page.newer && control('newer', 'Newer sessions')}
      {page.older && control('older', 'Older sessions')}
      {status === 'error' && control('refresh', 'Refresh sessions')}
      <span id={id} aria-live="polite">
        {busy ? 'Loading sessions…' : status === 'error' ? 'Could not load this page. Refresh and try again.' : ''}
      </span>
    </div>
  );
}
