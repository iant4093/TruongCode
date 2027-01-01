import { useLayoutEffect, useRef, useState } from 'react';
import { detectMacPlatform, fixedZoomStep } from './keymap';
import { ZOOM_OPTIONS, type ZoomPercent } from './preferences';

type ZoomStep = -1 | 0 | 1;

/** Use exactly the Appearance presets, including a 100% keyboard reset. */
export function nextInterfaceZoom(current: ZoomPercent, direction: ZoomStep): ZoomPercent {
  if (!direction) return 100;
  const index = ZOOM_OPTIONS.findIndex(([value]) => value === current);
  return ZOOM_OPTIONS[index + direction]?.[0] ?? current;
}

const pixelThreshold = 20;
const gestureIdle = 160;
const stepInterval = 80;
const pinchStep = 1.08;
const pinchIdle = 800;

/** Line notches should work on the first tick, even on a slow wheel.
 * Pixel streams need a threshold and a little separation between presets. */
export function zoomGesture() {
  let total = 0;
  let last = -Infinity;
  let stepped = -Infinity;
  let scale = 0;
  let pinchAt = -Infinity;
  function reset() {
    scale = 0;
    pinchAt = -Infinity;
    last = stepped = -Infinity;
    total = 0;
  }
  // WebKit reports the cumulative finger distance ratio. Keep the last
  // accepted scale, rather than counting the same delta on every change.
  function pinch(start: boolean, value: number, now: number): -1 | 1 | null {
    if (!Number.isFinite(value) || value <= 0 || !Number.isFinite(now) ||
        (!start && (!scale || now < pinchAt || now - pinchAt > pinchIdle))) {
      reset();
      return null;
    }
    if (start) {
      reset();
      scale = value;
    }
    pinchAt = now;
    const ratio = value / scale;
    if (ratio < pinchStep && ratio > 1 / pinchStep) return null;
    scale = value;
    return ratio > 1 ? 1 : -1;
  }
  function step(mode: number, delta: number, now: number): -1 | 1 | null {
    // A compatibility wheel event from the same pinch is not a second step.
    if (scale) {
      if (now >= pinchAt && now - pinchAt <= pinchIdle) return null;
      reset();
    }
    if (!delta || !Number.isFinite(delta) || !Number.isFinite(now) ||
        (mode !== 0 && mode !== 1 && mode !== 2)) {
      reset();
      return null;
    }
    const direction = delta < 0 ? 1 : -1;
    // Chromium reports standard wheel ticks in pixels on some devices.
    if (mode !== 0 || Math.abs(delta) >= 80) {
      reset();
      return direction;
    }
    if (now < last || now - last > gestureIdle) reset();
    last = now;
    if (now - stepped < stepInterval) return null;
    if (total * delta < 0) total = 0;
    total += delta;
    if (Math.abs(total) < pixelThreshold) return null;
    total = 0;
    stepped = now;
    return direction;
  }
  return { reset, step, pinch };
}

const localSurface = [
  '.terminal-panel', '.xterm', '.browser-panel', '[data-browser-viewport]',
  '.image-viewer', '.image-fullscreen', '.mermaid-lightbox', '.image-lightbox-backdrop',
  '.display-titlebar', '.windows-captions-layer', '.caption-buttons', '.sidebar-titlebar',
  '[hidden]', '[inert]',
].join(',');
const overlays = [
  '[role="menu"]', '[data-context-menu]', '[aria-modal="true"]', 'dialog[open]',
  '.composer-popup', '.plus-menu', '.dropdown-menu', '.composer-access-menu',
].join(',');

function blocked(target: EventTarget | null) {
  if (document.hidden || !document.hasFocus() ||
      document.activeElement?.closest('.terminal-panel,.xterm') ||
      (target instanceof Element && target.closest(localSurface))) return true;
  for (const overlay of document.querySelectorAll(overlays)) {
    if (!overlay.closest('[hidden],[inert],[aria-hidden="true"]')) return true;
  }
  return false;
}

function wantsZoom(event: WheelEvent) {
  return event.ctrlKey && !event.metaKey && !event.shiftKey && !event.altKey &&
    !event.getModifierState('AltGraph') && event.deltaY !== 0;
}

