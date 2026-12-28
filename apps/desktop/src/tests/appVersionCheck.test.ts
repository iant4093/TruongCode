// @vitest-environment jsdom
import { act, createElement, StrictMode } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { checkUpdateFeed, type UpdateFeedStatus } from '../contract';
import {
  STARTUP_UPDATE_CHECK, startupCheckEnabled, startupOffer, useStartupUpdate,
} from '../lib/appVersionCheck';

const label = vi.hoisted(() => ({ value: 'main' }));
vi.mock('@tauri-apps/api/webview', () => ({ getCurrentWebview: () => ({ label: label.value }) }));
vi.mock('../contract', () => ({ checkUpdateFeed: vi.fn() }));

const feed = { available: true, version: '2.10.1', notes: 'Release notes' };
const check = vi.mocked(checkUpdateFeed);
const dismiss = vi.fn();
const publish = vi.fn(() => dismiss);
let request: () => Promise<UpdateFeedStatus>;
let root: Root;
let idle: boolean;
let version: string | null;
let focused: boolean;
let hidden: boolean;
function Harness() {
  request = useStartupUpdate(version, idle, () => idle, publish);
  return null;
}
async function render() {
  await act(async () => { root.render(createElement(StrictMode, null, createElement(Harness))); });
}
async function wake() {
  await act(async () => {
    window.dispatchEvent(new Event('focus'));
    document.dispatchEvent(new Event('visibilitychange'));
  });
}
function pending() {
  let finish!: (feed: UpdateFeedStatus) => void;
  check.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  return async () => { await act(async () => { finish(feed); }); };
}
beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
  vi.spyOn(document, 'hidden', 'get').mockImplementation(() => hidden);
  version = '2.9.9';
  idle = true;
  hidden = false;
  focused = true;
  label.value = 'main';
  localStorage.clear();
  sessionStorage.clear();
  localStorage.setItem(STARTUP_UPDATE_CHECK, 'on');
  check.mockReset().mockResolvedValue(feed);
  dismiss.mockClear();
  publish.mockClear();
  root = createRoot(document.createElement('div'));
});
afterEach(() => {
  act(() => root.unmount());
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  sessionStorage.clear();
});

it.each([null, '', 'on ', 'true', '1', '{"enabled":true}'])('requires explicit opt-in, rejecting %s', async value => {
  if (value === null) localStorage.removeItem(STARTUP_UPDATE_CHECK);
  else localStorage.setItem(STARTUP_UPDATE_CHECK, value);
  expect(startupCheckEnabled()).toBe(false);
  await render();
  localStorage.setItem(STARTUP_UPDATE_CHECK, 'on');
  await wake();
  await render();
  expect(check).not.toHaveBeenCalled();
});

it.each(['unknown', 'settings', 'chat-' + '0'.repeat(32)])('rejects launch in webview %s', async selected => {
  label.value = selected;
  expect(startupCheckEnabled()).toBe(false);
  await render();
  await wake();
  expect(check).not.toHaveBeenCalled();
});

it('waits for a visible, idle main window with a known version, deduplicating focus and renderer reloads', async () => {
  version = null;
  await render();
  version = '2.9.9';
  idle = false;
  await render();
  await wake();
  idle = true;
  hidden = true;
  await render();
  hidden = false;
  focused = false;
  await wake();
  expect(check).not.toHaveBeenCalled();
  focused = true;
  await wake();
  await wake();
  expect(check).toHaveBeenCalledExactlyOnceWith();
  expect(publish).toHaveBeenCalledExactlyOnceWith({ phase: 'available', feed, error: null, progress: null });
  act(() => root.unmount());
  root = createRoot(document.createElement('div'));
  await render();
  await wake();
  expect(check).toHaveBeenCalledTimes(1);
});

it.each(['lost focus', 'hidden', 'busy', 'changed window', 'covered', 'unmounted', 'opted out'])(
  'does not announce a reply when %s or retry it later', async reason => {
    const finish = pending();
    await render();
    const dialog = document.createElement('dialog');
    if (reason === 'lost focus') focused = false;
    if (reason === 'hidden') hidden = true;
    if (reason === 'busy') idle = false;
    if (reason === 'changed window') label.value = 'settings';
    if (reason === 'covered') {
      dialog.open = true;
      document.body.append(dialog);
    }
    if (reason === 'unmounted') await act(async () => root.render(null));
    if (reason === 'opted out') {
      localStorage.clear();
      window.dispatchEvent(new StorageEvent('storage', { key: null }));
      localStorage.setItem(STARTUP_UPDATE_CHECK, 'on');
    }
    await finish();
    dialog.remove();
    focused = idle = true;
    label.value = 'main';
    hidden = false;
    await render();
    await wake();
    expect(check).toHaveBeenCalledTimes(1);
    expect(publish).not.toHaveBeenCalled();
  });

