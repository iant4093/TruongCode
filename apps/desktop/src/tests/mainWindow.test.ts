// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';

const view = vi.hoisted(() => ({
  invoke: vi.fn().mockResolvedValue(null),
  label: 'settings', sidebar: vi.fn(), render: vi.fn(), loadApp: vi.fn(), loadSettings: vi.fn(), loadChat: vi.fn(),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: view.invoke }));
vi.mock('@tauri-apps/api/webview', () => ({ getCurrentWebview: () => ({ label: view.label }) }));
vi.mock('react-dom/client', () => ({ default: { createRoot: () => ({ render: view.render }) } }));
vi.mock('../lib/sidebarLayout', () => ({ loadSidebarWidth: view.sidebar }));
vi.mock('../App', () => { view.loadApp(); return { App: () => null }; });
vi.mock('../components/ChatWindow', () => { view.loadChat(); return { ChatWindow: () => null }; });
vi.mock('../components/SettingsWindow', () => { view.loadSettings(); return { SettingsWindow: () => null }; });

afterEach(() => {
  document.documentElement.style.removeProperty('--sidebar-width');
  window.history.replaceState({}, '', '/');
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  vi.resetModules();
});

async function launch(label: string, url: string) {
  view.label = label;
  window.history.replaceState({}, '', url);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  await import('../main');
  await vi.dynamicImportSettled();
  expect(view.render).toHaveBeenCalledOnce();
}

it('starts only the settings module for a native child regardless of URL and avoids workbench storage', async () => {
  await launch('settings', '/?window=main');
  expect(view.loadSettings).toHaveBeenCalledOnce();
  expect(view.loadChat).not.toHaveBeenCalled();
  expect(view.loadApp).not.toHaveBeenCalled();
  expect(view.sidebar).not.toHaveBeenCalled();
});

it('keeps the workbench entry and sidebar width for the main label despite a settings URL', async () => {
  view.sidebar.mockReturnValue(270);
  await launch('main', '/?window=settings#settings');
  expect(view.loadApp).toHaveBeenCalledOnce();
  expect(view.loadChat).not.toHaveBeenCalled();
  expect(view.loadSettings).not.toHaveBeenCalled();
  expect(document.documentElement.style.getPropertyValue('--sidebar-width')).toBe('270px');
});

it('does not initialize either app for an unrecognized label', async () => {
  await launch('unrecognized', '/?window=main');
  expect(view.invoke).not.toHaveBeenCalled();
  expect(view.sidebar).not.toHaveBeenCalled();
  expect(view.loadSettings).not.toHaveBeenCalled();
  expect(view.loadApp).not.toHaveBeenCalled();
  expect(view.render.mock.calls[0][0].props.role).toBe('alert');
});

it('loads only the reader for a session-bound window, ignoring URL selectors and workbench storage', async () => {
  await launch('chat-' + 'ab09'.repeat(8), '/?window=main&sessionId=private#settings');
  expect(view.loadChat).toHaveBeenCalledOnce();
  expect(view.sidebar).not.toHaveBeenCalled();
  expect(view.loadSettings).not.toHaveBeenCalled();
  expect(view.loadApp).not.toHaveBeenCalled();
});

it.each(['chat', 'chat-' + 'a'.repeat(31), 'chat-' + 'A'.repeat(32), 'chat-' + '0'.repeat(32) + '/main'])(
  'rejects malformed chat label %s even with a matching URL', async (label) => {
    await launch(label, '/?window=chat-' + 'a'.repeat(32));
    expect(view.loadChat).not.toHaveBeenCalled();
    expect(view.sidebar).not.toHaveBeenCalled();
    expect(view.loadSettings).not.toHaveBeenCalled();
    expect(view.loadApp).not.toHaveBeenCalled();
    expect(view.render.mock.calls[0][0].props.role).toBe('alert');
  },
);

const labels = ['main', 'settings', 'chat-' + '01'.repeat(16)];

it.each(labels)('waits for a verified namespace before loading the %s surface', async label => {
  let respond!: (result: string) => void;
  view.label = label;
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  view.invoke.mockReturnValueOnce(new Promise(resolve => { respond = resolve; }));
  window.history.replaceState({}, '', '/?history=default#main');
  await import('../main');
  await vi.dynamicImportSettled();
  expect(view.invoke).toHaveBeenCalledExactlyOnceWith('history_namespace');
  expect(view.loadApp).not.toHaveBeenCalled();
  expect(view.loadSettings).not.toHaveBeenCalled();
  expect(view.loadChat).not.toHaveBeenCalled();
  expect(view.sidebar).not.toHaveBeenCalled();
  expect(view.render).not.toHaveBeenCalled();
  respond('ab'.repeat(32));
  await vi.dynamicImportSettled();
  expect(view.render).toHaveBeenCalledOnce();
  expect(view.render.mock.calls[0][0].props.role).toBeUndefined();
  expect(view.sidebar).toHaveBeenCalledTimes(label === 'main' ? 1 : 0);
  const { historyKey } = await import('../lib/historyNamespace');
  expect(historyKey('marker')).toContain('ab'.repeat(32));
});

it.each(labels)('will not fall back to ordinary storage on a failed %s namespace request', async label => {
  view.invoke.mockRejectedValueOnce(new Error('/private/history.db'));
  await launch(label, '/?window=main');
  expect(view.invoke).toHaveBeenCalledExactlyOnceWith('history_namespace');
  expect(view.render.mock.calls[0][0].props.role).toBe('alert');
  expect(view.loadApp).not.toHaveBeenCalled();
  expect(view.loadSettings).not.toHaveBeenCalled();
  expect(view.loadChat).not.toHaveBeenCalled();
  expect(view.sidebar).not.toHaveBeenCalled();
});

it('stops before reading storage if the host returns an empty instead of a null scope', async () => {
  view.invoke.mockResolvedValueOnce('');
  await launch('main', '/');
  expect(view.render.mock.calls[0][0].props.role).toBe('alert');
  expect(view.sidebar).not.toHaveBeenCalled();
  expect(view.loadApp).not.toHaveBeenCalled();
});

it('preserves browser preview without reading a namespace from query parameters', async () => {
  window.history.replaceState({}, '', '/?history=' + '9'.repeat(64));
  await import('../main');
  await vi.dynamicImportSettled();
  expect(view.invoke).not.toHaveBeenCalled();
  expect(view.sidebar).toHaveBeenCalledOnce();
  const { historyKey } = await import('../lib/historyNamespace');
  expect(historyKey('original')).toBe('original');
});
