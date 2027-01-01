// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { setFieldValue } from '../lib/fieldEdit';
import { searchSettings, settingsTarget } from '../lib/settingsSearch';
import { SettingsWindow } from '../components/SettingsWindow';
import { DEFAULT_PREFERENCES } from '../lib/preferences';
import { displayPrefs, type DisplayUpdate } from '../lib/settingsWindow';

const host = vi.hoisted(() => ({
  invoke: vi.fn(), listen: vi.fn(), nativeWindow: vi.fn(), action: vi.fn(), subscribe: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({
  invoke: host.invoke,
  Channel: class { constructor(public onmessage: (v: unknown) => void) {} },
}));
vi.mock('@tauri-apps/api/window', () => ({ getCurrentWindow: host.nativeWindow }));
vi.mock('@tauri-apps/api/event', () => ({ listen: host.listen }));

const preferences = displayPrefs(DEFAULT_PREFERENCES);
const updates = (tab: DisplayUpdate['tab'], patch: Partial<DisplayUpdate['preferences']> = {}) =>
  ({ tab, preferences: { ...preferences, ...patch } });
let container: HTMLDivElement;
let root: Root;
const one = (selector: string) => container.querySelector<HTMLElement>(selector)!;
const click = (selector: string) => act(async () => one(selector).click());
const label = (name: string) => '[aria-label="' + name + '"]';
const update = (payload: unknown, index = -1) =>
  act(async () => host.subscribe.mock.calls.at(index)![0].onmessage(payload));
const key = (key: string, opts?: KeyboardEventInit) => act(async () => {
  (document.activeElement ?? window).dispatchEvent(new KeyboardEvent('keydown', {
    key, bubbles: true, cancelable: true, ...opts,
  }));
});

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.stubGlobal('navigator', { userAgent: 'Darwin', platform: 'MacIntel' });
  vi.spyOn(Storage.prototype, 'setItem');
  vi.spyOn(Storage.prototype, 'getItem');
  host.subscribe.mockReset().mockImplementation(async (channel) => channel.onmessage(updates('timeline')));
  host.action.mockReset().mockResolvedValue(undefined);
  host.invoke.mockReset().mockImplementation(async (cmd, args) => {
    switch (cmd) {
      case 'subscribe_settings_window': return host.subscribe(args.updates);
      case 'settings_window_action': return host.action(args.action);
      case 'settings_window_control': return args.control === 'toggleMaximize';
      default: throw new Error('Unexpected command ' + cmd);
    }
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
});

async function mount() {
  await act(async () => root.render(createElement(StrictMode, {}, createElement(SettingsWindow))));
  expect(host.subscribe).toHaveBeenCalledOnce();
  expect(one('[data-tauri-drag-region]')).toBeNull();
}

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  document.documentElement.classList.remove('is-maximized');
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(Storage.prototype.setItem).not.toHaveBeenCalled();
  expect(Storage.prototype.getItem).not.toHaveBeenCalled();
  vi.restoreAllMocks();
  expect(host.listen).not.toHaveBeenCalled();
  expect(host.nativeWindow).not.toHaveBeenCalled();
  for (const [cmd] of host.invoke.mock.calls) {
    expect(['subscribe_settings_window', 'settings_window_action', 'settings_window_control']).toContain(cmd);
  }
});

it('steps from the last queued zoom while persisting only confirmed display preferences', async () => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  await mount();
  const wheel = (selector = '.content-viewport') => act(async () => {
    const event = new WheelEvent('wheel', {
      bubbles: true, cancelable: true, ctrlKey: true, deltaY: -1, deltaMode: 1,
    });
    one(selector).dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });
  const zoom = () => document.documentElement.style.getPropertyValue('--ui-zoom');
  await wheel('.display-titlebar');
  expect(host.action).not.toHaveBeenCalled();
  await wheel();
  await wheel();
  await wheel();
  expect(host.action).toHaveBeenCalledExactlyOnceWith({ type: 'change', patch: { zoom: 110 } });
  expect(zoom()).toBe('1');
  await update(updates(null, { zoom: 110 }));
  expect(host.action).toHaveBeenCalledTimes(2);
  expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { zoom: 120 } });
  expect(zoom()).toBe('1.1');
  await update(updates(null, { zoom: 120 }));
  await key('0', { metaKey: true, code: 'Digit0' });
  expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { zoom: 100 } });
  await update(updates(null, { zoom: 120 }));
  expect(one('[role=alert]').textContent).toContain('did not save');
  await wheel();
  expect(host.action).toHaveBeenCalledTimes(3);
  expect(zoom()).toBe('1.2');
});