// Only committed changes own input. A fresh callback can continue a pixel
// gesture, but a disabled phase or keyboard ownership change breaks it.
function useZoomAction(change: (step: ZoomStep) => void, enabled: boolean, keyboard: boolean, gestures: boolean) {
  const [gesture] = useState(zoomGesture);
  const action = useRef({ change, enabled, keyboard, gestures });
  useLayoutEffect(() => {
    if (action.current.enabled !== enabled || action.current.keyboard !== keyboard ||
        action.current.gestures !== gestures) gesture.reset();
    action.current = { change, enabled, keyboard, gestures };
  }, [change, enabled, keyboard, gestures, gesture]);
  return { action, gesture };
}

/** The main window already dispatches its fixed zoom chords. A detached
 * window owns only its local bindings and a caller-provided zoom action. */
export function useWheelZoom(change: (step: ZoomStep) => void, {
  enabled, keyboard = false, gestures = true,
}: { enabled: boolean; keyboard?: boolean; gestures?: boolean }) {
  const { action, gesture } = useZoomAction(change, enabled, keyboard, gestures);
  // Reinstalling window wheel listeners as the chat becomes ready makes
  // WebKit lay out the entire transcript twice. Keep one pair per mount.
  useLayoutEffect(() => {
    const lifetime = new AbortController();
    const { signal } = lifetime;
    const approved = new WeakMap<Event, typeof action.current>();
    // A menu can dismiss or the window can change modes during dispatch.
    // Accept only the same owner at capture and after inner handlers run.
    window.addEventListener('wheel', event => {
      if (!wantsZoom(event)) return gesture.reset();
      const owner = action.current;
      if (!owner.enabled || !owner.gestures || blocked(event.target)) {
        approved.delete(event);
        return gesture.reset();
      }
      approved.set(event, owner);
    }, { capture: true, passive: true, signal });
    window.addEventListener('wheel', event => {
      const owner = approved.get(event);
      approved.delete(event);
      if (!wantsZoom(event) || !event.cancelable || event.defaultPrevented) return gesture.reset();
      // Also consume deadzone and limit ticks. Browser zoom would scale the
      // entire WebView again, including the native caption area.
      event.preventDefault();
      if (!owner || owner !== action.current || blocked(event.target) ||
          !Number.isFinite(event.deltaX) || Math.abs(event.deltaX) > Math.abs(event.deltaY)) return gesture.reset();
      const direction = gesture.step(event.deltaMode, event.deltaY, performance.now());
      if (direction) owner.change(direction);
    }, { passive: false, signal });
    // Safari and WKWebView deliver trackpad magnification as GestureEvents
    // instead of Chromium's Ctrl+wheel. Let inner zoom surfaces consume them
    // first. A gesture which started elsewhere must never join mid-stream.
    let awaitingPinchBubble = false;
    for (const name of ['gesturestart', 'gesturechange', 'gestureend']) {
      window.addEventListener(name, event => {
        approved.delete(event);
        // A nested surface may have stopped propagation on the previous
        // event. Do not pick up that interrupted gesture on a later change.
        if (awaitingPinchBubble || name !== 'gesturechange') gesture.reset();
        awaitingPinchBubble = true;
        const owner = action.current;
        if (!owner.enabled || !owner.gestures || blocked(event.target)) return gesture.reset();
        approved.set(event, owner);
      }, { capture: true, passive: true, signal });
      window.addEventListener(name, event => {
        awaitingPinchBubble = false;
        const owner = approved.get(event);
        approved.delete(event);
        if (!event.cancelable || event.defaultPrevented) return gesture.reset();
        event.preventDefault();
        if (name === 'gestureend' || !owner || owner !== action.current || blocked(event.target)) {
          return gesture.reset();
        }
        const { scale, altKey, metaKey, shiftKey } = event as UIEvent & Partial<MouseEvent> & { scale?: number };
        if (typeof scale !== 'number' || altKey || metaKey || shiftKey) return gesture.reset();
        const direction = gesture.pinch(name === 'gesturestart', scale, performance.now());
        if (direction) owner.change(direction);
      }, { passive: false, signal });
    }
    window.addEventListener('blur', gesture.reset, { signal });
    document.addEventListener('visibilitychange', gesture.reset, { signal });
    document.addEventListener('focusin', gesture.reset, { signal });
    window.addEventListener('keyup', event => {
      if (event.key === 'Control') gesture.reset();
    }, { signal });
    window.addEventListener('keydown', event => {
      gesture.reset();
      const owner = action.current;
      if (!owner.keyboard || event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
      const step = fixedZoomStep(event, detectMacPlatform());
      if (step === null) return;
      event.preventDefault();
      if (owner.enabled && !blocked(event.target)) owner.change(step);
    }, { signal });
    return () => {
      lifetime.abort();
      gesture.reset();
    };
  }, [action, gesture]);
}
