// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserPanel } from '../components/BrowserHost';
import {
  browserBack, browserForward, browserReload, browserZoom, closeBrowserTab, EMPTY_BROWSER_STATE,
  focusBrowser, focusBrowserTab, getBrowserState, listenBrowserState, MAX_BROWSER_TABS, openBrowserTab,
  type BrowserState,
} from '../contract';
import { browserControl, browserShortcuts } from '../lib/browserShortcuts';
import { effectiveKeymap, type KeymapOverrides } from '../lib/keymap';

vi.mock('../lib/tauri', async (original) => ({
  ...await original<typeof import('../lib/tauri')>(), isTauri: () => true,
}));
vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(),
  browserBack: vi.fn(), browserForward: vi.fn(), browserReload: vi.fn(), browserZoom: vi.fn(),
  focusBrowser: vi.fn(async () => {}), focusBrowserTab: vi.fn(), closeBrowserTab: vi.fn(), openBrowserTab: vi.fn(),
  getBrowserState: vi.fn(), listenBrowserState: vi.fn(),
  listenBrowserDownload: vi.fn(async () => () => {}),
  readBrowserDownloads: vi.fn(async () => ({ entries: [], max_entries: 100 })),
  setBrowserBounds: vi.fn(async () => {}),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

describe.each([false, true])('browser keys with isMac=%s', (isMac) => {
  const mod = isMac ? { metaKey: true } : { ctrlKey: true };
  function resolve(overrides: KeymapOverrides = {}) {
    const shortcuts = browserShortcuts(effectiveKeymap(overrides, isMac));
    return (key: string, options: KeyboardEventInit = mod, find = false) =>
      shortcuts.resolve(new KeyboardEvent('keydown', { key, ...options }), find);
  }

  it('matches physical keys and keeps explicit session and stop-turn commands available', () => {
    const key = resolve();
    expect(key('l')).toBe('address');
    expect(key('r')).toBe('reload');
    expect(key('t')).toBe('newTab');
    expect(key('n')).toBeNull();
    expect(key('w')).toBe('closeTab');
    expect(key('w', { ...mod, altKey: true })).toBeNull();
    expect(key('Tab', { ctrlKey: true, shiftKey: true })).toBe('prevTab');
    expect(key('9')).toBe(8);
    expect(key('[')).toBe('back');
    expect(key(']')).toBe('forward');
    expect(key('g', { ctrlKey: true })).toBeNull();
    expect(key('G', { ...mod, shiftKey: true }, true)).toBe('findPrevious');
    expect(key('F3', {}, true)).toBe('findNext');
    expect(key('ц', { ...mod, code: 'KeyW' })).toBe('closeTab');
    expect(key('w', { ...mod, isComposing: true })).toBeNull();
    expect(key('w', { ...mod, keyCode: 229 })).toBeNull();
  });

  it('honours reassignment, unbound actions and other actions claiming a local default', () => {
    const key = resolve({
      closeTab: ['F8'], newSession: ['Mod+N'], goForward: [], findInSession: ['F4'],
      nextTab: ['F6'], focusComposer: [], renameSession: [],
      commandPalette: ['Mod+L'],
    });
    expect(key('w')).toBeNull();
    expect(key('f')).toBeNull();
    expect(key('t')).toBeNull();
    expect(key(']')).toBeNull();
    expect(key('l')).toBeNull();
    expect(key('F8', {})).toBe('closeTab');
    expect(key('F4', {})).toBe('find');
    expect(key('F6', {})).toBe('nextTab');
    expect(key('r')).toBe(isMac ? 'reload' : null);
    expect(resolve({ commandPalette: ['F3'] })('F3', {}, true)).toBeNull();
  });
});

function page(id = 'a', sequence = 10, ids = ['a', 'b', 'c']): BrowserState {
  const tabs = ids.map((key) => ({
    id: key, title: key, url: 'https://example.invalid/' + key, active: id === key,
    page_open: true, loading: false, zoom: 1,
  }));
  return { ...EMPTY_BROWSER_STATE, ...tabs.find((tab) => tab.active), sequence, navigation: 2, active_tab_id: id,
    can_go_back: true, can_go_forward: true, tabs };
}
const url = page().url;
const owner = { tab_id: 'a', sequence: 10, navigation: 2, url, page_open: true, loading: false };

