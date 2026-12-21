// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { BrowserPanel } from '../components/BrowserHost';
import {
  browserFind, clearBrowserFind, EMPTY_BROWSER_STATE, focusBrowser, getBrowserState, listenBrowserState,
  type BrowserFindResult, type BrowserState,
} from '../contract';

vi.mock('../lib/tauri', async (original) => ({
  ...await original<typeof import('../lib/tauri')>(), isTauri: () => true,
}));
vi.mock('../contract', async (original) => ({
  ...await original<typeof import('../contract')>(),
  browserFind: vi.fn(),
  clearBrowserFind: vi.fn(async () => {}),
  focusBrowser: vi.fn(async () => {}),
  getBrowserState: vi.fn(),
  listenBrowserState: vi.fn(),
  listenBrowserDownload: vi.fn(async () => () => {}),
  readBrowserDownloads: vi.fn(async () => ({ entries: [], max_entries: 100 })),
  setBrowserBounds: vi.fn(async () => {}),
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const page = (id = 'a', sequence = 10, navigation = 1, ids = ['a', 'b']): BrowserState => {
  const tabs = ids.map((key) => ({
    id: key, title: key, url: 'https://example.invalid/' + key, active: id === key,
    page_open: true, loading: false, zoom: 1,
  }));
  return { ...EMPTY_BROWSER_STATE, ...tabs.find((tab) => tab.active), sequence, navigation, active_tab_id: id, tabs };
};
const result = (index = 1, id = 'a'): BrowserFindResult => ({
  count: 4, index, url: page(id).url, title: id, limited: false,
});

let host: HTMLDivElement;
let root: Root;
let emit: (state: BrowserState) => void;
const panel = (active = true, open = true) => act(() => {
  root.render(createElement(BrowserPanel, { open, active, onClose: vi.fn() }));
});
const input = () => host.querySelector<HTMLInputElement>('[data-browser-find-input]')!;
const label = () => host.querySelector('[data-browser-find-count]')?.textContent;
const toggle = () => act(() => host.querySelector<HTMLButtonElement>('[data-browser-find-toggle]')!.click());
const advance = async (ms = 120) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const edit = (text: string) => act(() => {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!.call(input(), text);
  input().dispatchEvent(new Event('input', { bubbles: true }));
});
const press = (key: string, extras: KeyboardEventInit = {}) => act(() => {
  input().dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key, ...extras }));
});
function delayed() {
  let finish!: (found: BrowserFindResult) => void;
  vi.mocked(browserFind).mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
  return async (value: BrowserFindResult) => act(async () => finish(value));
}

beforeEach(async () => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  vi.mocked(browserFind).mockImplementation(async (_query, step, owner) => {
    const next = step === 'prev' ? (owner.anchor > 1 ? owner.anchor - 1 : 4) : owner.anchor % 4 + 1;
    return result(next, owner.page.tab_id);
  });
  vi.mocked(getBrowserState).mockResolvedValue(page());
  vi.mocked(listenBrowserState).mockImplementation(async (listener) => {
    emit = (state) => act(() => listener(state));
    return () => {};
  });
  host = document.createElement('div');
  document.body.append(host);
  root = createRoot(host);
  panel();
  await act(async () => { await vi.dynamicImportSettled(); });
  await advance(0);
  toggle();
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

describe('browser page Find', () => {
  it('keeps per-tab text, never auto-submits it to another document, and prunes closed tabs', async () => {
    edit('first private query');
    await advance();
    expect(label()).toBe('1 of 4');
    const owner = vi.mocked(browserFind).mock.calls[0][2];
    expect(owner).toMatchObject({ page: { tab_id: 'a', navigation: 1, url: page().url }, sequence: 10, anchor: 0 });
    emit(page('b', 11));
    expect(clearBrowserFind).toHaveBeenCalledExactlyOnceWith(owner);
    expect(input()).toBeNull();
    toggle();
    expect(input().value).toBe('');
    edit('second private query');
    emit(page('a', 12, 2));
    await advance();
    expect(input().value).toBe('first private query');
    expect(label()).toBe('Enter to find');
    expect(browserFind).toHaveBeenCalledTimes(1);
    expect(localStorage.length).toBe(0);
    emit(page('b', 13, 1, ['b']));
    expect(input().value).toBe('second private query');
    emit(page('a', 14, 3));
    expect(input()).toBeNull();
    toggle();
    expect(input().value).toBe('');
  });

  it('invalidates the old result immediately on typing and on same-URL reload', async () => {
    const late = delayed();
    edit('earlier');
    await advance();
    expect(label()).toBe('Searching…');
    edit('later');
    await late(result(4));
    expect(label()).toBe('Enter to find');
    const reloaded = delayed();
    await advance();
    emit(page('a', 11, 2));
    await reloaded(result(3));
    expect(input().value).toBe('later');
    expect(label()).toBe('Enter to find');
    expect(clearBrowserFind).toHaveBeenCalledTimes(2);
    expect(focusBrowser).not.toHaveBeenCalled();
  });

  it('queues steps in order on the last confirmed ordinal and drops them on close', async () => {
    const finish = delayed();
    edit('query');
    await advance();
    press('Enter');
    press('F3');
    press('g', { ctrlKey: true, shiftKey: true });
    expect(browserFind).toHaveBeenCalledTimes(1);
    await finish(result());
    expect(vi.mocked(browserFind).mock.calls.map(([, step, owner]) => [step, owner.anchor]))
      .toEqual([['new', 0], ['next', 1], ['next', 2], ['prev', 3]]);
    expect(label()).toBe('2 of 4');
    const late = delayed();
    press('Enter');
    press('Enter');
    press('Escape');
    await late(result(3));
    expect(input()).toBeNull();
    expect(browserFind).toHaveBeenCalledTimes(5);
    expect(focusBrowser).toHaveBeenCalledExactlyOnceWith({ tab_id: 'a', navigation: 1, url: page().url });
    toggle();
    expect(input().value).toBe('query');
    expect([input().selectionStart, input().selectionEnd]).toEqual([0, 5]);
    expect(label()).toBe('Enter to find');
  });

  it('keeps partial IME text local, including Enter, Escape and WebKit key code 229', async () => {
    act(() => { input().dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true })); });
    edit('東京');
    press('Enter');
    press('Escape');
    await advance();
    expect(browserFind).not.toHaveBeenCalled();
    expect(input().value).toBe('東京');
    act(() => { input().dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: '東京' })); });
    press('Enter', { keyCode: 229 });
    press('Escape', { isComposing: true });
    expect(browserFind).not.toHaveBeenCalled();
    await advance();
    expect(browserFind).toHaveBeenCalledTimes(1);
    expect(vi.mocked(browserFind).mock.calls[0][0]).toBe('東京');
  });

  it('stops on hide, preserves the draft, and never presents a partial count as complete', async () => {
    edit('text');
    panel(false);
    await advance();
    expect(browserFind).not.toHaveBeenCalled();
    panel();
    vi.mocked(browserFind).mockResolvedValueOnce({ ...result(), limited: true, count: 500 });
    press('Enter');
    await advance();
    expect(label()).toBe('1 of 500+');
    edit('😀'.repeat(201));
    press('Enter');
    await advance();
    expect(label()).toBe('Max 200');
    expect(browserFind).toHaveBeenCalledTimes(1);
    edit('remember');
    panel(false, false);
    panel();
    expect(input()).toBeNull();
    toggle();
    expect(input().value).toBe('remember');
    await advance();
    expect(browserFind).toHaveBeenCalledTimes(1);
  });
});
