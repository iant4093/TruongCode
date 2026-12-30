// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const host = vi.hoisted(() => ({
  label: 'main', invoke: vi.fn(), render: vi.fn(), loading: vi.fn(),
  wait: undefined as Promise<void> | undefined,
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('@tauri-apps/api/webview', () => ({ getCurrentWebview: () => ({ label: host.label }) }));
vi.mock('react-dom/client', () => ({ default: { createRoot: () => ({ render: host.render }) } }));
vi.mock('../lib/mousePosition', () => ({ observeMousePosition: vi.fn() }));
vi.mock('../lib/sidebarLayout', () => ({ loadSidebarWidth: () => 208 }));
vi.mock('../App', async () => {
  host.loading();
  await host.wait;
  return { App: () => null };
});
vi.mock('../components/SettingsWindow', () => ({ SettingsWindow: () => null }));
vi.mock('../components/ChatWindow', () => ({ ChatWindow: () => null }));

const root = document.documentElement;
const current = 'truongcode.ui.preferences.v2';
const legacy = 'truongcode.ui.preferences.v1';
const id = 'a'.repeat(64);
const named = 'truongcode.history.v1.' + id + '.' + current;
const light = JSON.stringify({ colorScheme: 'light' });

beforeEach(() => {
  vi.resetModules();
  localStorage.clear();
  host.label = 'main';
  host.invoke.mockReset().mockResolvedValue(null);
  host.render.mockClear();
  host.loading.mockClear();
  host.wait = undefined;
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  document.body.innerHTML = '<div id="root"></div>';
  root.setAttribute('data-awaiting-history', '');
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  document.body.replaceChildren();
  root.removeAttribute('data-awaiting-history');
  delete root.dataset.resolvedScheme;
  delete root.dataset.themePreset;
  root.style.removeProperty('--sidebar-width');
});

it('waits for the native namespace before a single read, then follows System during the workbench import', async () => {
  localStorage.setItem(current, light);
  localStorage.setItem(named, JSON.stringify({ colorScheme: 'system', themePreset: 'warm' }));
  const read = vi.spyOn(Storage.prototype, 'getItem');
  const write = vi.spyOn(Storage.prototype, 'setItem');
  const media = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal('matchMedia', () => media);
  let bind!: (value: string) => void;
  let finish!: () => void;
  host.invoke.mockReturnValue(new Promise(resolve => { bind = resolve; }));
  host.wait = new Promise(resolve => { finish = resolve; });
  await import('../main');
  expect(host.invoke.mock.calls).toEqual([['history_namespace']]);
  expect(root.hasAttribute('data-awaiting-history')).toBe(true);
  expect(read).not.toHaveBeenCalled();
  expect(host.loading).not.toHaveBeenCalled();
  bind(id);
  await vi.waitFor(() => expect(host.loading).toHaveBeenCalled());
  expect(host.render).not.toHaveBeenCalled();
  expect(root.hasAttribute('data-awaiting-history')).toBe(false);
  expect(root.dataset.resolvedScheme).toBe('dark');
  expect(root.dataset.themePreset).toBe('warm');
  media.matches = true;
  media.dispatchEvent(new Event('change'));
  expect(root.dataset.resolvedScheme).toBe('light');
  finish();
  await vi.waitFor(() => expect(host.render).toHaveBeenCalledOnce());
  media.matches = false;
  media.dispatchEvent(new Event('change'));
  expect(root.dataset.resolvedScheme).toBe('light');
  expect(read.mock.calls).toEqual([[named]]);
  expect(write).not.toHaveBeenCalled();
});

it.each(['settings', 'chat-' + 'a'.repeat(32)])('keeps %s independent of workbench preferences', async label => {
  host.label = label;
  localStorage.setItem(current, light);
  const read = vi.spyOn(Storage.prototype, 'getItem');
  await import('../main');
  await vi.waitFor(() => expect(host.render).toHaveBeenCalledOnce());
  expect(root.hasAttribute('data-awaiting-history')).toBe(false);
  expect(root.dataset.resolvedScheme).toBeUndefined();
  expect(read).not.toHaveBeenCalled();
  expect(host.loading).not.toHaveBeenCalled();
});

it('leaves a failed history selection on the neutral error canvas without falling through to the default', async () => {
  host.invoke.mockResolvedValue('invalid');
  localStorage.setItem(current, light);
  const read = vi.spyOn(Storage.prototype, 'getItem');
  await import('../main');
  await vi.waitFor(() => expect(host.render).toHaveBeenCalledOnce());
  expect(host.render.mock.calls[0]![0].props.role).toBe('alert');
  expect(root.hasAttribute('data-awaiting-history')).toBe(false);
  expect(read).not.toHaveBeenCalled();
  expect(host.loading).not.toHaveBeenCalled();
});

it.each([
  [light, 'light', 'default'],
  ['{"colorScheme":"dark","themePreset":"graphite"}', 'dark', 'graphite'],
  ['{"colorScheme":"system","themePreset":"midnight"}', 'dark', 'midnight'],
  ['{"colorScheme":"unknown","themePreset":"unknown"}', 'dark', 'default'],
  ['null', undefined, undefined],
  ['[1]', undefined, undefined],
  ['{', 'light', 'default'],
  ['', 'light', 'default'],
])('accepts only validated shell colors from %s without migrating the legacy record', async (raw, scheme, preset) => {
  const { bindHistoryStorage } = await import('../lib/historyNamespace');
  const { paintStartupTheme } = await import('../lib/theme');
  await bindHistoryStorage(async () => null);
  vi.stubGlobal('matchMedia', () => ({ matches: false }));
  localStorage.setItem(current, raw!);
  localStorage.setItem(legacy, light);
  const write = vi.spyOn(Storage.prototype, 'setItem');
  const stop = paintStartupTheme(root);
  expect(root.dataset.resolvedScheme).toBe(scheme);
  expect(root.dataset.themePreset).toBe(preset);
  expect(write).not.toHaveBeenCalled();
  stop?.();
});

it('leaves the default canvas alone for missing or unreadable storage', async () => {
  const { bindHistoryStorage } = await import('../lib/historyNamespace');
  const { paintStartupTheme } = await import('../lib/theme');
  await bindHistoryStorage(async () => null);
  paintStartupTheme(root);
  expect(root.dataset.resolvedScheme).toBeUndefined();
  vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw Error('Access denied'); });
  paintStartupTheme(root);
  expect(root.dataset.resolvedScheme).toBeUndefined();
});
