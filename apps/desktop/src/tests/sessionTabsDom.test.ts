// @vitest-environment jsdom
// T73 DOM tests: the compact auto-managed Side-layout tab strip
// (SessionTabsStrip) — titles/active/busy/unread/pinned marks, select/close/
// middle-click/keyboard/context-menu callbacks, New tab, Tab actions menu
// (disabled states, policy note, Escape/outside close), overflow scroller —
// plus the Top tabs bar sharing the same marks and policy note.
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { SessionTabsStrip } from '../components/SessionTabsStrip';
import { TopTabsBar } from '../components/TopTabsBar';
import type { TabView } from '../lib/tabs';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type StripProps = ComponentProps<typeof SessionTabsStrip>;
type TopProps = ComponentProps<typeof TopTabsBar>;

const TABS: TabView[] = [
  { id: 'tab:a', sessionId: 'a', title: 'Review the CI workflow', active: false, busy: false },
  {
    id: 'tab:b',
    sessionId: 'b',
    title: 'Harden the AgentRunner shutdown',
    active: true,
    busy: false,
  },
  {
    id: 'tab:c',
    sessionId: 'c',
    title: 'Map the permission engine',
    active: false,
    busy: true,
    pinned: true,
    unread: true,
  },
  {
    id: 'tab:d',
    sessionId: 'd',
    title: 'Draft the release checklist',
    active: false,
    busy: false,
    pinned: true,
    unread: true,
  },
];

let container: HTMLDivElement;
let root: Root;

beforeEach(() => {
  container = document.createElement('div');
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
});

function stripProps(overrides: Partial<StripProps> = {}): StripProps {
  return {
    tabs: TABS,
    canReopen: true,
    disabled: false,
    onNewTab: vi.fn(),
    onSelectTab: vi.fn(),
    onCloseTab: vi.fn(),
    onDuplicateTab: vi.fn(),
    onReopenTab: vi.fn(),
    onCloseOthers: vi.fn(),
    onCloseAll: vi.fn(),
    onOpenTabMenu: vi.fn(),
    ...overrides,
  };
}

function renderStrip(overrides: Partial<StripProps> = {}) {
  const props = stripProps(overrides);
  act(() => {
    root.render(createElement(SessionTabsStrip, props));
  });
  return props;
}

const tabEls = () =>
  Array.from(container.querySelectorAll<HTMLElement>('.session-tab'));
const tabById = (id: string) =>
  container.querySelector<HTMLElement>(`.session-tab[data-tab-id="${id}"]`);
const menuTrigger = () =>
  container.querySelector<HTMLButtonElement>('.session-tabs-menu-trigger')!;
const menuItem = (label: string) =>
  Array.from(container.querySelectorAll<HTMLButtonElement>('.session-tabs-menu-item')).find(
    (button) => button.textContent?.trim() === label,
  );

