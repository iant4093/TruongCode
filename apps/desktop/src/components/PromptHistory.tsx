import { useCallback, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { CSSProperties, RefObject } from 'react';
import { createPortal } from 'react-dom';
import { History } from 'lucide-react';
import { promptHits } from '../lib/promptHistory';
import { optionInView } from '../lib/optionVisibility';
import { pickerAliases, pickerFieldStep } from '../lib/pickerNavigation';
import { matchesFixedStopTurn, type EffectiveKeymap } from '../lib/keymap';

export function PromptHistory({
  entries, editor, keymap, onPreview, onClose: finish, shell = false, sessionFindOpen = false,
}: {
  entries: readonly string[];
  editor: RefObject<HTMLTextAreaElement | null>;
  keymap: EffectiveKeymap;
  sessionFindOpen?: boolean;
  onPreview?: (text: string) => void;
  /** Shell recall requires an explicit selection. Refocusing the editor cancels. */
  shell?: boolean;
  /** Only an explicit pick or editor focus keeps a prompt. */
  onClose: (text: string | null, focus: boolean) => void;
}) {
  const id = useId();
  const searchLabel = shell ? 'Search recent shell commands' : 'Search sent prompts';
  const popup = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const composing = useRef(false);
  // Escape restores editor focus synchronously. Ignore that focusin before
  // React unmounts this list, or it will accept the highlighted preview.
  const closing = useRef(false);
  const onClose = useCallback((text: string | null, focus: boolean) => {
    if (closing.current) return;
    closing.current = true;
    finish(text, focus);
  }, [finish]);
  const [position, setPosition] = useState<CSSProperties>({});
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const hits = useMemo(() => promptHits(entries, query), [entries, query]);
  const selected = hits[active];
  const preview = selected ? entries[selected.index]! : '';
  const visible = useCallback(() => optionInView(
    list.current?.querySelector('[aria-selected="true"]'), true,
  ), []);
  const checkSelection = useCallback(() => {
    if (!visible()) setActive(-1);
  }, [visible]);

  function step(delta: number) {
    if (active >= 0 && visible()) {
      setActive(Math.max(0, Math.min(hits.length - 1, active + delta)));
      return;
    }
    // The user browsed with the scrollbar or resized the window. Re-enter
    // the visible rows without jumping back to the former selection.
    for (let i = delta > 0 ? 0 : hits.length - 1; i >= 0 && i < hits.length; i += delta) {
      if (optionInView(list.current?.children[i])) {
        setActive(i);
        return;
      }
    }
    setActive(-1);
  }

  useLayoutEffect(() => {
    const place = () => {
      const card = editor.current?.closest('.composer-card');
      if (!card) return;
      const box = card.getBoundingClientRect();
      const available = Math.max(0, window.innerWidth - 16);
      const width = Math.min(available, Math.max(240, box.width));
      // Reserve native traffic lights and Windows caption controls. A short
      // new-thread window can fit more rows below the editor than above it.
      const viewport = card.closest('.content-viewport')?.getBoundingClientRect();
      const above = box.top - Math.max(36, viewport?.top ?? 0) - 14;
      const below = (viewport?.bottom || window.innerHeight) - box.bottom - 14;
      const up = above >= 120 || above >= below;
      setPosition({
        width, left: Math.max(8, Math.min(box.left, window.innerWidth - width - 8)),
        maxHeight: Math.max(88, Math.min(330, up ? above : below)),
        ...(up ? { bottom: window.innerHeight - box.top + 6 } : { top: box.bottom + 6, bottom: 'auto' }),
      });
    };
    place();
    input.current?.focus({ preventScroll: true });
    const resize = typeof ResizeObserver === 'function' ? new ResizeObserver(place) : null;
    if (editor.current) resize?.observe(editor.current);
    const bounds = typeof ResizeObserver === 'function' ? new ResizeObserver(checkSelection) : null;
    if (list.current) bounds?.observe(list.current);
    window.addEventListener('resize', place);
    return () => {
      resize?.disconnect();
      bounds?.disconnect();
      window.removeEventListener('resize', place);
    };
  }, [editor, checkSelection]);

  useLayoutEffect(() => {
    onPreview?.(preview);
    const pane = list.current;
    const row = pane?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (!row || !pane) return;
    // Scroll only the results, never the conversation behind them.
    const top = row.offsetTop;
    const bottom = top + row.offsetHeight;
    if (top < pane.scrollTop) pane.scrollTop = Math.max(0, top - 3);
    else if (bottom > pane.scrollTop + pane.clientHeight) pane.scrollTop = bottom - pane.clientHeight + 3;
  }, [preview, onPreview, active, query]);

  useLayoutEffect(() => {
    if (position.width !== undefined) checkSelection();
  }, [position, checkSelection]);

  useLayoutEffect(() => {
    const outside = (event: Event) => {
      const target = event.target;
      if (target instanceof Node && popup.current?.contains(target)) return;
      if (target === editor.current) {
        if (event.type === 'focusin') {
          onClose(!shell && !composing.current && input.current?.value === query && preview && visible()
            ? preview : null, false);
        }
      } else {
        onClose(null, false);
      }
    };
    const leaveWindow = () => onClose(null, false);
    document.addEventListener('pointerdown', outside, true);
    document.addEventListener('focusin', outside, true);
    window.addEventListener('blur', leaveWindow);
    return () => {
      document.removeEventListener('pointerdown', outside, true);
      document.removeEventListener('focusin', outside, true);
      window.removeEventListener('blur', leaveWindow);
    };
  }, [editor, onClose, preview, query, shell, visible]);

  return createPortal(
    <div className="composer-popup prompt-history" ref={popup} style={position}>
      <div className="prompt-history-header">
        <History size={14} aria-hidden="true" />
        <input
          ref={input}
          type="search"
          role="combobox"
          aria-label={searchLabel}
          aria-autocomplete="list"
          aria-expanded="true"
          aria-controls={id}
          aria-activedescendant={selected ? id + '-' + selected.index : undefined}
          aria-keyshortcuts={hits.length ? pickerAliases(keymap) : undefined}
          placeholder={shell ? 'Search commands' : searchLabel}
          autoComplete="off"
          autoCorrect="off"
          spellCheck={false}
          maxLength={256}
          value={query}
          onChange={(event) => { setQuery(event.currentTarget.value); setActive(0); }}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onKeyDown={(event) => {
            const stop = !event.getModifierState('AltGraph') && matchesFixedStopTurn(event.nativeEvent, keymap.isMac);
            if (sessionFindOpen && stop && !composing.current) return;
            event.stopPropagation();
            if (event.defaultPrevented || composing.current || event.nativeEvent.isComposing || event.keyCode === 229) return;
            const field = event.currentTarget;
            const ready = field.value === query && field.selectionStart === field.selectionEnd;
            if (event.key === 'Escape' || stop) {
              event.preventDefault();
              if (!event.repeat) onClose(null, true);
            } else if (event.key === 'Enter' || event.key === 'Tab') {
              event.preventDefault();
              if (event.repeat || !ready) return;
              if (hits.length && !visible()) {
                setActive(-1);
                return;
              }
              if (selected || event.key === 'Tab') onClose(preview || null, true);
            } else if (hits.length && ready) {
              const direction = pickerFieldStep(event.nativeEvent, keymap, input.current);
              if (!direction) return;
              event.preventDefault();
              step(direction === 'previous' ? -1 : 1);
            }
          }}
        />
        <span className="muted" aria-hidden="true">{hits.length ? (selected ? active + 1 : '–') + ' / ' + hits.length : '0'}</span>
      </div>
      <div role="listbox" aria-label={shell ? 'Recent shell commands' : 'Sent prompts'} id={id} className="prompt-history-list"
        ref={list} onScroll={checkSelection}
        onWheelCapture={event => { pointer.current = { x: event.clientX, y: event.clientY }; }}>
        {hits.map((item, at) => (
          <div
            key={item.index}
            id={id + '-' + item.index}
            role="option"
            className={'composer-popup-row' + (at === active ? ' is-active' : '')}
            aria-selected={at === active}
            onPointerMove={(event) => {
              if (event.pointerType === 'touch' || composing.current) return;
              // WebKit sends pointer moves as new rows scroll beneath the cursor.
              const { clientX: x, clientY: y } = event;
              if (pointer.current?.x === x && pointer.current.y === y) return;
              pointer.current = { x, y };
              setActive(at);
            }}
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => {
              if (!document.hidden && !composing.current && input.current?.value === query) onClose(entries[item.index]!, true);
            }}
          >
            <span dir="auto">{item.before}{item.match && <mark>{item.match}</mark>}{item.after}</span>
          </div>
        ))}
      </div>
      {!hits.length && <div className="composer-popup-empty" role="status">{shell ? 'No matching commands' : 'No matching prompts'}</div>}
    </div>, document.body,
  );
}
