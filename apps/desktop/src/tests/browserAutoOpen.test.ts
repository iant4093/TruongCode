import { expect, it, vi } from 'vitest';
import { openBrowserTab } from '../contract';

const bridge = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', async (actual) => ({
  ...await actual<typeof import('@tauri-apps/api/core')>(), invoke: bridge,
}));

it('requests a conditional blank tab only for startup and never retries it as an explicit open', async () => {
  bridge.mockRejectedValueOnce(new Error('shutting down'));
  await expect(openBrowserTab(null, undefined, { onlyIfEmpty: true })).rejects.toThrow('shutting down');
  expect(bridge).toHaveBeenCalledExactlyOnceWith('browser_tabs_open', { url: null, owner: undefined, onlyIfEmpty: true });
  const owner = { tab_id: 'tab_a', sequence: 5, navigation: 2, url: '', loading: false, page_open: false };
  await openBrowserTab(null, owner);
  await openBrowserTab('https://docs.example.org/');
  await openBrowserTab();
  expect(bridge.mock.calls.slice(1)).toStrictEqual([
    ['browser_tabs_open', { url: null, owner }],
    ['browser_tabs_open', { url: 'https://docs.example.org/', owner: undefined }],
    ['browser_tabs_open', { url: null, owner: undefined }],
  ]);
});
