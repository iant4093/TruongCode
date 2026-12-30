// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserPanel } from '../components/BrowserHost';
import {
  browserBack, browserForward, browserReload, browserZoom, closeBrowserTab, EMPTY_BROWSER_STATE,
  focusBrowser, focusBrowserTab, getBrowserState, listenBrowserState, MAX_BROWSER_TABS, openBrowserTab,
  setBrowserViewport, type BrowserState,
} from '../contract';
import { backgroundTabChanges } from '../lib/browser';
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
  setBrowserBounds: vi.fn(async () => {}), setBrowserViewport: vi.fn(),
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

  it('routes Mac bracket keys to browser tabs only while assigned to tab navigation', () => {
    const left = { ...mod, code: 'BracketLeft', shiftKey: true };
    const right = { ...mod, code: 'BracketRight', shiftKey: true };
    expect(resolve()('{', left)).toBe(isMac ? 'prevTab' : null);
    expect(resolve()('}', right)).toBe(isMac ? 'nextTab' : null);
    expect(resolve({ prevTab: [] })('{', left)).toBeNull();
    expect(resolve({ nextTab: ['F7'] })('}', right)).toBeNull();
    expect(resolve({ toggleFiles: ['Mod+Shift+]'] })('}', right)).toBeNull();
  });

  it('keeps Find in page local even with session Find defaults and overrides', () => {
    for (const key of [resolve(), resolve({ findNext: [], findPrevious: ['F7'] })]) {
      for (const modifiers of [mod, { ctrlKey: true }]) {
        expect(key('g', modifiers, false)).toBeNull();
        expect(key('g', modifiers, true)).toBe('findNext');
        expect(key('G', { ...modifiers, shiftKey: true }, true)).toBe('findPrevious');
      }
      expect(key('F7', {}, true)).toBeNull();
      expect(key('F3', {}, true)).toBe('findNext');
      expect(key('F3', { shiftKey: true }, true)).toBe('findPrevious');
    }
  });

  it('offers the responsive viewport chord only if no shortcut or sequence uses it', () => {
    const stroke = 'Mod+Shift+M';
    const toggle = { ...mod, shiftKey: true, code: 'KeyM' };
    expect(resolve()('M', toggle)).toBe('viewport');
    expect(resolve()('Ь', toggle)).toBe('viewport');
    expect(resolve()('m')).toBeNull();
    for (const chord of [stroke, stroke + ' Mod+K', 'F7 ' + stroke]) {
      const map = effectiveKeymap({ commandPalette: [chord] }, isMac);
      expect(map.byChord[chord]).toBe('commandPalette');
      const shortcuts = browserShortcuts(map);
      expect(shortcuts.resolve(new KeyboardEvent('keydown', { key: 'M', ...toggle }), false)).toBeNull();
      expect(shortcuts.aria('viewport')).toBeUndefined();
      expect(shortcuts.title('viewport', 'Preview')).toBe('Preview');
    }
    expect(resolve({ closeTab: [stroke] })('M', toggle)).toBe('closeTab');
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
function moved(sequence: number, active = 'a', destination = 'new'): BrowserState {
  const next = page(active, sequence);
  const url = 'https://example.invalid/' + destination + '?key=DEMO';
  next.tabs = next.tabs.map((tab) => tab.id === 'b' ? { ...tab, url } : tab);
  if (active === 'b') next.url = url;
  return next;
}

it('tracks only the IDs of existing inactive tabs in accepted native order', () => {
  const initial = page();
  expect(backgroundTabChanges(EMPTY_BROWSER_STATE, initial, [])).toEqual([]);
  const update = moved(11);
  const marked = backgroundTabChanges(initial, update, []);
  expect(marked).toEqual(['b']);
  expect(backgroundTabChanges(update, moved(9, 'b'), marked)).toBe(marked);
  expect(backgroundTabChanges(update, moved(12, 'b'), marked)).toEqual([]);
  expect(backgroundTabChanges(update, page('a', 12, ['a', 'c']), marked)).toEqual([]);
  expect(backgroundTabChanges(initial, page('a', 11, ['a', 'b', 'new']), [])).toEqual([]);
  const blank = moved(12);
  blank.tabs[1].url = 'about:blank';
  expect(backgroundTabChanges(update, blank, marked)).toEqual([]);
  const unordered = { ...update, sequence: undefined };
  expect(backgroundTabChanges(initial, unordered, [])).toEqual([]);
});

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
  const panel = (overrides: KeymapOverrides = {}, active = true, open = true, mac = false) => act(() => {
    root.render(createElement(BrowserPanel, { open, active, keymap: effectiveKeymap(overrides, mac), onClose: vi.fn() }));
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

  it.each([false, true])('toggles the active viewport with the advertised platform chord (Mac %s)', async mac => {
    panel({}, true, true, mac);
    const gesture = { shiftKey: true, ctrlKey: !mac, metaKey: mac };
    const phone = { width: 390, height: 844, rendered_width: 380, rendered_height: 450 };
    const button = get('[data-browser-viewport-toggle]');
    expect(button.getAttribute('aria-keyshortcuts')).toBe(mac ? 'Meta+Shift+M' : 'Control+Shift+M');
    expect(button.title).toContain(mac ? '⇧⌘M' : 'Ctrl+Shift+M');
    let release!: (state: BrowserState) => void;
    vi.mocked(setBrowserViewport).mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
    expect(await press('M', gesture)).toBe(true);
    expect(await press('M', { ...gesture, repeat: true })).toBe(true);
    await press('M', gesture);
    expect(setBrowserViewport).toHaveBeenCalledExactlyOnceWith(owner, { width: 390, height: 844 });
    expect(button.getAttribute('aria-busy')).toBe('true');
    await act(async () => release({ ...page('a', 11), viewport: phone }));
    expect(document.activeElement).toBe(tab('a'));
    expect(button.getAttribute('aria-expanded')).toBe('true');
    focus(get('[data-browser-viewport-width]'));
    vi.mocked(setBrowserViewport).mockResolvedValueOnce(page('a', 12));
    await press('M', gesture);
    expect(setBrowserViewport).toHaveBeenLastCalledWith({ ...owner, sequence: 11 }, null);
    expect(setBrowserViewport).toHaveBeenCalledTimes(2);
    expect(document.activeElement).toBe(button);
    expect(host.querySelector('[data-browser-viewport]')).toBeNull();
    expect(focusBrowser).not.toHaveBeenCalled();
    expect(browserZoom).not.toHaveBeenCalled();
    expect(browserReload).not.toHaveBeenCalled();
  });

  it('leaves reassigned viewport chords with the workspace and skips hidden or interrupted gestures', async () => {
    const gesture = { ...mod, shiftKey: true };
    const toggle = () => get('[data-browser-viewport-toggle]');
    panel({ commandPalette: ['F7 Mod+Shift+M'] });
    expect(toggle().hasAttribute('aria-keyshortcuts')).toBe(false);
    expect(toggle().title).not.toContain('Ctrl+Shift+M');
    expect(await press('M', gesture)).toBe(false);
    panel();
    expect(await press('M', { ...gesture, repeat: true })).toBe(true);
    await press('M', gesture, input());
    await press('Dead', { ...gesture, code: 'KeyM' });
    await press('M', { ...gesture, isComposing: true });
    await press('M', { ...gesture, keyCode: 229 });
    await press('M', { ...gesture, altKey: true });
    focus(input());
    act(() => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    await press('M', gesture);
    act(() => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true })); });
    const overlay = document.createElement('div');
    overlay.className = 'context-menu';
    host.append(overlay);
    await press('M', gesture);
    overlay.remove();
    panel({}, false);
    await press('M', gesture);
    panel({}, false, false);
    await press('M', gesture);
    expect(setBrowserViewport).not.toHaveBeenCalled();
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('preserves address edits and their selection through keyboard viewport changes', async () => {
    const address = input();
    focus(address);
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(address, 'unfinished');
      address.dispatchEvent(new Event('input', { bubbles: true }));
      address.setSelectionRange(2, 8);
    });
    vi.mocked(setBrowserViewport).mockResolvedValueOnce({ ...page('a', 11),
      viewport: { width: 390, height: 844, rendered_width: 340, rendered_height: 480 } });
    await press('m', { ...mod, shiftKey: true });
    expect(setBrowserViewport).toHaveBeenCalledExactlyOnceWith(owner, { width: 390, height: 844 });
    expect(document.activeElement).toBe(address);
    expect(address.value).toBe('unfinished');
    expect([address.selectionStart, address.selectionEnd]).toEqual([2, 8]);
  });

  it('marks background destinations without stealing focus or reacting to same-URL loads and titles', () => {
    const indicator = () => tab('b').querySelector('[data-browser-tab-activity]');
    expect(indicator()).toBeNull();
    focus(input());
    input().setSelectionRange(1, 5);
    const loading = page('a', 11);
    loading.tabs[1].loading = true;
    loading.tabs[1].title = 'Refreshing';
    emit(loading);
    emit(page('a', 12));
    expect(indicator()).toBeNull();
    emit(moved(13));
    expect(indicator()).not.toBeNull();
    expect(tab('b').getAttribute('aria-label')).toContain('Page changed in the background');
    expect(tab('b').getAttribute('aria-label')).not.toContain('DEMO');
    expect(document.activeElement).toBe(input());
    expect([input().selectionStart, input().selectionEnd]).toEqual([1, 5]);
    expect(focusBrowser).not.toHaveBeenCalled();
    expect(focusBrowserTab).not.toHaveBeenCalled();
    focus(tab('b'));
    expect(indicator()).not.toBeNull();
    emit(moved(14, 'b'));
    expect(indicator()).toBeNull();
    expect(tab('b').getAttribute('aria-pressed')).toBe('true');
    emit(moved(15));
    expect(indicator()).toBeNull();
  });

  it('clears activity on tab closure, drawer dismissal and changed chat, ignoring stale replays', () => {
    const marked = () => host.querySelectorAll('[data-browser-tab-activity]').length;
    emit(moved(11));
    expect(marked()).toBe(1);
    emit(page('a', 12, ['a', 'c']));
    emit(moved(11));
    emit(moved(NaN));
    expect(marked()).toBe(0);
    expect(tab('b')).toBeNull();
    emit(page('a', 13));
    expect(marked()).toBe(0);
    emit(moved(14));
    expect(marked()).toBe(1);
    panel({}, false, false);
    emit(moved(15, 'a', 'hidden'));
    panel();
    expect(marked()).toBe(0);
    emit(moved(16, 'a', 'again'));
    expect(marked()).toBe(1);
    act(() => {
      root.render(createElement(BrowserPanel, { open: true, active: true, quoteScope: 'other', onClose: vi.fn() }));
    });
    expect(marked()).toBe(0);
    expect(listenBrowserState).toHaveBeenCalledOnce();
  });

  it('consumes a batched background move and activation before the old focus command returns', async () => {
    let release!: (state: BrowserState) => void;
    vi.mocked(focusBrowserTab).mockReturnValueOnce(new Promise((resolve) => { release = resolve; }));
    await press('9', mod);
    act(() => {
      emit(moved(12));
      emit(moved(13, 'b'));
      emit(moved(14));
    });
    await act(async () => release(moved(11, 'c', 'stale')));
    expect(host.querySelector('[data-browser-tab-activity]')).toBeNull();
    expect(tab('a').getAttribute('aria-pressed')).toBe('true');
    expect(focusBrowser).not.toHaveBeenCalled();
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
