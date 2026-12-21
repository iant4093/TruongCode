// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot } from 'react-dom/client';
import { expect, it, vi } from 'vitest';
import { BrowserPanel } from '../components/BrowserHost';
import {
  EMPTY_BROWSER_STATE, getBrowserState, listenBrowserDownload, listenBrowserState, openBrowserTab,
  readBrowserDownloads, setBrowserBounds, type BrowserDownload, type BrowserState,
} from '../contract';
import { panel } from '../lib/deferredPanel';

const cold = vi.hoisted(() => {
  let finish!: () => void;
  const pending = new Promise<void>((resolve) => { finish = resolve; });
  return { finish, pending, started: vi.fn() };
});
vi.mock('../components/BrowserPanel', async (original) => {
  cold.started();
  await cold.pending;
  return original<typeof import('../components/BrowserPanel')>();
});
vi.mock('../lib/tauri', async (original) => ({
  ...await original<typeof import('../lib/tauri')>(), isTauri: () => true,
}));
vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(),
  getBrowserState: vi.fn(), listenBrowserDownload: vi.fn(), listenBrowserState: vi.fn(),
  openBrowserTab: vi.fn(), readBrowserDownloads: vi.fn(), setBrowserBounds: vi.fn(),
}));

it('keeps events and the native hide while a cold browser opens, closes, and resumes under a modal', async () => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  const container = document.createElement('div');
  document.body.append(container);
  const root = createRoot(container);
  const releaseState = vi.fn();
  const releaseDownload = vi.fn();
  let emit!: (page: BrowserState) => void;
  let download!: (entry: BrowserDownload) => void;
  let snapshot!: (page: BrowserState) => void;
  vi.mocked(listenBrowserState).mockImplementation(async (send) => { emit = send; return releaseState; });
  vi.mocked(listenBrowserDownload).mockImplementation(async (send) => { download = send; return releaseDownload; });
  vi.mocked(getBrowserState).mockReturnValue(new Promise((resolve) => { snapshot = resolve; }));
  vi.mocked(setBrowserBounds).mockResolvedValue(EMPTY_BROWSER_STATE);
  vi.mocked(readBrowserDownloads).mockResolvedValue({ entries: [], max_entries: 50 });
  const close = vi.fn();
  const show = (open: boolean, active: boolean, quoteScope = 'one') => act(async () => {
    root.render(createElement(BrowserPanel, { open, active, quoteScope, onClose: close }));
  });
  const address = () => container.querySelector<HTMLInputElement>('[data-browser-url]');
  const pending = () => container.querySelector<HTMLElement>('[data-browser-pending]')!;
  const tab = { id: 'live', url: 'https://local.test/page', title: 'Latest', loading: false,
    active: true, page_open: true, zoom: 1 };
  try {
    await show(false, false);
    expect(cold.started).not.toHaveBeenCalled();
    expect(pending().hidden).toBe(true);
    expect(pending().hasAttribute('inert')).toBe(true);
    expect(setBrowserBounds).toHaveBeenCalledWith(expect.objectContaining({ visible: false }));
    expect(getBrowserState).toHaveBeenCalledOnce();
    await show(true, true);
    await vi.waitFor(() => expect(cold.started).toHaveBeenCalledOnce());
    expect(pending().textContent).toContain('Opening the browser');
    await act(async () => {
      emit({ ...EMPTY_BROWSER_STATE, ...tab, active_tab_id: tab.id, tabs: [tab], sequence: 9 });
      download({ id: 'file', status: 'completed', filename: 'saved.txt', tab_id: tab.id, tab_label: 'One',
        path: '', url: tab.url, requested_at: 1, finished_at: 2, size_bytes: 20, error: null });
      snapshot({ ...EMPTY_BROWSER_STATE, sequence: 8 });
      pending().querySelector('button')!.click();
    });
    expect(close).toHaveBeenCalledOnce();
    await show(false, false);
    await act(async () => { cold.finish(); await vi.dynamicImportSettled(); });
    expect(address()).toBeNull();
    expect(pending().hidden).toBe(true);
    await show(true, false, 'two');
    expect(address()?.value).toBe(tab.url);
    expect(container.querySelector('[data-browser-downloads-notice]')?.textContent).toContain('saved.txt');
    expect(setBrowserBounds).not.toHaveBeenCalledWith(expect.objectContaining({ visible: true }));
    expect(readBrowserDownloads).not.toHaveBeenCalled();
    expect(openBrowserTab).not.toHaveBeenCalled();
    const mounted = address();
    await show(true, true, 'two');
    expect(readBrowserDownloads).toHaveBeenCalledOnce();
    await show(false, false, 'two');
    expect(address()).toBe(mounted);
    expect(listenBrowserState).toHaveBeenCalledOnce();
    expect(listenBrowserDownload).toHaveBeenCalledOnce();
    expect(getBrowserState).toHaveBeenCalledOnce();
    expect(releaseState).not.toHaveBeenCalled();
    expect(releaseDownload).not.toHaveBeenCalled();
  } finally {
    cold.finish();
    act(() => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
  expect(releaseState).toHaveBeenCalledOnce();
  expect(releaseDownload).toHaveBeenCalledOnce();
});

it('retries a rejected packaged panel on demand and shares the successful module', async () => {
  const load = vi.fn<() => Promise<{ surface: string }>>()
    .mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce({ surface: 'ready' });
  const feature = panel(load, '/local.js', 'surface');
  expect(load).not.toHaveBeenCalled();
  const failed = feature.load();
  expect(feature.load()).toBe(failed);
  await expect(failed).rejects.toThrow('offline');
  expect(feature.current()).toBeNull();
  await expect(feature.load()).resolves.toEqual({ component: 'ready' });
  await expect(feature.load()).resolves.toEqual({ component: 'ready' });
  expect(load).toHaveBeenCalledTimes(2);
});