it('keeps theme previews inside Display settings and sends only the confirmed preset once', async () => {
  await mount();
  await update(updates('appearance', { colorScheme: 'dark' }));
  const trigger = label('Preview themes');
  const grid = label('Theme preview');
  const data = document.documentElement.dataset;
  await click(trigger);
  await key('End');
  expect(data.themePreset).toBe('warm');
  expect(host.action).not.toHaveBeenCalled();
  await update(updates(null, { themePreset: 'midnight' }));
  expect(data.themePreset).toBe('midnight');
  expect(one(grid)).toBeNull();
  expect(host.action).not.toHaveBeenCalled();
  await click(trigger);
  await key('End');
  await key('Enter');
  expect(host.action).toHaveBeenCalledExactlyOnceWith({ type: 'change', patch: { themePreset: 'warm' } });
  expect(one(trigger).getAttribute('aria-disabled')).toBe('true');
  expect(data.themePreset).toBe('midnight');
  await click(trigger);
  expect(one(grid)).toBeNull();
  await update(updates(null, { themePreset: 'warm' }));
  expect(data.themePreset).toBe('warm');
  await click(trigger);
  await key('Home');
  expect(data.themePreset).toBe('default');
  await update({ tab: 'appearance', preferences: { themePreset: 'unknown' } });
  expect(one(grid)).toBeNull();
  expect(one(trigger)).toBeNull();
  expect(data.themePreset).toBe('warm');
  expect(host.action).toHaveBeenCalledOnce();
  expect(one('[role=alert]')).not.toBeNull();
});

it('blocks a new preview until the disconnected settings window has a live owner again', async () => {
  await mount();
  await update(updates('appearance', { colorScheme: 'dark' }));
  const trigger = label('Preview themes');
  host.action.mockRejectedValueOnce('private host error');
  await click(trigger);
  await key('End');
  await key('Enter');
  expect(one('[role=alert]')).not.toBeNull();
  expect(container.textContent).not.toContain('private host error');
  expect(document.documentElement.dataset.themePreset).toBe('default');
  await click(trigger);
  expect(one(label('Theme preview'))).toBeNull();
  expect(host.action).toHaveBeenCalledOnce();
  await click('[role=alert] button');
  await update(updates('appearance', { colorScheme: 'dark' }));
  await click(trigger);
  expect(document.activeElement).toBe(one(label('Theme preview')));
  await update(updates('timeline'));
  expect(one(label('Theme preview'))).toBeNull();
  expect(host.action).toHaveBeenCalledOnce();
});

it('renders the requested page, follows native retargeting and handles roving focus without moving during IME', async () => {
  await mount();
  expect(one('.caption-buttons')).toBeNull();
  expect(one('#display-tab-timeline').getAttribute('aria-selected')).toBe('true');
  act(() => one('#display-tab-timeline').focus());
  await key('ArrowDown', { isComposing: true });
  expect(document.activeElement).toBe(one('#display-tab-timeline'));
  await key('ArrowDown');
  expect(document.activeElement).toBe(one('#display-tab-layout'));
  expect(one(label('Remember panels per chat'))).not.toBeNull();
  await update(updates(null, { colorScheme: 'light', zoom: 120, interfaceLayout: 'top' }));
  expect(one('#display-tab-layout').getAttribute('aria-selected')).toBe('true');
  expect(one(label('Show sidebar'))).toBeNull();
  expect(document.documentElement.dataset.zoom).toBe('120');
  expect(document.documentElement.dataset.resolvedScheme).toBe('light');
  await key('Home');
  expect(document.activeElement).toBe(one('#display-tab-appearance'));
  expect(one(label('UI Font'))).not.toBeNull();
  await update(updates('timeline'));
  expect(one(label('Wrap code blocks'))).not.toBeNull();
  expect(host.action).not.toHaveBeenCalled();
});

it('waits for the workbench to acknowledge high readability in the detached timeline', async () => {
  await mount();
  const toggle = '[role="switch"]' + label('High readability');
  const note = one(toggle).getAttribute('aria-describedby');
  expect(one('#' + note).textContent).toContain('Code blocks keep');
  expect(one(toggle).getAttribute('aria-checked')).toBe('false');
  for (const highReadability of [true, false]) {
    await click(toggle);
    expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { highReadability } });
    expect(one(toggle).getAttribute('aria-checked')).toBe(String(!highReadability));
    await update(updates(null, { highReadability }));
    expect(one(toggle).getAttribute('aria-checked')).toBe(String(highReadability));
    expect(one(label('Wrap code blocks')).getAttribute('aria-checked')).toBe('false');
  }
});