it.each(['side', 'top'])('applies the repeat guard only to Stop in the %s layout tab menu', layout => {
  const tabs = TABS.map(tab => ({ ...tab, busy: tab.active }));
  const onStopTabTurn = vi.fn();
  if (layout === 'side') renderStrip({ tabs, onStopTabTurn });
  else act(() => root.render(createElement(TopTabsBar, topProps({ tabs, onStopTabTurn }))));
  act(() => container.querySelector<HTMLButtonElement>('[class$="tabs-menu-trigger"]')!.click());
  const stop = container.querySelector<HTMLButtonElement>('[data-testid="' + layout + '-tabs-stop-turn"]')!;
  const other = container.querySelector<HTMLButtonElement>('[role="menuitem"]:enabled')!;
  const blocked = (item: HTMLButtonElement, init: KeyboardEventInit) => {
    const event = new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true, ...init });
    act(() => { item.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  expect(blocked(stop, { repeat: true })).toBe(true);
  expect(blocked(stop, { key: ' ', keyCode: 229 })).toBe(true);
  expect(blocked(stop, { isComposing: true })).toBe(true);
  expect(blocked(stop, {})).toBe(false);
  expect(blocked(other, { repeat: true })).toBe(false);
  expect(onStopTabTurn).not.toHaveBeenCalled();
  act(() => stop.click());
  expect(onStopTabTurn).toHaveBeenCalledExactlyOnceWith('b');
});

it.each(['rename', 'drag'])('uses the live %s action, preserves a held gesture and releases its listeners on unmount', kind => {
  const prepare = () => ({
    onPrepareTabMove: vi.fn(() => null),
    onPrepareTabRename: vi.fn(() => ({ activate: async () => {}, rename: vi.fn() })),
  });
  const stale = prepare();
  renderStrip(stale);
  const current = prepare();
  renderStrip(current);
  const listen = vi.spyOn(window, 'addEventListener');
  const tab = tabById('tab:b')!;
  act(() => {
    tab.dispatchEvent(new MouseEvent(kind === 'drag' ? 'pointerdown' : 'click',
      { bubbles: true, cancelable: true, button: 0, detail: 1 }));
  });
  expect(stale.onPrepareTabMove).not.toHaveBeenCalled();
  expect(stale.onPrepareTabRename).not.toHaveBeenCalled();
  expect(kind === 'drag' ? current.onPrepareTabMove : current.onPrepareTabRename)
    .toHaveBeenCalledExactlyOnceWith('tab:b');
  const listener = kind === 'drag' ? 'pointermove' : 'input';
  const options = listen.mock.calls.find(([event]) => event === listener)?.[2] as AddEventListenerOptions;
  expect(options.signal?.aborted).toBe(false);
  renderStrip(prepare());
  expect(tabById('tab:b')).toBe(tab);
  expect(options.signal?.aborted).toBe(false);
  act(() => root.render(null));
  expect(options.signal?.aborted).toBe(true);
});

it.each(['side', 'top'])('cancels interrupted middle presses before Escape can stop work in the %s layout', layout => {
  const onCloseTab = vi.fn();
  if (layout === 'side') renderStrip({ onCloseTab });
  else act(() => root.render(createElement(TopTabsBar, topProps({ onCloseTab }))));
  const tab = container.querySelector<HTMLElement>('[data-tab-id="tab:a"]')!;
  const press = (type: string, target: EventTarget = tab, detail = 1) => {
    const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: 1, detail });
    act(() => { target.dispatchEvent(event); });
  };
  const escape = (extra: KeyboardEventInit = {}) => {
    const event = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true, ...extra });
    act(() => { document.body.dispatchEvent(event); });
    return event.defaultPrevented;
  };
  const shell = vi.fn();
  window.addEventListener('keydown', shell);
  try {
    press('mousedown');
    expect(escape()).toBe(true);
    expect(shell).not.toHaveBeenCalled();
    press('auxclick', tab, 0);
    expect(escape()).toBe(false);
    expect(shell).toHaveBeenCalledOnce();
    for (const extra of [{ isComposing: true }, { keyCode: 229 }, { ctrlKey: true }, { key: 'Tab' }]) {
      press('mousedown');
      expect(escape(extra)).toBe(false);
      press('auxclick');
    }
    for (const interrupt of [
      () => window.dispatchEvent(new Event('blur')),
      () => document.dispatchEvent(new Event('visibilitychange')),
      () => tab.dispatchEvent(new Event('pointercancel', { bubbles: true })),
      () => tab.dispatchEvent(new Event('dragstart', { bubbles: true })),
      () => press('mouseup', document.body),
      () => press('mousedown', document.body),
    ]) {
      press('mousedown');
      act(() => { interrupt(); });
      press('auxclick');
      expect(escape()).toBe(false);
    }
    expect(onCloseTab).not.toHaveBeenCalled();
    press('mousedown');
    press('mouseup');
    press('auxclick');
    expect(onCloseTab).toHaveBeenCalledExactlyOnceWith('tab:a');
    expect(escape()).toBe(false);
  } finally {
    window.removeEventListener('keydown', shell);
  }
});

