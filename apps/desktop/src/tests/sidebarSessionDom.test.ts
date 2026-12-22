// @vitest-environment jsdom
import { act, createElement, type ComponentProps } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { Sidebar } from '../components/Sidebar';
import type { TabSectionControls } from '../components/TabSections';
import type { PinControls } from '../components/PinFolders';
import type { PinGesture } from '../lib/pinOrder';
import { NOW, session } from './fixtures';

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// Count the actual action icon rendered once inside each session row. A DOM
// mutation count alone misses rows rebuilt with visually identical props.
const actionIcon = vi.hoisted(() => vi.fn());
vi.mock('lucide-react', async (load) => {
  const icons = await load<typeof import('lucide-react')>();
  return {
    ...icons,
    MoreHorizontal(props: ComponentProps<typeof icons.MoreHorizontal>) {
      actionIcon();
      return createElement(icons.MoreHorizontal, props);
    },
  };
});

type Props = ComponentProps<typeof Sidebar>;
const workspace = '/work/demo';
const rows = Array.from({ length: 120 }, (_, i) => session({
  id: '11111111-1111-4111-8111-' + String(i + 1).padStart(12, '0'),
  title: 'Chat ' + i, parent_id: null, created_at: NOW - 120000 - i, updated_at: NOW - i,
}));
const id = (n: number) => rows[n]!.id;
const few = rows.slice(0, 3);
let root: Root;
let host: HTMLElement;
function render(extra: Partial<Props> = {}) {
  const props: Props = {
    view: 'workbench', phase: 'ready', scope: 'current', workspacePath: workspace,
    sessions: few, pinnedIds: [], mutedIds: [], unreadIds: [], activeSessionId: id(0),
    pendingSessionId: null, resyncing: false, locked: false, projectMenuOpen: false,
    projectDisabled: false, sessionMenuId: null, onSelectSession: vi.fn(), onOpenHome: vi.fn(),
    onOpenSearch: vi.fn(), onNewSession: vi.fn(), onOpenProjectMenu: vi.fn(), onOpenSessionMenu: vi.fn(),
    ...extra,
  };
  actionIcon.mockClear();
  act(() => root.render(createElement(Sidebar, props)));
  return props;
}
const button = (i: number) => host.querySelector<HTMLButtonElement>('.session-row[data-session-id="' + id(i) + '"]')!;
const menu = (i: number) => button(i).parentElement!.querySelector<HTMLButtonElement>('.session-row-actions')!;
const modified = (i: number, extra: MouseEventInit) => {
  act(() => { button(i).dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, ...extra })); });
};