it('requests and acknowledges prose and file wraps independently from the detached timeline', async () => {
  await mount();
  const code = label('Wrap file lines');
  const prose = label('Wrap prose lines');
  expect(one(code).getAttribute('aria-checked')).toBe('false');
  expect(one(prose).getAttribute('aria-checked')).toBe('true');
  await click(prose);
  expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { wrapProseLines: false } });
  await update(updates(null, { wrapProseLines: false }));
  await click(code);
  expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { wrapFileLines: true } });
  await update(updates(null, { wrapFileLines: true, wrapProseLines: false }));
  expect(one(code).getAttribute('aria-checked')).toBe('true');
  expect(one(prose).getAttribute('aria-checked')).toBe('false');
  expect(one(label('Wrap code blocks')).getAttribute('aria-checked')).toBe('false');
});

it('acknowledges saved values in order without writing storage or borrowing other preferences', async () => {
  await mount();
  expect(one(label('Collapse long messages')).getAttribute('aria-checked')).toBe('true');
  await click(label('Wrap code blocks'));
  await click(label('Collapse long messages'));
  expect(host.action.mock.calls).toEqual([[{ type: 'change', patch: { wrapCodeBlocks: true } }]]);
  expect(one(label('Wrap code blocks')).getAttribute('aria-checked')).toBe('false');
  await update(updates(null, { wrapCodeBlocks: true, codeFont: 'menlo' }));
  expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { foldUserMessages: false } });
  expect(one(label('Wrap code blocks')).getAttribute('aria-checked')).toBe('true');
  await update(updates(null, { wrapCodeBlocks: true, codeFont: 'menlo' }));
  expect(one('[role=alert]').textContent).toContain('did not save');
  expect(one(label('Collapse long messages')).getAttribute('aria-checked')).toBe('true');
  await click(label('Collapse long messages'));
  await update(updates(null, { wrapCodeBlocks: true, foldUserMessages: false }));
  expect(one('[role=alert]')).toBeNull();
  expect(one(label('Collapse long messages')).getAttribute('aria-checked')).toBe('false');
});

it('keeps host settings in the workbench and offers inline recovery after IPC failure', async () => {
  await mount();
  const page = one('.display-settings-more select') as HTMLSelectElement;
  await act(async () => {
    page.value = 'secrets';
    page.dispatchEvent(new Event('change', { bubbles: true }));
  });
  await click('.settings-back-link');
  expect(host.action).toHaveBeenCalledWith({ type: 'open', tab: 'secrets' });
  expect(one('input[type=password]')).toBeNull();
  host.action.mockRejectedValueOnce('sensitive details');
  await click(label('Wrap code blocks'));
  expect(one('[role=alert]').textContent).toContain('Retry connection');
  expect(container.textContent).not.toContain('sensitive details');
  await click('[role=alert] button');
  expect(host.subscribe).toHaveBeenCalledTimes(2);
  expect(one('[role=alert]')).toBeNull();
});

it('drops obsolete and malformed subscriptions, including a response that arrives after timeout', async () => {
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
  host.subscribe.mockResolvedValueOnce(undefined);
  await mount();
  expect(one('[role=status]').textContent).toContain('Loading');
  await act(async () => vi.advanceTimersByTimeAsync(5000));
  expect(one('[role=alert]')).not.toBeNull();
  await click('[role=alert] button');
  await update(updates('layout'), 0);
  expect(one('#display-tab-timeline').getAttribute('aria-selected')).toBe('true');
  await update({ tab: 'layout', preferences: DEFAULT_PREFERENCES });
  expect(one('[role=alert]')).not.toBeNull();
  expect(one('.settings-pref-card')).toBeNull();
  await update(updates('appearance'));
  expect(one('.settings-pref-card')).toBeNull();
  host.subscribe.mockRejectedValueOnce('private error');
  await click('[role=alert] button');
  expect(container.textContent).not.toContain('private error');
  expect(one('[role=alert]')).not.toBeNull();
  await click('[role=alert] button');
  expect(one('[role=alert]')).toBeNull();
  await click(label('Wrap code blocks'));
  await act(async () => vi.advanceTimersByTimeAsync(5000));
  expect(one('[role=alert]')).not.toBeNull();
});

