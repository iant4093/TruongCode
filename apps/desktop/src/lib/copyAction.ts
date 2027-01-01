import { useLayoutEffect, useRef } from 'react';
import { copyToClipboard } from './clipboard';
import { watchVisibility, windowVisible } from './visibility';

// A direct Copy button can outlive its content. Bind both the WebView
// fallback and the result to the original action, even after A → B → A.
export function useButtonCopy(owner: unknown, scope?: string) {
  const pending = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => pending.current?.abort(), [owner, scope]);

  return async (button: HTMLButtonElement, text: string, current: () => boolean,
    report: (copied: boolean) => void) => {
    const doc = button.ownerDocument;
    const origin = doc.activeElement;
    // WebKit can leave focus on the scroll pane after a pointer click.
    const restore = origin instanceof HTMLElement && origin !== doc.body ? origin : button;
    const request = new AbortController();
    const cancel = () => request.abort();
    const options = { capture: true, signal: request.signal };
    let moved: EventTarget | null = null;
    let area: HTMLTextAreaElement | undefined;
    const valid = (fallback?: HTMLTextAreaElement) => {
      if (request.signal.aborted || !button.isConnected || button.disabled || !windowVisible() ||
          button.closest('[hidden], [inert], [aria-hidden="true"], details:not([open])') ||
          button.checkVisibility?.({ checkVisibilityCSS: true }) === false || !current()) return false;
      if (fallback) {
        if (moved && moved !== fallback) return false;
        area = fallback;
        moved = null;
        return doc.activeElement === fallback;
      }
      return !moved && doc.activeElement === (area ? restore : origin);
    };
    if (!valid()) return;
    pending.current?.abort();
    pending.current = request;
    // Watch only while a write is outstanding. A later action can leave
    // focus unchanged, or move it away and back before a delayed denial.
    for (const event of ['pointerdown', 'click', 'keydown', 'input', 'contextmenu']) {
      doc.addEventListener(event, cancel, options);
    }
    doc.addEventListener('copy', () => { if (!area) cancel(); }, options);
    doc.addEventListener('focusin', event => {
      if (!area || event.target !== restore) moved ??= event.target;
    }, options);
    doc.defaultView?.addEventListener('blur', cancel, { signal: request.signal });
    request.signal.addEventListener('abort', watchVisibility(cancel), { once: true });
    try {
      const copied = await copyToClipboard(text, valid, restore, { exact: true });
      if (valid()) report(copied);
    } finally {
      cancel();
      if (pending.current === request) pending.current = null;
    }
  };
}
