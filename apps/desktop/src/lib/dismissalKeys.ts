import { composerKey } from './composerKeys';
import type { EffectiveKeymap } from './keymap';
import { watchVisibility } from './visibility';

// Slash commands and mentions leave focus in the prompt. Bind only the
// visible list this editor currently controls, not a nearby suggestion.
function completionPanel(field: HTMLTextAreaElement) {
  if (field.getAttribute('aria-expanded') !== 'true') return null;
  const id = field.getAttribute('aria-controls');
  const list = id && document.getElementById(id);
  if (!list || !list.matches('.composer-popup[role="listbox"]') ||
      list.parentElement !== field.closest('.composer-wrap') ||
      list.closest('[hidden], [inert], [aria-hidden="true"]') ||
      list.checkVisibility?.({ visibilityProperty: true, opacityProperty: true }) === false) return null;
  return list;
}

// Closing a panel can return focus synchronously or on the next frame.
// Track the actual Escape press across that move, never a time window.
export function bindDismissalKeys(owner: () => number, keymap: () => EffectiveKeymap) {
  let held: {
    escape: KeyboardEvent;
    panel: Element;
    field: HTMLTextAreaElement;
    owner: number;
  } | null = null;
  const release = () => { held = null; };
  const keydown = (event: KeyboardEvent) => {
    if (event.key === 'Escape') {
      if (event.repeat) return;
      release();
      if (event.defaultPrevented || event.isComposing || event.keyCode === 229 ||
          !(event.target instanceof Element) || event.target !== document.activeElement) return;
      const field = document.querySelector<HTMLTextAreaElement>('textarea.composer-input');
      if (!field) return;
      const panel = event.target === field ? completionPanel(field) : event.target.closest(
        '[role="menu"], [aria-modal="true"], .session-find-bar, .prompt-history',
      );
      if (panel && !panel.contains(field)) held = { escape: event, panel, field, owner: owner() };
      return;
    }
    if (!held) return;
    // Physical chords start with separate modifier keydowns. Alt+Enter
    // and Ctrl+Shift+Enter can submit the same draft as plain Enter.
    if (event.key === 'Alt' || event.key === 'Control' || event.key === 'Meta' ||
        event.key === 'Shift' || event.key === 'AltGraph') return;
    // Capture precedes the panel handler. By the next keydown we can prove
    // it consumed Escape, dismissed, and left this same editor focused.
    if (event.key === 'Enter' && !event.defaultPrevented && held.escape.defaultPrevented &&
        !held.panel.isConnected && held.owner === owner() && event.target === held.field &&
        held.field === document.activeElement && (held.escape.target !== held.field ||
          (held.field.getAttribute('aria-expanded') === 'false' && !held.field.hasAttribute('aria-controls')))) {
      const action = composerKey(event, keymap());
      if (action && action !== 'composerNewline' && action !== 'unboundEnter') {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
    }
    release();
  };

  const scope = new AbortController();
  const options = { capture: true, signal: scope.signal };
  window.addEventListener('keydown', keydown, options);
  window.addEventListener('keyup', event => { if (event.key === 'Escape') release(); }, options);
  window.addEventListener('focusin', event => { if (held && event.target !== held.field) release(); }, options);
  window.addEventListener('pointerdown', release, options);
  window.addEventListener('compositionstart', release, options);
  window.addEventListener('input', release, options);
  window.addEventListener('blur', release, { signal: scope.signal });
  const unwatch = watchVisibility(release);
  return () => { release(); scope.abort(); unwatch(); };
}
