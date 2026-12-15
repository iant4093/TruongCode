// Dedicated global Search sessions view: a large autofocused input that filters
// top-level sessions across every project by title (case-insensitive), with a
// result count, clear button, no-results state and cross-workspace opening.
// When the query is empty it shows every recent session (newest first).
import { useEffect, useMemo, useRef, useState } from 'react';
import { Search, X } from 'lucide-react';
import type { HomeSession } from '../contract';
import { searchHomeSessions } from '../lib/home';
import { SessionResultRow } from './SessionResultRow';
import { Spinner } from './ui';

export function SearchView({
  sessions,
  loading,
  error,
  initialQuery,
  focusSignal,
  pendingSessionId,
  searchShortcut,
  onOpenSession,
  onRetry,
}: {
  sessions: readonly HomeSession[];
  loading: boolean;
  error: string | null;
  initialQuery: string;
  /** Bumped by mod+shift+f / Home search submit to refocus + reset the query. */
  focusSignal: number;
  pendingSessionId: string | null;
  searchShortcut: string;
  onOpenSession: (sessionId: string) => void;
  onRetry: () => void;
}) {
  const [query, setQuery] = useState(initialQuery);
  const [now] = useState(() => Date.now());
  const inputRef = useRef<HTMLInputElement>(null);
  const appliedSignal = useRef<number | null>(null);

  // Focus the input and apply the incoming query on entry and on every
  // mod+shift+f / Home-search signal bump (select-all so typing starts fresh).
  useEffect(() => {
    if (appliedSignal.current === focusSignal) return;
    appliedSignal.current = focusSignal;
    setQuery(initialQuery);
    queueMicrotask(() => {
      const input = inputRef.current;
      if (!input) return;
      input.focus();
      input.select();
    });
  }, [focusSignal, initialQuery]);

  const filtering = query.trim().length > 0;
  const results = useMemo(() => searchHomeSessions(sessions, query), [sessions, query]);
  const initialLoading = loading && sessions.length === 0;
  const trimmed = query.trim();

  return (
    <div className="content-viewport search-viewport">
      <div className="view-content search-content">
        <header className="search-head">
          <h1 className="search-title">Search sessions</h1>
          <p className="search-sub">Across every project</p>
        </header>

        <div className={`search-field${filtering ? ' is-filtering' : ''}`}>
          <Search size={17} className="search-field-icon" aria-hidden="true" />
          <input
            ref={inputRef}
            type="search"
            className="search-field-input"
            placeholder="Search sessions by title…"
            aria-label="Search sessions"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Escape' && query.length > 0) {
                event.preventDefault();
                event.stopPropagation();
                setQuery('');
                inputRef.current?.focus();
              }
            }}
            autoComplete="off"
            spellCheck={false}
            enterKeyHint="search"
          />
          {filtering ? (
            <button
              type="button"
              className="search-field-clear"
              aria-label="Clear search"
              title="Clear search"
              onClick={() => {
                setQuery('');
                inputRef.current?.focus();
              }}
            >
              <X size={14} aria-hidden="true" />
            </button>
          ) : (
            <kbd className="search-field-kbd" aria-hidden="true">
              {searchShortcut}
            </kbd>
          )}
        </div>

        {error !== null && (
          <div className="search-error error-banner" role="alert">
            <span>Could not load sessions: {error}</span>
            <button type="button" className="button button-quiet home-retry" onClick={onRetry}>
              Retry
            </button>
          </div>
        )}

        {initialLoading ? (
          <div className="search-loading" role="status">
            <Spinner size={15} />
            <span>Loading sessions…</span>
          </div>
        ) : sessions.length === 0 ? (
          <p className="search-empty">No sessions yet. Start a thread and it will show up here.</p>
        ) : (
          <>
            <div className="search-summary" role="status" aria-live="polite">
              {filtering
                ? results.length === 0
                  ? `No sessions match “${trimmed}”`
                  : `${results.length} ${results.length === 1 ? 'session' : 'sessions'} matching “${trimmed}”`
                : `${results.length} ${results.length === 1 ? 'session' : 'sessions'} across all projects`}
            </div>
            {results.length === 0 ? (
              <div className="search-no-results">
                <p className="search-no-results-title">No sessions match “{trimmed}”</p>
                <p className="search-no-results-hint">
                  Search looks at session titles across every project. Try a different word or clear
                  the search to see recent sessions.
                </p>
                <button type="button" className="button" onClick={() => setQuery('')}>
                  Clear search
                </button>
              </div>
            ) : (
              <div
                className="search-results"
                role="list"
                aria-label={filtering ? 'Search results' : 'Recent sessions'}
              >
                {results.map((session) => (
                  <div role="listitem" key={session.id}>
                    <SessionResultRow
                      session={session}
                      now={now}
                      loading={pendingSessionId === session.id}
                      onOpen={onOpenSession}
                    />
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}
