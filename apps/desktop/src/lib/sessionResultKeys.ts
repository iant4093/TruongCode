import { useRef, type KeyboardEvent } from 'react';

export const RESULT_KEYS = 'ArrowUp ArrowDown Home End';
const row = 'button[data-result-item]';
const field = 'input[data-result-input]';
const excluded = '[inert], [hidden], [aria-hidden="true"], [aria-disabled="true"], :disabled';
const overlays = '[aria-modal="true"], [role="menu"], [role="dialog"], [role="alertdialog"], dialog[open]';

export function resultFieldBlocked(target: HTMLElement) {
  return target.ownerDocument.hidden || !!target.closest(excluded) || !!target.ownerDocument.querySelector(overlays);
}

function modified(event: KeyboardEvent<HTMLElement>) {
  const { nativeEvent } = event;
  return event.ctrlKey || event.metaKey || event.shiftKey || event.altKey ||
    nativeEvent.getModifierState('AltGraph') || nativeEvent.getModifierState('OS') ||
    nativeEvent.getModifierState('Hyper') || nativeEvent.getModifierState('Super');
}

function focusResult(target: HTMLElement) {
  if (target.closest(excluded)) return false;
  target.focus({ preventScroll: true });
  if (target.ownerDocument.activeElement !== target) return false;
  target.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  return true;
}

/** Arrow shortcuts supplement the native button order. Use the currently
 * rendered list, including its groups and filters, without storing an index
 * or claiming keys from any of the adjacent action buttons. */
function navigate(event: KeyboardEvent<HTMLElement>) {
  const { currentTarget: group, target, key, nativeEvent } = event;
  if (!['ArrowUp', 'ArrowDown', 'Home', 'End'].includes(key) ||
      event.defaultPrevented || nativeEvent.isComposing || nativeEvent.keyCode === 229 || modified(event) ||
      !(target instanceof HTMLElement) || !group.contains(target) || target.ownerDocument.activeElement !== target ||
      resultFieldBlocked(target)) return;

  const fromInput = target.matches(field);
  if (fromInput ? key !== 'ArrowDown' : !target.matches(row)) return;

  const rows = Array.from(group.querySelectorAll<HTMLElement>(row));
  const step = key === 'End' || key === 'ArrowUp' ? -1 : 1;
  const start = key === 'Home' ? 0 : key === 'End' ? rows.length - 1 : rows.indexOf(target) + step;
  for (let i = start; i >= 0 && i < rows.length; i += step) {
    if (focusResult(rows[i]!)) break;
  }
  // No selectable results means Down still belongs to the text field.
  if (fromInput && target.ownerDocument.activeElement === target) return;
  if (key === 'ArrowUp' && target.ownerDocument.activeElement === target) {
    const input = group.querySelector<HTMLInputElement>(field);
    if (input) focusResult(input);
  }
  event.preventDefault();
  event.stopPropagation();
}

export function useResultKeys(clearQuery?: () => void) {
  // WebKit may dispatch a key without isComposing during IME selection.
  const composing = useRef(false);
  return {
    onCompositionStart: () => { composing.current = true; },
    onCompositionEnd: () => { composing.current = false; },
    onBlur: () => { composing.current = false; },
    onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
      const { target, nativeEvent } = event;
      if (clearQuery && event.key === 'Escape' && !event.defaultPrevented &&
          target instanceof HTMLInputElement && target.matches(field) &&
          event.currentTarget.contains(target) && target.ownerDocument.activeElement === target) {
        if (nativeEvent.isComposing || nativeEvent.keyCode === 229) return;
        // Chromium also clears a search input on modified and repeating
        // Escape. Cancel that default even when the query must stay put.
        event.preventDefault();
        if (composing.current || event.repeat || modified(event) || resultFieldBlocked(target)) return;
        event.stopPropagation();
        clearQuery();
        return;
      }
      if (!composing.current) navigate(event);
    },
  };
}
