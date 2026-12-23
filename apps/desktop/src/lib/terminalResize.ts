import { useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent, type RefObject } from 'react';
import { preferredTerminalHeight, saveTerminalHeight, TERMINAL_DEFAULT_HEIGHT, TERMINAL_MIN_HEIGHT } from './terminal';
import { useTerminalBounds } from './terminalHeight';

/** Resizing the window can restrict the current height. Only a deliberate
 * handle gesture changes the preferred height used next time. */
export function useTerminalResize(panel: RefObject<HTMLElement | null>, shown: boolean, owner: object) {
  const [preferred, setPreferred] = useState(() => preferredTerminalHeight());
  const [draft, setDraft] = useState<number | null>(null);
  const pending = useRef<(() => void) | null>(null);
  const { max, zoom } = useTerminalBounds(panel, shown);
  const height = Math.min(draft ?? preferred, max);
  const clamp = (value: number) => Math.min(max, Math.max(TERMINAL_MIN_HEIGHT, Math.round(value)));
  useLayoutEffect(() => () => pending.current?.(), [owner, shown, max, zoom]);

  function save(value: number) {
    setPreferred(value);
    saveTerminalHeight(value);
  }

  function begin(event: ReactPointerEvent<HTMLDivElement>) {
    if (!shown || pending.current || event.button !== 0 || !Number.isFinite(event.clientY)) return;
    event.preventDefault();
    const { pointerId, clientY } = event;
    const previous = document.body.style.userSelect;
    document.body.style.userSelect = 'none';
    let next = height;
    setDraft(height);
    function move(e: PointerEvent) {
      if (e.pointerId !== pointerId || !Number.isFinite(e.clientY)) return;
      next = clamp(height + (clientY - e.clientY) / zoom);
      setDraft(next);
    }
    function finish(commit: boolean) {
      if (pending.current !== cancel) return;
      pending.current = null;
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', end);
      window.removeEventListener('pointercancel', end);
      window.removeEventListener('blur', cancel);
      window.removeEventListener('resize', cancel);
      if (document.body.style.userSelect === 'none') document.body.style.userSelect = previous;
      setDraft(null);
      if (commit && next !== height && panel.current?.isConnected) save(next);
    }
    function cancel() { finish(false); }
    function end(e: PointerEvent) {
      if (e.pointerId === pointerId) finish(e.type === 'pointerup');
    }
    pending.current = cancel;
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', end);
    window.addEventListener('pointercancel', end);
    window.addEventListener('blur', cancel);
    window.addEventListener('resize', cancel);
  }

  function keyDown(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (!shown || pending.current || event.metaKey || event.ctrlKey || event.altKey ||
        event.nativeEvent.isComposing || event.keyCode === 229) return;
    let next: number;
    switch (event.key) {
      case 'ArrowUp': next = clamp(height + 24); break;
      case 'ArrowDown': next = clamp(height - 24); break;
      case 'Home': next = TERMINAL_MIN_HEIGHT; break;
      case 'End': next = max; break;
      default: return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (next !== height) save(next);
  }

  function reset() {
    if (shown && !pending.current) save(TERMINAL_DEFAULT_HEIGHT);
  }
  return { height, min: TERMINAL_MIN_HEIGHT, max, zoom, dragging: draft !== null, begin, keyDown, reset };
}
