import { useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react';
import { ArrowRight, Search } from 'lucide-react';
import type { HomeOverview, HomeSession } from '../contract';
import type { EffectiveKeymap } from '../lib/keymap';
import { pickerAliases, pickerStep } from '../lib/pickerNavigation';
import { homeSessionTitle } from '../lib/home';
import { quickCandidates, quickMatches, type HomeBoard } from '../lib/homeQuick';
import { SEARCH_QUERY_MAX_CHARS } from '../lib/search';
import { parseSessionReference } from '../lib/sessionReference';
import { resultFieldBlocked } from '../lib/sessionResultKeys';
import { optionInView, SCROLLED_AWAY } from '../lib/optionVisibility';
import { backgroundGesture } from '../lib/tabBackground';
import type { BackgroundOpen } from './SessionResultRow';

/** Keep the popup inside the scrolling Home pane, including at non-default zoom. */
function position(form: HTMLElement, popup: HTMLElement) {
  const pane = form.closest('.home-viewport');
  if (!pane || !form.offsetHeight) return;
  const bounds = pane.getBoundingClientRect();
  const rect = form.getBoundingClientRect();
  const scale = rect.height / form.offsetHeight;
  if (!scale) return;
  const below = (bounds.bottom - rect.bottom) / scale;
  const above = (rect.top - bounds.top) / scale;
  const up = below < 180 && above > below;
  popup.dataset.side = up ? 'above' : 'below';
  popup.style.maxHeight = Math.max(48, Math.min(314, (up ? above : below) - 12)) + 'px';
}

export function HomeSearch({
  pickerKeymap, query, onQuery, overview, board, sessions, pinnedIds, labels, visibleNames, hasResults,
  onSearch, onPick, onBackground,
}: {
  pickerKeymap?: EffectiveKeymap;
  query: string;
  onQuery: (query: string) => void;
  overview: HomeOverview | null;
  board?: HomeBoard;
  sessions: readonly HomeSession[];
  pinnedIds: readonly string[];
  labels: ReadonlyMap<string, string>;
  visibleNames: ReadonlyMap<string, string>;
  hasResults: boolean;
  onSearch: (query: string) => void;
  onPick?: (row: HomeSession) => void;
  onBackground?: BackgroundOpen;
}) {
  const form = useRef<HTMLFormElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const composing = useRef(false);
  const [engaged, setEngaged] = useState(false);
  const [active, setActive] = useState<HomeSession | null | typeof SCROLLED_AWAY>(null);
  const id = useId();
  const open = !!(engaged && board && overview && onPick && query.trim());
  const candidates = useMemo(() => open && overview && board
    ? quickCandidates(overview, board, sessions) : [],
  [open, overview, board?.workspacePath, board?.sessions, board?.activeSession, sessions]);
  const rows = useMemo(() => quickMatches(candidates, query, pinnedIds, visibleNames),
    [candidates, query, pinnedIds, visibleNames]);
  const requestedId = parseSessionReference(query);
  const lost = active === SCROLLED_AWAY;
  const index = active && !lost ? rows.indexOf(active) : -1;
  const mac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

  function dismiss() {
    setEngaged(false);
    setActive(null);
  }

  function reveal(text: string) {
    if (text.trim() && !composing.current && input.current === document.activeElement) setEngaged(true);
  }

  function checkSelection() {
    const popup = list.current;
    const choice = popup?.querySelector('[aria-selected="true"]');
    if (choice && !optionInView(choice, true, popup?.closest('.home-viewport'))) setActive(SCROLLED_AWAY);
  }

  useLayoutEffect(() => {
    if (!open) return;
    const root = form.current!;
    const popup = list.current!;
    const pane = root.closest('.home-viewport');
    const place = () => {
      position(root, popup);
      checkSelection();
    };
    const outside = (event: PointerEvent) => {
      if (!root.contains(event.target as Node)) dismiss();
    };
    place();
    const resize = typeof ResizeObserver === 'undefined' ? null : new ResizeObserver(place);
    if (pane) resize?.observe(pane);
    resize?.observe(root);
    pane?.addEventListener('scroll', place);
    window.addEventListener('resize', place);
    window.addEventListener('pointerdown', outside, true);
    window.addEventListener('blur', dismiss);
    document.addEventListener('visibilitychange', dismiss);
    return () => {
      resize?.disconnect();
      pane?.removeEventListener('scroll', place);
      window.removeEventListener('resize', place);
      window.removeEventListener('pointerdown', outside, true);
      window.removeEventListener('blur', dismiss);
      document.removeEventListener('visibilitychange', dismiss);
    };
  }, [open]);

  useLayoutEffect(() => {
    if (active && !lost && index < 0) setActive(null);
    const popup = list.current;
    const choice = popup?.children[index] as HTMLElement | undefined;
    if (!popup || !choice) return;
    const top = choice.offsetTop;
    const bottom = top + choice.offsetHeight;
    // Keep the popup's four-pixel padding when wrapping to the last row.
    // WebKit rounds offsetHeight and scrollTop differently at 120% zoom.
    if (top < popup.scrollTop) popup.scrollTop = Math.max(0, top - 4);
    else if (bottom > popup.scrollTop + popup.clientHeight) popup.scrollTop = bottom - popup.clientHeight + 4;
  }, [active, lost, index]);

  function pick(row: HomeSession, anchor: HTMLButtonElement, background: boolean) {
    if (!open || composing.current || !rows.includes(row) || !anchor.isConnected ||
        input.current?.value !== query || resultFieldBlocked(input.current)) return;
    if (background) onBackground?.(row, anchor);
    else onPick?.(row);
  }

  function pointer(event: MouseEvent<HTMLButtonElement>, row: HomeSession) {
    const background = backgroundGesture(event, mac);
    if (event.defaultPrevented || (!background && event.button !== 0)) return;
    event.preventDefault();
    event.stopPropagation();
    pick(row, event.currentTarget, background);
  }

  function key(event: KeyboardEvent<HTMLInputElement>) {
    const { nativeEvent, currentTarget: field } = event;
    if (event.defaultPrevented || document.activeElement !== field || composing.current ||
        nativeEvent.isComposing || nativeEvent.keyCode === 229) return;
    const plain = !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
    const altGraph = nativeEvent.getModifierState('AltGraph');
    if (event.key === 'Escape' && query) {
      // A menu may have returned focus while Escape is held. Chromium
      // also clears search fields on a modified or repeating Escape.
      event.preventDefault();
      if (event.repeat || !plain || altGraph || resultFieldBlocked(field)) return;
      event.stopPropagation();
      dismiss();
      onQuery('');
      return;
    }
    if (altGraph || resultFieldBlocked(field)) return;
    if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(event.key)) {
      setActive(null);
      return;
    }
    if (!open) return;
    const alias = pickerStep(nativeEvent, { keymap: pickerKeymap, anchor: field });
    const background = !!onBackground && backgroundGesture({
      button: 0, ctrlKey: event.ctrlKey, altKey: event.altKey, metaKey: event.metaKey, shiftKey: event.shiftKey,
    }, mac);
    const popup = list.current;
    const choice = popup?.children[index];
    const pane = popup?.closest('.home-viewport');
    if (event.key === 'Enter' && (lost || index >= 0) && (plain || background)) {
      event.preventDefault();
      event.stopPropagation();
      // Scroll delivery may lag behind Enter. Never fall through to a
      // full-text search when the user meant to open a selected chat.
      if (!optionInView(choice, true, pane)) setActive(SCROLLED_AWAY);
      else if (choice instanceof HTMLButtonElement && !event.repeat) pick(rows[index]!, choice, background);
    } else if ((alias || (plain && (event.key === 'ArrowUp' || event.key === 'ArrowDown'))) && rows.length) {
      event.preventDefault();
      event.stopPropagation();
      const down = alias === 'next' || event.key === 'ArrowDown';
      if (lost || (index >= 0 && !optionInView(choice, true, pane))) {
        const visible = rows.map((_, i) => i).filter(i => optionInView(popup?.children[i], false, pane));
        const next = down ? visible[0] : visible.at(-1);
        setActive(next === undefined ? SCROLLED_AWAY : rows[next]);
        return;
      }
      const next = down ? index + 1 : index <= 0 ? rows.length - 1 : index - 1;
      setActive(rows[next % rows.length]!);
    }
  }

  const backgroundHint = onBackground ? ` ${mac ? 'Command' : 'Control'} Enter opens in a background tab.` : '';
  const description = open && lost
    ? 'Use the arrow keys to choose a visible chat or select Search all.' + backgroundHint
    : open
    ? 'Enter searches all sessions. Use the arrow keys and Enter to open a recent chat by title, project or ID.' + backgroundHint
    : hasResults && !query ? 'Press Down Arrow to focus recent sessions.' : undefined;
  return (
    <form ref={form} className="home-search" role="search" onSubmit={(event) => {
      event.preventDefault();
      if (!composing.current && !resultFieldBlocked(event.currentTarget)) onSearch(query);
    }}>
      <Search size={15} className="home-search-icon" aria-hidden="true" />
      <input
        ref={input}
        type="search"
        role="combobox"
        className="home-search-input"
        data-result-input={query.trim() ? undefined : ''}
        aria-autocomplete="list"
        aria-controls={open ? id : undefined}
        aria-expanded={open}
        aria-activedescendant={index >= 0 ? id + '-' + index : undefined}
        aria-keyshortcuts={open
          ? ['ArrowDown ArrowUp', rows.length > 0 && pickerAliases(pickerKeymap)].filter(Boolean).join(' ')
          : hasResults && !query ? 'ArrowDown' : undefined}
        aria-description={description}
        placeholder="Search sessions"
        aria-label="Search sessions"
        maxLength={SEARCH_QUERY_MAX_CHARS}
        value={query}
        onChange={(event) => { setActive(null); onQuery(event.target.value); reveal(event.target.value); }}
        onKeyDown={key}
        onClick={() => { setActive(null); reveal(query); }}
        onFocus={() => reveal(query)}
        onBlur={() => { composing.current = false; dismiss(); }}
        onCompositionStart={() => { composing.current = true; dismiss(); }}
        onCompositionEnd={(event) => { composing.current = false; reveal(event.currentTarget.value); }}
        autoComplete="off"
        spellCheck={false}
        enterKeyHint="search"
      />
      {query && (
        <button type="submit" className="home-search-submit" aria-label="Search all sessions" title="Search all sessions">
          <span>Search all</span>
          <ArrowRight size={14} aria-hidden="true" />
        </button>
      )}
      {open && (
        <>
          <span className="sr-only" role="status">
            {rows.length ? `${rows.length} recent chat match${rows.length === 1 ? '' : 'es'}` : 'No recent chats match'}
          </span>
          <div ref={list} id={id} role="listbox" aria-label="Recent chats by title, project or ID" className="home-quick"
            onScroll={checkSelection}>
            {rows.length === 0 && <div className="home-quick-empty" role="option" aria-disabled="true">No recent chats match</div>}
            {rows.map((row, i) => (
              <button
                key={JSON.stringify([query, row.id, row.workspace_path, row.created_at])}
                id={id + '-' + i}
                type="button"
                role="option"
                aria-selected={index === i}
                tabIndex={-1}
                className="home-quick-row"
                onMouseDown={(event) => event.preventDefault()}
                onClick={(event) => pointer(event, row)}
                onAuxClick={(event) => pointer(event, row)}
                title={[homeSessionTitle(row), visibleNames.get(row.workspace_path), row.workspace_path].filter(Boolean).join(' · ')}
              >
                <span>{homeSessionTitle(row)}</span>
                <span className="home-quick-project">
                  {requestedId && (requestedId === row.id ? 'ID match · ' : 'Text match · ')}
                  {labels.get(row.workspace_path)}
                </span>
              </button>
            ))}
          </div>
        </>
      )}
    </form>
  );
}
