// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { nextInterfaceZoom, useWheelZoom, zoomGesture } from '../lib/wheelZoom';

it('steps slowly spaced and high-resolution line notches immediately within the Appearance presets', () => {
  const gesture = zoomGesture();
  expect(gesture.step(1, -0.1, 1)).toBe(1);
  expect(gesture.step(1, 3, 1_000)).toBe(-1);
  expect(gesture.step(2, -1, 1_001)).toBe(1);
  expect(gesture.step(0, 100, 1_004)).toBe(-1);
  expect(gesture.step(0, 120, 1_006)).toBe(-1);
  expect(nextInterfaceZoom(90, -1)).toBe(90);
  expect(nextInterfaceZoom(90, 1)).toBe(100);
  expect(nextInterfaceZoom(110, 1)).toBe(120);
  expect(nextInterfaceZoom(120, 1)).toBe(120);
  expect(nextInterfaceZoom(120, 0)).toBe(100);
});

it('requires a continuous pixel gesture and discards stale movement, noise and direction changes', () => {
  const gesture = zoomGesture();
  expect(gesture.step(0, -15, 0)).toBeNull();
  expect(gesture.step(0, -9, 170)).toBeNull();
  expect(gesture.step(0, 10, 175)).toBeNull();
  expect(gesture.step(0, 10, 180)).toBe(-1);
  expect(gesture.step(0, 30, 190)).toBeNull();
  expect(gesture.step(0, 12, 300)).toBeNull();
  expect(gesture.step(0, 12, 330)).toBe(-1);
  expect(gesture.step(0, 19, 500)).toBeNull();
  expect(gesture.step(1, -1, 510)).toBe(1);
  expect(gesture.step(0, 1, 530)).toBeNull();
  for (const delta of [Infinity, NaN, 0]) expect(gesture.step(0, delta, 900)).toBeNull();
  expect(gesture.step(3, 120, 1_000)).toBeNull();
});

