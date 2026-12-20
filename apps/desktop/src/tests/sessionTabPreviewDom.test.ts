// @vitest-environment jsdom
import { act, createElement } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SessionTabsStrip } from '../components/SessionTabsStrip';
import { TopTabsBar } from '../components/TopTabsBar';
import { indexSessionTabs, type SessionPreviewTab } from '../components/SessionTabPreview';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const tabs: SessionPreviewTab[] = [
  {
    id: 'tab:a', sessionId: 'a', title: 'Read <script> literally', active: true, busy: false,
    workspacePath: '/Users/work/alpha',
  },
  {
    id: 'tab:b', sessionId: 'b', title: 'Review beta', active: false, busy: true,
    workspacePath: 'C:/Projects/beta', pinned: true, unread: true,
  },
  { id: 'tab:c', sessionId: 'c', title: 'New thread', active: false, busy: false },
];

let root: Root;
let container: HTMLElement;
const tab = (index: number) => container.querySelectorAll<HTMLElement>('[role="tab"]')[index];
const preview = () => document.querySelector<HTMLElement>('.session-tab-preview');
const props = () => ({
  tabs, canReopen: false, disabled: false, onSelectTab: vi.fn(), onCloseTab: vi.fn(),
  onNewTab: vi.fn(), onDuplicateTab: vi.fn(), onReopenTab: vi.fn(), onCloseOthers: vi.fn(),
  onCloseAll: vi.fn(), onOpenTabMenu: vi.fn(), onHome: vi.fn(), onSearch: vi.fn(), onSettings: vi.fn(),
});

beforeEach(() => {
  vi.useFakeTimers();
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

function tick(ms: number) {
  act(() => { vi.advanceTimersByTime(ms); });
}

function point(el: Element, init: PointerEventInit = {}) {
  act(() => {
    el.dispatchEvent(new PointerEvent('pointerover', { bubbles: true, pointerType: 'mouse', ...init }));
  });
}

function away(el: Element, relatedTarget: Element | null = null) {
  act(() => {
    el.dispatchEvent(new PointerEvent('pointerout', { bubbles: true, relatedTarget }));
  });
}

function key(el: EventTarget, value: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key: value, bubbles: true, cancelable: true, ...init });
  act(() => { el.dispatchEvent(event); });
  return event;
}

describe('session tab metadata', () => {
  it('prefers active titles, then the first local row, then the first matching overview project', () => {
    const lookup = indexSessionTabs('/local', [
      { id: 'a', title: ' First ' }, { id: 'a', title: 'Second' }, { id: 'b', title: ' ' },
    ], [
      { id: 'a', title: 'Stale A', workspace_path: '/old' },
      { id: 'b', title: 'Stale B', workspace_path: '/old' },
      { id: 'c', title: ' Remote ', workspace_path: 'D:/remote' },
      { id: 'c', title: 'Duplicate', workspace_path: '/another' },
    ]);
    expect(lookup('a', null)).toEqual({ title: 'First', workspacePath: '/local' });
    expect(lookup('a', { id: 'a', title: ' Live ' })).toEqual({ title: 'Live', workspacePath: '/local' });
    expect(lookup('a', { id: 'a', title: ' ' })).toEqual({ title: 'First', workspacePath: '/local' });
    expect(lookup('b', null)).toEqual({ title: 'New thread', workspacePath: '/local' });
    expect(lookup('c', { id: 'a', title: 'Live' })).toEqual({ title: 'Remote', workspacePath: 'D:/remote' });
    expect(lookup('missing', null)).toEqual({ title: 'New thread' });
    expect(lookup('missing', { id: 'missing', title: 'New' })).toEqual({ title: 'New', workspacePath: '/local' });
    expect(indexSessionTabs('/other', [])('a', null)).toEqual({ title: 'New thread' });
  });

  it('does not reread any session row while resolving many tabs from one snapshot', () => {
    let reads = 0;
    const rows = Array.from({ length: 5_000 }, (_, index) => ({
      get id() { reads += 1; return String(index); }, title: 'Session ' + index,
    }));
    const lookup = indexSessionTabs('/large', rows);
    const initial = reads;
    expect(initial).toBeGreaterThanOrEqual(rows.length);
    expect(initial).toBeLessThanOrEqual(2 * rows.length);
    for (let i = 0; i < 1_000; i += 1) {
      expect(lookup(String(4999 - i), null).title).toBe('Session ' + (4999 - i));
    }
    expect(reads).toBe(initial);
  });
});

