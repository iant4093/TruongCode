import { useCallback, useLayoutEffect, useRef, useState, type RefObject } from 'react';
import {
  browserFind, clearBrowserFind,
  type BrowserFindRequest, type BrowserFindResult, type BrowserFindStep, type BrowserState,
} from '../contract';
import { browserFindCountLabel, describeBrowserError, domOverlayOpen } from './browser';
import { windowVisible } from './visibility';

interface Draft {
  open: boolean;
  query: string;
}

interface Options {
  browser: BrowserState;
  current: RefObject<BrowserState>;
  dockOpen: boolean;
  enabled: boolean;
  focusPage: (page: BrowserState) => void;
  notice: (message: string) => void;
}

const CLOSED: Draft = { open: false, query: '' };
const MAX_QUERY = 200;
let nextRequest = 0;

function tooLong(query: string) {
  return Array.from(query.trim()).length > MAX_QUERY;
}

function label(query: string, result: BrowserFindResult | 'searching' | null) {
  if (tooLong(query)) return 'Max 200';
  if (result === 'searching') return 'Searching…';
  if (!result) return query.trim() ? 'Enter to find' : '';
  if (result.limited && result.count === 0) return 'Partial search';
  return browserFindCountLabel(query, result.count, result.index) + (result.limited ? '+' : '');
}

// Only committed query text and whether the bar was open belong to the tab.
// Results, queued steps and IME text belong to a single visible document.
export function useBrowserFind({ browser, current, dockOpen, enabled, focusPage, notice }: Options) {
  const [drafts, setDrafts] = useState(new Map<string, Draft>());
  const [result, setResult] = useState<BrowserFindResult | 'searching' | null>(null);
  const [composition, setComposition] = useState<string | null>(null);
  const input = useRef<HTMLInputElement | null>(null);
  const composing = useRef(false);
  const focus = useRef<string | null>(null);
  const timer = useRef<number | null>(null);
  const active = useRef<BrowserFindRequest | null>(null);
  const busy = useRef(false);
  const anchor = useRef(0);
  const steps = useRef<BrowserFindStep[]>([]);
  const id = browser.active_tab_id;
  const draft = (id && drafts.get(id)) || CLOSED;
  const open = dockOpen && draft.open && browser.page_open;
  const query = composition ?? draft.query;
  const available = browser.page_open && !!id && browser.navigation != null && browser.sequence != null;
  const ready = enabled && available && !browser.loading;
  const canStep = ready && !!query.trim() && !tooLong(query) && composition === null;

  const cancelTimer = useCallback(() => {
    if (timer.current !== null) window.clearTimeout(timer.current);
    timer.current = null;
  }, []);
  const retire = useCallback(() => {
    cancelTimer();
    steps.current.length = 0;
    busy.current = false;
    anchor.current = 0;
    const owner = active.current;
    active.current = null;
    if (owner) void clearBrowserFind(owner).catch(() => undefined);
  }, [cancelTimer]);

  useLayoutEffect(() => {
    setDrafts((previous) => {
      let next = previous;
      for (const [key, value] of previous) {
        const removed = !browser.tabs.some((tab) => tab.id === key);
        if (!removed && (dockOpen || !value.open)) continue;
        if (next === previous) next = new Map(previous);
        if (removed) next.delete(key);
        else next.set(key, { ...value, open: false });
      }
      return next;
    });
  }, [browser.tabs, dockOpen]);

  useLayoutEffect(() => {
    composing.current = false;
    setComposition(null);
    setResult(null);
    return retire;
  }, [id, browser.url, browser.navigation, browser.loading, browser.page_open, enabled, open, retire]);

  useLayoutEffect(() => {
    if (!focus.current) return;
    if (focus.current === id && enabled && open) {
      input.current?.focus();
      input.current?.select();
    }
    focus.current = null;
  }, [enabled, id, open]);

  function samePage() {
    const page = current.current;
    return page.active_tab_id === id && page.navigation === browser.navigation &&
      page.page_open && page.url === browser.url && !page.loading;
  }

  function allowed() {
    return ready && samePage() && windowVisible() && !domOverlayOpen(document);
  }

  function show() {
    if (!enabled || !available || !id) return;
    notice('');
    if (open) {
      input.current?.focus();
      input.current?.select();
    } else {
      focus.current = id;
      setDrafts((previous) => new Map(previous).set(id, { ...draft, open: true }));
    }
  }

  function close() {
    retire();
    if (id) setDrafts((previous) => new Map(previous).set(id, { ...draft, open: false }));
    if (allowed()) focusPage(current.current);
  }

  async function run(value: string, direction: BrowserFindStep) {
    if (!allowed() || !value.trim() || tooLong(value) || composing.current) return;
    if (busy.current) {
      // Preserve consecutive Enter presses without racing native callbacks.
      if (steps.current.length < 32) steps.current.push(direction);
      return;
    }
    let step: BrowserFindStep | undefined = direction;
    while (step) {
      const state = current.current;
      if (!allowed() || !state.active_tab_id || state.navigation == null || state.sequence == null) return;
      const owner: BrowserFindRequest = {
        page: { tab_id: state.active_tab_id, navigation: state.navigation, url: state.url },
        sequence: state.sequence,
        request: ++nextRequest,
        anchor: anchor.current,
      };
      active.current = owner;
      busy.current = true;
      setResult('searching');
      try {
        const found = await browserFind(value, step, owner);
        if (active.current !== owner) return;
        if (!allowed() || found.url !== owner.page.url) {
          retire();
          setResult(null);
          return;
        }
        anchor.current = found.index;
        step = steps.current.shift();
        if (!step) {
          busy.current = false;
          setResult(found);
        }
      } catch (reason: unknown) {
        if (active.current !== owner) return;
        retire();
        setResult(null);
        if (allowed()) notice(describeBrowserError(reason));
        return;
      }
    }
  }

  function edit(value: string) {
    if (!id) return;
    retire();
    notice('');
    setResult(null);
    if (composing.current) {
      setComposition(value);
      return;
    }
    setDrafts((previous) => new Map(previous).set(id, { open: true, query: value }));
    if (!ready || !value.trim() || tooLong(value)) return;
    timer.current = window.setTimeout(() => {
      timer.current = null;
      void run(value, 'new');
    }, 120);
  }

  function step(direction: 'next' | 'prev') {
    if (!canStep || composing.current) return;
    cancelTimer();
    void run(query, direction);
  }

  return {
    open, show, close, query, available, canStep, input, step, edit,
    composing,
    beginComposition() {
      composing.current = true;
      retire();
      setComposition(draft.query);
      setResult(null);
    },
    endComposition(value: string) {
      if (!composing.current) return;
      composing.current = false;
      setComposition(null);
      edit(value);
    },
    empty: result !== null && result !== 'searching' && result.count === 0,
    label: composition === null ? label(query, result) : '',
  };
}