it('uses only self-scoped native caption and drag controls on Windows', async () => {
  vi.stubGlobal('navigator', { userAgent: 'Windows NT', platform: 'Win32' });
  await mount();
  const controls = () => host.invoke.mock.calls.filter(([cmd]) => cmd === 'settings_window_control')
    .map(([, args]) => args.control);
  const drag = (selector: string, button: number, isPrimary = true) => act(async () => {
    one(selector).dispatchEvent(new PointerEvent('pointerdown', { button, isPrimary, bubbles: true }));
  });
  await drag('h1', 1);
  await drag('h1', 0, false);
  await drag('.caption-button', 0);
  expect(controls()).not.toContain('drag');
  await drag('h1', 0);
  await click(label('Minimize window'));
  await click(label('Maximize window'));
  expect(one(label('Restore window'))).not.toBeNull();
  await click(label('Restore window'));
  await key('w', { ctrlKey: true, isComposing: true });
  await key('w', { ctrlKey: true });
  await click(label('Close window'));
  expect(controls().filter((entry) => entry !== 'isMaximized')).toEqual([
    'drag', 'minimize', 'toggleMaximize', 'toggleMaximize', 'close', 'close',
  ]);
  expect(one(label('Close to tray'))).toBeNull();
});

it.each([true, false])('uses platform Find to reach a display control without changing it (mac %s)', async mac => {
  if (!mac) vi.stubGlobal('navigator', { userAgent: 'Windows', platform: 'Win32' });
  const find = mac ? { metaKey: true } : { ctrlKey: true };
  host.subscribe.mockResolvedValueOnce(undefined);
  await mount();
  expect(one('#settings-search-input')).toBeNull();
  await update(updates('appearance'));
  const input = one('#settings-search-input') as HTMLInputElement;
  expect(input.placeholder).toBe('Search');
  expect(input.getAttribute('aria-label')).toBe('Search settings');
  expect(input.getAttribute('aria-keyshortcuts')).toBe(mac ? 'Meta+F' : 'Control+F');
  const anchor = one('#display-tab-appearance');
  act(() => anchor.focus());
  for (const modifiers of [{}, { metaKey: !mac, ctrlKey: mac }, { ...find, repeat: true },
    { ...find, keyCode: 229 }, { ...find, altKey: true }, { ...find, isComposing: true }]) {
    await key('f', modifiers);
    expect(document.activeElement).toBe(anchor);
  }
  anchor.setAttribute('aria-modal', 'true');
  await key('f', find);
  expect(document.activeElement).toBe(anchor);
  anchor.removeAttribute('aria-modal');
  await key('f', find);
  expect(document.activeElement).toBe(input);
  act(() => setFieldValue(input, 'wrap code', 9));
  await key('f', find);
  expect([input.selectionStart, input.selectionEnd]).toEqual([0, 9]);
  expect(one('[role=option][aria-selected=true]').textContent).toBe('Wrap code blocks');
  await key('Enter', { isComposing: true });
  expect(one('#display-tab-appearance').getAttribute('aria-selected')).toBe('true');
  await key('Enter');
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  expect(one('#display-tab-timeline').getAttribute('aria-selected')).toBe('true');
  expect(document.activeElement).toBe(one('#display-panel'));
  expect(one('.settings-search-highlight').textContent).toContain('Wrap code blocks');
  await key('f', find);
  act(() => setFieldValue(input, 'remember panels', 15));
  await key('Enter');
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  expect(one('#display-tab-layout').getAttribute('aria-selected')).toBe('true');
  expect(one('.settings-search-highlight').textContent).toContain('Remember panels per chat');
  expect(host.action).not.toHaveBeenCalled();
});

it('searches the Inbox preference and waits for the workbench to confirm each change', async () => {
  await mount();
  await update(updates('appearance', { interfaceLayout: 'inbox' }));
  const input = one('#settings-search-input') as HTMLInputElement;
  await key('f', { metaKey: true });
  act(() => setFieldValue(input, 'inbox unread', 12));
  expect(one('[role=option][aria-selected=true]').textContent).toBe('Needs attention');
  await key('Enter');
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  const control = label('Only approvals and questions in Needs attention');
  expect(one('.settings-search-highlight').contains(one(control))).toBe(true);
  expect(one(control).getAttribute('aria-checked')).toBe('false');
  await click(control);
  expect(host.action).toHaveBeenCalledExactlyOnceWith({ type: 'change', patch: { inboxNeedsAttentionOnly: true } });
  expect(one(control).getAttribute('aria-checked')).toBe('false');
  await update(updates(null, { interfaceLayout: 'inbox', inboxNeedsAttentionOnly: true }));
  expect(one(control).getAttribute('aria-checked')).toBe('true');
  await update(updates(null, { interfaceLayout: 'top', inboxNeedsAttentionOnly: true }));
  expect(one(control).hasAttribute('disabled')).toBe(true);
  await click(control);
  expect(host.action).toHaveBeenCalledOnce();
});