let host: HTMLElement;
let root: Root;
const change = vi.fn();
function Probe({ enabled, onZoom = change, keyboard }: { enabled: boolean; onZoom?: typeof change; keyboard?: boolean }) {
  useWheelZoom(onZoom, { enabled, keyboard });
  return null;
}
function mount(enabled = true, keyboard = false) {
  act(() => root.render(createElement(StrictMode, {}, createElement(Probe, { enabled, keyboard }))));
}
function wheel(options: WheelEventInit = {}, target: HTMLElement = host) {
  const event = new WheelEvent('wheel', {
    bubbles: true, cancelable: true, deltaMode: 1, deltaY: -1, ctrlKey: true, ...options,
  });
  target.dispatchEvent(event);
  return event.defaultPrevented;
}
beforeEach(() => {
  change.mockClear();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  host = document.createElement('article');
  document.body.append(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it('delivers an uninterrupted wheel gesture once to the current zoom action after a rerender', () => {
  vi.spyOn(performance, 'now').mockReturnValue(1_000);
  mount();
  const listen = vi.spyOn(window, 'addEventListener');
  expect(wheel({ deltaMode: 0, deltaY: -12 })).toBe(true);
  const next = vi.fn();
  act(() => root.render(createElement(StrictMode, {}, createElement(Probe, { enabled: true, onZoom: next }))));
  expect(wheel({ deltaMode: 0, deltaY: -8 })).toBe(true);
  expect(change).not.toHaveBeenCalled();
  expect(next).toHaveBeenCalledExactlyOnceWith(1);
  expect(listen.mock.calls.filter(([name]) => name === 'wheel')).toHaveLength(0);
});

it('keeps one live listener pair through ready, disabled and keyboard transitions under StrictMode', () => {
  const listen = vi.spyOn(window, 'addEventListener');
  const registrations = () => listen.mock.calls.filter(([name]) => name === 'wheel')
    .map(([, , options]) => options as AddEventListenerOptions);
  const active = () => registrations().filter(item => !item.signal?.aborted);
  mount(false);
  const pair = active();
  expect(pair).toHaveLength(2);
  expect(pair.map(x => [!!x.capture, x.passive])).toEqual([[true, true], [false, false]]);
  const count = registrations().length;
  expect(wheel()).toBe(true);
  mount();
  mount(false);
  mount(true, true);
  mount();
  expect(registrations()).toHaveLength(count);
  expect(active()).toEqual(pair);
  expect(change).not.toHaveBeenCalled();
  expect(wheel()).toBe(true);
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
  act(() => root.render(null));
  expect(active()).toHaveLength(0);
  expect(wheel()).toBe(false);
  mount();
  expect(active()).toHaveLength(2);
  expect(pair.every(x => x.signal?.aborted)).toBe(true);
  expect(wheel()).toBe(true);
  expect(change).toHaveBeenCalledTimes(2);
});

it('discards partial pixel gestures on disable, keyboard ownership change and remount', () => {
  vi.spyOn(performance, 'now').mockReturnValue(1_000);
  mount();
  const tick = () => expect(wheel({ deltaMode: 0, deltaY: -11 })).toBe(true);
  tick();
  mount(false);
  mount();
  tick();
  mount(true, true);
  tick();
  act(() => root.render(null));
  mount(true, true);
  tick();
  expect(change).not.toHaveBeenCalled();
  tick();
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
});

it('does not replay a wheel whose owner changed between capture and bubble', () => {
  mount(false);
  const during = (commit: () => void) => {
    host.addEventListener('wheel', commit, { once: true });
    expect(wheel()).toBe(true);
  };
  during(() => mount(true));
  during(() => { mount(false); mount(); });
  during(() => { act(() => root.render(null)); mount(); });
  const next = vi.fn();
  during(() => {
    act(() => root.render(createElement(StrictMode, {}, createElement(Probe, { enabled: true, onZoom: next }))));
  });
  expect(change).not.toHaveBeenCalled();
  expect(next).not.toHaveBeenCalled();
  expect(wheel()).toBe(true);
  expect(next).toHaveBeenCalledExactlyOnceWith(1);
});

it('respects the currently committed detached keyboard role and inner cancellation', () => {
  const key = (options: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', {
      key: '=', code: 'Equal', ctrlKey: true, cancelable: true, bubbles: true, ...options,
    });
    host.dispatchEvent(event);
    return event.defaultPrevented;
  };
  mount();
  expect(key()).toBe(false);
  mount(false, true);
  expect(key()).toBe(true);
  mount(true, true);
  expect(key({ isComposing: true })).toBe(false);
  host.addEventListener('keydown', event => event.preventDefault(), { once: true });
  expect(key()).toBe(true);
  expect(change).not.toHaveBeenCalled();
  expect(key()).toBe(true);
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
  mount();
  expect(key()).toBe(false);
  expect(change).toHaveBeenCalledTimes(1);
});

it('consumes only deliberate control-wheel zoom, including subthreshold pixels and blocked ticks', () => {
  mount();
  for (const options of [
    { ctrlKey: false }, { ctrlKey: false, metaKey: true }, { metaKey: true }, { shiftKey: true },
    { altKey: true }, { deltaY: 0, deltaX: 3 }, { cancelable: false },
  ]) expect(wheel(options)).toBe(false);
  expect(wheel({ deltaMode: 0, deltaY: 8 })).toBe(true);
  expect(wheel({ deltaX: 50, deltaY: 3 })).toBe(true);
  expect(change).not.toHaveBeenCalled();
  expect(wheel()).toBe(true);
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
  mount(false);
  expect(wheel()).toBe(true);
  act(() => root.render(null));
  expect(wheel()).toBe(false);
  expect(change).toHaveBeenCalledTimes(1);
});

it('guards menus even if wheel capture dismissed them, nested surfaces, local handlers and terminal focus', () => {
  mount();
  const nested = document.createElement('div');
  host.append(nested);
  nested.setAttribute('role', 'menu');
  window.addEventListener('wheel', () => nested.removeAttribute('role'), { capture: true, once: true });
  expect(wheel()).toBe(true);
  for (const owner of ['terminal-panel', 'xterm', 'browser-panel', 'image-viewer', 'image-fullscreen',
    'mermaid-lightbox', 'display-titlebar', 'windows-captions-layer', 'caption-buttons']) {
    nested.className = owner;
    expect(wheel({}, nested)).toBe(true);
  }
  nested.className = 'terminal-panel';
  nested.tabIndex = 0;
  nested.focus();
  expect(wheel()).toBe(true);
  nested.blur();
  nested.className = '';
  nested.addEventListener('wheel', event => {
    expect(event.defaultPrevented).toBe(false);
    event.preventDefault();
  }, { once: true });
  expect(wheel({}, nested)).toBe(true);
  expect(change).not.toHaveBeenCalled();
  expect(wheel()).toBe(true);
  expect(change).toHaveBeenCalledTimes(1);
});

it('forgets interrupted scrolls and ignores hidden or inactive windows without replaying input', () => {
  mount();
  const partial = () => wheel({ deltaY: -11, deltaMode: 0 });
  partial();
  for (const reset of [
    () => window.dispatchEvent(new Event('blur')),
    () => document.dispatchEvent(new Event('visibilitychange')),
    () => window.dispatchEvent(new KeyboardEvent('keyup', { key: 'Control' })),
    () => document.dispatchEvent(new Event('focusin')),
    () => wheel({ ctrlKey: false }),
    () => window.dispatchEvent(new KeyboardEvent('keydown', { key: '-' })),
  ]) {
    reset();
    partial();
  }
  vi.mocked(document.hasFocus).mockReturnValue(false);
  wheel();
  vi.mocked(document.hasFocus).mockReturnValue(true);
  const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true);
  wheel();
  hidden.mockReturnValue(false);
  partial();
  expect(change).not.toHaveBeenCalled();
  partial();
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
});

