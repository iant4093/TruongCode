// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { Sidebar } from '../components/Sidebar';
import { NOW, session } from './fixtures';

type Props = ComponentProps<typeof Sidebar>;
const rows = Array.from({ length: 8 }, (_, i) => session({
  id: '00000000-0000-4000-8000-' + String(i + 1).padStart(12, '0'),
  parent_id: null, title: 'Chat ' + i, created_at: NOW - 3000, updated_at: NOW - i,
}));
const id = (n: number) => rows[n].id;
const select = vi.fn();
const row = (n: number) => host.querySelector<HTMLButtonElement>('button[data-session-id="' + id(n) + '"]')!;
const menu = (n: number) => row(n).parentElement!.querySelector<HTMLButtonElement>('.session-row-actions')!;
const pane = () => host.querySelector<HTMLElement>('.session-list')!;
let root: Root;
let host: HTMLElement;

function render(extra: Partial<Props> = {}) {
  const props: Props = {
    view: 'workbench', phase: 'ready', scope: 'current', workspacePath: '/a',
    sessions: rows, pinnedIds: [], mutedIds: [], unreadIds: [], activeSessionId: id(0),
    pendingSessionId: null, resyncing: false, locked: false, projectMenuOpen: false,
    projectDisabled: false, sessionMenuId: null, onSelectSession: select, onOpenHome: vi.fn(),
    onOpenSearch: vi.fn(), onNewSession: vi.fn(), onOpenProjectMenu: vi.fn(), onOpenSessionMenu: vi.fn(),
    ...extra,
  };
  act(() => root.render(createElement(Sidebar, props)));
}

beforeEach(() => {
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  localStorage.clear();
  host = document.body.appendChild(document.createElement('div'));
  root = createRoot(host);
  vi.spyOn(document, 'hasFocus').mockReturnValue(true);
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (this.matches('.session-list')) return new DOMRect(0, 100, 210, 100);
    if (!this.matches('.session-row-wrap')) return new DOMRect();
    const pos = [...pane().querySelectorAll('.session-row-wrap')].indexOf(this);
    return new DOMRect(0, 100 + 32 * pos - pane().scrollTop, 200, 32);
  });
});
afterEach(() => {
  expect(select).not.toHaveBeenCalled();
  act(() => root.unmount());
  host.remove();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function place(top: number) {
  Object.defineProperties(pane(), {
    scrollHeight: { value: 300 }, clientHeight: { value: 100 }, scrollTop: { writable: true, value: top },
  });
}
const updated = rows.map((r, i) => i === 7 ? { ...r, updated_at: NOW + 1 } : r);

it.each(['side', 'inbox'] as const)('keeps a focused %s session visible through a history promotion', layout => {
  render({ layout });
  place(64);
  row(3).focus();
  render({ layout, sessions: updated });
  expect(document.activeElement).toBe(row(3));
  expect(pane().scrollTop).toBe(96);
  // An intentional chat change keeps the workbench reveal in charge.
  render({ layout, activeSessionId: id(5) });
  expect(pane().scrollTop).toBe(96);
});

it('restores the exact action button when a session changes section, without choosing a neighbor', () => {
  render({ layout: 'inbox', runningSessionIds: [id(2)] });
  place(0);
  const before = menu(2);
  before.focus();
  render({ layout: 'inbox', runningSessionIds: [] });
  expect(before.isConnected).toBe(false);
  expect(menu(2)).toBe(document.activeElement);
  expect(pane().scrollTop).toBe(64);
  render({ layout: 'inbox', sessions: rows.filter(r => r.id !== id(2)) });
  expect(document.activeElement).toBe(document.body);
  expect(pane().scrollTop).toBe(64);
});

it('ignores a replaced owner and never retargets a hidden or collapsed row', () => {
  render({ layout: 'inbox', runningSessionIds: [id(2)] });
  place(0);
  row(2).focus();
  const owner = row(2).parentElement!.dataset.sessionOwner;
  render({ layout: 'inbox', sessions: rows.map((r, i) => i === 2 ? { ...r, created_at: NOW - 100 } : r) });
  expect(row(2).parentElement!.dataset.sessionOwner).not.toBe(owner);
  expect(document.activeElement).toBe(document.body);
  expect(pane().scrollTop).toBe(0);
  row(1).focus();
  render({ layout: 'inbox', hiddenIds: [id(1)] });
  expect(row(1)).toBeNull();
  expect(document.activeElement).toBe(document.body);
});

it('recovers native focus lost by a temporarily disabled row after a refresh', () => {
  render();
  place(64);
  row(3).focus();
  render({ resyncing: true });
  expect(row(3).disabled).toBe(true);
  row(3).blur();
  expect(document.activeElement).toBe(document.body);
  render({ sessions: updated });
  expect(document.activeElement).toBe(row(3));
  expect(pane().scrollTop).toBe(96);
});

it.each(['wheel', 'keydown', 'pointerdown', 'focusin', 'visibilitychange', 'scroll', 'blur'])(
  'does not resume a disabled row after a %s event', name => {
    render();
    place(64);
    row(3).focus();
    render({ resyncing: true });
    row(3).blur();
    if (name === 'scroll') pane().scrollTop = 100;
    const receiver = name === 'blur' ? window : name === 'scroll' ? pane() : document;
    receiver.dispatchEvent(new Event(name));
    render({ sessions: updated });
    expect(document.activeElement).toBe(document.body);
    expect(pane().scrollTop).toBe(name === 'scroll' ? 100 : 64);
  },
);
