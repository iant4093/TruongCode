import { useLayoutEffect, useState } from 'react';
import { fixedTabIndex, TAB_DIGITS } from '../lib/keymap';
import { isTerminalFocusTarget } from '../lib/terminal';

const HOLD_MS = 400;
const OVERLAY = '[aria-modal="true"], [role="menu"], .composer-popup, .plus-menu, .composer-access-menu, ' +
  '.dropdown-menu, .shortcut-recording-hint, .shortcut-filter-capture[aria-pressed="true"]';

function suspended(target: EventTarget | null) {
  if (!(target instanceof Element)) return false;
  if (isTerminalFocusTarget(target) || target.closest(
    '[inert], [role="dialog"], .browser-panel, .xterm, .file-tabs-bar, .dock-file-tabs, ' +
    '[data-source-editor], [data-review-comment-input]',
  )) return true;
  // The composer and global session search both accept the fixed tab
  // shortcuts. Don't advertise them while editing other fields or secrets.
  if (target.matches('textarea.composer-input, .home-search input, .search-viewport .search-field input') &&
      !target.matches(':disabled, [readonly], [type="password"]')) return false;
  return !!target.closest('input, select, textarea, [contenteditable]:not([contenteditable="false"]), [role="textbox"]');
}

/** Observe only. App owns shortcut dispatch, including prompt and terminal
 * handling. A pending hold never rerenders the strip or the transcript. */
function watchModifier(mac: boolean, show: (value: boolean) => void) {
  const controller = new AbortController();
  const options = { capture: true, signal: controller.signal };
  const modifier = mac ? 'Meta' : 'Control';
  let composing = false;
  let timer: number | undefined;
  let shown = false;

  function cancel() {
    if (timer !== undefined) window.clearTimeout(timer);
    timer = undefined;
    if (shown) show(false);
    shown = false;
  }

  function available() {
    return !document.hidden && document.hasFocus() && !composing &&
      !suspended(document.activeElement) && !document.querySelector(OVERLAY);
  }

  function alone(event: KeyboardEvent) {
    return !event.altKey && !event.shiftKey && !event.getModifierState?.('AltGraph') &&
      (mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey);
  }

  window.addEventListener('keydown', (event) => {
    const primary = event.key === modifier;
    if (!primary && !shown && timer === undefined) return;
    if (!alone(event) || event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
        /^(Dead|Process|Unidentified|Compose)$/.test(event.key) ||
        suspended(event.target) || !available()) return cancel();
    if (!primary) {
      // A fast digit cancels the hold. Once the numbers are visible, keep
      // them up across successive Mod+digit picks until the modifier lifts.
      if (!shown || fixedTabIndex(event, mac) === null) cancel();
      return;
    }
    if (event.repeat || shown || timer !== undefined) return;
    timer = window.setTimeout(() => {
      timer = undefined;
      // A focused recorder can claim the key after the capture phase.
      if (event.defaultPrevented || !available()) return;
      shown = true;
      show(true);
    }, HOLD_MS);
  }, options);
  window.addEventListener('keyup', (event) => {
    if ((shown || timer !== undefined) && (event.key === modifier || !alone(event))) cancel();
  }, options);
  window.addEventListener('focusin', (event) => {
    if ((shown || timer !== undefined) && (suspended(event.target) || !available())) cancel();
  }, options);
  window.addEventListener('compositionstart', () => { composing = true; cancel(); }, options);
  window.addEventListener('compositionend', () => { composing = false; }, options);
  window.addEventListener('blur', () => { composing = false; cancel(); }, { signal: controller.signal });
  for (const type of ['pointerdown', 'contextmenu', 'dragstart', 'paste', 'input', 'pagehide']) {
    window.addEventListener(type, cancel, options);
  }
  document.addEventListener('visibilitychange', cancel, options);
  return () => {
    controller.abort();
    if (timer !== undefined) window.clearTimeout(timer);
  };
}

export function useTabHints(
  tabs: readonly { id: string }[] | undefined, mac: boolean | undefined, blocked: boolean,
) {
  const [shown, setShown] = useState(false);
  const enabled = !blocked && mac !== undefined && !!tabs?.length;
  useLayoutEffect(() => {
    setShown(false);
    if (enabled) return watchModifier(mac, setShown);
  }, [enabled, mac]);

  const digits = new Map<string, string>();
  if (enabled) {
    for (let i = 0; i < Math.min(tabs.length, TAB_DIGITS.length); i++) {
      digits.set(tabs[i]!.id, TAB_DIGITS[i]!);
    }
  }
  return {
    shortcut(id: string) {
      const digit = digits.get(id);
      return digit ? (mac ? 'Meta+' : 'Control+') + digit : undefined;
    },
    digit(id: string) {
      return shown ? digits.get(id) : undefined;
    },
    badge(id: string) {
      const digit = shown && digits.get(id);
      return digit ? <span className="tab-digit" aria-hidden="true">{digit}</span> : null;
    },
  };
}