it('keeps an in-progress manual result and makes no duplicate request', async () => {
  const finish = pending();
  await render();
  const joined = request();
  await finish();
  await expect(joined).resolves.toEqual(feed);
  expect(check).toHaveBeenCalledTimes(1);
  expect(publish).not.toHaveBeenCalled();
  await request();
  expect(check).toHaveBeenCalledTimes(2);
});

it('cancels a deferred launch check after a manual check', async () => {
  idle = false;
  await render();
  await request();
  idle = true;
  await render();
  await wake();
  expect(check).toHaveBeenCalledTimes(1);
  expect(publish).not.toHaveBeenCalled();
});

it('fails closed on inaccessible storage without blocking manual checks', async () => {
  const blocked = vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw Error('private'); });
  await render();
  await wake();
  blocked.mockRestore();
  expect(check).not.toHaveBeenCalled();
  await expect(request()).resolves.toEqual(feed);
});

it('skips a launch without a valid app version or a reliable once-per-window marker', async () => {
  version = 'not a version';
  await render();
  expect(check).not.toHaveBeenCalled();
  version = '2.9.9';
  const blocked = vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw Error('blocked'); });
  await render();
  blocked.mockRestore();
  await wake();
  expect(check).not.toHaveBeenCalled();
  await expect(request()).resolves.toEqual(feed);
});

it('ignores a failed launch check until explicitly requested', async () => {
  check.mockRejectedValueOnce(new Error('private'));
  await render();
  await wake();
  expect(check).toHaveBeenCalledTimes(1);
  expect(publish).not.toHaveBeenCalled();
  await expect(request()).resolves.toEqual(feed);
});

it('dismisses a pending action when consent is revoked', async () => {
  await render();
  localStorage.removeItem(STARTUP_UPDATE_CHECK);
  window.dispatchEvent(new StorageEvent('storage', { key: STARTUP_UPDATE_CHECK }));
  await wake();
  expect(dismiss).toHaveBeenCalledTimes(1);
});

it('keeps unavailable, older, invalid and equal versions out of startup notices', () => {
  for (const candidate of [null, '', 'invalid', '2.9.9', '2.9.9+release', '2.9.8', '1.999.999', '3.0.0/notes', '3.0.0-' + 'x'.repeat(150)]) {
    expect(startupOffer('2.9.9', { ...feed, version: candidate })).toBeNull();
  }
  expect(startupOffer('2.9.9', { ...feed, available: false })).toBeNull();
  expect(startupOffer('2.9.9', feed)?.feed).toEqual(feed);
});

it('shares only the device update choice and per-window launch check across histories', async () => {
  vi.resetModules();
  const { bindHistoryStorage, historyKey } = await import('../lib/historyNamespace');
  await bindHistoryStorage(async () => 'abc0'.repeat(16));
  const named = await import('../lib/appVersionCheck');
  expect(named.STARTUP_UPDATE_CHECK).toBe(STARTUP_UPDATE_CHECK);
  expect(historyKey(STARTUP_UPDATE_CHECK)).not.toBe(STARTUP_UPDATE_CHECK);
  expect(named.startupCheckEnabled()).toBe(true);
  function NamedLaunch() {
    named.useStartupUpdate(version, idle, () => idle, publish);
    return null;
  }
  await act(async () => { root.render(createElement(NamedLaunch)); });
  expect(check).toHaveBeenCalledOnce();
  expect(sessionStorage.getItem('truongcode.ui.startupUpdateCheck.v1.attempted')).toBe(version);
  expect(sessionStorage.getItem(historyKey(STARTUP_UPDATE_CHECK + '.attempted'))).toBeNull();
  localStorage.removeItem(STARTUP_UPDATE_CHECK);
  localStorage.setItem(historyKey(STARTUP_UPDATE_CHECK), 'on');
  expect(named.startupCheckEnabled()).toBe(false);
});
