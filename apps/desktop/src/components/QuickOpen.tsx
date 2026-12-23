// T17 Quick Open (⌘P): OpenCode-style modal file picker backed by the Tauri
// `search_workspace_files` command (bounded + .gitignore-aware workspace index).
// Debounced as-you-type search, empty-query workspace listing, keyboard
// navigation (↑/↓/Enter/Esc), focus trap, mouse selection and clean errors.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent, MouseEvent as ReactMouseEvent } from 'react';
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
import { useWorkspaceFileSearch } from '../lib/workspaceFileSearch';
import { focusFilterField } from '../lib/filterField';
import type { OpenInEditor, WorkspaceFileMatch } from '../contract';
import {
  fileMatchParts,
  fileQueryTarget,
  fileQueryPosition,
  quickOpenCountLabel,
  quickOpenEmptyLabel,
  quickOpenOptionId,
} from '../lib/files';
import type { FileTabs } from '../lib/fileTabs';
import { filePathMenu, filePaths, matchesFileLabel } from '../lib/filePathCopy';
import { fileActionKeys, fileActionsKey } from '../lib/fileTreeGit';
import { matchFileTabs, nextQuickOpenScope, type QuickOpenScope, type TabScope } from '../lib/quickOpen';
import { SegmentedControl } from './ui';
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
  tabs,
  canCopyPath,
  initialScope = 'workspace',
  initialQuery = '',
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
  onChoose: (match: WorkspaceFileMatch, line?: number, scope?: TabScope, column?: number) => void;
  tabs?: FileTabs;
  canCopyPath?: () => boolean;
  initialScope?: QuickOpenScope;
  initialQuery?: string;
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
  const [query, setQuery] = useState(initialQuery);
  const [matches, setMatches] = useState<WorkspaceFileMatch[]>([]);
  const [selection, setSelection] = useState<QuickOpenScope>(initialScope);
  const scope = tabs ? selection : 'workspace';
  const local = useMemo(() => (
    tabs && scope !== 'workspace' ? matchFileTabs(tabs, scope, query) : null
  ), [scope, tabs, query]);
  const target = local ?? fileQueryTarget(query);
  const fileQuery = target.query;
  const recent = fileQuery || local ? [] : recentFiles;
  const results = local ? local.matches : recent.length
    ? [...recent, ...matches.filter((match) => !recent.some((row) => row.path === match.path))].slice(0, 50)
    : matches;
  const [searching, setLoading] = useState(true);
  const [failure, setError] = useState<string | null>(null);
  const loading = !local && searching;
  const error = local ? null : failure;
  const [cursor, setActiveIndex] = useState(0);
  const activeIndex = cursor < results.length ? cursor : 0;
  const label = scope === 'open' ? 'Open files' : scope === 'closed' ? 'Recently closed files' : 'Workspace files';
  const empty = scope === 'open' ? 'No open files in this chat.' : 'No recently closed files in this chat.';
  const count = results.length;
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
  chooseRef.current = (match) => {
    if (loading || error !== null || !results.includes(match)) return;
    const { line, column } = fileQueryPosition(query, target, match) ?? {};
    if (column !== undefined) onChoose(match, line, scope === 'workspace' ? undefined : scope, column);
    else if (scope !== 'workspace') onChoose(match, line, scope);
    else if (line === undefined) onChoose(match);
    else onChoose(match, line);
  };

  function switchScope(next: QuickOpenScope) {
    setSelection(next);
    inputRef.current?.focus({ preventScroll: true });
  }

  const scopeRef = useRef<QuickOpenScope | null>(null);
  scopeRef.current = tabs ? scope : null;
  useLayoutEffect(() => {
    setActiveIndex(0);
  }, [scope, query]);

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
        event.stopPropagation();
        if (scopeRef.current && event.ctrlKey && !event.altKey && !event.metaKey) {
          if (!event.repeat) switchScope(nextQuickOpenScope(scopeRef.current, event.shiftKey));
          return;
        }
        const elements = Array.from(panelRef.current?.querySelectorAll<HTMLElement>(
          'input, button:not([disabled])',
        ) ?? []);
        const index = elements.findIndex((node) => node === document.activeElement);
        const target = index < 0 ? 0 : (index + (event.shiftKey ? -1 : 1) + elements.length) % elements.length;
        elements[target]?.focus();
        return;
      }
      if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
        event.preventDefault();
        event.stopPropagation();
        inputRef.current?.focus({ preventScroll: true });
        const size = resultsRef.current.length;
        const delta = event.key === 'ArrowDown' ? 1 : -1;
        if (size > 0) setActiveIndex((i) => ((i < size ? i : 0) + delta + size) % size);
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
  const searchFiles = useWorkspaceFileSearch();
  useLayoutEffect(() => {
    if (scope !== 'workspace') return;
    requestId.current++;
    setLoading(true);
    setError(null);
    const cancel = searchFiles({
      workspace: tabs?.workspace, query: fileQuery, limit: 50, delay: fileQuery.length === 0 ? 0 : 120,
      result(rows) {
        setMatches(rows);
        setActiveIndex(0);
        setLoading(false);
      },
      error(reason) {
        setMatches([]);
        setActiveIndex(0);
        setError(errorText(reason));
        setLoading(false);
      },
    });
    return () => {
      requestId.current++;
      cancel();
    };
  }, [fileQuery, retryTick, watchTick, scope, tabs?.workspace, tabs?.root, searchFiles]);

  const activeDescendant =
    !loading && !error && results[activeIndex] ? quickOpenOptionId(activeIndex) : undefined;

  useEffect(() => {
    if (activeDescendant) document.getElementById(activeDescendant)?.scrollIntoView?.({ block: 'nearest' });
  }, [activeDescendant, scope, query]);

  function openRowMenu(
    event: ReactMouseEvent<HTMLDivElement> | ReactKeyboardEvent<HTMLInputElement>,
    match: WorkspaceFileMatch,
    option?: HTMLElement,
  ) {
    event.preventDefault();
    event.stopPropagation();
    const anchor = option ?? event.currentTarget;
    const box = anchor.getBoundingClientRect();
    const at = 'clientX' in event ? { x: event.clientX, y: event.clientY }
      : { x: Math.round(box.left + 12), y: Math.round(box.bottom) };
    const request = requestId.current;
    const valid = () => anchor.isConnected && !anchor.closest('[hidden], [inert]') &&
      anchor.dataset.path === match.path && !!panelRef.current?.contains(anchor) &&
      request === requestId.current && inputRef.current?.value === query && !loadingRef.current;
    // Open and recently closed suggestions can outlive the file they name.
    // Require an exact match in the current workspace response.
    const listed = scope === 'workspace' && matchesFileLabel(match) &&
      matches.some(row => row.path === match.path && matchesFileLabel(row));
    const copy = filePathMenu(
      listed ? filePaths(tabs?.workspace, match.path) : null,
      () => valid() && (canCopyPath?.() ?? true), inputRef.current,
    );
    const specs = quickOpenMenuSections({ editors, revealLabel });
    showContextMenu({
      x: at.x,
      y: at.y,
      label: `File actions for ${match.name}`,
      menuId: 'quick-open-context-menu',
      testId: 'context-menu-quick-open',
      width: 236,
      estimatedHeight: 170 + copy.length * 82 + (specs.find((s) => s.id === 'terminals')?.items.length ?? 0) * 36,
      anchor: inputRef.current,
      fallbackFocus: inputRef.current,
      header: { title: match.name, meta: match.path },
      sections: [...toContextSections(specs, QUICK_OPEN_MENU_ICONS, {
        ...terminalMenuHandlers(editors, (id) => {
          if (valid()) onOpenInEditor(match.path, id);
        }),
        'file-open': {
          onSelect: () => { if (valid()) chooseRef.current(match); },
        },
        'file-open-editor': {
          restoreFocusOnSelect: true,
          onSelect: () => { if (valid()) onOpenInEditor(match.path, null); },
        },
        'file-reveal': {
          restoreFocusOnSelect: true,
          onSelect: () => { if (valid()) onReveal(match.path); },
        },
      }), ...copy],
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
        data-file-scope={scope}
      >
        <div className="palette-search quick-open-search" onMouseDown={focusFilterField}>
          <Search size={16} className="palette-search-icon" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            className="palette-search-input quick-open-input"
            role="combobox"
            aria-label={'Search ' + label.toLowerCase()}
            aria-controls="quick-open-list"
            aria-expanded="true"
            aria-autocomplete="list"
            aria-activedescendant={activeDescendant}
            {...fileActionKeys(false, false, !!activeDescendant)}
            placeholder={local ? 'Search ' + label.toLowerCase() + ' or jump to a line…'
              : 'Search files or jump to a line (path:24:5 or path#L24)…'}
            value={query}
            spellCheck={false}
            autoComplete="off"
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (!activeDescendant || !fileActionsKey(event) || event.defaultPrevented ||
                  event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
              event.preventDefault();
              event.stopPropagation();
              const option = document.getElementById(activeDescendant);
              if (option && !event.repeat) openRowMenu(event, results[activeIndex], option);
            }}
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
        {tabs && (
          <div className="quick-open-scopes" aria-keyshortcuts="Control+Tab Control+Shift+Tab"
            title="Ctrl+Tab and Ctrl+Shift+Tab switch file lists">
            <SegmentedControl<QuickOpenScope>
              label="Search in" value={scope} onChange={switchScope}
              options={[
                ['workspace', 'Workspace'],
                ['open', 'Open files (' + tabs.paths.length + ')'],
                ['closed', 'Recently closed (' + tabs.closed.length + ')'],
              ]}
            />
            <span aria-hidden="true">Ctrl+Tab</span>
          </div>
        )}
        <div className="quick-open-meta">
          <span data-quick-open-count aria-live="polite">
            {loading
              ? 'Searching workspace…'
              : error
                ? 'Search failed'
                : local ? count + (count === 1 ? ' file' : ' files') + (query.trim() ? ' matching your search' : '')
                : quickOpenCountLabel(count, query)}
          </span>
          {!local && reopenPath && onReopen && !fileQuery ? (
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
          aria-label={label}
          key={JSON.stringify([scope, query])}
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
              <p className="palette-empty-title">
                {local && !query.trim() ? empty : quickOpenEmptyLabel(query)}
              </p>
              <p className="palette-empty-hint">
                {local && !query.trim() ? 'Choose Workspace to browse project files.'
                  : 'Try a shorter file name or part of its path.'}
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
              const position = fileQueryPosition(query, target, match);
              return (
                <div
                  key={match.path}
                  id={quickOpenOptionId(index)}
                  role="option"
                  aria-selected={active}
                  aria-label={match.path}
                  aria-description={position?.label}
                  data-path={match.path}
                  title={match.path}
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
                  {scope === 'open' && tabs?.active === match.path && <span className="palette-row-meta">Active</span>}
                  {index < recent.length && <span className="palette-row-meta">Open</span>}
                  {position && <span className="palette-row-meta palette-file-point">{position.label}</span>}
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