function pinch(name: 'start' | 'change' | 'end', scale: number, target: HTMLElement = host, cancelable = true) {
  const event = Object.assign(new Event('gesture' + name, { cancelable, bubbles: true }), { scale });
  target.dispatchEvent(event);
  return event.defaultPrevented;
}

it('maps WebKit cumulative pinch to bounded steps and ignores duplicate wheel delivery', () => {
  mount();
  expect(pinch('start', 1)).toBe(true);
  expect(pinch('change', 1.04)).toBe(true);
  expect(change).not.toHaveBeenCalled();
  expect(pinch('change', 1.1)).toBe(true);
  expect(wheel()).toBe(true);
  pinch('change', 1.1);
  pinch('change', 1.12);
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
  const next = vi.fn();
  act(() => root.render(createElement(StrictMode, {}, createElement(Probe, { enabled: true, onZoom: next }))));
  pinch('change', 1.21);
  pinch('change', 1.1);
  expect(pinch('end', 1.1)).toBe(true);
  pinch('change', 1.6);
  expect(next.mock.calls).toEqual([[1], [-1]]);
  expect(wheel()).toBe(true);
  expect(next.mock.calls).toEqual([[1], [-1], [1]]);
});

it('rejects orphaned, malformed, resumed and expired magnifications', () => {
  const clock = vi.spyOn(performance, 'now').mockReturnValue(100);
  mount();
  pinch('change', 1.3);
  for (const value of [0, -1, NaN, Infinity]) {
    pinch('start', 1);
    pinch('change', value);
    pinch('change', 1.3);
  }
  pinch('start', 1);
  clock.mockReturnValue(2_500);
  pinch('change', 1.3);
  pinch('start', 1);
  window.dispatchEvent(new Event('blur'));
  pinch('change', 1.3);
  pinch('start', 1);
  mount(false);
  mount(true);
  pinch('change', 1.3);
  pinch('start', 1);
  expect(pinch('change', 1.3, host, false)).toBe(false);
  pinch('change', 1.6);
  pinch('start', 1);
  host.addEventListener('gesturechange', event => event.stopPropagation(), { once: true });
  pinch('change', 1.3);
  pinch('change', 1.6);
  expect(change).not.toHaveBeenCalled();
  pinch('start', 1);
  pinch('change', 0.85);
  expect(change).toHaveBeenCalledExactlyOnceWith(-1);
});

it('keeps local magnification, menus and nested cancellations out of interface zoom', () => {
  mount();
  const local = document.createElement('div');
  host.append(local);
  for (const name of ['xterm', 'image-viewer', 'browser-panel', 'display-titlebar']) {
    local.className = name;
    pinch('start', 1, local);
    pinch('change', 1.3);
  }
  local.className = '';
  local.setAttribute('aria-modal', 'true');
  local.addEventListener('gesturestart', () => local.removeAttribute('aria-modal'), { once: true });
  pinch('start', 1, local);
  pinch('change', 1.3);
  pinch('start', 1);
  local.addEventListener('gesturechange', event => event.preventDefault(), { once: true });
  pinch('change', 1.3, local);
  pinch('change', 1.6);
  expect(change).not.toHaveBeenCalled();
  pinch('start', 1);
  pinch('change', 1.3);
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
  act(() => root.render(null));
  expect(pinch('start', 1)).toBe(false);
});

it('drops partial gesture state across opt-out while leaving keyboard, native suppression and ordinary scroll intact', () => {
  function WindowProbe({ gestures }: { gestures: boolean }) {
    useWheelZoom(change, { enabled: true, keyboard: true, gestures });
    return null;
  }
  const render = (gestures: boolean) => act(() => root.render(createElement(WindowProbe, { gestures })));
  render(true);
  const partial = () => wheel({ deltaMode: 0, deltaY: -12 });
  partial();
  render(false);
  expect(wheel()).toBe(true);
  expect(wheel({ ctrlKey: false })).toBe(false);
  expect(pinch('start', 1)).toBe(true);
  expect(pinch('change', 1.3)).toBe(true);
  render(true);
  pinch('change', 1.6);
  partial();
  expect(change).not.toHaveBeenCalled();
  pinch('start', 1);
  render(false);
  render(true);
  pinch('change', 1.2);
  expect(change).not.toHaveBeenCalled();
  render(false);
  host.dispatchEvent(new KeyboardEvent('keydown', { key: '=', code: 'Equal', ctrlKey: true, bubbles: true, cancelable: true }));
  expect(change).toHaveBeenCalledExactlyOnceWith(1);
  render(true);
  wheel();
  expect(change.mock.calls).toEqual([[1], [1]]);
});
