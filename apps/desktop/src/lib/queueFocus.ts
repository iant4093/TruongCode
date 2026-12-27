import { useLayoutEffect, useRef } from 'react';
import type { HTMLAttributes, RefObject, SyntheticEvent } from 'react';
import type { QueuedPrompt } from './followups';

function action(target: EventTarget | null) {
  return target instanceof Element ? target.closest('button') : null;
}

function stop(event: SyntheticEvent) {
  event.preventDefault();
  event.stopPropagation();
}

function modified(event: { altKey: boolean; ctrlKey: boolean; metaKey: boolean; shiftKey: boolean }) {
  return event.altKey || event.ctrlKey || event.metaKey || event.shiftKey;
}

function visible(element: HTMLElement) {
  if (document.hidden || !element.isConnected ||
      element.closest('[hidden],[inert],[aria-hidden="true"]') ||
      element.checkVisibility?.({ visibilityProperty: true }) === false) return false;
  const list = element.closest('.followup-queue-list');
  const area = list?.getBoundingClientRect();
  const box = element.getBoundingClientRect();
  if (!box.height && !box.width && !document.documentElement.getClientRects().length) return true;
  const top = Math.max(0, area?.top ?? 0) - 1;
  const bottom = Math.min(innerHeight, area?.bottom ?? innerHeight) + 1;
  return box.height > 0 && box.width > 0 &&
    box.top >= top && box.bottom <= bottom &&
    box.left >= Math.max(0, area?.left ?? 0) - 1 && box.right <= Math.min(innerWidth, area?.right ?? innerWidth) + 1;
}

export function visibleQueueAction(button: HTMLButtonElement) {
  return !button.disabled && visible(button);
}

export function firstPromptVisible(list: HTMLOListElement | null, first: QueuedPrompt) {
  const row = list?.firstElementChild;
  const label = row?.querySelector<HTMLElement>('[data-queue-text]');
  return row?.getAttribute('data-queue-item') === first.id && !!label && visible(label);
}

// A button may survive a change to its prompt, or keep focus while a wheel
// scrolls another prompt under it. Never select a replacement on the user's
// behalf. Return to the strip, where Tab deliberately enters the list again.
export function useQueueFocus(
  root: RefObject<HTMLElement | null>,
  items: readonly QueuedPrompt[],
  pointerDrag: (button: HTMLButtonElement) => boolean,
) {
  const pressed = useRef<HTMLButtonElement | null>(null);
  const focused = useRef<{ button: HTMLButtonElement; prompt: QueuedPrompt | typeof items } | null>(null);
  function prompt(button: HTMLButtonElement) {
    const row = button.closest<HTMLElement>('[data-queue-item]');
    return row ? items.find(item => item.id === row.dataset.queueItem) : items;
  }

  function invalidate() {
    pressed.current = null;
  }

  function check() {
    const current = focused.current;
    if (!current) return;
    const { button } = current;
    if (document.activeElement !== button) {
      focused.current = null;
    } else if (prompt(button) !== current.prompt || (!pointerDrag(button) && !visibleQueueAction(button))) {
      focused.current = null;
      root.current?.focus({ preventScroll: true });
    }
  }

  useLayoutEffect(() => {
    check();
    const list = root.current?.querySelector('ol');
    const observe = () => check();
    window.addEventListener('resize', observe);
    const observer = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(observe) : null;
    if (list) observer?.observe(list);
    return () => {
      window.removeEventListener('resize', observe);
      observer?.disconnect();
      invalidate();
    };
  }, [items, root, pointerDrag]);

  const handlers: HTMLAttributes<HTMLElement> = {
    onFocusCapture(event) {
      const button = action(event.target);
      const owner = button && prompt(button);
      focused.current = button && owner ? { button, prompt: owner } : null;
    },
    onScrollCapture(event) {
      if (!(event.target instanceof Element && event.target.matches('.followup-queue-list'))) return;
      invalidate();
      check();
    },
    onPointerDownCapture(event) {
      invalidate();
      const button = action(event.target);
      if (!button) return;
      if (event.button || modified(event) || !visibleQueueAction(button)) return stop(event);
      pressed.current = button;
    },
    onPointerCancelCapture: invalidate,
    onKeyDownCapture(event) {
      const button = action(event.target);
      if (!button || (event.key !== 'Enter' && event.key !== ' ')) return;
      invalidate();
      if (event.repeat || modified(event) || event.nativeEvent.isComposing || event.keyCode === 229 ||
          document.activeElement !== button || focused.current?.button !== button ||
          focused.current.prompt !== prompt(button) || !visibleQueueAction(button)) stop(event);
    },
    onClickCapture(event) {
      const down = pressed.current;
      invalidate();
      const button = action(event.target);
      if (!button) return;
      if (event.button || modified(event) || event.detail > 1 || (event.detail && button !== down) ||
          !visibleQueueAction(button)) stop(event);
    },
  };
  return { handlers, invalidate };
}
