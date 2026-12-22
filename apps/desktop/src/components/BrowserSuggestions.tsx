import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { CornerDownLeft } from 'lucide-react';
import type { BrowserState } from '../contract';
import { BROWSER_SUGGESTION_CHANGED, browserSuggestions, sameSuggestion, type BrowserSuggestion } from '../lib/browserSuggestions';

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
  const [typed, setTyped] = useState(false);
  const [held, setHeld] = useState<BrowserSuggestion | null>(null);
  const pressed = useRef<BrowserSuggestion | null>(null);
  const composing = useRef(false);
  const rows = enabled && typed ? browserSuggestions(page, value) : [];
  const selected = held ? rows.findIndex((row) => sameSuggestion(row, held)) : -1;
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

  useLayoutEffect(() => {
    if (active) document.getElementById(active)?.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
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
    if (event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return false;
    const consume = () => { event.preventDefault(); event.stopPropagation(); };
    if (event.key === 'Escape' && (held || open)) {
      consume();
      if (!event.repeat) {
        if (held) setHeld(null);
        else dismiss();
      }
      return true;
    }
    if (open && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
      consume();
      const down = event.key === 'ArrowDown';
      const next = selected < 0 ? (down ? 0 : rows.length - 1) :
        (selected + rows.length + (down ? 1 : -1)) % rows.length;
      setHeld(rows[next]);
      return true;
    }
    if (event.key === 'Enter' && (held || event.repeat)) {
      consume();
      if (held && !event.repeat) pick(held);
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
        id={list} data-browser-suggestions>
        {rows.map((row, index) => (
          <button type="button" role="option" aria-selected={selected === index}
            id={list + '-' + index} tabIndex={-1} key={row.tabId} data-browser-suggestion={row.position}
            onMouseDown={(event) => {
              if (event.button !== 0) return;
              event.preventDefault();
              pressed.current = row;
            }}
            onClick={(event) => {
              const choice = event.detail === 0 ? row : pressed.current;
              pressed.current = null;
              if (choice && sameSuggestion(row, choice) && event.detail <= 1) pick(choice);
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
