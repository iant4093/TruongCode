// T17 Quick Open (⌘P): OpenCode-style modal file picker backed by the Tauri
// `search_workspace_files` command (bounded + .gitignore-aware workspace index).
// Debounced as-you-type search, empty-query workspace listing, keyboard
// navigation (↑/↓/Enter/Esc), focus trap, mouse selection and clean errors.
import { useEffect, useRef, useState } from 'react';
import type { MouseEvent as ReactMouseEvent } from 'react';
import {
  ExternalLink,
  Eye,
  FileText,
  FolderOpen,
  Loader2,
  RotateCcw,
  Search,
  X,
} from 'lucide-react';
import {
  searchWorkspaceFiles,
  type OpenInEditor,
  type WorkspaceFileMatch,
} from '../contract';
import {
  fileMatchParts,
  fileQueryTarget,
  quickOpenCountLabel,
  quickOpenEmptyLabel,
  quickOpenOptionId,
} from '../lib/files';
import { quickOpenMenuSections, terminalMenuHandlers } from '../lib/openIn';
import {
  getContextMenuRequest,
  showContextMenu,
  toContextSections,
  type ContextMenuIcon,
} from './ContextMenu';

const QUICK_OPEN_MENU_ICONS: Record<string, ContextMenuIcon> = {
  'file-open': Eye,
  'file-open-editor': ExternalLink,
  'file-reveal': FolderOpen,
};

function errorText(reason: unknown): string {
  if (typeof reason === 'string' && reason.trim().length > 0) return reason;
  if (reason instanceof Error && reason.message.length > 0) return reason.message;
  return 'Could not search workspace files.';
}

