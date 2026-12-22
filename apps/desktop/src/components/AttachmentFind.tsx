import {
  createContext, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent,
} from 'react';
import { ChevronDown, ChevronUp, Search, X } from 'lucide-react';
import { attachmentMatches } from '../lib/attachmentFind';
import {
  ariaKeyshortcuts, detectMacPlatform, effectiveKeymap, fixedShortcutLabel, formatChord,
  matchesFixedFindNext, matchesFixedFindPrevious, resolveKeymapAction, type EffectiveKeymap,
} from '../lib/keymap';
import { literalAccents, prepareLiteralText, type LiteralScanner } from '../lib/textSearch';

export const AttachmentFindKeymap = createContext<EffectiveKeymap | null>(null);
const MAX_QUERY = 256;

function useMatches(data: string, query: string) {
  const accents = query ? literalAccents(query) : null;
  const [ready, setReady] = useState<{
    data: string;
    accents: boolean;
    scan: LiteralScanner;
  } | null>(null);

  useEffect(() => {
    if (accents === null) {
      setReady(null);
      return;
    }
    const mode = accents;
    const work = prepareLiteralText(data, mode);
    let timer: number | undefined;
    function advance() {
      const until = performance.now() + 6;
      do {
        const step = work.next();
        if (step.done) {
          setReady({ data, accents: mode, scan: step.value });
          return;
        }
      } while (performance.now() < until);
      timer = window.setTimeout(advance, 0);
    }
    advance();
    return () => window.clearTimeout(timer);
  }, [data, accents]);

  return useMemo(() => ready?.data === data && ready.accents === accents
    ? attachmentMatches(ready.scan, query) : null, [data, accents, query, ready]);
}

// Both the staged and the stored viewer are keyed to an individual attachment.
// No global Find state, DOM listeners or index survives closing the preview.
export function useAttachmentFind(data: string, pages: number[], closePreview: () => void) {
  const provided = useContext(AttachmentFindKeymap);
  const bindings = useMemo(() => provided ?? effectiveKeymap({}, detectMacPlatform()), [provided]);
  const { isMac } = bindings;
  const shortcuts = bindings.bindings.findInSession;
  const trigger = useRef<HTMLButtonElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const restore = useRef<HTMLElement | null>(null);
  const [manualPage, setManualPage] = useState(0);
  const [search, setSearch] = useState<{ query: string; current: number | null } | null>(null);
  const open = !!search;
  const query = search?.query ?? '';
  const matches = useMatches(data, query);
  const count = matches?.count ?? 0;
  // Stepping to a lone match should reveal it again after scrolling.
  const match = useMemo(() => search?.current != null ? matches?.at(search.current) : null, [matches, search]);
  let page = manualPage;
  if (match) {
    page = 0;
    while (page + 1 < pages.length && pages[page + 1] <= match.start) page++;
  }

  useLayoutEffect(() => {
    if (open) input.current?.focus({ preventScroll: true });
  }, [open]);

  function focus() {
    if (open) {
      input.current?.focus({ preventScroll: true });
      input.current?.select();
      return;
    }
    const node = document.activeElement;
    restore.current = node instanceof HTMLElement && trigger.current?.closest('.composer-context-preview')?.contains(node)
      ? node : trigger.current;
    setSearch({ query: '', current: null });
  }

  function close() {
    setManualPage(page);
    setSearch(null);
    const node = restore.current;
    (node?.isConnected && !node.matches(':disabled') ? node : trigger.current)?.focus({ preventScroll: true });
  }

  function changePage(next: number) {
    setManualPage(next);
    if (search) setSearch({ query, current: null });
  }

  function step(direction: 1 | -1) {
    if (!search || !matches || !count) return;
    const current = matches.step(search.current, direction, pages[page], pages[page + 1] ?? data.length);
    setSearch({ query, current });
  }

  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    const target = event.target;
    if (event.defaultPrevented || !(target instanceof HTMLElement) || !event.currentTarget.contains(target)) return;
    if (target.closest('[inert],[hidden],[aria-hidden="true"]') || event.nativeEvent.isComposing ||
        event.keyCode === 229 || event.getModifierState?.('AltGraph')) {
      event.stopPropagation();
      return;
    }
    const plain = !event.metaKey && !event.ctrlKey && !event.altKey;
    const action = resolveKeymapAction(event, bindings);
    if (action === 'findInSession') focus();
    else if (event.key === 'Escape' && plain && !event.shiftKey) open ? close() : closePreview();
    else if (!open) return;
    else if (matchesFixedFindNext(event, isMac)) step(1);
    else if (matchesFixedFindPrevious(event, isMac)) step(-1);
    else if (plain && (event.key === 'F3' || (event.key === 'Enter' && target === input.current))) {
      step(event.shiftKey ? -1 : 1);
    } else if (target !== input.current) return;
    else {
      // Keep shortcut handling local while editing a query. Native input
      // movement, selection, clipboard and undo still work.
      event.stopPropagation();
      if (action || ((event.metaKey || event.ctrlKey) && !event.altKey && event.key.length === 1 &&
          !/^[acvxyz]$/i.test(event.key))) event.preventDefault();
      return;
    }
    event.preventDefault();
    event.stopPropagation();
  }

  const status = !query ? '' : !matches ? 'Searching…' : !count ? 'No matches'
    : search?.current == null ? count + (count === 1 ? ' match' : ' matches') : (search.current + 1) + ' of ' + count;
  const button = <button type="button" className="icon-button" ref={trigger} aria-label="Find in attachment"
    title={'Find in attachment' + (shortcuts[0] ? ' (' + formatChord(shortcuts[0], isMac) + ')' : '')}
    aria-expanded={open} aria-keyshortcuts={ariaKeyshortcuts(shortcuts, isMac)} onClick={open ? close : focus}>
    <Search size={14} aria-hidden="true" />
  </button>;
  const bar = open && <div className="attachment-find" role="search" aria-label="Find in attachment"
    data-quote-ignore="true" onMouseDown={(event) => {
      if (document.activeElement === input.current && event.target instanceof Element &&
          event.target.closest('button')) event.preventDefault();
    }}>
    <input type="text" ref={input} className="find-input" aria-label="Find in attachment"
      placeholder="Find in attachment" maxLength={MAX_QUERY}
      spellCheck={false} autoComplete="off" autoCapitalize="none" autoCorrect="off"
      value={query} onChange={(event) => {
        setManualPage(page);
        setSearch({ query: event.target.value.slice(0, MAX_QUERY).replace(/[\ud800-\udbff]$/, ''), current: 0 });
      }} />
    <div className="attachment-find-actions">
      <small role="status" aria-live="polite" aria-atomic="true">{status}</small>
      <button type="button" className="icon-button" aria-label="Previous match" disabled={!count}
        title={'Previous match (' + fixedShortcutLabel('findPrevious', isMac) + ' / Shift+Enter)'}
        onClick={() => step(-1)}><ChevronUp size={14} aria-hidden="true" /></button>
      <button type="button" className="icon-button" aria-label="Next match" disabled={!count}
        title={'Next match (' + fixedShortcutLabel('findNext', isMac) + ' / Enter)'}
        onClick={() => step(1)}><ChevronDown size={14} aria-hidden="true" /></button>
      <button type="button" className="icon-button" aria-label="Close attachment find" onClick={close}>
        <X size={14} aria-hidden="true" />
      </button>
    </div>
  </div>;

  return { open, page, changePage, match, button, bar, onKeyDown };
}
