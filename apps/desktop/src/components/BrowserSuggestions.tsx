import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { CornerDownLeft } from 'lucide-react';
import type { BrowserState } from '../contract';
import { BROWSER_SUGGESTION_CHANGED, browserSuggestions, sameSuggestion, type BrowserSuggestion } from '../lib/browserSuggestions';
import { optionInView, SCROLLED_AWAY, visibleOptionAtEdge } from '../lib/optionVisibility';

interface SuggestionProps {
  page: BrowserState;
  current: RefObject<BrowserState>;
  input: RefObject<HTMLInputElement | null>;
  enabled: boolean;
  scope?: string;
  value: string;
  choose: (tabId: string, sequence: number) => void;
  notice: (message: string) => void;
}

export function useBrowserSuggestions({ page, current, input, enabled, scope, value, choose, notice }: SuggestionProps) {
  const list = useId();
  const viewport = useRef<HTMLDivElement>(null);
  const [typed, setTyped] = useState(false);
  const [held, setHeld] = useState<BrowserSuggestion | typeof SCROLLED_AWAY | null>(null);
  const pressed = useRef<{ row: BrowserSuggestion; node: HTMLButtonElement; box: DOMRect } | null>(null);
  const composing = useRef(false);
  const rows = enabled && typed ? browserSuggestions(page, value) : [];
  const selected = held && held !== SCROLLED_AWAY ? rows.findIndex((row) => sameSuggestion(row, held)) : -1;
  const open = rows.length > 0;
  const active = selected < 0 ? undefined : list + '-' + selected;

  function dismiss() {
    pressed.current = null;
    setHeld(null);
    setTyped(false);
  }

  useLayoutEffect(() => {
    dismiss();
    composing.current = false;
  }, [scope, page.active_tab_id, page.navigation, page.url]);

  useLayoutEffect(() => {
    if (!enabled) {
      dismiss();
      composing.current = false;
    }
  }, [enabled]);

  useEffect(() => {
    if (!typed) return;
    window.addEventListener('blur', dismiss);
    return () => window.removeEventListener('blur', dismiss);
  }, [typed]);

  function visible() {
    const node = viewport.current?.querySelector('[aria-selected="true"]');
    return !!active && node?.id === active && node.getAttribute('data-choice-index') === String(selected) && optionInView(node, true);
  }

  useLayoutEffect(() => {
    const panel = viewport.current;
    if (!active || !panel) return;
    const node = panel.querySelector('[aria-selected="true"]');
    node?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    const check = () => {
      if (panel === viewport.current && node?.getAttribute('aria-selected') === 'true' && !visible()) setHeld(SCROLLED_AWAY);
    };
    const resize = typeof ResizeObserver === 'undefined' ? undefined : new ResizeObserver(check);
    resize?.observe(panel);
    window.addEventListener('resize', check);
    return () => {
      resize?.disconnect();
      window.removeEventListener('resize', check);
    };
  }, [active]);

  function changed() {
    setHeld(null);
    pressed.current = null;
    setTyped(!composing.current);
  }

  function pick(choice: BrowserSuggestion) {
    dismiss();
    if (!enabled || composing.current || !input.current?.isConnected || document.activeElement !== input.current) return;
    const fresh = browserSuggestions(current.current, value);
    if (page !== current.current || !fresh.some((row) => sameSuggestion(row, choice))) {
      notice(BROWSER_SUGGESTION_CHANGED);
      return;
    }
    choose(choice.tabId, choice.sequence);
  }

  function handleKey(event: KeyboardEvent<HTMLInputElement>): boolean {
    if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return true;
    const consume = () => { event.preventDefault(); event.stopPropagation(); };
    // Enter also submits the address form. Keep consuming it until the
    // user chooses a visible row, types again or deliberately backs out.
    // Check geometry synchronously if a scroll event has not arrived yet.
    if (event.key === 'Enter' && held && !visible()) {
      consume();
      pressed.current = null;
      if (held !== SCROLLED_AWAY && selected < 0) notice(BROWSER_SUGGESTION_CHANGED);
      setHeld(SCROLLED_AWAY);
      return true;
    }
    if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return false;
    if (event.key === 'Escape' && (held || open)) {
      consume();
      if (!event.repeat) {
        pressed.current = null;
        if (held) setHeld(null);
        else dismiss();
      }
      return true;
    }
    if (open && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      consume();
      const down = event.key === 'ArrowDown';
      const step = down ? 1 : -1;
      const next = held && !visible() ? visibleOptionAtEdge(viewport.current, step) :
        selected < 0 ? (down ? 0 : rows.length - 1) : (selected + rows.length + step) % rows.length;
      pressed.current = null;
      setHeld(rows[next] ?? SCROLLED_AWAY);
      return true;
    }
    if (event.key === 'Enter' && (held || event.repeat)) {
      consume();
      if (held && held !== SCROLLED_AWAY && !event.repeat) pick(held);
      return true;
    }
    return false;
  }

  return {
    handleKey, changed, dismiss,
    attributes: {
      role: 'combobox',
      'aria-expanded': open,
      'aria-autocomplete': 'list' as const,
      'aria-controls': open ? list : undefined,
      'aria-activedescendant': active,
      onCompositionStart: () => { composing.current = true; dismiss(); },
      onCompositionEnd: () => { composing.current = false; changed(); },
    },
    options: open && (
      <div className="browser-suggestions" role="listbox" aria-label="Switch to an open tab"
        id={list} data-browser-suggestions ref={viewport} onScroll={() => {
          pressed.current = null;
          if (active && !visible()) setHeld(SCROLLED_AWAY);
        }}>
        {rows.map((row, index) => (
          <button type="button" role="option" aria-selected={selected === index}
            id={list + '-' + index} tabIndex={-1} key={row.tabId} data-browser-suggestion={row.position} data-choice-index={index}
            onPointerCancel={() => { pressed.current = null; }}
            onMouseDown={(event) => {
              if (event.button !== 0) return;
              event.preventDefault();
              const node = event.currentTarget;
              pressed.current = { row, node, box: node.getBoundingClientRect() };
            }}
            onClick={(event) => {
              const press = pressed.current;
              pressed.current = null;
              const node = event.currentTarget;
              const panel = viewport.current;
              if (!panel?.contains(node) || document.hidden ||
                  node.closest('[hidden],[inert],[aria-hidden="true"],[aria-disabled="true"]')) return;
              if (!event.detail) {
                if (optionInView(node)) pick(row);
                return;
              }
              if (event.detail !== 1 || !press || press.node !== node || !sameSuggestion(row, press.row)) return;
              const box = node.getBoundingClientRect();
              if (Math.abs(box.top - press.box.top) > 1 || Math.abs(box.left - press.box.left) > 1) return;
              // A deliberate click may land on the visible part of a clipped row.
              if ([box, panel.getBoundingClientRect()].every(area =>
                event.clientX >= area.left - 1 && event.clientX <= area.right + 1 &&
                event.clientY >= area.top - 1 && event.clientY <= area.bottom + 1)) pick(press.row);
            }}>
            <span>Tab {row.position}</span>
            <bdi dir="ltr">{row.origin}</bdi>
            <CornerDownLeft aria-hidden="true" size={13} />
          </button>
        ))}
      </div>
    ),
  };
}