describe('focused browser chrome', () => {
  let root: Root, host: HTMLElement;
  let emit: (state: BrowserState) => void;
  const mod = { ctrlKey: true };
  const get = <T extends HTMLElement = HTMLButtonElement>(selector: string) => host.querySelector<T>(selector)!;
  const input = () => get<HTMLInputElement>('[data-browser-url]');
  const tab = (id: string) => get('[data-browser-tab="' + id + '"]');
  const close = (id: string) => get('[data-browser-tab-close="' + id + '"]');
  const focus = (node: HTMLElement) => act(() => { node.focus(); });
  const panel = (overrides: KeymapOverrides = {}, active = true, open = true) => act(() => {
    root.render(createElement(BrowserPanel, { open, active, keymap: effectiveKeymap(overrides, false), onClose: vi.fn() }));
  });
  async function press(key: string, options: KeyboardEventInit = {}, node = document.activeElement!) {
    const event = new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...options });
    await act(async () => { node.dispatchEvent(event); });
    return event.defaultPrevented;
  }
  beforeEach(async () => {
    vi.clearAllMocks();
    vi.mocked(getBrowserState).mockResolvedValue(page());
    vi.mocked(listenBrowserState).mockImplementation(async (listener) => {
      emit = (value) => act(() => listener(value));
      return () => {};
    });
    host = document.createElement('div');
    document.body.append(host);
    root = createRoot(host);
    panel();
    await act(async () => { await vi.dynamicImportSettled(); });
    focus(tab('a'));
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  it('uses the rendered owner for history, zoom, reload and tab creation, including blank tabs', async () => {
    expect(browserControl(EMPTY_BROWSER_STATE)).toBeNull();
    expect(browserControl({ ...page(), navigation: undefined })).toBeNull();
    expect(browserControl({ ...page(), sequence: undefined })).toBeNull();
    expect(browserControl({ ...page(), navigation: 0, page_open: false, url: '' }))
      .toEqual({ ...owner, navigation: 0, page_open: false, url: '' });
    vi.mocked(browserReload).mockResolvedValueOnce(page('a', 11));
    vi.mocked(browserBack).mockResolvedValueOnce(page('a', 12));
    vi.mocked(browserForward).mockResolvedValueOnce(page('a', 13));
    vi.mocked(browserZoom).mockResolvedValueOnce(page('a', 14));
    vi.mocked(openBrowserTab).mockResolvedValueOnce({
      ...page('d', 15, ['a', 'b', 'c', 'd']), navigation: 0, page_open: false, url: '',
    });
    await press('r', mod);
    await press('[', mod);
    await press(']', mod);
    await press('=', mod);
    await press('t', mod);
    expect(browserReload).toHaveBeenCalledExactlyOnceWith(owner);
    expect(browserBack).toHaveBeenCalledExactlyOnceWith({ ...owner, sequence: 11 });
    expect(browserForward).toHaveBeenCalledExactlyOnceWith({ ...owner, sequence: 12 });
    expect(browserZoom).toHaveBeenCalledExactlyOnceWith('in', { ...owner, sequence: 13 });
    expect(openBrowserTab).toHaveBeenCalledExactlyOnceWith(null, { ...owner, sequence: 14 });
    expect(document.activeElement).toBe(input());
    expect(input().value).toBe('');
  });

  it('explores a wrapping strip without activating and deletes only the focused tab', async () => {
    await press('ArrowLeft');
    expect(document.activeElement).toBe(tab('c'));
    await press('Home');
    expect(document.activeElement).toBe(tab('a'));
    await press('End');
    expect(document.activeElement).toBe(tab('c'));
    await press('ArrowRight');
    await press('ArrowRight');
    expect(document.activeElement).toBe(tab('b'));
    expect(focusBrowserTab).not.toHaveBeenCalled();
    vi.mocked(closeBrowserTab).mockResolvedValueOnce(page('a', 11, ['a', 'c']));
    await press('Delete');
    expect(closeBrowserTab).toHaveBeenCalledExactlyOnceWith('b', owner);
    expect(document.activeElement).toBe(tab('c'));
    expect(tab('a').getAttribute('aria-pressed')).toBe('true');
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('cycles and closes the active tab locally and updates hints when the keymap changes', async () => {
    expect(close('a').getAttribute('aria-keyshortcuts')).toBe('Control+W');
    expect(close('b').hasAttribute('aria-keyshortcuts')).toBe(false);
    panel({ closeTab: ['F8'], nextTab: ['F6'], findInSession: [] });
    expect(close('a').getAttribute('aria-keyshortcuts')).toBe('F8');
    expect(get('[data-browser-find-toggle]').hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(await press('w', mod)).toBe(false);
    expect(await press('Tab', mod)).toBe(false);
    vi.mocked(focusBrowserTab).mockResolvedValueOnce(page('b', 11));
    expect(await press('F6')).toBe(true);
    expect(focusBrowserTab).toHaveBeenCalledExactlyOnceWith('b', owner);
    expect(document.activeElement).toBe(tab('b'));
    vi.mocked(closeBrowserTab).mockResolvedValueOnce(page('c', 12, ['a', 'c']));
    expect(await press('F8')).toBe(true);
    expect(closeBrowserTab).toHaveBeenCalledExactlyOnceWith('b', browserControl(page('b', 11)));
    expect(document.activeElement).toBe(tab('c'));
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('preserves native address editing, composition and clipboard even on conflicting bindings', async () => {
    await press('l', mod);
    expect(document.activeElement).toBe(input());
    expect([input().selectionStart, input().selectionEnd]).toEqual([0, url.length]);
    panel({ closeTab: ['Mod+C'] });
    expect(await press('c', mod)).toBe(false);
    panel();
    const event = (name: string) => act(() => {
      input().dispatchEvent(new CompositionEvent(name, { bubbles: true }));
    });
    event('compositionstart');
    await press('r', mod);
    await press('t', mod);
    await press('Escape');
    event('compositionend');
    await press('w', { ...mod, keyCode: 229 });
    await press('w', { ...mod, isComposing: true });
    await press('w', { ...mod, repeat: true });
    await press('Dead', { ...mod, code: 'KeyW' });
    expect(document.activeElement).toBe(input());
    expect(closeBrowserTab).not.toHaveBeenCalled();
    expect(browserReload).not.toHaveBeenCalled();
    expect(openBrowserTab).not.toHaveBeenCalled();
  });

  it('ignores hidden, unfocused, obscured and disconnected controls and enforces the tab cap', async () => {
    await press('t', mod, input());
    panel({}, false);
    await press('t', mod);
    panel({}, false, false);
    await press('t', mod);
    panel();
    focus(tab('a'));
    const overlay = document.createElement('div');
    overlay.className = 'context-menu';
    host.append(overlay);
    await press('t', mod);
    overlay.remove();
    emit(page('a', 11, Array.from({ length: MAX_BROWSER_TABS }, (_, index) => String.fromCharCode(97 + index))));
    expect(get('[data-browser-new-tab]').disabled).toBe(true);
    await press('t', mod);
    const old = tab('a');
    act(() => root.render(null));
    await press('t', mod, old);
    expect(openBrowserTab).not.toHaveBeenCalled();
  });

  it('does not hand focus to a delayed shortcut after typing elsewhere or a newer native event', async () => {
    let release!: (value: BrowserState) => void;
    vi.mocked(focusBrowserTab).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    await press('9', mod);
    expect(focusBrowserTab).toHaveBeenCalledExactlyOnceWith('c', owner);
    focus(input());
    emit(page('b', 12));
    await act(async () => release(page('c', 11)));
    expect(document.activeElement).toBe(input());
    expect(tab('b').getAttribute('aria-pressed')).toBe('true');
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('middle clicking a background tab preserves the address selection', async () => {
    focus(input());
    input().setSelectionRange(1, 7);
    vi.mocked(closeBrowserTab).mockResolvedValueOnce(page('a', 11, ['a', 'b']));
    await act(async () => {
      tab('c').dispatchEvent(new MouseEvent('auxclick', { bubbles: true, cancelable: true, button: 1 }));
    });
    expect(closeBrowserTab).toHaveBeenCalledExactlyOnceWith('c', owner);
    expect(document.activeElement).toBe(input());
    expect([input().selectionStart, input().selectionEnd]).toEqual([1, 7]);
  });
});