export function QuickOpen({
  watchTick = 0,
  recentFiles = [],
  reopenPath,
  onReopen,
  matchesReopen,
  onDismiss,
  onChoose,
  editors,
  revealLabel,
  onOpenInEditor,
  onReveal,
}: {
  /**
   * T105: bumped by App (debounced) when the workspace filesystem changes
   * while Quick Open is open; refetches the current query/index in place.
   */
  watchTick?: number;
  onDismiss: () => void;
  onChoose: (match: WorkspaceFileMatch, line?: number) => void;
  recentFiles?: readonly WorkspaceFileMatch[];
  reopenPath?: string;
  onReopen?: () => void;
  matchesReopen?: (event: KeyboardEvent) => boolean;
  /** Installed editors for the row context menu's Open in editor action. */
  editors: readonly OpenInEditor[];
  /** Platform wording for the reveal action (`Reveal in Finder`, …). */
  revealLabel: string;
  onOpenInEditor: (path: string, editorId: string | null) => void;
  onReveal: (path: string) => void;
}) {
  const [query, setQuery] = useState('');
  const [matches, setMatches] = useState<WorkspaceFileMatch[]>([]);
  const { query: fileQuery, line } = fileQueryTarget(query);
  const recent = fileQuery ? [] : recentFiles;
  const results = recent.length
    ? [...recent, ...matches.filter((match) => !recent.some((row) => row.path === match.path))].slice(0, 50)
    : matches;
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [activeIndex, setActiveIndex] = useState(0);
  const [retryTick, setRetryTick] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const requestId = useRef(0);
  // Keep the latest values available to the window key handler without
  // re-binding it on every keystroke.
  const resultsRef = useRef<WorkspaceFileMatch[]>([]);
  const activeRef = useRef(0);
  const loadingRef = useRef(true);
  const chooseRef = useRef(onChoose);
  resultsRef.current = results;
  activeRef.current = activeIndex;
  loadingRef.current = loading || error !== null;
  const reopenRef = useRef({ reopenPath, onReopen, matchesReopen });
  reopenRef.current = { reopenPath, onReopen, matchesReopen };
  chooseRef.current = (match) => line === undefined ? onChoose(match) : onChoose(match, line);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  const dismissRef = useRef(onDismiss);
  dismissRef.current = onDismiss;

  // Escape / Tab trap / Arrow navigation / Enter live on a capture listener so
  // the shell shortcuts never fire behind Quick Open.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing || event.keyCode === 229 || event.defaultPrevented) return;
      // While a T32 row context menu is open it owns Escape/Tab/arrows and
      // restores focus to the search field itself; never dismiss Quick Open
      // out from under the menu.
      if (getContextMenuRequest() !== null) return;
      const reopen = reopenRef.current;
      if (reopen.reopenPath && reopen.matchesReopen?.(event)) {
        event.stopPropagation();
        event.preventDefault();
        if (!event.repeat) reopen.onReopen?.();
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        dismissRef.current();
        return;
      }
      if (event.key === 'Tab') {
        event.preventDefault();
        const elements = Array.from(panelRef.current?.querySelectorAll<HTMLElement>(
          'input, button:not([disabled])',
        ) ?? []);
        const index = elements.findIndex((node) => node === document.activeElement);
        const target = index < 0 ? 0 : (index + (event.shiftKey ? -1 : 1) + elements.length) % elements.length;
        elements[target]?.focus();
        return;
      }
      if (event.key === 'ArrowDown') {
        event.preventDefault();
        const count = resultsRef.current.length;
        if (count > 0) setActiveIndex((index) => (index + 1) % count);
        return;
      }
      if (event.key === 'ArrowUp') {
        event.preventDefault();
        const count = resultsRef.current.length;
        if (count > 0) setActiveIndex((index) => (index - 1 + count) % count);
        return;
      }
      if (event.key === 'Enter') {
        if (event.target instanceof HTMLButtonElement) return;
        const choice = resultsRef.current[activeRef.current];
        event.preventDefault();
        event.stopPropagation();
        if (choice && !loadingRef.current) chooseRef.current(choice);
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, []);

  // Debounced workspace search: 120ms after typing; empty query fetches the
  // bounded index immediately. Stale responses are ignored. T105: a debounced
  // filesystem-watch batch re-runs the same search in place (query kept).
  useEffect(() => {
    const id = ++requestId.current;
    setLoading(true);
    setError(null);
    const delay = fileQuery.length === 0 ? 0 : 120;
    const timer = window.setTimeout(() => {
      void searchWorkspaceFiles(fileQuery, 50)
        .then((rows) => {
          if (id !== requestId.current) return;
          setMatches(rows);
          setActiveIndex(0);
          setLoading(false);
        })
        .catch((reason: unknown) => {
          if (id !== requestId.current) return;
          setMatches([]);
          setActiveIndex(0);
          setError(errorText(reason));
          setLoading(false);
        });
    }, delay);
    return () => {
      window.clearTimeout(timer);
      requestId.current++;
    };
  }, [fileQuery, retryTick, watchTick]);

  const activeDescendant =
    !loading && !error && results[activeIndex] ? quickOpenOptionId(activeIndex) : undefined;

  useEffect(() => {
    if (activeDescendant) document.getElementById(activeDescendant)?.scrollIntoView?.({ block: 'nearest' });
  }, [activeDescendant]);

  function openRowMenu(
    event: ReactMouseEvent<HTMLDivElement>,
    match: WorkspaceFileMatch,
  ) {
    event.preventDefault();
    event.stopPropagation();
    const at = { x: event.clientX, y: event.clientY };
    const anchor = event.currentTarget;
    const specs = quickOpenMenuSections({ editors, revealLabel });
    showContextMenu({
      x: at.x,
      y: at.y,
      label: `File actions for ${match.name}`,
      menuId: 'quick-open-context-menu',
      testId: 'context-menu-quick-open',
      width: 236,
      estimatedHeight: 170 + (specs.find((s) => s.id === 'terminals')?.items.length ?? 0) * 36,
      anchor: inputRef.current,
      fallbackFocus: inputRef.current,
      header: { title: match.name, meta: match.path },
      sections: toContextSections(specs, QUICK_OPEN_MENU_ICONS, {
        ...terminalMenuHandlers(editors, (id) => {
          if (anchor.isConnected && !anchor.closest('[hidden], [inert]')) onOpenInEditor(match.path, id);
        }),
        'file-open': {
          onSelect: () => chooseRef.current(match),
        },
        'file-open-editor': {
          restoreFocusOnSelect: true,
          onSelect: () => onOpenInEditor(match.path, null),
        },
        'file-reveal': {
          restoreFocusOnSelect: true,
          onSelect: () => onReveal(match.path),
        },
      }),
    });
  }

  return (
    <div
      className="palette-backdrop quick-open-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onDismiss();
      }}
    >
      <div
        ref={panelRef}
        className="palette-panel quick-open-panel"
        role="dialog"
        aria-modal="true"
        aria-label="Quick open file"
      >
        <div className="palette-search quick-open-search">
          <Search size={16} className="palette-search-icon" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            className="palette-search-input quick-open-input"
            aria-label="Search workspace files"
            aria-controls="quick-open-list"
            aria-expanded="true"
            aria-autocomplete="list"
            aria-activedescendant={activeDescendant}
            placeholder="Search files or jump to a line (path:24 or path#L24)…"
            value={query}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => setQuery(event.target.value)}
          />
          {query.length > 0 ? (
            <button
              type="button"
              className="palette-clear quick-open-clear"
              aria-label="Clear file search"
              onClick={() => {
                setQuery('');
                inputRef.current?.focus();
              }}
            >
              <X size={14} aria-hidden="true" />
            </button>
          ) : (
            <kbd className="palette-kbd" aria-hidden="true">
              esc
            </kbd>
          )}
        </div>
        <div className="quick-open-meta">
          <span data-quick-open-count aria-live="polite">
            {loading
              ? 'Searching workspace…'
              : error
                ? 'Search failed'
                : quickOpenCountLabel(results.length, query)}
          </span>
          {reopenPath && onReopen && !fileQuery ? (
            <button type="button" className="button button-quiet quick-open-reopen"
              data-reopen-file title={'Reopen ' + reopenPath} onClick={onReopen}>
              <RotateCcw size={12} aria-hidden="true" />
              <span>Reopen {reopenPath.split('/').pop()}</span>
            </button>
          ) : <span className="quick-open-hint">↑↓ navigate · Enter open · Esc close</span>}
        </div>
        <div
          className="palette-list quick-open-list"
          id="quick-open-list"
          role="listbox"
          aria-label="Workspace files"
        >
          {loading ? (
            <div className="palette-empty quick-open-loading" role="status">
              <Loader2 size={16} className="spin" aria-hidden="true" />
              <p className="palette-empty-title">Searching workspace files…</p>
            </div>
          ) : error ? (
            <div className="palette-empty quick-open-error" role="alert">
              <p className="palette-empty-title">Could not search the workspace</p>
              <p className="palette-empty-hint">{error}</p>
              <button
                type="button"
                className="button palette-empty-clear"
                onClick={() => setRetryTick((tick) => tick + 1)}
              >
                Retry
              </button>
            </div>
          ) : results.length === 0 ? (
            <div className="palette-empty quick-open-empty" role="status">
              <p className="palette-empty-title">{quickOpenEmptyLabel(query)}</p>
              <p className="palette-empty-hint">
                Try a shorter file name or part of its path (for example App, README or src/).
              </p>
              {query.length > 0 && (
                <button
                  type="button"
                  className="button palette-empty-clear"
                  onClick={() => {
                    setQuery('');
                    inputRef.current?.focus();
                  }}
                >
                  Clear search
                </button>
              )}
            </div>
          ) : (
            results.map((match, index) => {
              const parts = fileMatchParts(match);
              const active = index === activeIndex;
              return (
                <div
                  key={match.path}
                  id={quickOpenOptionId(index)}
                  role="option"
                  aria-selected={active}
                  aria-label={match.path}
                  data-path={match.path}
                  className={`palette-row quick-open-row${active ? ' is-active' : ''}`}
                  onMouseMove={() => setActiveIndex(index)}
                  onClick={() => chooseRef.current(match)}
                  onContextMenu={(event) => openRowMenu(event, match)}
                >
                  <span className="palette-row-icon quick-open-row-icon" aria-hidden="true">
                    <FileText size={15} strokeWidth={1.7} />
                  </span>
                  <span className="quick-open-row-copy">
                    <span className="quick-open-name">{parts.name}</span>
                    <span className="quick-open-dir">{parts.dir || './'}</span>
                  </span>
                  {index < recent.length && <span className="palette-row-meta">Open</span>}
                  {line !== undefined && <span className="palette-row-meta">Line {line}</span>}
                </div>
              );
            })
          )}
        </div>
        <div className="palette-footer quick-open-footer">
          <span className="quick-open-footer-hint">
            Read-only viewer · files outside the workspace are never exposed
          </span>
          <span className="palette-footer-brand">TruongCode</span>
        </div>
      </div>
    </div>
  );
}