describe('SessionTabsStrip — compact Side-layout tab strip (T73)', () => {
  it('prevents middle autoscroll and closes on release, preserving focus, modifiers and blocked states', () => {
    const props = renderStrip();
    const press = (type: string, options: MouseEventInit = {}) => {
      const event = new MouseEvent(type, { bubbles: true, cancelable: true, button: 1, detail: 1, ...options });
      act(() => { tabById('tab:b')!.querySelector('.session-tab-close')!.dispatchEvent(event); });
      expect(event.defaultPrevented).toBe(true);
    };
    tabById('tab:a')!.focus();
    press('mousedown');
    expect(props.onCloseTab).not.toHaveBeenCalled();
    press('auxclick');
    expect(props.onCloseTab).toHaveBeenCalledExactlyOnceWith('tab:b');
    press('mousedown', { shiftKey: true });
    press('auxclick');
    press('mousedown');
    press('auxclick', { ctrlKey: true });
    press('mousedown');
    renderStrip({ ...props, disabled: true });
    press('auxclick');
    expect(props.onCloseTab).toHaveBeenCalledTimes(1);
    expect(props.onSelectTab).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(tabById('tab:a'));
  });

  it('offers closed search on the New tab context trigger and in Tab actions even with only recent chats', () => {
    const onSearchClosedTabs = vi.fn();
    const props = renderStrip({ canReopen: false, onSearchClosedTabs });
    const button = container.querySelector<HTMLButtonElement>('.session-tabs-add')!;
    expect(button.getAttribute('aria-description')).toContain('Shift+F10');
    act(() => {
      button.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
      button.dispatchEvent(new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true }));
      button.dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true }));
    });
    expect(onSearchClosedTabs).toHaveBeenCalledTimes(3);
    expect(onSearchClosedTabs).toHaveBeenLastCalledWith(button);
    act(() => menuTrigger().click());
    act(() => menuItem('Search recently closed…')!.click());
    expect(onSearchClosedTabs).toHaveBeenLastCalledWith(menuTrigger());
    expect(props.onNewTab).not.toHaveBeenCalled();
    expect(props.onReopenTab).not.toHaveBeenCalled();
  });

  it('renders nothing with zero open tabs (the new-thread stage stays clean)', () => {
    renderStrip({ tabs: [] });
    expect(container.querySelector('[data-testid="session-tabs-strip"]')).toBeNull();
    expect(container.querySelector('[role="tablist"]')).toBeNull();
  });

  it('renders a slim tablist with titles, active highlight, running spinner, unread dot and pin mark', () => {
    renderStrip();
    const strip = container.querySelector<HTMLElement>('[data-testid="session-tabs-strip"]');
    expect(strip).not.toBeNull();
    expect(strip?.getAttribute('aria-label')).toBe('Open tabs');
    expect(container.querySelector('.session-tabs-scroll')?.getAttribute('role')).toBe('tablist');
    expect(tabEls()).toHaveLength(4);
    expect(tabEls().map((tab) => tab.querySelector('.session-tab-title')?.textContent)).toEqual([
      'Review the CI workflow',
      'Harden the AgentRunner shutdown',
      'Map the permission engine',
      'Draft the release checklist',
    ]);
    // Active highlight/aria + roving tabindex.
    const active = tabById('tab:b')!;
    expect(active.classList.contains('is-active')).toBe(true);
    expect(active.getAttribute('aria-selected')).toBe('true');
    expect(active.getAttribute('tabindex')).toBe('0');
    expect(tabById('tab:a')!.getAttribute('aria-selected')).toBe('false');
    expect(tabById('tab:a')!.getAttribute('tabindex')).toBe('-1');
    // Running tab: spinner (not the unread dot), pinned mark; title marks.
    const busy = tabById('tab:c')!;
    expect(busy.querySelector('.session-tab-busy')?.getAttribute('aria-label')).toBe('Turn running');
    expect(busy.getAttribute('data-busy')).toBe('true');
    expect(busy.getAttribute('data-pinned')).toBe('true');
    expect(busy.getAttribute('title')).toBe(
      'Map the permission engine · Turn running · Pinned · Unread',
    );
    expect(busy.querySelector('[data-testid="tab-unread-c"]')).toBeNull();
    expect(busy.querySelector('.session-tab-pin')).not.toBeNull();
    // Idle pinned + unread tab: unread dot data-testid and pin mark.
    const unread = tabById('tab:d')!;
    expect(unread.querySelector('[data-testid="tab-unread-d"]')).not.toBeNull();
    expect(unread.getAttribute('data-unread')).toBe('true');
    expect(unread.querySelector('.session-tab-pin')).not.toBeNull();
    // Idle, unpinned, read tab: no dots/pins.
    const plain = tabById('tab:a')!;
    expect(plain.querySelector('.session-tab-busy')).toBeNull();
    expect(plain.querySelector('.tab-unread-dot')).toBeNull();
    expect(plain.querySelector('.session-tab-pin')).toBeNull();
    expect(plain.getAttribute('title')).toBe('Review the CI workflow');
    // Every tab has a real close × button.
    expect(tabEls().map((tab) => tab.querySelector('.session-tab-close')?.getAttribute('aria-label'))).toEqual([
      'Close Review the CI workflow',
      'Close Harden the AgentRunner shutdown',
      'Close Map the permission engine',
      'Close Draft the release checklist',
    ]);
  });

  it('selects, closes (× and middle-click), and opens the tab context menu (pointer + keyboard)', () => {
    const props = renderStrip();
    // Click selects.
    act(() => {
      tabById('tab:a')!.click();
    });
    expect(props.onSelectTab).toHaveBeenCalledWith('tab:a');
    // × closes without also selecting the tab.
    act(() => {
      tabById('tab:a')!.querySelector<HTMLButtonElement>('.session-tab-close')!.click();
    });
    expect(props.onCloseTab).toHaveBeenCalledWith('tab:a');
    expect(props.onSelectTab).toHaveBeenCalledTimes(1);
    // Middle-click closes.
    act(() => {
      tabById('tab:b')!.dispatchEvent(new MouseEvent('auxclick', { bubbles: true, button: 1 }));
    });
    expect(props.onCloseTab).toHaveBeenCalledWith('tab:b');
    // Enter / Space select (roving tab keyboard activation).
    act(() => {
      tabById('tab:b')!.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
      tabById('tab:b')!.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
    });
    expect(props.onSelectTab).toHaveBeenCalledTimes(3);
    // Right-click opens the App-owned context menu at the pointer.
    act(() => {
      tabById('tab:c')!.dispatchEvent(
        new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: 42, clientY: 64 }),
      );
    });
    expect(props.onOpenTabMenu).toHaveBeenCalledTimes(1);
    const [tabId, anchor, point] = (props.onOpenTabMenu as ReturnType<typeof vi.fn>).mock.calls[0]!;
    expect(tabId).toBe('tab:c');
    expect((anchor as HTMLElement).getAttribute('data-tab-id')).toBe('tab:c');
    expect(point).toEqual({ x: 42, y: 64 });
    // Keyboard context-menu key and Shift+F10 open the same menu.
    act(() => {
      tabById('tab:a')!.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'ContextMenu', bubbles: true }),
      );
      tabById('tab:a')!.dispatchEvent(
        new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true }),
      );
    });
    expect(props.onOpenTabMenu).toHaveBeenCalledTimes(3);
  });

  it('New tab and the Tab actions menu call real handlers, with disabled states and the policy note', () => {
    let props = renderStrip();
    const add = container.querySelector<HTMLButtonElement>('.session-tabs-add')!;
    expect(add.getAttribute('aria-label')).toBe('New tab');
    act(() => {
      add.click();
    });
    expect(props.onNewTab).toHaveBeenCalledTimes(1);

    // With 4 tabs + reopen available: everything is enabled.
    act(() => {
      menuTrigger().click();
    });
    expect(menuTrigger().getAttribute('aria-expanded')).toBe('true');
    expect(container.querySelector('.session-tabs-menu')?.getAttribute('role')).toBe('menu');
    expect(
      Array.from(container.querySelectorAll('.session-tabs-menu-item')).map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual([
      'New tab',
      'Reopen closed tab',
      'Duplicate tab',
      'Close tab',
      'Close others',
      'Close all tabs',
    ]);
    expect(menuItem('Reopen closed tab')?.disabled).toBe(false);
    expect(menuItem('Close others')?.disabled).toBe(false);
    const note = container.querySelector('.session-tabs-menu .tabs-menu-note');
    expect(note?.textContent).toContain('up to 8 tabs');
    expect(note?.textContent).toContain('least-recently-used tabs close first');
    expect(note?.textContent).toContain('Pinned, running and active tabs stay open');

    // Each item fires its handler and closes the menu.
    act(() => {
      menuItem('Reopen closed tab')!.click();
    });
    expect(props.onReopenTab).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.session-tabs-menu')).toBeNull();
    act(() => menuTrigger().click());
    act(() => menuItem('Duplicate tab')!.click());
    expect(props.onDuplicateTab).toHaveBeenCalledTimes(1);
    act(() => menuTrigger().click());
    act(() => menuItem('Close tab')!.click());
    expect(props.onCloseTab).toHaveBeenCalledWith('tab:b');
    act(() => menuTrigger().click());
    act(() => menuItem('Close others')!.click());
    expect(props.onCloseOthers).toHaveBeenCalledTimes(1);
    act(() => menuTrigger().click());
    act(() => menuItem('Close all tabs')!.click());
    expect(props.onCloseAll).toHaveBeenCalledTimes(1);
    act(() => menuTrigger().click());
    act(() => menuItem('New tab')!.click());
    expect(props.onNewTab).toHaveBeenCalledTimes(2);
    expect(container.querySelector('.session-tabs-menu')).toBeNull();

    // Single tab, nothing to reopen: Reopen + Close others are disabled.
    act(() => root.unmount());
    root = createRoot(container);
    props = renderStrip({
      tabs: [{ id: 'tab:only', sessionId: 'only', title: 'Only thread', active: true, busy: false }],
      canReopen: false,
    });
    act(() => menuTrigger().click());
    expect(menuItem('Reopen closed tab')?.disabled).toBe(true);
    expect(menuItem('Duplicate tab')?.disabled).toBe(false);
    expect(menuItem('Close tab')?.disabled).toBe(false);
    expect(menuItem('Close others')?.disabled).toBe(true);
    expect(menuItem('Close all tabs')?.disabled).toBe(false);
    void props;
  });

  it('closes the Tab actions menu on Escape and on outside pointer-down', () => {
    renderStrip();
    act(() => menuTrigger().click());
    expect(container.querySelector('.session-tabs-menu')).not.toBeNull();
    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    });
    expect(container.querySelector('.session-tabs-menu')).toBeNull();
    act(() => menuTrigger().click());
    expect(container.querySelector('.session-tabs-menu')).not.toBeNull();
    act(() => {
      document.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }));
    });
    expect(container.querySelector('.session-tabs-menu')).toBeNull();
  });

  it('keeps the strip a single horizontal scroller for many tabs (overflow at 940px)', () => {
    const many: TabView[] = Array.from({ length: 12 }, (_, i) => ({
      id: `tab:s${i}`,
      sessionId: `s${i}`,
      title: `Very long session title number ${i + 1} that must ellipsize`,
      active: i === 11,
      busy: false,
    }));
    renderStrip({ tabs: many });
    expect(tabEls()).toHaveLength(12);
    const scroller = container.querySelector<HTMLElement>('.session-tabs-scroll')!;
    expect(scroller.contains(tabById('tab:s11'))).toBe(true);
    // + New tab and the actions trigger stay outside the scroll area.
    expect(scroller.contains(container.querySelector('.session-tabs-add'))).toBe(false);
    expect(scroller.contains(container.querySelector('.session-tabs-actions'))).toBe(false);
    // Disabled locks New tab and the actions trigger.
    act(() => root.unmount());
    root = createRoot(container);
    renderStrip({
      disabled: true,
      tabs: [
        { id: 'tab:only', sessionId: 'only', title: 'Only thread', active: true, busy: false },
      ],
    });
    expect(container.querySelector<HTMLButtonElement>('.session-tabs-add')!.disabled).toBe(true);
    expect(container.querySelector<HTMLButtonElement>('.session-tabs-menu-trigger')!.disabled).toBe(true);
  });
});