it('withdraws stale search choices and search focus after a display change or disconnect', async () => {
  await mount();
  await update(updates('appearance', { interfaceLayout: 'side' }));
  const input = one('#settings-search-input') as HTMLInputElement;
  await key('f', { metaKey: true });
  act(() => setFieldValue(input, 'sidebar', 7));
  expect(one('[role=option][aria-selected=true]').textContent).toBe('Sidebar');
  await update(updates(null, { interfaceLayout: 'top' }));
  expect(input.hasAttribute('aria-activedescendant')).toBe(false);
  expect(one('.settings-search-options').textContent).toContain('No matching');
  await key('Enter');
  expect(one('#display-tab-appearance').getAttribute('aria-selected')).toBe('true');
  await key('Escape');
  expect(input.value).toBe('');
  await key('Escape');
  expect(document.activeElement).not.toBe(input);
  await update({ tab: 'layout', preferences: null });
  await key('f', { metaKey: true });
  expect(one('#settings-search-input')).toBeNull();
  expect(host.action).not.toHaveBeenCalled();
});

it('links every display search result to a real label, without crossing into the workbench', async () => {
  await mount();
  for (const tab of ['layout', 'timeline', 'appearance'] as const) {
    await update(updates(tab, { interfaceLayout: 'side' }));
    const panel = one('#display-panel');
    for (const { label: text } of searchSettings(tab, false, 'side').flat()) {
      const target = settingsTarget(panel, text);
      expect(target, text).not.toBe(panel);
      expect(target.classList.contains('settings-page-title'), text).toBe(false);
      expect(target.textContent, text).toContain(text);
    }
  }
  expect(host.action).not.toHaveBeenCalled();
});

it('pinches through the display bridge and waits for confirmation before painting', async () => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  await mount();
  const pinch = (name: string, scale: number) => act(async () => {
    const event = Object.assign(new Event('gesture' + name, { bubbles: true, cancelable: true }), { scale });
    one('.content-viewport').dispatchEvent(event);
    expect(event.defaultPrevented).toBe(true);
  });
  await pinch('start', 1);
  await pinch('change', 1.15);
  await pinch('change', 1.29);
  await pinch('end', 1.29);
  expect(host.action).toHaveBeenCalledExactlyOnceWith({ type: 'change', patch: { zoom: 110 } });
  expect(document.documentElement.style.getPropertyValue('--ui-zoom')).toBe('1');
  await update(updates(null, { zoom: 110 }));
  expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { zoom: 120 } });
  await update(updates(null, { zoom: 120 }));
  expect(document.documentElement.style.getPropertyValue('--ui-zoom')).toBe('1.2');
});

it('avoids queueing gestures behind an opt-out while keeping keyboard zoom available', async () => {
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  await mount();
  const gesture = () => act(async () => {
    const area = one('.content-viewport');
    area.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -100 }));
    for (const name of ['gesturestart', 'gesturechange']) {
      area.dispatchEvent(Object.assign(new Event(name, { bubbles: true, cancelable: true }), {
        scale: name === 'gesturestart' ? 1 : 1.2,
      }));
    }
  });
  await update(updates('appearance'));
  const selector = label('Pinch and wheel zoom');
  expect(one(selector).getAttribute('aria-checked')).toBe('true');
  await click(selector);
  await gesture();
  expect(host.action).toHaveBeenCalledExactlyOnceWith({ type: 'change', patch: { pinchZoom: false } });
  await update(updates(null, { pinchZoom: false }));
  expect(one(selector).getAttribute('aria-checked')).toBe('false');
  await gesture();
  expect(host.action).toHaveBeenCalledTimes(1);
  await key('=', { code: 'Equal', metaKey: true });
  expect(host.action).toHaveBeenLastCalledWith({ type: 'change', patch: { zoom: 110 } });
  await update(updates(null, { pinchZoom: false, zoom: 110 }));
  expect(document.documentElement.style.getPropertyValue('--ui-zoom')).toBe('1.1');
});
