// @vitest-environment jsdom
import { afterEach, expect, it, vi } from 'vitest';

const view = vi.hoisted(() => ({
  label: 'settings', sidebar: vi.fn(), render: vi.fn(), loadApp: vi.fn(), loadSettings: vi.fn(), loadChat: vi.fn(),
}));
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