function topProps(overrides: Partial<TopProps> = {}): TopProps {
  return {
    tabs: TABS,
    view: 'workbench',
    nativeTitlebar: false,
    canReopen: true,
    disabled: false,
    onHome: vi.fn(),
    onSearch: vi.fn(),
    onSettings: vi.fn(),
    onNewTab: vi.fn(),
    onSelectTab: vi.fn(),
    onCloseTab: vi.fn(),
    onDuplicateTab: vi.fn(),
    onReopenTab: vi.fn(),
    onCloseOthers: vi.fn(),
    onCloseAll: vi.fn(),
    onOpenTabMenu: vi.fn(),
    ...overrides,
  };
}

describe('TopTabsBar — shared auto-managed marks + policy note (T73)', () => {
  it('provides the same secondary click on the top tab strip', () => {
    const onSearchClosedTabs = vi.fn();
    const props = topProps({ onSearchClosedTabs });
    act(() => root.render(createElement(TopTabsBar, props)));
    const plus = container.querySelector<HTMLButtonElement>('[aria-label="New tab"]')!;
    act(() => { plus.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true })); });
    expect(onSearchClosedTabs).toHaveBeenCalledWith(plus);
    expect(props.onNewTab).not.toHaveBeenCalled();
  });

  it('renders busy/unread/pinned marks with marked titles and the policy note in Tab actions', () => {
    const props = topProps();
    act(() => {
      root.render(createElement(TopTabsBar, props));
    });
    const busy = container.querySelector<HTMLElement>('.top-tab[data-tab-id="tab:c"]')!;
    expect(busy.getAttribute('data-busy')).toBe('true');
    expect(busy.getAttribute('data-pinned')).toBe('true');
    expect(busy.getAttribute('title')).toBe(
      'Map the permission engine · Turn running · Pinned · Unread',
    );
    expect(busy.querySelector('.top-tab-busy')).not.toBeNull();
    expect(busy.querySelector('.top-tab-pin')).not.toBeNull();
    const unread = container.querySelector<HTMLElement>('.top-tab[data-tab-id="tab:d"]')!;
    expect(unread.querySelector('[data-testid="tab-unread-d"]')).not.toBeNull();
    expect(unread.querySelector('.top-tab-pin')).not.toBeNull();
    expect(unread.getAttribute('data-unread')).toBe('true');
    const active = container.querySelector<HTMLElement>('.top-tab[data-tab-id="tab:b"]')!;
    expect(active.classList.contains('is-active')).toBe(true);

    // Tab actions menu: real handlers + the shared auto-management note.
    act(() => {
      container.querySelector<HTMLButtonElement>('.top-tabs-menu-trigger')!.click();
    });
    const note = container.querySelector('.top-tabs-menu .tabs-menu-note');
    expect(note?.textContent).toContain('up to 8 tabs');
    expect(note?.textContent).toContain('Pinned, running and active tabs stay open');
    const items = Array.from(container.querySelectorAll<HTMLButtonElement>('.top-tabs-menu-item'));
    expect(items.map((item) => item.textContent?.trim())).toEqual([
      'New tab',
      'Reopen closed tab',
      'Duplicate tab',
      'Close tab',
      'Close others',
      'Close all tabs',
    ]);
    act(() => items[0]!.click());
    expect(props.onNewTab).toHaveBeenCalledTimes(1);
    expect(container.querySelector('.top-tabs-menu')).toBeNull();
  });
});

