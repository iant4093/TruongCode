// The browser does not send a dedicated menu event for a bare Alt tap.
// Watch chords in capture (a child may stop propagation), but only act on
// keys that reach the window unhandled. Never consume Alt on the way down.
export function listenForMenuKeys(
  f10: boolean,
  available: () => boolean,
  toggle: () => void,
) {
  let alt: { target: EventTarget | null; code: string } | null = null;
  let composing = false;
  function reset() { alt = null; }
  function beginComposition() { reset(); composing = true; }
  function endComposition() { reset(); composing = false; }
  function plain(event: KeyboardEvent) {
    return !document.hidden && !event.defaultPrevented && !composing &&
      !event.isComposing && event.keyCode !== 229 && !event.metaKey && !event.ctrlKey && !event.shiftKey &&
      !event.getModifierState('AltGraph') && !event.getModifierState('Hyper') && !event.getModifierState('Super') &&
      (!(event.target instanceof Element) || (event.target.isConnected &&
        !event.target.closest('.terminal-panel, .xterm, [data-browser-panel], iframe, [inert]')));
  }
  function interrupt(event: KeyboardEvent) {
    if (event.key !== 'Alt' || !event.repeat || event.code !== alt?.code || !plain(event)) reset();
  }
  function keyDown(event: KeyboardEvent) {
    if (event.key === 'Alt' && !event.repeat && (!event.code || /^Alt(Left|Right)$/.test(event.code)) &&
        plain(event) && available()) {
      alt = { target: event.target, code: event.code };
    } else if (f10 && event.key === 'F10' && !event.altKey && plain(event) && available()) {
      event.preventDefault();
      if (!event.repeat) toggle();
    }
  }
  function keyUp(event: KeyboardEvent) {
    const held = alt;
    reset();
    if (held && event.key === 'Alt' && held.code === event.code && held.target === event.target &&
        !event.repeat && !event.altKey && plain(event) && available()) {
      event.preventDefault();
      toggle();
    }
  }
  const scope = new AbortController();
  const { signal } = scope;
  for (const type of ['blur', 'visibilitychange', 'focusin', 'pointerdown', 'contextmenu', 'dragstart', 'beforeinput']) {
    window.addEventListener(type, reset, { capture: true, signal });
  }
  window.addEventListener('compositionstart', beginComposition, { capture: true, signal });
  window.addEventListener('compositionend', endComposition, { capture: true, signal });
  window.addEventListener('keydown', interrupt, { capture: true, signal });
  window.addEventListener('keydown', keyDown, { signal });
  window.addEventListener('keyup', keyUp, { signal });
  return () => scope.abort();
}
