import type { KeyboardEvent as ReactKey, MouseEvent as ReactClick } from 'react';

// Native buttons synthesize clicks on Enter and Space. Stop unintended
// activation at keydown, allowing arrows to repeat within a result list.
export function guardSymbolActivation(event: ReactKey<HTMLButtonElement>) {
  const modified = event.defaultPrevented || event.nativeEvent.isComposing || event.keyCode === 229 ||
    event.metaKey || event.ctrlKey || event.altKey || event.shiftKey;
  if ((modified || event.repeat) && (event.key === ' ' || event.key === 'Enter')) event.preventDefault();
  return modified;
}

// Keyboard and assistive activation use detail 0, an ordinary click uses 1.
export function plainSymbolClick(event: ReactClick<HTMLButtonElement>) {
  return !event.defaultPrevented && !event.button && event.detail <= 1 &&
    !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey;
}

// WebKit would blur the focused approval to the page on a rejected
// modified press. Leave a subsequent keyboard retry on the same button.
export function keepSymbolFocus(event: ReactClick<HTMLButtonElement>) {
  if (!event.button && event.currentTarget === document.activeElement && !plainSymbolClick(event)) event.preventDefault();
}