describe.each(['side', 'top'])('%s drag scrolling', (layout) => {
  function start() {
    const tabs = TABS.map(tab => ({ ...tab, pinned: false }));
    const commit = vi.fn();
    let current = true;
    const options = {
      tabs,
      onPrepareTabMove: () => ({
        move: { lane: tabs.map(tab => tab.id), moving: ['tab:a'] },
        current: () => current,
        commit,
      }),
    };
    if (layout === 'side') renderStrip(options);
    else act(() => root.render(createElement(TopTabsBar, topProps(options))));
    const strip = container.querySelector<HTMLElement>('[role="tablist"]')!;
    const rows = Array.from(strip.querySelectorAll<HTMLElement>('[role="tab"]'));
    strip.getBoundingClientRect = () => new DOMRect(20, 10, 200, 28);
    rows.forEach((row, i) => {
      row.getBoundingClientRect = () => new DOMRect(20 + i * 100 - strip.scrollLeft, 10, 100, 28);
    });
    Object.defineProperties(strip, {
      clientWidth: { value: 200 }, offsetWidth: { value: 200 }, scrollWidth: { value: 400 },
    });
    const frames = new Map<number, FrameRequestCallback>();
    let seq = 0;
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation(callback => {
      frames.set(++seq, callback);
      return seq;
    });
    vi.spyOn(window, 'cancelAnimationFrame').mockImplementation(id => { frames.delete(id); });
    function pointer(type: string, x: number, y = 20) {
      const node = type === 'pointerdown' ? rows[0] : window;
      act(() => {
        node.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, isPrimary: true,
          pointerId: 1, pointerType: 'mouse', buttons: type === 'pointerup' ? 0 : 1, clientX: x, clientY: y }));
      });
    }
    pointer('pointerdown', 76);
    return {
      pointer, strip, commit, frames, expire() { current = false; },
      tick(time: number) {
        expect(frames.size).toBe(1);
        const callback = [...frames.values()][0];
        frames.clear();
        act(() => callback(time));
      },
    };
  }

  it('scrolls just beyond the clip without offering a drop and stops at the outer boundary', () => {
    const { pointer, strip, commit, frames, tick } = start();
    pointer('pointermove', 79);
    expect(frames.size).toBe(0);
    pointer('pointermove', 228);
    expect(strip.dataset.tabDragging).toBe('none');
    expect(strip.querySelector('[data-tab-drop]')).toBeNull();
    tick(0);
    tick(16);
    expect(strip.scrollLeft).toBeGreaterThan(0);
    pointer('pointermove', 228, 95);
    expect(frames.size).toBe(0);
    pointer('pointermove', 280);
    expect(frames.size).toBe(0);
    pointer('pointermove', 228, 50);
    tick(40);
    pointer('pointerup', 228);
    expect(frames.size).toBe(0);
    expect(commit).not.toHaveBeenCalled();
  });

  it('uses the new on-screen neighbor when the pointer returns before release', () => {
    const { pointer, strip, commit, tick } = start();
    pointer('pointermove', 232);
    for (let i = 0; i < 8; i++) tick(20 * i);
    expect(strip.scrollLeft).toBeGreaterThan(100);
    pointer('pointermove', 140);
    const row = strip.querySelector<HTMLElement>('[data-tab-drop]')!;
    expect(row.dataset.tabId).toBe('tab:c');
    expect(commit).not.toHaveBeenCalled();
    pointer('pointerup', 140);
    expect(commit).toHaveBeenCalledExactlyOnceWith({ id: 'tab:c', side: 'before' });
  });

  it.each(['escape', 'blur', 'owner', 'unmount', 'release'])('ignores a late frame after %s', reason => {
    const { strip, frames, pointer, commit, expire } = start();
    pointer('pointermove', 218);
    expect(frames.size).toBe(1);
    const late = [...frames.values()][0];
    if (reason === 'escape') act(() => { window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' })); });
    if (reason === 'blur') act(() => { window.dispatchEvent(new Event('blur')); });
    if (reason === 'unmount') act(() => root.render(null));
    if (reason === 'release') pointer('pointerup', 228);
    if (reason === 'owner') { expire(); frames.clear(); }
    act(() => late(32));
    expect(strip.scrollLeft).toBe(0);
    expect(frames.size).toBe(0);
    expect(commit).not.toHaveBeenCalled();
  });
});
