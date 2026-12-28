import { useRef, type KeyboardEvent, type MouseEvent, type PointerEvent } from 'react';

/** A diff header keeps focus as the user steps through files. A button
 * pressed before a step must not act on the replacement file on release.
 * Remember only the revision, never a path, patch or permission ticket. */
export function useReviewActivation(revision: symbol) {
  const presses = useRef(new WeakMap<HTMLElement, { revision: symbol; pointer: boolean }>());
  return {
    onPointerDownCapture(event: PointerEvent<HTMLElement>) {
      if (event.button === 0) presses.current.set(event.currentTarget, { revision, pointer: true });
    },
    onPointerCancelCapture(event: PointerEvent<HTMLElement>) {
      presses.current.delete(event.currentTarget);
    },
    onMouseDownCapture(event: MouseEvent<HTMLElement>) {
      // A touch release can synthesize a compatibility mousedown after a
      // different row has already appeared. Keep the original pointer press.
      if (event.button === 0 && !presses.current.get(event.currentTarget)?.pointer) {
        presses.current.set(event.currentTarget, { revision, pointer: false });
      }
    },
    onKeyDownCapture(event: KeyboardEvent<HTMLElement>) {
      if (event.key !== ' ' && event.key !== 'Enter') return;
      if (event.repeat || event.nativeEvent.isComposing || event.keyCode === 229) {
        event.preventDefault();
        return;
      }
      presses.current.set(event.currentTarget, { revision, pointer: false });
    },
    onClickCapture(event: MouseEvent<HTMLElement>) {
      const press = presses.current.get(event.currentTarget);
      if (!press) return; // Assistive click without a preceding key or pointer.
      presses.current.delete(event.currentTarget);
      if (press.revision !== revision) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
  };
}
