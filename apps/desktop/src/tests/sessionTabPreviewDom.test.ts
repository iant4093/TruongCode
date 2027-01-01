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

  // The strip starts well to the right of its offset parent. Model a zoomed
  // viewport without relying on jsdom to calculate layout or native scrolling.
  function overflow(zoom = 1.2) {
    const strip = container.querySelector<HTMLElement>('[role="tablist"]')!;
    let width = 130, scroll = 0;
    const rect = (x: number, w: number) => new DOMRect(360 + x * zoom, 30, w * zoom, 30);
    Object.defineProperties(strip, {
      offsetWidth: { get: () => width },
      clientWidth: { get: () => width },
      scrollWidth: { value: 272 },
      scrollLeft: {
        get: () => scroll,
        set: (x: number) => { scroll = Math.max(0, Math.min(272 - width, x)); },
      },
    });
    vi.spyOn(strip, 'getBoundingClientRect').mockImplementation(() => rect(0, width));
    for (const row of strip.querySelectorAll<HTMLElement>('[role="tab"]')) {
      vi.spyOn(row, 'getBoundingClientRect').mockImplementation(() =>
        rect(1 + Array.from(strip.children).indexOf(row) * 90 - scroll, 90));
    }
    return {
      strip,
      resize(to: number) {
        width = to;
        act(() => { window.dispatchEvent(new Event('resize')); });
      },
      visible(index: number) {
        const row = tab(index).getBoundingClientRect(), bounds = strip.getBoundingClientRect();
        return row.left >= bounds.left && row.right <= bounds.right;
      },
    };
  }

  it('reveals the exact selected view at either edge and after reordering without taking focus', () => {
    const input = render();
    const { strip, visible } = overflow();
    const last = tabs.map((item, i) => ({ ...item, active: i === 2, sessionId: 'shared' }));
    render({ ...input, tabs: last });
    expect(visible(2)).toBe(true);
    expect(strip.scrollLeft).toBeGreaterThan(0);
    render({ ...input, tabs: [...last].reverse() });
    expect(visible(0)).toBe(true);
    render({ ...input, tabs: last });
    expect(visible(2)).toBe(true);
    render(input);
    expect(visible(0)).toBe(true);
    expect(document.activeElement).toBe(document.body);
    expect(input.onSelectTab).not.toHaveBeenCalled();
  });

  it('tracks a narrower window without snapping back after manual scroll, metadata updates or drag', () => {
    const input = render({ ...props(), tabs: tabs.map((item, i) => ({ ...item, active: i === 2 })) });
    const { strip, visible, resize } = overflow(0.9);
    resize(272);
    resize(115);
    expect(visible(2)).toBe(true);
    strip.scrollLeft = 0;
    render({ ...input, tabs: input.tabs.map((item) => ({ ...item, busy: true, title: 'Updated' })) });
    expect(strip.scrollLeft).toBe(0);
    strip.dataset.tabDragging = 'move';
    resize(102);
    expect(strip.scrollLeft).toBe(0);
    delete strip.dataset.tabDragging;
    render(input);
    expect(strip.scrollLeft).toBe(0);
    resize(100);
    expect(visible(2)).toBe(true);
  });

  it('reveals the same active tab only when it is deliberately selected again', () => {
    const input = render({ ...props(), tabs: tabs.map((item) => ({ ...item, lastUsedAt: 8 })) });
    const { strip, visible } = overflow();
    strip.scrollLeft = 140;
    render({ ...input, tabs: input.tabs.map((item) => item.active ? item : { ...item, lastUsedAt: 9 }) });
    expect(strip.scrollLeft).toBe(140);
    render({ ...input, tabs: input.tabs.map((item) => item.active ? { ...item, lastUsedAt: 10 } : item) });
    expect(visible(0)).toBe(true);
    expect(input.onSelectTab).not.toHaveBeenCalled();
  });

  it('preserves manual scroll when an inactive tab to the left closes', () => {
    const input = render({ ...props(), tabs: tabs.map((item, i) => ({ ...item, active: i === 2 })) });
    const { strip, visible, resize } = overflow();
    resize(115);
    expect(visible(2)).toBe(true);
    strip.scrollLeft = 0;
    render({ ...input, tabs: input.tabs.slice(1) });
    expect(strip.scrollLeft).toBe(0);
    expect(input.onSelectTab).not.toHaveBeenCalled();
  });

  it('observes changes to just the strip width and disconnects when the tabs disappear', () => {
    let notify!: () => void;
    const observe = vi.fn(), disconnect = vi.fn();
    vi.stubGlobal('ResizeObserver', class {
      constructor(callback: () => void) { notify = callback; }
      observe = observe;
      disconnect = disconnect;
    });
    try {
      const input = render({ ...props(), tabs: tabs.map((item, i) => ({ ...item, active: i === 2 })) });
      const { strip, visible, resize } = overflow();
      expect(observe).toHaveBeenCalledWith(strip);
      resize(110);
      act(notify);
      expect(visible(2)).toBe(true);
      strip.scrollLeft = 0;
      act(notify);
      expect(strip.scrollLeft).toBe(0);
      render({ ...input, tabs: [] });
      expect(disconnect).toHaveBeenCalledTimes(1);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it('keeps an inspected tab or its close button visible without activating the chat', () => {
    const input = render();
    const { visible, resize } = overflow();
    act(() => tab(0).focus());
    key(tab(0), 'End');
    expect(visible(2)).toBe(true);
    tick(750);
    expect(preview()?.textContent).toBe('New thread');
    resize(112);
    expect(visible(2)).toBe(true);
    expect(document.activeElement).toBe(tab(2));
    const close = tab(1).querySelector<HTMLButtonElement>('[data-tab-close]')!;
    act(() => close.focus());
    resize(102);
    expect(document.activeElement).toBe(close);
    expect(visible(1)).toBe(true);
    expect(tab(0).getAttribute('aria-selected')).toBe('true');
    expect(input.onSelectTab).not.toHaveBeenCalled();
  });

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

  it('keeps the keyboard preview when scrolling changes the tab under a stationary pointer', () => {
    const input = render();
    const { strip } = overflow();
    function move(el: Element, x: number, buttons = 0) {
      act(() => { el.dispatchEvent(new PointerEvent('pointermove',
        { bubbles: true, pointerType: 'mouse', clientX: x, clientY: 42, buttons })); });
    }
    const pointAt = (el: Element, x = 390) => point(el, { clientX: x, clientY: 42 });
    pointAt(tab(0));
    move(tab(0), 390);
    act(() => tab(0).focus());
    key(tab(0), 'End');
    away(tab(0), tab(1));
    pointAt(tab(1));
    move(tab(1), 390); // WebKit dispatches this even with no displacement.
    tick(751);
    expect(preview()?.textContent).toBe('New thread');
    expect(document.activeElement).toBe(tab(2));
    // WebKit may cross from the title into its enclosing tab on this move.
    point(tab(1), { clientX: 396, clientY: 42, relatedTarget: tab(1).querySelector('.session-tab-title,.top-tab-title') });
    move(tab(1), 396);
    tick(751);
    expect(preview()?.textContent).toContain('Review beta');
    act(() => { window.dispatchEvent(new Event('wheel')); });
    strip.scrollLeft = 0;
    away(tab(1), tab(0));
    pointAt(tab(0), 396); // Chromium may omit pointermove entirely.
    tick(751);
    expect(preview()).toBeNull();
    move(tab(0), 397, 1);
    tick(751);
    expect(preview()).toBeNull();
    move(tab(0), 403);
    tick(751);
    expect(preview()?.textContent).toContain('Read <script> literally');
    act(() => {
      tab(0).dispatchEvent(new PointerEvent('pointerout',
        { bubbles: true, clientX: 320, clientY: 220, relatedTarget: document.body }));
    });
    tick(501);
    expect(preview()).toBeNull();
    pointAt(tab(0), 403);
    move(tab(0), 403);
    tick(751);
    expect(preview()?.textContent).toContain('Read <script> literally');
    expect(input.onSelectTab).not.toHaveBeenCalled();
  });

  it('keeps the first plain Escape in an active or pending preview and leaves the next to the shell', () => {
    const input = render();
    const shell = vi.fn();
    window.addEventListener('keydown', shell);
    try {
      for (const ms of [120, 780]) {
        act(() => tab(0).focus());
        key(tab(0), 'ArrowRight');
        tick(ms);
        shell.mockClear();
        expect(key(tab(1), 'Escape').defaultPrevented).toBe(true);
        expect(shell).not.toHaveBeenCalled();
        tick(780);
        expect(preview()).toBeNull();
        expect(document.activeElement).toBe(tab(1));
        expect(key(tab(1), 'Escape').defaultPrevented).toBe(false);
        expect(shell).toHaveBeenCalledOnce();
      }
      for (const init of [{ isComposing: true }, { keyCode: 229 }, { shiftKey: true }, { ctrlKey: true },
        { repeat: true }, { altKey: true }, { metaKey: true }]) {
        point(tab(1));
        tick(780);
        expect(key(tab(1), 'Escape', init).defaultPrevented).toBe(false);
        expect(preview()).toBeNull();
      }
      expect(input.onSelectTab).not.toHaveBeenCalled();
      expect(input.onCloseTab).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener('keydown', shell);
    }
  });

  it('reveals an unseen keyboard target before selection, menu, or closing, even through assistive click', () => {
    const input = render();
    const { strip, visible } = overflow();
    const last = tab(2);
    const close = last.querySelector<HTMLButtonElement>('[data-tab-close]')!;
    const hide = (button: HTMLElement) => {
      act(() => button.focus());
      strip.scrollLeft = 0;
      expect(visible(2)).toBe(false);
    };
    for (const [target, value, init] of [
      [last, 'Enter', {}], [last, ' ', {}], [last, 'ContextMenu', {}], [last, 'F10', { shiftKey: true }],
      [close, 'Enter', {}], [close, ' ', {}],
    ] as const) {
      hide(target);
      expect(key(target, value, init).defaultPrevented).toBe(true);
      expect(visible(2)).toBe(true);
      expect(document.activeElement).toBe(target);
      key(target, value, { ...init, repeat: true });
    }
    for (const [target, type] of [[last, 'click'], [last, 'contextmenu'], [close, 'click']] as const) {
      hide(target);
      const event = new MouseEvent(type, { bubbles: true, cancelable: true });
      act(() => { target.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
      expect(visible(2)).toBe(true);
    }
    // Assistive activation can target the row without first moving focus.
    act(() => tab(0).focus());
    strip.scrollLeft = 0;
    act(() => { last.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, cancelable: true, button: 1 })); });
    expect(document.activeElement).toBe(tab(0));
    expect(visible(2)).toBe(true);
    expect(input.onOpenTabMenu).not.toHaveBeenCalled();
    expect(input.onCloseTab).not.toHaveBeenCalled();
    expect(input.onSelectTab).not.toHaveBeenCalled();
    act(() => close.focus());
    act(() => close.click());
    expect(input.onCloseTab).toHaveBeenCalledOnce();
    act(() => last.focus());
    key(last, 'Enter');
    expect(input.onSelectTab).toHaveBeenCalledExactlyOnceWith('tab:c');
    key(last, 'F10', { shiftKey: true });
    expect(input.onOpenTabMenu).toHaveBeenCalledOnce();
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