beforeEach(() => {
  vi.spyOn(Date, 'now').mockReturnValue(NOW);
  localStorage.clear();
  host = document.createElement('div');
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

describe('sidebar row updates', () => {
  it('updates only affected rows on job, title, unread and menu changes, retaining focus', () => {
    render({ sessions: rows });
    expect(actionIcon).toHaveBeenCalledTimes(120);
    const focus = button(50);
    focus.focus();
    const sessions = rows.map((row) => ({ ...row }));
    render({ sessions });
    expect(actionIcon).not.toHaveBeenCalled();
    const busy = { sessions, runningSessionIds: [id(18)] };
    render(busy);
    expect(actionIcon).toHaveBeenCalledOnce();
    expect(button(18).dataset.running).toBe('true');
    render({ ...busy, stoppingSessionIds: [id(18)] });
    expect(actionIcon).toHaveBeenCalledOnce();
    expect(button(18).title).toContain('Stopping');
    const renamed = sessions.map((row, i) => i === 34 ? { ...row, title: 'New title', updated_at: NOW + 1 } : row);
    render({ sessions: renamed, unreadIds: [id(18)], sessionMenuId: id(75) });
    expect(actionIcon).toHaveBeenCalledTimes(3);
    expect(button(18).dataset.running).toBeUndefined();
    expect(button(18).dataset.unread).toBe('true');
    expect(menu(34).getAttribute('aria-label')).toContain('New title');
    expect(menu(75).getAttribute('aria-expanded')).toBe('true');
    expect(document.activeElement).toBe(focus);
    expect(button(50)).toBe(focus);
  });

  it('dispatches through new controls under identical visible props and replaces reused owners', () => {
    const first = render();
    const oldButton = button(1);
    const latest = render();
    expect(actionIcon).not.toHaveBeenCalled();
    act(() => {
      oldButton.click();
      menu(1).click();
      oldButton.dispatchEvent(new KeyboardEvent('keydown', { key: 'F10', shiftKey: true, bubbles: true }));
    });
    expect(first.onSelectSession).not.toHaveBeenCalled();
    expect(first.onOpenSessionMenu).not.toHaveBeenCalled();
    expect(latest.onSelectSession).toHaveBeenCalledWith(id(1));
    expect(latest.onOpenSessionMenu).toHaveBeenCalledTimes(2);
    const sessions = few.map((row, i) => i === 1 ? { ...row, created_at: row.created_at + 10 } : row);
    const replacement = render({ sessions });
    expect(actionIcon).toHaveBeenCalledOnce();
    const recreated = button(1);
    expect(recreated).not.toBe(oldButton);
    act(() => oldButton.click());
    expect(replacement.onSelectSession).not.toHaveBeenCalled();
    const elsewhere = render({ sessions, workspacePath: '/work/other' });
    expect(button(1)).not.toBe(recreated);
    expect(button(1).dataset.projectPath).toBe('/work/other');
    act(() => { recreated.click(); button(1).click(); });
    expect(elsewhere.onSelectSession).toHaveBeenCalledOnce();
    expect(replacement.onSelectSession).not.toHaveBeenCalled();
  });

  it('uses the current section order, blocked state and keyboard selection after a reorder', () => {
    const controls: TabSectionControls = {
      sections: [], selection: null, owners: new Map(few.map(({ id }) => [id, { workspace, sessionId: id }])),
      isMac: false, blocked: false, groupKey: true, select: vi.fn(), clear: vi.fn(), organize: vi.fn(),
      toggle: vi.fn(), menu: vi.fn(),
    };
    render({ tabSections: controls });
    const sessions = few.map((row, i) => i === 2 ? { ...row, updated_at: NOW + 1 } : row);
    const select = vi.fn();
    const latest = render({ sessions, tabSections: { ...controls, select } });
    expect(actionIcon).not.toHaveBeenCalled();
    modified(1, { shiftKey: true });
    expect(select).toHaveBeenCalledWith({ workspace, sessionId: id(1) }, 'recent', [id(2), id(0), id(1)], true);
    expect(controls.select).not.toHaveBeenCalled();
    expect(latest.onSelectSession).not.toHaveBeenCalled();
    const blocked = render({ sessions, tabSections: { ...controls, select, blocked: true } });
    expect(actionIcon).not.toHaveBeenCalled();
    modified(1, { ctrlKey: true });
    expect(select).toHaveBeenCalledOnce();
    expect(blocked.onSelectSession).not.toHaveBeenCalled();
    const selection = { surface: 'recent' as const, ids: [id(1)], anchor: id(1), workspace };
    render({ sessions, tabSections: { ...controls, selection } });
    expect(button(1).dataset.sectionSelected).toBe('true');
    const organize = vi.fn();
    render({ sessions, tabSections: { ...controls, selection, organize } });
    expect(actionIcon).not.toHaveBeenCalled();
    act(() => {
      button(1).focus();
      button(1).dispatchEvent(new KeyboardEvent('keydown', { key: 'g', ctrlKey: true, bubbles: true }));
    });
    expect(organize).toHaveBeenCalledWith(selection, button(1));
    expect(controls.organize).not.toHaveBeenCalled();
  });

  it('prepares pin gestures from the current owner and revision even when the row is reused', () => {
    const pinnedIds = [id(0), id(1)];
    const controls: PinControls = {
      workspace, folders: [], order: [], owners: new Map(few.slice(0, 2).map((row) => [row.id, row.created_at])),
      blocked: false, owner: 11, revision: 4, move: vi.fn(() => true), toggle: vi.fn(), menu: vi.fn(),
    };
    const open = vi.fn();
    render({ pinnedIds, pinControls: controls, onOpenSessionMenu: open });
    act(() => menu(0).click());
    const old = open.mock.calls[0]![3] as PinGesture;
    expect(old.current()).toBe(true);
    const move = vi.fn(() => true);
    render({ pinnedIds, pinControls: { ...controls, owner: 42, revision: 8, move }, onOpenSessionMenu: open });
    expect(actionIcon).not.toHaveBeenCalled();
    expect(old.current()).toBe(false);
    expect(old.commit(1)).toBe(false);
    act(() => menu(0).click());
    const current = open.mock.calls[1]![3] as PinGesture;
    act(() => { expect(current.commit(1)).toBe(true); });
    expect(move).toHaveBeenCalledWith(current.target, 1, 8, 42);
    expect(controls.move).not.toHaveBeenCalled();
  });

  it('rechecks the time label and resets disabled, muted and child indicators', () => {
    render({ unreadIds: [id(1)], mutedIds: [id(1)], pendingSessionId: id(0) });
    expect(button(1).disabled).toBe(true);
    expect(button(1).dataset.muted).toBe('true');
    expect(button(1).dataset.unread).toBeUndefined();
    expect(button(1).title).toContain('just now');
    vi.mocked(Date.now).mockReturnValue(NOW + 2 * 60000);
    const sessions = few.map((row, i) => i === 1 ? { ...row, parent_id: id(0) } : row);
    render({ sessions, unreadIds: [id(1)] });
    expect(button(1).disabled).toBe(false);
    expect(button(1).dataset.muted).toBeUndefined();
    expect(button(1).dataset.unread).toBeUndefined();
    expect(button(1).dataset.workerDepth).toBe('1');
    expect(button(1).title).toContain('Subagent · 2m ago');
    expect(button(2).title).toContain('2m ago');
  });
});
