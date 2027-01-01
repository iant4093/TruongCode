// These dialog handlers run at window capture, before field menus and
// native editing. Keep IME and platform shortcuts with their owners.
export function acceptsDialogKey(panel: HTMLElement | null, event: KeyboardEvent): panel is HTMLElement {
  return (event.key === 'Tab' || event.key === 'Enter' || (event.key === 'Escape' && !event.shiftKey)) &&
    !event.defaultPrevented && !event.isComposing && event.keyCode !== 229 &&
    !event.metaKey && !event.ctrlKey && !event.altKey && !event.getModifierState('AltGraph') &&
    !!panel?.isConnected && !document.hidden && !panel.closest('[inert], [hidden], [aria-hidden="true"]');
}

// WebKit can skip every button between fields. Cycle all stops explicitly
// in dialogs that already trap focus, rechecking enabled actions on each Tab.
export function cycleDialogTab(panel: HTMLElement, event: KeyboardEvent, { includeRegions = false } = {}) {
  if (event.key !== 'Tab') return;
  const controls = 'button:enabled, input:enabled:not([type="hidden"]), select:enabled, textarea:enabled, a[href]';
  const selector = includeRegions ? controls + ', [role="region"][tabindex]' : controls;
  const items = Array.from(panel.querySelectorAll<HTMLElement>(selector))
    .filter(item => item.tabIndex >= 0 && !item.closest('[hidden], [inert], [aria-hidden="true"]'));
  event.preventDefault();
  if (items.length === 0) {
    panel.focus();
    return;
  }
  const at = items.findIndex(item => item === document.activeElement);
  const next = event.shiftKey ? (at <= 0 ? items.length - 1 : at - 1) : (at + 1) % items.length;
  items[next]?.focus();
}

// The browser can reveal just the caret, or put the next control under
// the pinned action row. Move only the editor and only on focus changes.
export function revealEditorControl({ currentTarget: panel, target }: { currentTarget: HTMLElement; target: EventTarget }) {
  if (!(target instanceof HTMLElement) || target === panel || !panel.contains(target) ||
      !target.matches(':focus-visible')) return;
  const actions = panel.querySelector('.commands-dialog-actions');
  if (!actions || actions.contains(target)) return;
  const bounds = panel.getBoundingClientRect();
  const zoom = panel.currentCSSZoom || (panel.offsetHeight && bounds.height / panel.offsetHeight) || 1;
  const top = bounds.top + 8 * zoom;
  const bottom = Math.min(bounds.bottom, actions.getBoundingClientRect().top) - 8 * zoom;
  // Keep the field's name and hint in view when the whole row fits.
  const label = target.closest('label')?.getBoundingClientRect();
  const box = label?.height && label.height <= bottom - top ? label : target.getBoundingClientRect();
  if (!box.height || box.height > bottom - top) return;
  if (box.top < top) panel.scrollTop += (box.top - top) / zoom;
  else if (box.bottom > bottom) panel.scrollTop += (box.bottom - bottom) / zoom;
}

// A native button fires on Enter-down. A repeat can then activate the
// restored trigger. Escape can likewise restore a field before a
// buffered Enter arrives. Protect just that destination until release.
export function guardDialogReturn(target: HTMLElement | null | undefined, key: 'Escape' | 'Enter') {
  if (!target?.isConnected) return;
  const gate = new AbortController();
  const release = () => gate.abort();
  const options = { capture: true, signal: gate.signal };
  window.addEventListener('keyup', event => { if (event.key === key) release(); }, options);
  window.addEventListener('pointerdown', release, options);
  window.addEventListener('blur', release, { signal: gate.signal });
  window.addEventListener('keydown', event => {
    if (event.target === target && event.key === 'Enter' && (key === 'Escape' || event.repeat) &&
        !event.isComposing && event.keyCode !== 229 && !event.defaultPrevented) {
      event.preventDefault();
      event.stopPropagation();
    } else if (!event.repeat) release();
  }, options);
}
