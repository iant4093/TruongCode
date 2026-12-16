// @vitest-environment jsdom
// T78 DOM: running tab Stop turn in the Top tabs and Side tab strip actions
// menus + the optimistic "Stopping…" tab indicator (background Stop pending).
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { TopTabsBar } from '../components/TopTabsBar';
import { SessionTabsStrip } from '../components/SessionTabsStrip';
import type { TabView } from '../lib/tabs';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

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

const TABS: TabView[] = [
  { id: 'tab-a', sessionId: 'sess-a', title: 'Alpha', active: true, busy: true, stopping: true },
  { id: 'tab-b', sessionId: 'sess-b', title: 'Beta', active: false, busy: true },
  { id: 'tab-c', sessionId: 'sess-c', title: 'Gamma', active: false, busy: false },
];

type TopProps = ComponentProps<typeof TopTabsBar>;
type StripProps = ComponentProps<typeof SessionTabsStrip>;

function baseTop(overrides: Partial<TopProps> = {}): TopProps {
  return {
    tabs: TABS,
    view: 'workbench',
    nativeTitlebar: false,
    canReopen: false,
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
    onStopTabTurn: vi.fn(),
    ...overrides,
  };
}

function baseStrip(overrides: Partial<StripProps> = {}): StripProps {
  return {
    tabs: TABS,
    canReopen: false,
    disabled: false,
    onNewTab: vi.fn(),
    onSelectTab: vi.fn(),
    onCloseTab: vi.fn(),
    onDuplicateTab: vi.fn(),
    onReopenTab: vi.fn(),
    onCloseOthers: vi.fn(),
    onCloseAll: vi.fn(),
    onOpenTabMenu: vi.fn(),
    onStopTabTurn: vi.fn(),
    ...overrides,
  };
}

describe('TopTabsBar — T78 background Stop', () => {
  it('marks only the stopping running tab and exposes Stop turn in Tab actions', () => {
    const props = baseTop();
    act(() => {
      root.render(createElement(TopTabsBar, props));
    });
    const tabA = container.querySelector<HTMLElement>('[data-tab-id="tab-a"]')!;
    const tabB = container.querySelector<HTMLElement>('[data-tab-id="tab-b"]')!;
    expect(tabA.getAttribute('data-busy')).toBe('true');
    expect(tabA.getAttribute('data-stopping')).toBe('true');
    expect(tabA.getAttribute('title')).toContain('Stopping…');
    expect(tabA.querySelector('.top-tab-busy')?.getAttribute('aria-label')).toBe('Stopping…');
    expect(tabB.getAttribute('data-busy')).toBe('true');
    expect(tabB.getAttribute('data-stopping')).toBeNull();
    expect(tabB.querySelector('.top-tab-busy')?.getAttribute('aria-label')).toBe('Turn running');
    expect(tabB.getAttribute('title')).toBe('Beta · Turn running');

    const trigger = container.querySelector<HTMLButtonElement>('button[aria-label="Tab actions"]')!;
    act(() => trigger.click());
    const stop = container.querySelector<HTMLButtonElement>('[data-testid="top-tabs-stop-turn"]')!;
    expect(stop.textContent).toContain('Stopping…');
    act(() => stop.click());
    expect(props.onStopTabTurn).toHaveBeenCalledWith('sess-a');
    expect(container.querySelector('[data-testid="top-tabs-stop-turn"]')).toBeNull();
  });

  it('shows Stop turn for a running active tab and omits it for an idle active tab', () => {
    const props = baseTop({
      tabs: [{ id: 'tab-b', sessionId: 'sess-b', title: 'Beta', active: true, busy: true }],
    });
    act(() => {
      root.render(createElement(TopTabsBar, props));
    });
    act(() =>
      container.querySelector<HTMLButtonElement>('button[aria-label="Tab actions"]')!.click(),
    );
    const stop = container.querySelector<HTMLButtonElement>('[data-testid="top-tabs-stop-turn"]')!;
    expect(stop.textContent).toContain('Stop turn');
    act(() => stop.click());
    expect(props.onStopTabTurn).toHaveBeenCalledWith('sess-b');

    const idleProps = baseTop({
      tabs: [{ id: 'tab-c', sessionId: 'sess-c', title: 'Gamma', active: true, busy: false }],
    });
    act(() => {
      root.render(createElement(TopTabsBar, idleProps));
    });
    act(() =>
      container.querySelector<HTMLButtonElement>('button[aria-label="Tab actions"]')!.click(),
    );
    expect(container.querySelector('[data-testid="top-tabs-stop-turn"]')).toBeNull();
  });
});

describe('SessionTabsStrip — T78 background Stop', () => {
  it('shows the stopping indicator and stops the active running tab from Tab actions', () => {
    const props = baseStrip();
    act(() => {
      root.render(createElement(SessionTabsStrip, props));
    });
    const tabA = container.querySelector<HTMLElement>('[data-tab-id="tab-a"]')!;
    const tabB = container.querySelector<HTMLElement>('[data-tab-id="tab-b"]')!;
    expect(tabA.getAttribute('data-stopping')).toBe('true');
    expect(tabA.querySelector('.session-tab-busy')?.getAttribute('aria-label')).toBe('Stopping…');
    expect(tabB.getAttribute('data-stopping')).toBeNull();
    expect(tabB.querySelector('.session-tab-busy')?.getAttribute('aria-label')).toBe(
      'Turn running',
    );
    act(() =>
      container.querySelector<HTMLButtonElement>('button[aria-label="Tab actions"]')!.click(),
    );
    const stop = container.querySelector<HTMLButtonElement>('[data-testid="side-tabs-stop-turn"]')!;
    expect(stop.textContent).toContain('Stopping…');
    act(() => stop.click());
    expect(props.onStopTabTurn).toHaveBeenCalledWith('sess-a');
  });

  it('offers Stop turn only while the active tab is running', () => {
    const idle = baseStrip({
      tabs: [{ id: 'tab-c', sessionId: 'sess-c', title: 'Gamma', active: true, busy: false }],
    });
    act(() => {
      root.render(createElement(SessionTabsStrip, idle));
    });
    act(() =>
      container.querySelector<HTMLButtonElement>('button[aria-label="Tab actions"]')!.click(),
    );
    expect(container.querySelector('[data-testid="side-tabs-stop-turn"]')).toBeNull();
  });
});
