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
import { useFileFilterNavigation, validFileResults } from '../lib/fileFilterNavigation';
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
import { exactFileRows, fullFileQuery } from '../lib/fileQueryPath';
import { fileActionKeys, fileActionsKey } from '../lib/fileTreeGit';
import { matchFileTabs, nextQuickOpenScope, quickMentionPath, type QuickOpenScope, type TabScope } from '../lib/quickOpen';
import {
  ariaKeyshortcuts, effectiveKeymap, producesLayoutText, resolveKeymapAction, type EffectiveKeymap, type KeymapActionId,
} from '../lib/keymap';
import { blockedOverlay, shortcutStroke } from '../lib/shortcutSequence';
import { useShortcutSequence } from './ShortcutSequence';
import { SegmentedControl } from './ui';
import { quickOpenMenuSections, terminalMenuHandlers } from '../lib/openIn';
import {
  fileMenuPosition,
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

type PaletteTarget = 'all' | 'commands' | 'quick' | 'projects';
const PALETTE_TARGETS: Partial<Record<KeymapActionId, PaletteTarget>> = {
  commandPalette: 'all', searchCommands: 'commands', openProject: 'quick', selectProject: 'projects',
};

export function QuickOpen({
  watchTick = 0,
  tabs,
  canCopyPath,
  onInsertPath,
  initialScope = 'workspace',
  initialQuery = '',
  recentFiles = [],
  reopenPath,
  onReopen,
  getKeymap,
  palette,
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
  onChoose: (match: WorkspaceFileMatch, line?: number, scope?: TabScope, column?: number, endLine?: number) => void;
  tabs?: FileTabs;
  canCopyPath?: () => boolean;
  onInsertPath?: (path: string) => void;
  initialScope?: QuickOpenScope;
  initialQuery?: string;
  recentFiles?: readonly WorkspaceFileMatch[];
  reopenPath?: string;
  onReopen?: () => void;
  getKeymap?: () => EffectiveKeymap;
  /** The standalone workspace picker can switch search modes without losing its origin. */
  palette?: { owner: string; open: (mode: PaletteTarget) => void };
  matchesReopen?: (event: KeyboardEvent) => boolean;
  /** Installed editors for the row context menu's Open in editor action. */
  editors: readonly OpenInEditor[];
  /** Platform wording for the reveal action (`Reveal in Finder`, …). */
  revealLabel: string;
  onOpenInEditor: (path: string, editorId: string | null) => void;
  onReveal: (path: string) => void;
}) {
  const owner = useMemo(() => ({}), [tabs?.workspace, tabs?.root]);
  const [filter, setFilter] = useState({ owner, text: initialQuery });
  const query = filter.owner === owner ? filter.text : '';
  const setQuery = (text: string) => setFilter({ owner, text });
  const [selection, setSelection] = useState<QuickOpenScope>(initialScope);
  const scope = tabs ? selection : 'workspace';
  const local = useMemo(() => (
    tabs && scope !== 'workspace' ? matchFileTabs(tabs, scope, query) : null
  ), [scope, tabs, query]);
  const full = useMemo(() => fullFileQuery(tabs?.workspace, query), [tabs?.workspace, query]);
  const blocked = full === null;
  const absolute = full !== undefined;
  const target = local ?? full ?? fileQueryTarget(query);
  const fileQuery = blocked ? '' : target.query;
  const positionText = full?.literal ?? query;
  const [retryTick, setRetryTick] = useState(0);
  // Position-only edits keep the selected file and reuse the same search.
  // They still retire actions bearing an older line or column.
  const search = useMemo(() => ({ workspace: tabs?.workspace, scope, fileQuery, blocked }),
    [owner, tabs?.workspace, scope, fileQuery, blocked, absolute]);
  const request = useMemo(() => ({ search }), [search, watchTick, retryTick]);
  const action = useMemo(() => ({}), [request, query]);
  const [answer, setAnswer] = useState<{ request: object; files: WorkspaceFileMatch[]; error?: string }>();
  const fresh = answer?.request === request ? answer : undefined;
  const matches = full && fresh ? exactFileRows(full, fresh.files) : fresh?.files ?? [];
  const loading = !blocked && !local && !fresh;
  const error = local ? undefined : fresh?.error;
  const recent = fileQuery || local || blocked ? [] : recentFiles;
  const results = local ? local.matches : recent.length
    ? [...recent, ...matches.filter((match) => !recent.some((row) => row.path === match.path))].slice(0, 50)
    : matches;
  const ready = !loading && !error;
  // Typing a literal suffix can select a different file without changing
  // the search term. A watch refresh alone must never move the selection.
  const navigationScope = useMemo(() => ({ search, literal: full?.literal }), [search, full?.literal]);
  const navigation = useFileFilterNavigation(navigationScope, results, ready);
  const activeIndex = navigation.index;
  const label = scope === 'open' ? 'Open files' : scope === 'closed' ? 'Recently closed files' : 'Workspace files';
  const empty = scope === 'open' ? 'No open files in this chat.' : 'No recently closed files in this chat.';
  const count = results.length;
  const inputRef = useRef<HTMLInputElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const press = useRef<object | null>(null);
  const retryPress = useRef<{ action: object; anchor: HTMLElement | null } | null>(null);
  const composing = useRef(false);
  const mention = ready && onInsertPath ? quickMentionPath(tabs?.workspace, scope, results[activeIndex], matches) : null;

  function canAct(): boolean {
    const panel = panelRef.current;
    return !!panel?.isConnected && !document.hidden && !panel.closest('[hidden],[inert]') &&
      inputRef.current?.value === query && (canCopyPath?.() ?? true);
  }

  function choose(match: WorkspaceFileMatch) {
    if (!ready || !canAct() || !results.includes(match)) return;
    const { line, column, endLine } = fileQueryPosition(positionText, target, match) ?? {};
    const tab = scope === 'workspace' ? undefined : scope;
    if (endLine !== undefined) onChoose(match, line, tab, undefined, endLine);
    else if (column !== undefined) onChoose(match, line, tab, column);
    else if (scope !== 'workspace') onChoose(match, line, scope);
    else if (line === undefined) onChoose(match);
    else onChoose(match, line);
  }

  function switchScope(next: QuickOpenScope) {
    setSelection(next);
    inputRef.current?.focus({ preventScroll: true });
  }

  // Prefixes already owned by Quick Open remain exclusive to dismissal.
  // History lists and a picker above the viewer never arm shell routes.
  const keymap = getKeymap?.();
  const paletteTarget = scope === 'workspace' && initialScope === 'workspace' ? palette : undefined;
  const canSwitch = !!paletteTarget;
  const shortcuts = useMemo(() => {
    const map = keymap ?? effectiveKeymap({}, false);
    const entries = Object.entries(map.byChord);
    const dismiss = new Set(entries.filter(([, action]) => action === 'quickOpen').map(([key]) => key.split(' ')[0]));
    const routes = entries.filter(([key, action]) => action === 'quickOpen' ||
      (canSwitch && PALETTE_TARGETS[action] && !dismiss.has(key.split(' ')[0])));
    const hints = routes.filter(([key, action]) => action !== 'quickOpen' && !key.includes(' ')).map(([key]) => key);
    return { ...map, byChord: Object.fromEntries(routes), dismiss, hints: ariaKeyshortcuts(hints, map.isMac) };
  }, [keymap, canSwitch]);

  function shortcutAnchor(event?: KeyboardEvent) {
    const focus = document.activeElement;
    const panel = panelRef.current;
    if (!(focus instanceof HTMLElement) || !panel?.contains(focus) || !focus.isConnected ||
        (event?.target instanceof Element && event.target !== focus) ||
        focus.closest('[inert],[hidden],[aria-hidden="true"],:disabled,[readonly]') ||
        getContextMenuRequest() || document.hidden || composing.current) return null;
    // A suspended file viewer under this picker is itself an inert dialog.
    const blocked = [...document.querySelectorAll(blockedOverlay + ',dialog[open]')].some(node =>
      node !== panel && !node.closest('[inert],[hidden],[aria-hidden="true"]'));
    return blocked ? null : focus;
  }

  function shortcutOwner() {
    return keymap && keymap === getKeymap?.() && canAct()
      ? JSON.stringify([tabs?.workspace, tabs?.root, scope, watchTick, query, paletteTarget?.owner]) : null;
  }

  function searchField(event: KeyboardEvent) {
    return event.target === inputRef.current && document.activeElement === inputRef.current && document.hasFocus();
  }

  function runShortcut(event: KeyboardEvent, action: KeymapActionId) {
    if (event.repeat || !canAct()) return;
    if (action === 'quickOpen') return onDismiss();
    const mode = PALETTE_TARGETS[action];
    if (paletteTarget && mode && searchField(event)) paletteTarget.open(mode);
  }

  const sequence = useShortcutSequence(shortcuts, shortcutOwner, runShortcut, shortcutAnchor);

  function handleShortcut(event: KeyboardEvent): boolean {
    const live = getKeymap?.();
    if (!live || event.getModifierState?.('AltGraph') || /^(Dead|Process|Unidentified|Compose|AltGraph)$/.test(event.key) ||
        producesLayoutText(event, live.isMac)) return false;
    const action = resolveKeymapAction(event, live);
    const field = paletteTarget && live === keymap && searchField(event);
    if (action && (action === 'quickOpen' || (field && PALETTE_TARGETS[action])) && shortcutAnchor(event)) {
      event.preventDefault();
      event.stopPropagation();
      runShortcut(event, action);
      return true;
    }
    if (!field && !shortcuts.dismiss.has(shortcutStroke(event, live.isMac) ?? '')) return false;
    if (live !== keymap || !sequence.begin(event, shortcuts)) return false;
    event.stopPropagation();
    return true;
  }

  // The capture handler and menu callbacks must use the last committed
  // rows. A stale render cannot transfer Enter to an unrelated file.
  const view = { action, navigation, choose, canAct, results, ready, onDismiss, mention, onInsertPath,
    scope: tabs ? scope : null, reopenPath, onReopen, matchesReopen, handleShortcut };
  const latest = useRef(view);
  useLayoutEffect(() => { latest.current = view; });

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  // Escape / Tab trap / Arrow navigation / Enter live on a capture listener so
  // the shell shortcuts never fire behind Quick Open.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (composing.current || event.isComposing || event.keyCode === 229 || event.defaultPrevented) return;
      // While a T32 row context menu is open it owns Escape/Tab/arrows and
      // restores focus to the search field itself; never dismiss Quick Open
      // out from under the menu.
      if (getContextMenuRequest() !== null) return;
      const live = latest.current;
      if (document.activeElement !== document.body && !panelRef.current?.contains(document.activeElement)) return;
      if (live.handleShortcut(event)) return;
      if (live.reopenPath && live.matchesReopen?.(event)) {
        event.stopPropagation();
        event.preventDefault();
        if (!event.repeat && live.canAct()) live.onReopen?.();
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) live.onDismiss();
        return;
      }
      if (event.key === 'Tab') {
        event.preventDefault();
        event.stopPropagation();
        if (live.scope && event.ctrlKey && !event.altKey && !event.metaKey) {
          if (!event.repeat) switchScope(nextQuickOpenScope(live.scope, event.shiftKey));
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
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      if (event.shiftKey) {
        const field = inputRef.current;
        if (event.key !== 'Enter' || !field || document.activeElement !== field || event.target !== field) return;
        event.preventDefault();
        event.stopPropagation();
        if (event.repeat || !live.mention || field.disabled || field.readOnly || field.closest('[hidden],[inert]') ||
            !live.canAct() || !live.navigation.target()) return;
        live.onInsertPath?.(live.mention);
        return;
      }
      if (['ArrowDown', 'ArrowUp', 'PageDown', 'PageUp'].includes(event.key)) {
        event.preventDefault();
        event.stopPropagation();
        inputRef.current?.focus({ preventScroll: true });
        if (live.canAct()) live.navigation.move(event.key);
        return;
      }
      if (event.key === 'Enter') {
        if (event.target instanceof HTMLButtonElement || document.activeElement !== inputRef.current) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat && live.navigation.target()) live.choose(live.results[live.navigation.index]);
      }
    };
    // Reattach after the sequence capture listener when bindings change.
    // A prefix must not reach its own continuation handler.
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [shortcuts]);

  // Debounced workspace search: 120ms after typing; empty query fetches the
  // bounded index immediately. Stale responses are ignored. T105: a debounced
  // filesystem-watch batch re-runs the same search in place (query kept).
  const searchFiles = useWorkspaceFileSearch();
  useLayoutEffect(() => {
    if (request.search.scope !== 'workspace' || request.search.blocked) return;
    const { workspace, fileQuery } = request.search;
    return searchFiles({
      workspace, query: fileQuery, limit: 50, delay: fileQuery.length === 0 ? 0 : 120,
      result(rows) {
        setAnswer(validFileResults(rows, 50) ? { request, files: rows } :
          { request, files: [], error: 'The file list could not be verified. Retry to refresh it.' });
      },
      error(reason) {
        setAnswer({ request, files: [], error: errorText(reason) });
      },
    });
  }, [request, searchFiles]);

  const activeDescendant =
    !loading && !error && results[activeIndex] ? quickOpenOptionId(activeIndex) : undefined;

  function retryAnchor(button: HTMLButtonElement) {
    const field = inputRef.current;
    const unavailable = '[hidden],[inert],[aria-hidden="true"],:disabled,[readonly]';
    if (!error || !field?.isConnected || field.closest(unavailable) || button.closest(unavailable) ||
        !panelRef.current?.contains(button) || !document.hasFocus() ||
        latest.current.action !== action || !latest.current.canAct()) return null;
    return shortcutAnchor();
  }

  function retrySearch(event: ReactMouseEvent<HTMLButtonElement>) {
    const press = retryPress.current;
    retryPress.current = null;
    if (event.button || event.detail > 1 || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const field = inputRef.current;
    const anchor = retryAnchor(event.currentTarget);
    if (!field || !anchor || ((press || event.detail) && (press?.action !== action || press.anchor !== anchor))) return;
    if (!press && anchor !== field && anchor !== event.currentTarget) return;
    // The loading state removes Retry. Hand off now, while its owner and
    // selection are still live. A late response must never steal focus.
    field.focus({ preventScroll: true });
    if (retryAnchor(event.currentTarget) === field) setRetryTick((tick) => tick + 1);
  }

  function openRowMenu(
    event: ReactMouseEvent<HTMLDivElement> | ReactKeyboardEvent<HTMLInputElement>,
    match: WorkspaceFileMatch,
    option?: HTMLElement,
  ) {
    event.preventDefault();
    event.stopPropagation();
    if (!ready || !canAct() || !results.includes(match)) return;
    const anchor = option ?? event.currentTarget;
    const box = anchor.getBoundingClientRect();
    const at = 'clientX' in event ? { x: event.clientX, y: event.clientY }
      : { x: Math.round(box.left + 12), y: Math.round(box.bottom) };
    const valid = () => anchor.isConnected && !anchor.closest('[hidden], [inert]') &&
      anchor.dataset.path === match.path && !!panelRef.current?.contains(anchor) &&
      latest.current.action === action && latest.current.ready && latest.current.canAct() &&
      latest.current.results.includes(match);
    // Open and recently closed suggestions can outlive the file they name.
    // Require an exact match in the current workspace response.
    const listed = scope === 'workspace' && matchesFileLabel(match) &&
      matches.some(row => row.path === match.path && matchesFileLabel(row));
    const field = inputRef.current;
    const copy = filePathMenu(
      listed ? filePaths(tabs?.workspace, match.path) : null,
      valid, field,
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
      anchor: field,
      fallbackFocus: field,
      sameFilePosition: option ? fileMenuPosition(option, field, () =>
        inputRef.current === field && latest.current.results[latest.current.navigation.index] === match && valid()
      ) : undefined,
      header: { title: match.name, meta: match.path },
      sections: [...toContextSections(specs, QUICK_OPEN_MENU_ICONS, {
        ...terminalMenuHandlers(editors, (id) => {
          if (valid()) onOpenInEditor(match.path, id);
        }),
        'file-open': {
          onSelect: () => { if (valid()) latest.current.choose(match); },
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

  const actionKeys = fileActionKeys(!!mention, false, !!activeDescendant);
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
            {...actionKeys}
            aria-keyshortcuts={[actionKeys['aria-keyshortcuts'], shortcuts.hints].filter(Boolean).join(' ') || undefined}
            placeholder={local ? 'Search ' + label.toLowerCase() + ' or jump to a line…'
              : 'Search files or jump to a line (path:24:5 or path#L24)…'}
            value={query}
            spellCheck={false}
            autoComplete="off"
            onCompositionStart={() => { composing.current = true; }}
            onCompositionEnd={() => { composing.current = false; }}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (!fileActionsKey(event) || event.defaultPrevented || event.getModifierState('AltGraph')) return;
              // Keep the field's composition session even if the WebView
              // has not set isComposing on the individual key yet.
              event.stopPropagation();
              if (composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) return;
              event.preventDefault();
              if (!activeDescendant || event.repeat || event.currentTarget !== document.activeElement) return;
              const option = navigation.target();
              if (option) openRowMenu(event, results[activeIndex], option);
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
            {blocked ? 'Outside this workspace or unsupported path'
              : ready && count > 0 && activeIndex < 0 ? 'Use arrows to select a file' : loading
              ? 'Searching workspace…'
              : error
                ? 'Search failed'
                : local ? count + (count === 1 ? ' file' : ' files') + (query.trim() ? ' matching your search' : '')
                : quickOpenCountLabel(count, query)}
          </span>
          {!blocked && !local && reopenPath && onReopen && !fileQuery ? (
            <button type="button" className="button button-quiet quick-open-reopen"
              data-reopen-file title={'Reopen ' + reopenPath} onClick={onReopen}>
              <RotateCcw size={12} aria-hidden="true" />
              <span>Reopen {reopenPath.split('/').pop()}</span>
            </button>
          ) : <span className="quick-open-hint">↑↓ navigate · PgUp/PgDn · Enter open · Esc close</span>}
        </div>
        <div
          className="palette-list quick-open-list"
          id="quick-open-list"
          role="listbox"
          aria-label={label}
          key={JSON.stringify([tabs?.workspace, tabs?.root, scope, fileQuery])}
          ref={navigation.list}
          onScroll={navigation.onScroll}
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
                onPointerDown={event => {
                  const plain = !event.button && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
                  retryPress.current = { action, anchor: plain ? retryAnchor(event.currentTarget) : null };
                }}
                onPointerCancel={() => { retryPress.current = null; }}
                onMouseDown={event => { if (!event.button) event.preventDefault(); }}
                onKeyDown={event => {
                  if (event.key !== 'Enter' && event.key !== ' ') return;
                  if (event.repeat || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
                      event.getModifierState('AltGraph') || composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
                    event.preventDefault();
                    return;
                  }
                  retryPress.current = { action, anchor: retryAnchor(event.currentTarget) };
                }}
                onClick={retrySearch}
              >
                Retry
              </button>
            </div>
          ) : results.length === 0 ? (
            <div className="palette-empty quick-open-empty" role="status">
              <p className="palette-empty-title">
                {blocked ? 'Cannot use this path' : local && !query.trim() ? empty : quickOpenEmptyLabel(query)}
              </p>
              <p className="palette-empty-hint">
                {absolute ? 'Use the exact path of a file in this workspace.'
                  : local && !query.trim() ? 'Choose Workspace to browse project files.'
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
              const position = fileQueryPosition(positionText, target, match);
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
                  onMouseMove={event => navigation.hovered(event, index)}
                  onPointerDown={() => { press.current = action; }}
                  onClick={event => {
                    const start = press.current;
                    press.current = null;
                    if (!event.detail || !start || start === action) choose(match);
                  }}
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
            {mention ? 'Shift+Enter adds the path to your prompt' :
              'Read-only viewer · files outside the workspace are never exposed'}
          </span>
          <span className="palette-footer-brand">TruongCode</span>
        </div>
      </div>
      {sequence.hint}
    </div>
  );
}