describe.each(['top', 'side'])('%s session tab previews', (layout) => {
  function render(input = props()) {
    act(() => {
      root.render(layout === 'top'
        ? createElement(TopTabsBar, { ...input, view: 'workbench', nativeTitlebar: false })
        : createElement(SessionTabsStrip, input));
    });
    return input;
  }

  it('waits for a deliberate hover, then switches immediately for half a second', () => {
    const { onSelectTab } = render();
    point(tab(0));
    expect(tab(0).hasAttribute('title')).toBe(false);
    tick(749);
    expect(preview()).toBeNull();
    tick(1);
    const card = preview()!;
    expect(card.getAttribute('role')).toBe('tooltip');
    expect(tab(0).getAttribute('aria-describedby')).toBe(card.id);
    expect(card.querySelector('strong')?.textContent).toBe('Read <script> literally');
    expect(card.querySelector('script')).toBeNull();
    expect(card.querySelector('bdi')?.textContent).toBe('alpha');
    expect(card.textContent).toContain('/Users/work/alpha');
    expect(card.querySelectorAll('.session-tab-preview-path wbr')).toHaveLength(3);
    away(tab(0));
    expect(preview()).toBeNull();
    expect(tab(0).getAttribute('title')).toBe('Read <script> literally');
    expect(tab(0).hasAttribute('aria-describedby')).toBe(false);
    tick(499);
    point(tab(1));
    expect(preview()?.textContent).toContain('Review beta · Turn running · Pinned · Unread');
    expect(preview()?.textContent).toContain('C:/Projects/beta');
    away(tab(1));
    tick(501);
    point(tab(2));
    expect(preview()).toBeNull();
    tick(750);
    expect(preview()?.textContent).toBe('New thread');
    expect(onSelectTab).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(document.body);
  });

  it('ends fast switching when another input or window change interrupts a pointer hop', () => {
    render();
    for (const name of ['keydown', 'pointerdown', 'blur']) {
      point(tab(1));
      tick(750);
      expect(preview()).not.toBeNull();
      away(tab(1));
      act(() => { window.dispatchEvent(new Event(name)); });
      tick(30);
      point(tab(0));
      expect(preview()).toBeNull();
      away(tab(0));
    }
  });

  it('keeps the live title and turn status, never recycles the preview for a new session', () => {
    const input = render();
    point(tab(1));
    tick(410);
    const next = tabs.map((t) => t.id === 'tab:b' ? { ...t, title: 'Renamed', stopping: true } : t);
    render({ ...input, tabs: next });
    tick(340);
    expect(preview()?.textContent).toContain('Renamed · Stopping…');
    render(input);
    expect(preview()?.textContent).toContain('Review beta · Turn running');
    render({ ...input, tabs: [{ ...next[1], sessionId: 'z' }] });
    expect(preview()).toBeNull();
    render(input);
    tick(800);
    expect(preview()).toBeNull();
    point(tab(0));
    render({ ...input, tabs: [] });
    render(input);
    tick(800);
    expect(preview()).toBeNull();
  });

  it('allows arrow, Home and End inspection without activation or trapping shortcuts', () => {
    const { onSelectTab } = render();
    act(() => tab(0).focus());
    expect(tab(0).getAttribute('aria-description')).toBe('/Users/work/alpha');
    tick(750);
    expect(preview()?.textContent).toContain('alpha');
    expect(key(tab(0), 'ArrowRight', { ctrlKey: true }).defaultPrevented).toBe(false);
    expect(document.activeElement).toBe(tab(0));
    key(tab(0), 'ArrowRight');
    expect(document.activeElement).toBe(tab(1));
    tick(750);
    expect(preview()?.textContent).toContain('beta');
    key(tab(1), 'End');
    expect(document.activeElement).toBe(tab(2));
    key(tab(2), 'Home');
    key(tab(0), 'ArrowLeft');
    expect(document.activeElement).toBe(tab(2));
    tick(750);
    expect(preview()?.textContent).toBe('New thread');
    key(tab(2), 'Escape');
    expect(preview()).toBeNull();
    expect(document.activeElement).toBe(tab(2));
    expect(onSelectTab).not.toHaveBeenCalled();
    key(tab(2), 'Enter');
    expect(onSelectTab).toHaveBeenCalledWith('tab:c');
    act(() => tab(0).focus());
    const close = tab(0).querySelector('button')!;
    tick(750);
    expect(preview()).not.toBeNull();
    point(close);
    expect(preview()).toBeNull();
    act(() => close.focus());
    expect(key(close, 'Enter').defaultPrevented).toBe(false);
    expect(onSelectTab).toHaveBeenCalledOnce();
    tick(800);
    expect(preview()).toBeNull();
  });

  it('ignores presses, touch, status and close hints, and leaves context actions alone', () => {
    const { onOpenTabMenu, onCloseTab } = render();
    point(tab(0), { pointerType: 'touch' });
    point(tab(1), { buttons: 1 });
    point(tab(1).querySelector('[aria-label="Turn running"]')!);
    tick(800);
    expect(preview()).toBeNull();
    point(tab(0));
    const close = tab(0).querySelector('button')!;
    point(close, { relatedTarget: tab(0) });
    tick(800);
    expect(preview()).toBeNull();
    point(tab(0), { relatedTarget: close });
    tick(750);
    expect(preview()).not.toBeNull();
    act(() => tab(0).dispatchEvent(new MouseEvent('contextmenu', { bubbles: true })));
    expect(onOpenTabMenu).toHaveBeenCalledOnce();
    expect(preview()).toBeNull();
    act(() => close.click());
    expect(onCloseTab).toHaveBeenCalledWith('tab:a');
    const menu = container.querySelector<HTMLButtonElement>('[aria-label="Tab actions"]')!;
    act(() => menu.click());
    point(tab(0));
    tick(800);
    expect(preview()).toBeNull();
  });

  it('cancels pending and shown previews on blur, drag, wheel, typing, hidden or disabled state', () => {
    const input = render();
    for (const name of [
      'pointerdown', 'pointercancel', 'dragstart', 'beforeinput', 'compositionstart',
      'wheel', 'resize', 'blur', 'visibilitychange',
    ]) {
      for (const ms of [320, 750]) {
        point(tab(1));
        tick(ms);
        expect(!!preview(), name).toBe(ms === 750);
        const target = name === 'visibilitychange' ? document : window;
        act(() => { target.dispatchEvent(new Event(name)); });
        tick(800);
        expect(preview(), name).toBeNull();
      }
    }
    point(tab(0));
    expect(key(window, 'x').defaultPrevented).toBe(false);
    tick(800);
    expect(preview()).toBeNull();
    point(tab(0));
    tick(750);
    act(() => { container.querySelector('[role="tablist"]')!.dispatchEvent(new Event('scroll')); });
    expect(preview()).toBeNull();
    point(tab(1));
    tick(750);
    render({ ...input, disabled: true });
    expect(preview()).toBeNull();
    render(input);
    point(tab(0));
    container.setAttribute('inert', '');
    tick(800);
    expect(preview()).toBeNull();
    container.removeAttribute('inert');
    point(tab(0));
    act(() => root.render(null));
    tick(800);
    expect(preview()).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it('escapes the horizontal scroller, clamps the right edge and flips above a low tab', () => {
    render();
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function(this: HTMLElement) {
      return this.getAttribute('role') === 'tooltip' ? new DOMRect(0, 0, 315, 90)
        : new DOMRect(window.innerWidth - 110, window.innerHeight - 38, 105, 30);
    });
    vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(90);
    point(tab(2));
    tick(750);
    const card = preview()!;
    expect(card.parentElement).toBe(document.body);
    expect(card.style.left).toBe((window.innerWidth - 315 - 8) + 'px');
    expect(card.style.top).toBe((window.innerHeight - 38 - 6 - 90) + 'px');
    expect(card.querySelector('button, a, input, [tabindex]')).toBeNull();
  });
});
